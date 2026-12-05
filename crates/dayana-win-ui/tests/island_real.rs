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

use std::num::NonZeroIsize;
use std::os::windows::io::AsHandle;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dayana_common::island::{IslandPosition, Point, Rect, Size, island_origin};
use dayana_common::pipe::{
    Opening, Prop, ServerMsg, encode_line, parse_opening, pipe_name,
};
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
/// El proceso sale solo cuando el demonio cierra la tubería; si no, se le mata por su asa.
const EXIT_WITHIN: Duration = Duration::from_secs(2);
/// Plazo para que la ventana aparezca y sus estilos y posición estén aplicados.
const READY_WITHIN: Duration = Duration::from_secs(15);
const POLL_STEP: Duration = Duration::from_millis(50);

fn ui_exe() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_dayana-win-ui"))
}

/// El HWND del hijo que `visible_windows` ve con el título de la isla.
fn island_window(pid: u32) -> Option<NonZeroIsize> {
    let windows = visible_windows().expect("enumerar ventanas");
    windows
        .iter()
        .find(|w| w.pid == pid && w.title == "Dayana")
        .and_then(|w| {
            // `visible_windows` da el PID y el título, no el HWND: se busca por proceso en
            // `window_style` con `EnumWindows` no está expuesto; se localiza por el PID vía `GetWindow`
            // implícito en `window_rect` daría cualquier ventana. Se usa el primer HWND del proceso
            // dueño: la isla solo tiene una ventana de primer nivel.
            window_list::hwnd_of(
                windows
                    .iter()
                    .position(|x| std::ptr::eq(x, w))
                    .map(|_| pid),
            )
        })
}
