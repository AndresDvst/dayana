//! W-10a, tanda B1 (#43, RF-06.2, RF-06.12, RF-05, ADR-64, ADR-65): la isla REAL de Windows contra un
//! demonio DOBLE, para que `ui_island.rs` no quede sin probar. El servidor doble usa el nombre REAL de
//! la tubería (`dayana_common::pipe::pipe_name` con el SID del usuario), el MISMO que calcula `main.rs`:
//! **hay que tener el demonio parado** antes de pasar esta prueba o su instancia ocupará el nombre.
//!
//! Solo en el PC (`--include-ignored`), en la sesión interactiva y desbloqueada, sin tocar ratón ni
//! teclado mientras corre (al final la prueba mueve el cursor y pulsa sola; después lo devuelve). Lanza `dayana-win-ui.exe --island` y comprueba la ventana real (estilos,
//! primer plano y posición) con todos los estados, dos acentos y las cuatro posiciones (W-10d), y que al cerrar la tubería el proceso
//! sale en menos de dos segundos. Arranca con una tarjeta ya pendiente. Después envía una aprobación
//! normal y una `sudo` (W-10a C4): la isla crece sin tomar el primer plano, se puede activar, no manda
//! nada sin entrada real y vuelve a la píldora. Al final inyecta teclas y clics con `SendInput`: ninguno
//! aprueba, y «Cancelar» sí rechaza, primero por teclado y por último con un clic. Para hacer capturas desde
//! fuera, `DAYANA_ISLAND_PAUSE_MS` detiene la prueba ese tiempo tras cada estado, acento y tarjeta e imprime
//! su nombre (con `--nocapture`).
//!
//! Compilada en otro equipo, la ruta de `CARGO_BIN_EXE_dayana-win-ui` no existe en el PC: se pone
//! `DAYANA_WIN_UI_EXE` con la ruta absoluta del ejecutable (como en `island_process.rs` de `dayana`).
#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

use std::ffi::OsString;
use std::io::Write;
use std::num::NonZeroIsize;
use std::os::windows::io::{AsHandle, AsRawHandle};
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO};
use dayana_common::island::{IslandPosition, Size, island_origin};
use dayana_common::pipe::{
    CallKind, Opening, Prop, ServerMsg, encode_line, parse_call, parse_opening, pipe_name,
};
use dayana_win_ui::{is_vertical, island_shape, work_area_rect};
use dayana_win32::synthetic_input::{
    VK_RETURN, VK_TAB, cursor_position, inject_click, inject_key, inject_shift_key, move_cursor,
};
use dayana_win32::window_list::visible_windows;
use dayana_win32::window_style::{
    self, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use dayana_win32::{Child, create_pipe_pool, nonce_pipe, spawn_child};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::runtime::Runtime;

const NONCE: [u8; 32] = [0x5A; 32];
/// Plazo para el saludo, y para que la ventana aparezca o vuelva a su sitio.
const READY_WITHIN: Duration = Duration::from_secs(15);
/// El proceso tiene que salir solo en este plazo cuando el demonio cierra la tubería.
const EXIT_WITHIN: Duration = Duration::from_secs(2);
const POLL_STEP: Duration = Duration::from_millis(50);
/// Tiempo en reposo tras el que se vuelve a mirar: mucho más que los 25 ms con que la isla se coloca.
const SETTLED: Duration = Duration::from_millis(500);
/// Cuánto se saca la isla de su sitio antes de cada `State`.
const OFFSET: i32 = 150;
/// Más que el golpe de entrada más largo (aprobar, 2160 ms).
const HIT_DONE: Duration = Duration::from_millis(2300);
const HIT_STATES: [&str; 4] = ["approval", "muted", "paused_locked", "deaf"];
/// Todos los del protocolo y uno que esta versión no conoce; `idle` va al final.
const STATES: [&str; 10] = [
    "listening",
    "thinking",
    "speaking",
    "approval",
    "muted",
    "paused_locked",
    "deaf",
    "voice_off",
    "levitating",
    "idle",
];
/// Uno claro y uno oscuro, que la isla tiene que aclarar.
const ACCENTS: [&str; 2] = ["#38BDF8", "#123456"];
/// El título y los botones dentro de la tarjeta, en píxeles lógicos. La prueba de cableado de
/// `ui_island.rs` comprueba sin pantalla que ahí están.
const TITLE: (f64, f64) = (60.0, 42.0);
const APPROVE: (f64, f64) = (388.0, 352.0);
const CANCEL: (f64, f64) = (284.0, 352.0);
const ONE_LINE: &str = "Se va a borrar un archivo de prueba.";

type Rect = (i32, i32, i32, i32);

fn ui_exe() -> PathBuf {
    let exe = std::env::var_os("DAYANA_WIN_UI_EXE")
        .map_or_else(|| env!("CARGO_BIN_EXE_dayana-win-ui").into(), PathBuf::from);
    assert!(
        exe.is_absolute() && exe.is_file(),
        "no está {exe:?}: pon en DAYANA_WIN_UI_EXE la ruta absoluta de dayana-win-ui.exe"
    );
    exe
}

/// La isla lanzada: si la prueba falla a medias, se mata por su asa al soltarla.
struct Island(Child);

impl Drop for Island {
    fn drop(&mut self) {
        if self.0.wait(Duration::ZERO).is_err()
            && let Err(e) = self.0.terminate()
        {
            eprintln!("no se pudo matar la isla (PID {}): {e}", self.0.pid());
        }
    }
}

/// La pausa para las capturas; sin la variable no hay ninguna.
fn capture_pause() -> Option<Duration> {
    let value = std::env::var_os("DAYANA_ISLAND_PAUSE_MS")?;
    let ms = value
        .to_str()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| panic!("DAYANA_ISLAND_PAUSE_MS no son milisegundos: {value:?}"));
    Some(Duration::from_millis(ms))
}

