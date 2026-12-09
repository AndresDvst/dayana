//! #122: la ventana REAL de Windows cabe en el área de trabajo al abrirse y al volver a traerla al
//! frente, contra un demonio DOBLE en la tubería real (como `island_real.rs`): **hay que tener el demonio
//! parado**. Solo en el PC, en la sesión interactiva y desbloqueada. No usa el micrófono ni hace capturas.
//!
//! Compilada en otro equipo, se pone `DAYANA_WIN_UI_EXE` con la ruta absoluta del ejecutable.
#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

use std::ffi::OsString;
use std::io::Write;
use std::num::NonZeroIsize;
use std::os::windows::io::{AsHandle, AsRawHandle};
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use dayana_common::pipe::{Opening, Prop, ServerMsg, encode_line, parse_opening, pipe_name};
use dayana_win32::window_list::visible_windows;
use dayana_win32::window_style;
use dayana_win32::{Child, create_pipe_pool, nonce_pipe, spawn_child};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const NONCE: [u8; 32] = [0x5A; 32];
const READY_WITHIN: Duration = Duration::from_secs(15);
const POLL_STEP: Duration = Duration::from_millis(50);
/// Tiempo tras el que se vuelve a mirar: nada deshace el ajuste después.
const SETTLED: Duration = Duration::from_millis(1000);

/// La ventana lanzada: se mata por su asa al soltarla.
struct Ui(Child);

impl Drop for Ui {
    fn drop(&mut self) {
        if self.0.wait(Duration::ZERO).is_err()
            && let Err(e) = self.0.terminate()
        {
            eprintln!("no se pudo matar la ventana (PID {}): {e}", self.0.pid());
        }
    }
}

fn ui_exe() -> PathBuf {
    let exe = std::env::var_os("DAYANA_WIN_UI_EXE")
        .map_or_else(|| env!("CARGO_BIN_EXE_dayana-win-ui").into(), PathBuf::from);
    assert!(
        exe.is_absolute() && exe.is_file(),
        "no está {exe:?}: pon en DAYANA_WIN_UI_EXE la ruta absoluta de dayana-win-ui.exe"
    );
    exe
}

/// Espera a que la ventana quede entera dentro del área de trabajo y siga así.
fn assert_inside(hwnd: NonZeroIsize, step: &str) {
    let inside = || {
        let rect = window_style::window_rect(hwnd).expect("rect de la ventana");
        let work = window_style::window_work_area(hwnd).expect("área de trabajo");
        let ok = rect.0 >= work.0 && rect.1 >= work.1 && rect.2 <= work.2 && rect.3 <= work.3;
        (ok, rect, work)
    };
    let deadline = Instant::now() + READY_WITHIN;
    while !inside().0 && Instant::now() < deadline {
        sleep(POLL_STEP);
    }
    sleep(SETTLED);
    let (ok, rect, work) = inside();
    println!("{step}: ventana {rect:?}, área {work:?}");
    assert!(ok, "{step}: {rect:?} fuera de {work:?}");
}

#[test]
#[ignore = "PC real: abre la ventana de Dayana; demonio parado, sesión interactiva y desbloqueada"]
fn the_real_window_opens_inside_the_work_area_and_comes_back_inside() {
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

    let (read, mut write) = nonce_pipe().expect("tubería del nonce");
    let args = [
        OsString::from("--window"),
        OsString::from("--nonce-handle"),
        OsString::from((read.as_raw_handle() as usize).to_string()),
        OsString::from("--server-pid"),
        // El demonio doble vive en este proceso.
        OsString::from(std::process::id().to_string()),
    ];
    let ui = Ui(spawn_child(&ui_exe(), &args, &[read.as_handle()]).expect("lanzar la ventana"));
    drop(read);
    write.write_all(&NONCE).expect("escribir el nonce");
    drop(write);

    // La tubería se mantiene abierta hasta el final: sin ella la ventana mostraría un error.
    let _pipe = runtime.block_on(async {
        tokio::time::timeout(READY_WITHIN, async {
            server.connect().await.expect("conexión de la ventana");
            let mut pipe = BufReader::new(server);
            let mut line = Vec::new();
            pipe.read_until(b'\n', &mut line).await.expect("saludo");
            let hello = line.strip_suffix(b"\n").expect("una línea entera");
            assert_eq!(
                parse_opening(hello).expect("Hello"),
                Opening::Hello { nonce: NONCE }
            );
            let first = encode_line(&ServerMsg::Prop(Prop::Approval(None))).expect("codificar");
            pipe.get_mut()
                .write_all(&first)
                .await
                .expect("primera propiedad");
            pipe
        })
        .await
        .expect("la ventana no saludó a tiempo")
    });

    let deadline = Instant::now() + READY_WITHIN;
    let hwnd = loop {
        let found = visible_windows()
            .expect("enumerar ventanas")
            .into_iter()
            .find(|w| w.pid == ui.0.pid() && w.title == "Dayana");
        if let Some(window) = found {
            break window.hwnd;
        }
        assert!(Instant::now() < deadline, "la ventana no apareció a tiempo");
        sleep(POLL_STEP);
    };
    assert_inside(hwnd, "al abrirse");

    // Se saca por abajo y se trae al frente, como hace el demonio con «Abrir ventana».
    let (_, _, _, bottom) = window_style::window_work_area(hwnd).expect("área de trabajo");
    window_style::move_window(hwnd, 130, bottom - 100).expect("sacar la ventana");
    match window_style::bring_to_front(hwnd) {
        Ok(()) => {}
        // Windows puede negar el primer plano a una prueba; el ajuste se comprueba igual.
        Err(e) if e.raw_os_error().is_none() => println!("sin primer plano: {e}"),
        Err(e) => panic!("bring_to_front falló: {e}"),
    }
    assert_inside(hwnd, "al volver a traerla");
}
