//! Avisos de diagnóstico de la interfaz de Windows (W-06b, ADR-77). Con subsistema GUI no hay
//! consola: `eprintln!` y los pánicos se pierden salvo que se redirijan aquí.

use std::io::Write;

/// La línea tal como se escribe en el registro: `<hora UTC RFC 3339> pid=<pid> <msg>` y un salto de línea
/// (#148: con varias interfaces vivas, sin hora ni PID no se sabe de cuál es cada línea). `unix_secs` y
/// `pid` se inyectan para poder probarlo.
pub fn format_line(msg: &str, unix_secs: i64, pid: u32) -> String {
    // Si SQLite no da la hora, la línea lleva los segundos Unix en bruto: el dato no se pierde.
    let time = dayana_common::localtime::utc_from_unix(unix_secs)
        .unwrap_or_else(|| format!("unix={unix_secs}"));
    // Un mensaje con saltos de línea partiría la línea del registro en dos (y falsificaría la segunda).
    let msg = msg.replace(['\n', '\r'], " ");
    format!("{time} pid={pid} {msg}\n")
}

/// Escribe una línea de diagnóstico (con hora y PID, ver [`format_line`]) SIEMPRE en el registro de la
/// interfaz y, además, en stderr si tiene manejador válido (consola). Antes solo iba al archivo si
/// fallaba stderr, y con una consola heredada la línea se perdía (#148). Nunca lleva el nonce ni lo
/// recibido: los textos son los que ya había.
pub fn diag(msg: &str) {
    // shortcut: un reloj anterior a 1970 da 0 (hora 1970); mejorar si se ve un reloj inestable.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    let line = format_line(msg, now, std::process::id());
    write_to_ui_log(&line);
    // Un fallo de stderr es normal sin consola (subsistema GUI): el archivo ya tiene la línea y no hay
    // otro sitio donde avisar de este fallo, así que se descarta a propósito.
    if write_stderr(line.as_bytes()).is_err() {}
}

/// Escribe por una copia del manejador: `std::io::stderr()` da `Ok` con un manejador nulo o inválido
/// (la biblioteca estándar se traga ERROR_INVALID_HANDLE) y el aviso se perdería sin llegar al archivo.
#[cfg(windows)]
fn write_stderr(bytes: &[u8]) -> std::io::Result<()> {
    use std::os::windows::io::AsHandle;
    let handle = std::io::stderr().as_handle().try_clone_to_owned()?;
    std::fs::File::from(handle).write_all(bytes)
}

#[cfg(not(windows))]
fn write_stderr(bytes: &[u8]) -> std::io::Result<()> {
    std::io::stderr().write_all(bytes)
}

/// Copia `line` al registro `<LocalAppData>\Dayana\dayana-ui.log`, solo si esa carpeta ya existe
/// (la crea el demonio). Un fallo se descarta: el diagnóstico no puede tumbar lo que se está avisando.
#[cfg(windows)]
fn write_to_ui_log(line: &str) {
    let Ok(local) = dayana_win32::known_folder(dayana_win32::KnownFolder::LocalAppData) else {
        return;
    };
    let dir = local.join("Dayana");
    if !dir.is_dir() {
        return;
    }
    if dayana_common::log_file::append_file(&dir.join("dayana-ui.log"), line.as_bytes()).is_err() {}
}

/// Fuera de Windows no hay carpeta de la interfaz: solo queda stderr.
#[cfg(not(windows))]
fn write_to_ui_log(_line: &str) {}

/// Macro de diagnóstico con formato (`diag!("no se pudo {}", e)`). Llama a [`diag`].
#[macro_export]
macro_rules! diag {
    ($($arg:tt)*) => {
        $crate::diag::diag(&format!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use super::format_line;

    /// #148: la línea lleva la hora (UTC, RFC 3339) y el PID, el mensaje intacto y un solo salto de línea
    /// al final.
    #[test]
    fn a_line_carries_the_utc_time_and_the_pid() {
        // 2026-12-09 12:34:56 UTC.
        let line = format_line("dayana-win-ui: la ventana no abre", 1_796_819_696, 4242);
        assert!(line.contains("2026-12-09T12:34:56Z"), "sin hora: {line:?}");
        assert!(line.contains("pid=4242 "), "sin pid: {line:?}");
        assert!(
            line.contains("dayana-win-ui: la ventana no abre"),
            "falta el mensaje: {line:?}"
        );
        assert!(
            line.ends_with('\n') && line.matches('\n').count() == 1,
            "{line:?}"
        );
    }

    /// Otra hora y otro PID dan otra línea: nada va fijo.
    #[test]
    fn the_time_and_pid_come_from_the_arguments() {
        let a = format_line("x", 0, 1);
        let b = format_line("x", 86_400, 2);
        assert!(
            a.contains("1970-01-01T00:00:00Z") && a.contains("pid=1 "),
            "{a:?}"
        );
        assert!(
            b.contains("1970-01-02T00:00:00Z") && b.contains("pid=2 "),
            "{b:?}"
        );
    }

    /// Un mensaje con `\n` o `\r` no parte la línea: sigue siendo una sola, con espacios.
    #[test]
    fn newlines_in_the_message_do_not_split_the_line() {
        let line = format_line("a\nb\r\nc", 0, 1);
        assert_eq!(line.matches('\n').count(), 1, "{line:?}");
        assert!(!line.contains('\r'), "{line:?}");
        assert!(line.ends_with("a b  c\n"), "{line:?}");
    }
}