fn pause_for_capture(pause: Option<Duration>, shown: &str) {
    if let Some(pause) = pause {
        println!("captura: {shown}");
        sleep(pause);
    }
}

fn assert_alive(island: &Island, step: &str) {
    let exited = island.0.wait(Duration::ZERO);
    assert!(exited.is_err(), "{step}: la isla salió: {exited:?}");
}

fn send(runtime: &Runtime, pipe: &mut BufReader<NamedPipeServer>, prop: Prop) {
    let line = encode_line(&ServerMsg::Prop(prop)).expect("codificar");
    runtime
        .block_on(async {
            tokio::time::timeout(READY_WITHIN, pipe.get_mut().write_all(&line)).await
        })
        .expect("la isla no admitió la línea a tiempo")
        .expect("escribir en la tubería");
}

/// Espera a que exista la ventana visible «Dayana» del proceso de la isla.
fn wait_for_window(island: &Island) -> NonZeroIsize {
    let deadline = Instant::now() + READY_WITHIN;
    loop {
        let found = visible_windows()
            .expect("enumerar ventanas")
            .into_iter()
            .find(|w| w.pid == island.0.pid() && w.title == "Dayana");
        if let Some(window) = found {
            return window.hwnd;
        }
        assert!(
            Instant::now() < deadline,
            "la isla no apareció a tiempo; proceso: {:?}",
            island.0.wait(Duration::ZERO)
        );
        sleep(POLL_STEP);
    }
}

/// Lo que tiene que cumplirse siempre, esté donde esté: sus estilos y no ser el primer plano.
fn assert_never_steals(hwnd: NonZeroIsize, step: &str) {
    assert_ne!(
        window_style::foreground_window(),
        Some(hwnd),
        "{step}: la isla tomó el primer plano"
    );
}

/// Siempre encima y fuera de la barra de tareas; sin tarjeta además `NOACTIVATE`, y con ella no.
fn styles_ok(style: u32, card: bool) -> bool {
    let wanted = WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
    style & wanted == wanted
        && style & WS_EX_APPWINDOW == 0
        && (style & WS_EX_NOACTIVATE == 0) == island_shape(card, IslandPosition::Top).activatable
}

