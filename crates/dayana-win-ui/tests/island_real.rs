//! W-10a, tanda B1 (#43, RF-06.2, RF-06.12, RF-05, ADR-64, ADR-65): la isla REAL de Windows contra un
//! demonio DOBLE, para que `ui_island.rs` no quede sin probar. El servidor doble usa el nombre REAL de
//! la tubería (`dayana_common::pipe::pipe_name` con el SID del usuario), el MISMO que calcula `main.rs`:
//! **hay que tener el demonio parado** antes de pasar esta prueba o su instancia ocupará el nombre.
//!
//! Solo en el PC (`--include-ignored`), en la sesión interactiva y desbloqueada, sin tocar ratón ni
//! teclado mientras corre. Lanza `dayana-win-ui.exe --island` y comprueba la ventana real (estilos,
//! primer plano y posición) con todos los estados y dos acentos, y que al cerrar la tubería el proceso
//! sale en menos de dos segundos. Para hacer capturas desde fuera, `DAYANA_ISLAND_PAUSE_MS` detiene la
//! prueba ese tiempo tras cada estado y acento e imprime su nombre (con `--nocapture`).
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

use dayana_common::island::{IslandPosition, Size, island_origin};
use dayana_common::pipe::{Opening, Prop, ServerMsg, encode_line, parse_opening, pipe_name};
use dayana_win_ui::work_area_rect;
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
            eprintln!("no se pudo matar la isla (PID {}): {e}", self.0.pid);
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
            .find(|w| w.pid == island.0.pid && w.title == "Dayana");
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

fn styles_ok(style: u32) -> bool {
    let wanted = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
    style & wanted == wanted && style & WS_EX_APPWINDOW == 0
}

/// El rect de la isla si tiene sus estilos y está arriba al centro del área de trabajo; si no, qué hay.
fn docked(hwnd: NonZeroIsize) -> Result<Rect, String> {
    let style = window_style::window_ex_style(hwnd).expect("estilos de la isla");
    let rect = window_style::window_rect(hwnd).expect("rect de la isla");
    let (left, top, right, bottom) = window_style::primary_work_area().expect("área de trabajo");
    let size = Size {
        w: rect.2 - rect.0,
        h: rect.3 - rect.1,
    };
    let origin = island_origin(
        work_area_rect(left, top, right, bottom),
        size,
        IslandPosition::Top,
    );
    // 240x40 lógicos: en píxeles físicos nunca menos, y como mucho a escala 400 %.
    let sized = (240..=960).contains(&size.w) && (40..=160).contains(&size.h);
    if styles_ok(style) && sized && (rect.0, rect.1) == (origin.x, origin.y) {
        Ok(rect)
    } else {
        Err(format!(
            "estilos {style:#x}, rect {rect:?}, origen esperado {origin:?}"
        ))
    }
}

fn wait_docked(hwnd: NonZeroIsize, step: &str) -> Rect {
    let deadline = Instant::now() + READY_WITHIN;
    loop {
        assert_never_steals(hwnd, step);
        match docked(hwnd) {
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
fn still_docked(hwnd: NonZeroIsize, step: &str) -> Rect {
    sleep(SETTLED);
    assert_never_steals(hwnd, step);
    docked(hwnd).unwrap_or_else(|seen| panic!("{step}: la isla no siguió colocada: {seen}"))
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
    send(&runtime, &mut pipe, Prop::Approval(None));

    let hwnd = wait_for_window(&island);
    wait_docked(hwnd, "al arrancar");
    assert!(window_style::is_shown(hwnd), "la isla no se ve");

    let pause = capture_pause();
    for state in STATES {
        let rect = still_docked(hwnd, state);
        // Se saca de su sitio y se comprueba que no vuelve sola: así, que vuelva tras el `State`
        // demuestra que la isla lo recibió y se recolocó.
        let moved = (rect.0 + OFFSET, rect.1 + OFFSET);
        window_style::move_window(hwnd, moved.0, moved.1).expect("mover la isla");
        sleep(SETTLED);
        let now = window_style::window_rect(hwnd).expect("rect de la isla");
        assert_eq!((now.0, now.1), moved, "{state}: volvió sin ningún `State`");
        let style = window_style::window_ex_style(hwnd).expect("estilos de la isla");
        assert!(styles_ok(style), "{state}: estilos antes: {style:#x}");
        assert_never_steals(hwnd, state);

        send(&runtime, &mut pipe, Prop::State(state.to_owned()));
        wait_docked(hwnd, state);
        pause_for_capture(pause, state);
        if HIT_STATES.contains(&state) {
            sleep(HIT_DONE);
        }
        assert_alive(&island, state);
        still_docked(hwnd, state);
    }
    // El acento solo tiñe los estados activos: se mira escuchando, que tiñe los arcos.
    send(&runtime, &mut pipe, Prop::State("listening".to_owned()));
    for accent in ACCENTS {
        send(&runtime, &mut pipe, Prop::Accent(accent.to_owned()));
        pause_for_capture(pause, accent);
        sleep(HIT_DONE);
        assert_alive(&island, accent);
        still_docked(hwnd, accent);
    }
    let rect = still_docked(hwnd, "tras el último estado");
    println!(
        "isla en {rect:?}; primer plano antes {before}, ahora {:?}, isla {hwnd}",
        window_style::foreground_window()
    );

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
