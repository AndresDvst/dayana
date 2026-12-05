//! Punto de entrada de la ventana de Windows (W-06b).

// Sin ventana de consola (ADR-77).
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use dayana_win_ui::{Args, diag, parse_args, supported};

fn main() -> ExitCode {
    // Sin consola (subsistema GUI), el pánico por defecto se pierde: se manda por `diag`.
    std::panic::set_hook(Box::new(|info| {
        diag::diag(&format!("dayana-win-ui: pánico: {info}"))
    }));
    let args = match parse_args(std::env::args_os().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            diag!("dayana-win-ui: {e}");
            return ExitCode::from(2);
        }
    };
    // 1 = argumentos válidos pero modo sin implementar; 2 = argumentos mal.
    if let Err(e) = supported(&args.mode) {
        diag!("dayana-win-ui: {e}");
        return ExitCode::from(1);
    }
    launch(&args)
}

/// Lanzada por el demonio (`--nonce-handle` y `--server-pid`): lee el *nonce*, comprueba al servidor,
/// saluda y muestra la ventana o la isla (`--island`, W-10a). Desde Inicio (`--window` a secas): pide al demonio abrirla y sale.
/// Un fallo se muestra sin el *nonce* ni lo recibido y sale con 1.
#[cfg(windows)]
fn launch(args: &Args) -> ExitCode {
    use std::sync::Arc;

    use dayana_win_ui::{
        Launch, LinkError, Mode, NONCE_TIMEOUT, PipeConnector, Start, read_nonce, start, ui,
        ui_island,
    };

    let run = || -> Result<(), LinkError> {
        let sid = dayana_win32::current_user_sid().map_err(|_| LinkError::Closed)?;
        let connector = Arc::new(PipeConnector::named(&dayana_common::pipe::pipe_name(&sid)));
        let launch = match &args.launch {
            Some(l) => {
                let handle =
                    usize::try_from(l.handle.get()).map_err(|_| LinkError::NonceUnavailable)?;
                let pipe = dayana_win32::inherited_pipe(handle)
                    .map_err(|_| LinkError::NonceUnavailable)?;
                Some(Launch {
                    nonce: read_nonce(pipe, NONCE_TIMEOUT)?,
                    server_pid: l.server_pid.get(),
                })
            }
            None => None,
        };
        match start(args.mode.clone(), launch, &*connector)? {
            Start::Show(link) => match args.mode {
                // La isla: sin foco al crearse, y sale sola cuando el demonio cierra la tubería.
                Mode::Island => ui_island::select_no_focus_backend()
                    .and_then(|()| ui_island::run_island(link, connector)),
                _ => ui::run_session(link),
            }
            .map_err(|e| {
                diag!("dayana-win-ui: {e}");
                LinkError::Closed
            }),
            Start::Exit => Ok(()),
        }
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            diag!("dayana-win-ui: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(not(windows))]
fn launch(_args: &Args) -> ExitCode {
    diag!("dayana-win-ui: la ventana solo existe en Windows");
    ExitCode::from(1)
}