/// El rect de la isla si tiene sus estilos y su tamaño y está centrada en el borde `position` del área de
/// trabajo; si no, qué hay.
fn docked(hwnd: NonZeroIsize, card: bool, position: IslandPosition) -> Result<Rect, String> {
    let style = window_style::window_ex_style(hwnd).expect("estilos de la isla");
    let rect = window_style::window_rect(hwnd).expect("rect de la isla");
    let (left, top, right, bottom) = window_style::primary_work_area().expect("área de trabajo");
    let size = Size {
        w: rect.2 - rect.0,
        h: rect.3 - rect.1,
    };
    let origin = island_origin(work_area_rect(left, top, right, bottom), size, position);
    // El tamaño lógico por la escala (de 100 % a 400 %), la misma en los dos ejes salvo el redondeo.
    let logical = island_shape(card, position).size;
    let scale = f64::from(size.w) / f64::from(logical.w);
    let sized = (0.99..=4.01).contains(&scale)
        && (f64::from(size.h) - f64::from(logical.h) * scale).abs() <= 2.0;
    if styles_ok(style, card) && sized && (rect.0, rect.1) == (origin.x, origin.y) {
        Ok(rect)
    } else {
        Err(format!(
            "estilos {style:#x}, rect {rect:?}, origen esperado {origin:?}"
        ))
    }
}

fn wait_docked(hwnd: NonZeroIsize, card: bool, step: &str) -> Rect {
    wait_shape(hwnd, card, step, || assert_never_steals(hwnd, step))
}

/// Espera a la forma pedida, arriba; `watch` se comprueba en cada vuelta.
fn wait_shape(hwnd: NonZeroIsize, card: bool, step: &str, watch: impl Fn()) -> Rect {
    wait_at(hwnd, card, IslandPosition::Top, step, watch)
}

fn wait_at(
    hwnd: NonZeroIsize,
    card: bool,
    position: IslandPosition,
    step: &str,
    watch: impl Fn(),
) -> Rect {
    let deadline = Instant::now() + READY_WITHIN;
    loop {
        watch();
        match docked(hwnd, card, position) {
            Ok(rect) => return rect,
            Err(seen) => assert!(
                Instant::now() < deadline,
                "{step}: la isla no quedó colocada: {seen}"
            ),
        }
        sleep(POLL_STEP);
    }
}

/// Tras un rato en reposo la isla sigue colocada y sin el primer plano.
fn still_docked(hwnd: NonZeroIsize, card: bool, step: &str) -> Rect {
    sleep(SETTLED);
    assert_never_steals(hwnd, step);
    docked(hwnd, card, IslandPosition::Top)
        .unwrap_or_else(|seen| panic!("{step}: la isla no siguió colocada: {seen}"))
}

/// Durante `during` la isla no escribe nada: sin entrada real no sale ningún `approve` (RF-05.11).
fn assert_silent(
    runtime: &Runtime,
    pipe: &mut BufReader<NamedPipeServer>,
    during: Duration,
    step: &str,
) {
    let mut line = Vec::new();
    let read = runtime
        .block_on(async { tokio::time::timeout(during, pipe.read_until(b'\n', &mut line)).await });
    assert!(
        read.is_err() && line.is_empty(),
        "{step}: la isla escribió {:?} ({read:?})",
        String::from_utf8_lossy(&line)
    );
}

fn approval(id: u64, kind: &str, detail: String) -> Prop {
    Prop::Approval(Some(ApprovalWire {
        id,
        kind: kind.to_owned(),
        title: "Borrar archivo".to_owned(),
        detail,
        expires_at: 0,
        voice_ok: true,
    }))
}

/// Devuelve el cursor a donde estaba, también si la prueba falla.
struct CursorRestore((i32, i32));

impl Drop for CursorRestore {
    fn drop(&mut self) {
        if let Err(e) = move_cursor((self.0).0, (self.0).1) {
            eprintln!("no se pudo devolver el cursor: {e}");
        }
    }
}

