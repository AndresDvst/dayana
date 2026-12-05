//! W-10a, tanda B1 (#43, RF-06.2, RF-06.12, RF-05, ADR-64, ADR-65): la isla REAL de Windows contra un
//! demonio DOBLE, para que `ui_island.rs` no quede sin probar. El servidor doble usa el nombre REAL de
//! la tubería (`dayana_common::pipe::pipe_name` con el SID del usuario), el MISMO que calcula `main.rs`:
//! **hay que tener el demonio parado** antes de pasar esta prueba o su instancia ocupará el nombre.
//!
//! Solo Windows y solo en el PC (`--include-ignored`): lanza `dayana-win-ui.exe` con `--island`,
//! `--nonce-handle` y `--server-pid`, y comprueba la ventana real (estilos, primer plano y posición) y
//! que al cerrar la tubería el proceso sale en menos de dos segundos. `DAYANA_WIN_UI_EXE` no hace falta:
//! el binario lo pone `CARGO_BIN_EXE_dayana-win-ui`.
#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
#![allow(clippy::disallowed_methods)] // `tasklist` no se usa; el hijo se espera por su asa

use std::ffi::OsString;
use std::num::NonZeroIsize;
use std::os::windows::io::{AsHandle, AsRawHandle};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dayana_common::island::{IslandPosition, Point, Rect, Size, island_origin};
use dayana_common::pipe::{Opening, Prop, ServerMsg, encode_line, parse_opening, pipe_name};
use dayana_win32::pipe::Child;
use dayana_win32::{
    create_pipe_pool, nonce_pipe, spawn_child, window_list::visible_windows,
    window_style::{
        WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, is_foreground,
        primary_work_area, window_ex_style, window_rect,
    },
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::NamedPipeServer;

const NONCE: [u8; 32] = [0x5A; 32];
/// La isla pide 240x40; su origen depende del área de trabajo y del borde superior.
const ISLAND_SIZE: Size = Size { w: 240, h: 40 };
/// El proceso sale solo cuando el demonio cierra la tubería; si no, se le mata por su asa.
const EXIT_WITHIN: Duration = Duration::from_secs(2);
/// Plazo para que la ventana aparezca y sus estilos y posición estén aplicados.
const READY_WITHIN: Duration = Duration::from_secs(15);
const POLL_STEP: Duration = Duration::from_millis(50);

fn ui_exe() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_dayana-win-ui"))
}

/// El HWND del proceso `pid` que `visible_windows` ve con el título de la isla.
fn island_window(pid: u32) -> Option<NonZeroIsize> {
    let windows = visible_windows().expect("enumerar ventanas");
    windows
        .iter()
        .find(|w| w.pid == pid && w.title == "Dayana")
        .map(|w| w.hwnd)
}

/// Espera hasta `deadline` a que la isla del `pid` exista; `None` si no aparece.
fn wait_for_window(pid: u32, deadline: Instant) -> Option<NonZeroIsize> {
    while Instant::now() < deadline {
        if let Some(hwnd) = island_window(pid) {
            return Some(hwnd);
        }
        std::thread::sleep(POLL_STEP);
    }
    None
}

/// Espera hasta `deadline` a que los estilos de la isla estén aplicados; devuelve el estilo o falla.
fn wait_for_style(hwnd: NonZeroIsize, deadline: Instant) -> u32 {
    let wanted = (WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as u32;
    let mut last = 0u32;
    while Instant::now() < deadline {
        if let Ok(style) = window_ex_style(hwnd) {
            last = style;
            if style & wanted == wanted && style & WS_EX_APPWINDOW as u32 == 0 {
                return style;
            }
        }
        std::thread::sleep(POLL_STEP);
    }
    panic!("los estilos de la isla no llegaron a aplicarse: {last:#x}");
}

/// Crea la tubería (de `count` instancias) y ejecuta `script` con la primera ya conectada. `server_pid`
/// sale del proceso de la prueba: la tubería vive en él. Devuelve cuando la tubería existe.
fn spawn_server<T, F, Fut>(name: &str, count: usize, script: F) -> JoinHandle<T>
where
    T: Send + 'static,
    F: FnOnce(NamedPipeServer) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = T>,
{
    let name = name.to_owned();
    let (ready_tx, ready_rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime del servidor doble");
        runtime.block_on(async move {
            let server = create_pipe_pool(&name, count)
                .expect("servidor doble")
                .remove(0);
            ready_tx.send(()).expect("avisar de que la tubería existe");
            server.connect().await.expect("conexión del cliente");
            script(server).await
        })
    });
    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("la tubería del servidor doble se creó");
    handle
}

/// Una línea del cliente, con plazo, sin su `\n`.
async fn hello_from<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> Vec<u8> {
    let mut line = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), reader.read_until(b'\n', &mut line))
        .await
        .expect("el cliente escribió a tiempo")
        .expect("leer");
    line
}

