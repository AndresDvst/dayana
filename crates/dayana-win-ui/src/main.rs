//! Punto de entrada de la ventana de Windows (W-06b, tanda A).

use std::process::ExitCode;

use dayana_win_ui::{parse_args, supported};

fn main() -> ExitCode {
    let mode = match parse_args(std::env::args_os().skip(1)) {
        Ok(args) => args.mode,
        Err(e) => {
            eprintln!("dayana-win-ui: {e}");
            return ExitCode::from(2);
        }
    };
    // 1 = argumentos válidos pero modo sin implementar; 2 = argumentos mal.
    if let Err(e) = supported(&mode) {
        eprintln!("dayana-win-ui: {e}");
        return ExitCode::from(1);
    }
    // shortcut: aún no hay ventana Slint ni cliente real (tandas B y C de W-06b), así que `--window`
    // tampoco arranca todavía; se sustituye cuando lleguen.
    eprintln!("dayana-win-ui: la ventana todavía no está disponible en esta versión");
    ExitCode::from(1)
}