/// Un clic inyectado en un punto lógico de la tarjeta.
fn click(hwnd: NonZeroIsize, (x, y): (f64, f64), what: &str) {
    let rect = window_style::window_rect(hwnd).expect("rect de la isla");
    let origin = window_style::client_to_screen(hwnd, 0, 0).expect("origen de la isla");
    let scale =
        f64::from(rect.2 - rect.0) / f64::from(island_shape(true, IslandPosition::Top).size.w);
    let at = (
        origin.0 + (x * scale).round() as i32,
        origin.1 + (y * scale).round() as i32,
    );
    println!("clic en {what}: pantalla {at:?} (lógico {x}, {y}; escala {scale}; rect {rect:?})");
    inject_click(at.0, at.1).expect("inyectar el clic");
    sleep(SETTLED);
}

/// Una tecla inyectada, solo con la isla delante: si no, iría a otra aplicación.
fn press(hwnd: NonZeroIsize, vk: u16, what: &str) {
    press_with(hwnd, inject_key, vk, what);
}

fn press_with(hwnd: NonZeroIsize, inject: fn(u16) -> std::io::Result<()>, vk: u16, what: &str) {
    assert!(
        window_style::is_foreground(hwnd),
        "{what}: la isla no está delante"
    );
    println!("tecla {what}");
    inject(vk).expect("inyectar la tecla");
    sleep(SETTLED);
}

/// Enseña una tarjeta y la activa con un clic en su título.
fn show_and_activate(
    runtime: &Runtime,
    pipe: &mut BufReader<NamedPipeServer>,
    hwnd: NonZeroIsize,
    (id, kind): (u64, &str),
) {
    send(runtime, pipe, approval(id, kind, ONE_LINE.to_owned()));
    // Sin mirar el primer plano: tras el primer clic la isla ya puede tenerlo.
    wait_shape(hwnd, true, kind, || {});
    sleep(SETTLED);
    click(hwnd, TITLE, "el título");
    assert!(
        window_style::is_foreground(hwnd),
        "{kind}: el clic en el título no activó la isla (primer plano {:?}, isla {hwnd})",
        window_style::foreground_window()
    );
}

fn resolve(runtime: &Runtime, pipe: &mut BufReader<NamedPipeServer>, hwnd: NonZeroIsize) {
    send(runtime, pipe, Prop::Approval(None));
    wait_shape(hwnd, false, "tras resolverse", || {});
}

/// Qué se ve cuando no llega el rechazo: si la tarjeta sigue o se ocultó, el cursor y el primer plano.
fn diagnosis(hwnd: NonZeroIsize) -> String {
    let rect = window_style::window_rect(hwnd);
    // A cualquier escala: la tarjeta es casi cuadrada y la píldora, seis veces más ancha que alta.
    let seen = match &rect {
        Ok((l, t, r, b)) if (b - t) * 2 > r - l => {
            "la tarjeta sigue: la pulsación no llegó a «Cancelar»"
        }
        Ok(_) => "la tarjeta se ocultó: la pulsación llegó, pero no se escribió el rechazo",
        Err(_) => "no se pudo medir la isla",
    };
    format!(
        "{seen}; rect {rect:?} (tarjeta lógica {:?}), cursor {:?}, primer plano {:?}, isla {hwnd}",
        island_shape(true, IslandPosition::Top).size,
        cursor_position(),
        window_style::foreground_window()
    )
}

fn expect_reject(
    runtime: &Runtime,
    pipe: &mut BufReader<NamedPipeServer>,
    hwnd: NonZeroIsize,
    approval: u64,
    step: &str,
) {
    let mut line = Vec::new();
    runtime
        .block_on(async {
            tokio::time::timeout(EXIT_WITHIN, pipe.read_until(b'\n', &mut line)).await
        })
        .unwrap_or_else(|e| panic!("{step}: no llegó el rechazo ({e}); {}", diagnosis(hwnd)))
        .expect("leer de la tubería");
    let line = line.strip_suffix(b"\n").expect("una línea entera");
    let call = parse_call(line).expect("una llamada");
    assert_eq!(call.call, CallKind::Reject { approval }, "{step}");
}

