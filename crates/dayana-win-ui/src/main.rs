//! Punto de entrada de la ventana de Windows (W-06b).

// Sin ventana de consola (ADR-77).
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use dayana_win_ui::{Args, Mode, diag, parse_args, supported};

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
    // La orden de un solo uso (`--shell-op`) no es ni la ventana ni la isla: va por su rama, que corre
    // antes de mirar el SID o la tubería del demonio.
    if let Mode::ShellOp { op_handle } = &args.mode {
        return shell_op(*op_handle);
    }
    launch(&args)
}

/// `--shell-op --op-handle <n>` (RF-05, ADR-66): lee UNA orden de la tubería heredada y la ejecuta.
/// Un fallo de lectura o una petición mal formada sale con [`EXIT_BAD_REQUEST`]; un fallo de la
/// operación, con `EXIT_FAILED` y un aviso sin la ruta completa ([`dayana_win_ui::perform`]).
#[cfg(windows)]
fn shell_op(op_handle: std::num::NonZeroU64) -> ExitCode {
    use dayana_common::shell_op::EXIT_BAD_REQUEST;
    use dayana_win_ui::{SHELL_OP_TIMEOUT, perform, read_op};

    let handle = match usize::try_from(op_handle.get()) {
        Ok(handle) => handle,
        Err(_) => {
            diag!("dayana-win-ui: el handle de la orden no cabe");
            return ExitCode::from(EXIT_BAD_REQUEST);
        }
    };
    let pipe = match dayana_win32::inherited_pipe(handle) {
        Ok(pipe) => pipe,
        Err(e) => {
            diag!(
                "dayana-win-ui: no se pudo abrir la tubería de la orden ({:?})",
                e.kind()
            );
            return ExitCode::from(EXIT_BAD_REQUEST);
        }
    };
    let op = match read_op(pipe, SHELL_OP_TIMEOUT) {
        Ok(op) => op,
        Err(e) => {
            diag!("dayana-win-ui: no se pudo leer la orden ({:?})", e.kind());
            return ExitCode::from(EXIT_BAD_REQUEST);
        }
    };
    ExitCode::from(perform(
        op,
        dayana_win32::elevate::recycle,
        dayana_win32::elevate::shell_open,
        dayana_win32::wallpaper::set_wallpaper,
    ))
}

/// Fuera de Windows la orden no existe: mismo fallo cerrado que la ventana.
#[cfg(not(windows))]
fn shell_op(_op_handle: std::num::NonZeroU64) -> ExitCode {
    diag!("dayana-win-ui: la orden del sistema solo existe en Windows");
    ExitCode::from(1)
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