fn line_of(msg: &ServerMsg) -> Vec<u8> {
    encode_line(msg).expect("codificar")
}

/// Cierra el padre: escribe el *nonce* en la tubería anónima y la suelta, para que el hijo lo lea.
fn give_nonce(write: std::fs::File) {
    use std::io::Write;
    let mut write = write;
    write.write_all(&NONCE).expect("escribir el nonce");
    // Al soltarlo el hijo ve el final y sigue con el saludo.
}

#[test]
#[ignore = "PC real: demonio parado"]
fn the_real_island_shows_styled_and_leaves_when_the_pipe_closes() {
    let sid = dayana_win32::current_user_sid().expect("SID del usuario");
    let name = pipe_name(&sid);
    // El servidor doble corre en este mismo proceso: su PID es el que `--server-pid` espera.
    let server_pid = std::process::id();

    // El servidor saluda, envía la primera `Prop` y luego 3 estados, avisando a la prueba tras cada uno;
    // después espera la señal de cierre para soltar la tubería y que el hijo vea el final.
    let (states_tx, states_rx) = mpsc::channel::<()>();
    let (close_tx, close_rx) = mpsc::channel::<()>();
    let server = spawn_server(&name, 1, move |server| async move {
        let (read, mut write) = tokio::io::split(server);
        let mut read = BufReader::new(read);
        let hello = hello_from(&mut read).await;
        assert_eq!(
            parse_opening(&hello[..hello.len() - 1]).expect("Hello"),
            Opening::Hello { nonce: NONCE }
        );
        write
            .write_all(&line_of(&ServerMsg::Prop(Prop::Approval(None))))
            .await
            .expect("propuesta inicial");
        for step in 0..3u8 {
            write
                .write_all(&line_of(&ServerMsg::Prop(Prop::State(
                    format!("estado-{step}"),
                ))))
                .await
                .expect("estado");
            states_tx.send(()).expect("avisar del estado");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        // Se mantiene la tubería abierta hasta que la prueba pida cerrarla.
        close_rx.recv_timeout(Duration::from_secs(30)).ok();
    });

    let (read, write) = nonce_pipe().expect("tubería del nonce");
    let args: Vec<OsString> = vec![
        OsString::from("--island"),
        OsString::from("--nonce-handle"),
        OsString::from((read.as_raw_handle() as usize).to_string()),
        OsString::from("--server-pid"),
        OsString::from(server_pid.to_string()),
    ];
    let child: Child = spawn_child(&ui_exe(), &args, &[read.as_handle()]).expect("lanzar la isla");
    drop(read);
    give_nonce(write);
    let pid = child.pid;

    let deadline = Instant::now() + READY_WITHIN;
    let hwnd = wait_for_window(pid, deadline).expect("la isla no apareció a tiempo");

    // El origen y el tamaño salen del rect real, como los calcula `dock`: la esquina superior del área
    // de trabajo con margen, borde superior, centrada en el otro eje.
    let work = primary_work_area().expect("área de trabajo");
    let work_area = Rect {
        x: work.0,
        y: work.1,
        w: work.2 - work.0,
        h: work.3 - work.1,
    };

    // Antes y después de cada `State`: estilos, primer plano y posición siguen.
    for step in 0..3 {
        states_rx
            .recv_timeout(READY_WITHIN)
            .expect("el servidor envió un estado");
        wait_for_style(hwnd, deadline);
        assert!(!is_foreground(hwnd), "la isla no debe tener el primer plano (paso {step})");
        let (left, top, right, bottom) = window_rect(hwnd).expect("rect de la isla");
        let size = Size {
            w: right - left,
            h: bottom - top,
        };
        let origin: Point = island_origin(work_area, size, IslandPosition::Top);
        assert_eq!((left, top), (origin.x, origin.y), "origen de la isla (paso {step})");
        assert_eq!(size, ISLAND_SIZE, "tamaño de la isla (paso {step})");
    }

    // Cerrar la tubería: el hijo ve el final y sale solo en menos de dos segundos.
    close_tx.send(()).expect("pedir el cierre");
    server.join().expect("el servidor doble termina");
    let started = Instant::now();
    match child.wait(EXIT_WITHIN) {
        Ok(code) => {
            assert_eq!(code, 0, "la isla sale limpia al cerrarse la tubería");
        }
        Err(e) => {
            if child.terminate().is_err() {
                // El proceso ya se va a declarar fallido; el error de matarlo no cambia el veredicto.
                eprintln!("la isla {pid} no se pudo matar por su asa");
            }
            panic!("la isla no salió en {EXIT_WITHIN:?} tras cerrar la tubería: {e}");
        }
    }
    assert!(
        started.elapsed() < EXIT_WITHIN,
        "el cierre tardó {:?}",
        started.elapsed()
    );
}