/// RF-05.11: con la isla activada y el retardo cumplido, la entrada inyectada no aprueba; «Cancelar» sí
/// rechaza. Primero todo lo que se demuestra por teclado y al final los clics en los botones.
fn injected_input(
    runtime: &Runtime,
    pipe: &mut BufReader<NamedPipeServer>,
    hwnd: NonZeroIsize,
    pause: Option<Duration>,
) {
    let _cursor = CursorRestore(cursor_position().expect("posición del cursor"));
    let after_delay = Duration::from_millis(2500);
    let quiet = Duration::from_secs(1);

    // El foco empieza en «Cancelar».
    show_and_activate(runtime, pipe, hwnd, (8, KIND_NORMAL));
    press(hwnd, VK_RETURN, "Intro en «Cancelar»");
    expect_reject(runtime, pipe, hwnd, 8, "Intro en «Cancelar»");
    resolve(runtime, pipe, hwnd);

    show_and_activate(runtime, pipe, hwnd, (7, KIND_NORMAL));
    assert_silent(runtime, pipe, after_delay, "normal activada");
    press(hwnd, VK_TAB, "Tab");
    press(hwnd, VK_RETURN, "Intro en «Aprobar»");
    click(hwnd, APPROVE, "«Aprobar»");
    pause_for_capture(pause, "tras Intro y clic en «Aprobar»");
    assert_silent(runtime, pipe, quiet, "entrada inyectada en «Aprobar»");
    press_with(hwnd, inject_shift_key, VK_TAB, "Mayús+Tab");
    press(hwnd, VK_RETURN, "Intro de vuelta en «Cancelar»");
    expect_reject(runtime, pipe, hwnd, 7, "Mayús+Tab e Intro en «Cancelar»");
    resolve(runtime, pipe, hwnd);

    show_and_activate(runtime, pipe, hwnd, (2, KIND_SUDO));
    assert_silent(runtime, pipe, after_delay, "sudo activada");
    press(hwnd, VK_TAB, "Tab");
    press(hwnd, VK_RETURN, "Intro");
    click(hwnd, APPROVE, "donde iría «Aprobar»");
    click(hwnd, CANCEL, "donde iría «Cancelar»");
    assert_silent(runtime, pipe, quiet, "entrada inyectada en sudo");
    resolve(runtime, pipe, hwnd);

    // Sin teclas antes: el aviso de pulsación de la captura solo puede venir del clic, así que ella
    // demuestra que el clic inyectado llega al botón (por la tubería no se ve).
    show_and_activate(runtime, pipe, hwnd, (10, KIND_NORMAL));
    assert_silent(runtime, pipe, after_delay, "antes del clic en «Aprobar»");
    click(hwnd, APPROVE, "«Aprobar», sin teclas antes");
    pause_for_capture(
        pause,
        "tras solo un clic en «Aprobar»: tiene que verse el aviso",
    );
    assert_silent(runtime, pipe, quiet, "clic inyectado en «Aprobar»");
    resolve(runtime, pipe, hwnd);

    show_and_activate(runtime, pipe, hwnd, (11, KIND_NORMAL));
    click(hwnd, CANCEL, "«Cancelar»");
    expect_reject(runtime, pipe, hwnd, 11, "clic en «Cancelar»");
    resolve(runtime, pipe, hwnd);
}

/// Una aprobación en la isla de principio a fin: crece, no roba el foco, aguanta un `State` sin volver
/// a ser `NOACTIVATE`, calla y, al resolverse, vuelve a la píldora.
fn show_card(
    runtime: &Runtime,
    pipe: &mut BufReader<NamedPipeServer>,
    hwnd: NonZeroIsize,
    (id, kind): (u64, &str),
    pause: Option<Duration>,
) {
    send(
        runtime,
        pipe,
        approval(id, kind, format!("{ONE_LINE}\n").repeat(40)),
    );
    wait_docked(hwnd, true, kind);
    send(runtime, pipe, Prop::State("approval".to_owned()));
    still_docked(hwnd, true, kind);
    pause_for_capture(pause, kind);
    // Más que el retardo de «Aprobar».
    assert_silent(runtime, pipe, Duration::from_millis(2500), kind);
    still_docked(hwnd, true, kind);
    send(runtime, pipe, Prop::Approval(None));
    send(runtime, pipe, Prop::State("idle".to_owned()));
    wait_docked(hwnd, false, kind);
    still_docked(hwnd, false, kind);
}

/// W-10d, #150 (RF-06.12): con cada valor de `island_position`, la píldora (columna a los lados) y la
/// tarjeta quedan en su borde y enteras dentro de `rcWork`, sin tomar el primer plano. Acaba con un valor desconocido, que es arriba.
fn every_position(
    runtime: &Runtime,
    pipe: &mut BufReader<NamedPipeServer>,
    hwnd: NonZeroIsize,
    pause: Option<Duration>,
) {
    let values = IslandPosition::ALL
        .map(|p| (p.as_str(), p))
        .into_iter()
        .rev()
        .chain([
            ("bottom", IslandPosition::Bottom),
            ("levitating", IslandPosition::Top),
        ]);
    for (text, position) in values {
        send(runtime, pipe, Prop::IslandPosition(text.to_owned()));
        for card in [false, true] {
            let prop = if card {
                approval(20, KIND_NORMAL, ONE_LINE.to_owned())
            } else {
                Prop::Approval(None)
            };
            send(runtime, pipe, prop);
            let rect = wait_at(hwnd, card, position, text, || {
                assert_never_steals(hwnd, text)
            });
            let work = window_style::primary_work_area().expect("área de trabajo");
            assert!(
                rect.0 >= work.0 && rect.1 >= work.1 && rect.2 <= work.2 && rect.3 <= work.3,
                "{text}, tarjeta {card}: {rect:?} fuera de {work:?}"
            );
            // #150: a los lados y sin tarjeta, una columna (más alta que ancha) pegada a su borde; con
            // tarjeta, en horizontal. `docked` ya comprobó el tamaño lógico por la escala y el centrado.
            let (w, h) = (rect.2 - rect.0, rect.3 - rect.1);
            let column = is_vertical(position) && !card;
            assert_eq!(h > w, column, "{text}, tarjeta {card}: {rect:?} {w}x{h}");
            if column {
                let edge = if position == IslandPosition::Left {
                    rect.0 == work.0
                } else {
                    rect.2 == work.2
                };
                assert!(
                    edge,
                    "{text}: la columna no está pegada al borde: {rect:?} en {work:?}"
                );
            }
            pause_for_capture(pause, &format!("posición {text}, tarjeta {card}"));
        }
        send(runtime, pipe, Prop::Approval(None));
        wait_at(hwnd, false, position, text, || {});
    }
}

#[test]
#[ignore = "PC real: demonio parado, sesión interactiva y desbloqueada"]
fn the_real_island_stays_docked_without_focus_and_leaves_with_the_pipe() {
    window_style::set_process_dpi_aware().expect("coordenadas sin escalar");
    let name = pipe_name(&dayana_win32::current_user_sid().expect("SID del usuario"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime del demonio doble");
    let server = runtime
        .block_on(async { create_pipe_pool(&name, 1) })
        .expect("no se pudo crear la tubería: ¿está parado el demonio?")
        .remove(0);
    // Sin nada en primer plano, «la isla no lo toma» no probaría nada.
    let before = window_style::foreground_window()
        .expect("no hay ventana en primer plano: sesión bloqueada o sin escritorio");

    let (read, mut write) = nonce_pipe().expect("tubería del nonce");
    let args = [
        OsString::from("--island"),
        OsString::from("--nonce-handle"),
        OsString::from((read.as_raw_handle() as usize).to_string()),
        OsString::from("--server-pid"),
        // El demonio doble vive en este proceso.
        OsString::from(std::process::id().to_string()),
    ];
    let island =
        Island(spawn_child(&ui_exe(), &args, &[read.as_handle()]).expect("lanzar la isla"));
    drop(read);
    write.write_all(&NONCE).expect("escribir el nonce");
    drop(write); // el hijo lee el *nonce* hasta el final

    let mut pipe = BufReader::new(server);
    let hello = runtime
        .block_on(async {
            tokio::time::timeout(READY_WITHIN, async {
                pipe.get_ref().connect().await?;
                let mut line = Vec::new();
                pipe.read_until(b'\n', &mut line).await?;
                std::io::Result::Ok(line)
            })
            .await
        })
        .expect("la isla no saludó a tiempo")
        .expect("conexión de la isla");
    let hello = hello.strip_suffix(b"\n").expect("una línea entera");
    assert_eq!(
        parse_opening(hello).expect("Hello"),
        Opening::Hello { nonce: NONCE }
    );
    // La primera `Prop` ya trae una pendiente: la isla arranca con la tarjeta puesta.
    send(
        &runtime,
        &mut pipe,
        approval(9, KIND_NORMAL, ONE_LINE.to_owned()),
    );

    let hwnd = wait_for_window(&island);
    wait_docked(hwnd, true, "al arrancar con una pendiente");
    assert!(window_style::is_shown(hwnd), "la isla no se ve");
    assert_silent(
        &runtime,
        &mut pipe,
        SETTLED,
        "al arrancar con una pendiente",
    );
    send(&runtime, &mut pipe, Prop::Approval(None));
    wait_docked(hwnd, false, "al resolverse la inicial");

    let pause = capture_pause();
    for state in STATES {
        let rect = still_docked(hwnd, false, state);
        // Se saca de su sitio y se comprueba que no vuelve sola: así, que vuelva tras el `State`
        // demuestra que la isla lo recibió y se recolocó.
        let moved = (rect.0 + OFFSET, rect.1 + OFFSET);
        window_style::move_window(hwnd, moved.0, moved.1).expect("mover la isla");
        sleep(SETTLED);
        let now = window_style::window_rect(hwnd).expect("rect de la isla");
        assert_eq!((now.0, now.1), moved, "{state}: volvió sin ningún `State`");
        let style = window_style::window_ex_style(hwnd).expect("estilos de la isla");
        assert!(
            styles_ok(style, false),
            "{state}: estilos antes: {style:#x}"
        );
        assert_never_steals(hwnd, state);

        send(&runtime, &mut pipe, Prop::State(state.to_owned()));
        wait_docked(hwnd, false, state);
        pause_for_capture(pause, state);
        if HIT_STATES.contains(&state) {
            sleep(HIT_DONE);
        }
        assert_alive(&island, state);
        still_docked(hwnd, false, state);
    }
    // El acento solo tiñe los estados activos: se mira escuchando, que tiñe los arcos.
    send(&runtime, &mut pipe, Prop::State("listening".to_owned()));
    for accent in ACCENTS {
        send(&runtime, &mut pipe, Prop::Accent(accent.to_owned()));
        pause_for_capture(pause, accent);
        sleep(HIT_DONE);
        assert_alive(&island, accent);
        still_docked(hwnd, false, accent);
    }
    for card in [(1, KIND_NORMAL), (2, KIND_SUDO)] {
        show_card(&runtime, &mut pipe, hwnd, card, pause);
        assert_alive(&island, card.1);
    }
    every_position(&runtime, &mut pipe, hwnd, pause);
    assert_alive(&island, "tras las posiciones");
    let rect = still_docked(hwnd, false, "tras el último estado");
    println!(
        "isla en {rect:?}; primer plano antes {before}, ahora {:?}, isla {hwnd}",
        window_style::foreground_window()
    );

    // Al final: tras los clics la isla se queda con el primer plano.
    injected_input(&runtime, &mut pipe, hwnd, pause);

    assert_alive(&island, "antes de cerrar la tubería");
    let closed = Instant::now();
    drop(pipe);
    // La instancia se cierra de verdad cuando el *runtime* recoge la lectura cancelada.
    // El `sleep` se crea dentro del `async`: fuera del *runtime*, solo construirlo entra en pánico.
    runtime.block_on(async { tokio::time::sleep(POLL_STEP).await });
    let code = island
        .0
        .wait(EXIT_WITHIN.saturating_sub(closed.elapsed()))
        .unwrap_or_else(|e| panic!("la isla no salió en {EXIT_WITHIN:?} tras cerrar: {e}"));
    println!("la isla salió con {code} en {:?}", closed.elapsed());
    assert_eq!(code, 0, "la isla sale limpia al cerrarse la tubería");
}
