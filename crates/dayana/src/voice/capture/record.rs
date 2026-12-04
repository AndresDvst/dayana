//! `pw-record`, `pw-dump` y `--target` (la voz, M10, y Meet), y la fuente de bytes.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::exec::{CmdSpec, CommandRunner};
#[cfg(target_os = "linux")]
pub use crate::platform::linux::voice::recorder::{Recorder, spawn_recorder};
use crate::policy::blacklist::SYSTEM_PATH;

/// Orden ya resuelta: programa con ruta absoluta, argv y el entorno COMPLETO del hijo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordCommand {
    /// Ruta absoluta (`spawn_recorder` rechaza las relativas: nada de buscar en `PATH`).
    pub program: PathBuf,
    /// Argumentos, sin el programa.
    pub args: Vec<OsString>,
    /// Es todo el entorno: el hijo se lanza con `env_clear()`.
    pub env: Vec<(OsString, OsString)>,
}

/// Orden de `pw-record` (C7): programa buscado SOLO en `dirs` (en producción, `SYSTEM_PATH`, nunca el
/// `PATH` del usuario) y que sea un archivo ejecutable; argv `--raw --rate 16000 --channels 1
/// --format f32 -`; entorno solo `XDG_RUNTIME_DIR`. `NotFound` si no está en `dirs`.
pub fn pw_record(dirs: &[PathBuf], runtime_dir: &OsStr) -> io::Result<RecordCommand> {
    let program = find_program(dirs, "pw-record")?;
    let args = [
        "--raw",
        "--rate",
        "16000",
        "--channels",
        "1",
        "--format",
        "f32",
        "-",
    ]
    .map(OsString::from)
    .to_vec();
    // Sin `HOME`: así no lee `~/.config/pipewire/client.conf` (que puede lanzar programas). En R-4
    // (2026-11-15, PipeWire 1.4) graba igual sin él.
    let env = vec![(OsString::from("XDG_RUNTIME_DIR"), runtime_dir.to_owned())];
    Ok(RecordCommand { program, args, env })
}

/// Primer `dirs/name` que sea un archivo ejecutable; nunca se mira el `PATH`. `NotFound` si no hay.
pub(crate) fn find_program(dirs: &[PathBuf], name: &str) -> io::Result<PathBuf> {
    // `metadata` sigue los enlaces (Debian enlaza `pw-record` a `pw-cat`) y descarta las carpetas.
    dirs.iter()
        .map(|d| d.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{name} no está en las carpetas del sistema"),
            )
        })
}

// ---------------------------------------------------------------------------------------------
// `pw-dump` y `--target` (la voz, M10, y Meet)
// ---------------------------------------------------------------------------------------------

/// El volcado de `pw-dump` no se pudo leer. Nunca cita el contenido (puede llevar nombres de
/// ventanas, de dispositivos o de personas).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DumpError {
    /// No es JSON; dónde falló, sin el texto.
    Json { line: usize, column: usize },
    /// Es JSON, pero no una lista de objetos.
    NotArray,
}

impl fmt::Display for DumpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DumpError::Json { line, column } => write!(
                f,
                "la salida de pw-dump no es JSON válido (línea {line}, columna {column})"
            ),
            DumpError::NotArray => f.write_str("la salida de pw-dump no es una lista"),
        }
    }
}

impl std::error::Error for DumpError {}

/// `true` si el volcado trae un nodo (`PipeWire:Interface:Node`) con `node.name == name` exacto.
/// El error nunca cita el volcado.
pub fn has_node(json: &[u8], name: &str) -> Result<bool, DumpError> {
    Ok(parse_dump(json)?.iter().any(|node| {
        node["type"] == "PipeWire:Interface:Node" && node["info"]["props"]["node.name"] == name
    }))
}

/// El volcado como lista de objetos.
pub(crate) fn parse_dump(json: &[u8]) -> Result<Vec<Value>, DumpError> {
    // El error de serde puede citar trozos del volcado: solo se toma la posición.
    let dump: Value = serde_json::from_slice(json).map_err(|e| DumpError::Json {
        line: e.line(),
        column: e.column(),
    })?;
    match dump {
        Value::Array(nodes) => Ok(nodes),
        _ => Err(DumpError::NotArray),
    }
}

/// Ejecuta `pw-dump` (`spec`) y devuelve su salida. El error nunca cita el volcado.
pub async fn run_dump<R: CommandRunner>(
    runner: &R,
    spec: &CmdSpec,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, String> {
    let out = runner.run(spec.clone(), cancel).await;
    if let Some(e) = out.launch_error {
        return Err(format!("pw-dump no se pudo lanzar: {e}"));
    }
    if out.timed_out || out.cancelled {
        return Err("pw-dump no respondió a tiempo".into());
    }
    if out.exit_code != Some(0) {
        return Err(format!("pw-dump falló (código {:?})", out.exit_code));
    }
    Ok(out.stdout)
}

/// `base` grabando la fuente de nombre `name`: `--target`, `<name>` antes del `-` final. `InvalidInput`
/// si `base` no acaba en `-`.
pub fn pw_record_source(base: RecordCommand, name: &str) -> io::Result<RecordCommand> {
    before_dash(base, [OsString::from("--target"), OsString::from(name)])
}

/// Mete `extra` antes del último `-` de `base`; `InvalidInput` si no hay.
pub(crate) fn before_dash<const N: usize>(
    mut base: RecordCommand,
    extra: [OsString; N],
) -> io::Result<RecordCommand> {
    let at = base.args.iter().rposition(|a| a == "-").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "la orden de pw-record no escribe en stdout («-»)",
        )
    })?;
    base.args.splice(at..at, extra);
    Ok(base)
}

/// Como [`pw_record`], con `SYSTEM_PATH` y el `XDG_RUNTIME_DIR` del demonio.
pub fn pw_record_system() -> io::Result<RecordCommand> {
    pw_record_env(&system_dirs(), |name| std::env::var_os(name))
}

fn system_dirs() -> Vec<PathBuf> {
    SYSTEM_PATH.iter().map(PathBuf::from).collect()
}

/// [`pw_record`] con las variables que da `var` (en producción, el entorno del demonio).
fn pw_record_env(
    dirs: &[PathBuf],
    var: impl Fn(&str) -> Option<OsString>,
) -> io::Result<RecordCommand> {
    // Sin `XDG_RUNTIME_DIR`, `pw-record` no encuentra PipeWire: mejor un error claro que un hijo mudo.
    let get = |name: &str| {
        var(name).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("falta {name} en el entorno del demonio"),
            )
        })
    };
    pw_record(dirs, &get("XDG_RUNTIME_DIR")?)
}

/// Fuente de bytes del hilo de captura: `Recorder` en producción, dobles en las pruebas.
pub trait Source: Read + Send {
    /// Cómo salió el proceso detrás de la fuente, si lo hay y ya salió (solo para el registro).
    fn exit_status(&mut self) -> Option<ExitStatus> {
        None
    }

    /// Espera hasta `timeout` a que haya datos o EOF: `Ok(true)` si los hay, `Ok(false)` si venció
    /// el plazo. Obligatorio y sin valor por defecto: uno que no espere haría girar el bucle.
    ///
    /// Contrato para quien implemente una fuente (p. ej. la de WASAPI):
    /// - `Ok(true)` quiere decir que el siguiente `read` avanza sin bloquear: da bytes, o 0 si es EOF.
    /// - Sin datos hay que esperar y devolver `Ok(false)`: nunca `Ok(true)` seguido de `WouldBlock`
    ///   en cada `read`, porque el bucle giraría sin descanso.
    /// - `Interrupted` (EINTR) se devuelve tal cual; el bucle vuelve a llamar. Cualquier otro error
    ///   mata la fuente.
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool>;
}

/// `poll` de un descriptor por lectura, para las fuentes que lo tienen (`Recorder`, sockets de prueba).
pub fn poll_fd(fd: impl AsFd, timeout: Duration) -> io::Result<bool> {
    let timeout = rustix::event::Timespec::try_from(timeout)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("plazo: {e}")))?;
    let mut fds = [rustix::event::PollFd::new(
        &fd,
        rustix::event::PollFlags::IN,
    )];
    Ok(rustix::event::poll(&mut fds, Some(&timeout))? > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::time::Instant;

    fn exe_in(dir: &std::path::Path, name: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn os(s: &str) -> OsString {
        OsString::from(s)
    }

    #[test]
    fn argv_exacto_de_c7() {
        let d = tempfile::tempdir().unwrap();
        let prog = exe_in(d.path(), "pw-record");
        let c = pw_record(&[d.path().to_path_buf()], OsStr::new("/run/user/1000")).unwrap();
        assert_eq!(c.program, prog);
        let want: Vec<OsString> = [
            "--raw",
            "--rate",
            "16000",
            "--channels",
            "1",
            "--format",
            "f32",
            "-",
        ]
        .map(os)
        .to_vec();
        assert_eq!(c.args, want);
    }

    #[test]
    fn entorno_exacto_solo_runtime_dir() {
        let d = tempfile::tempdir().unwrap();
        exe_in(d.path(), "pw-record");
        let c = pw_record(&[d.path().to_path_buf()], OsStr::new("/run/user/1000")).unwrap();
        assert_eq!(c.env, vec![(os("XDG_RUNTIME_DIR"), os("/run/user/1000"))]);
    }

    #[test]
    fn se_resuelve_en_el_primer_directorio_que_lo_tiene() {
        let (a, b, c) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let in_b = exe_in(b.path(), "pw-record");
        exe_in(c.path(), "pw-record");
        let dirs = [
            a.path().to_path_buf(),
            b.path().to_path_buf(),
            c.path().to_path_buf(),
        ];
        let cmd = pw_record(&dirs, OsStr::new("/r")).unwrap();
        assert_eq!(cmd.program, in_b);
    }

    #[test]
    fn fuera_de_los_directorios_dados_no_se_encuentra() {
        // Un `pw-record` en una carpeta que no está en `dirs` (como el PATH del usuario) no vale.
        let (listed, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        exe_in(elsewhere.path(), "pw-record");
        let err = pw_record(&[listed.path().to_path_buf()], OsStr::new("/r")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn un_directorio_llamado_pw_record_no_vale() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("pw-record")).unwrap();
        let err = pw_record(&[d.path().to_path_buf()], OsStr::new("/r")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn un_pw_record_sin_bit_de_ejecucion_se_salta() {
        use std::os::unix::fs::PermissionsExt;
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let plain = a.path().join("pw-record");
        std::fs::write(&plain, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        let in_b = exe_in(b.path(), "pw-record");
        let dirs = [a.path().to_path_buf(), b.path().to_path_buf()];
        let cmd = pw_record(&dirs, OsStr::new("/r")).unwrap();
        assert_eq!(cmd.program, in_b);
        let err = pw_record(&dirs[..1], OsStr::new("/r")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn el_sistema_busca_solo_en_system_path() {
        let want: Vec<PathBuf> = SYSTEM_PATH.iter().map(PathBuf::from).collect();
        assert_eq!(system_dirs(), want);
    }

    #[test]
    fn las_variables_salen_del_buscador_sin_cruzarse_y_sin_mirar_path() {
        let (d, user_path) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        exe_in(d.path(), "pw-record");
        exe_in(user_path.path(), "otro");
        let user = user_path.path().as_os_str().to_owned();
        let var = |name: &str| match name {
            "XDG_RUNTIME_DIR" => Some(os("/run/user/77")),
            "HOME" => Some(os("/home/setenta")),
            "PATH" => Some(user.clone()),
            _ => None,
        };
        let c = pw_record_env(&[d.path().to_path_buf()], var).unwrap();
        // `HOME` está en el entorno del demonio, pero no pasa al hijo.
        assert_eq!(c.env, vec![(os("XDG_RUNTIME_DIR"), os("/run/user/77"))]);
        // Un `pw-record` en el `PATH` del usuario no cuenta.
        exe_in(user_path.path(), "pw-record");
        let only_path = pw_record_env(&[], var).unwrap_err();
        assert_eq!(only_path.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn sin_xdg_runtime_dir_da_error_que_lo_nombra_y_sin_home_no() {
        let d = tempfile::tempdir().unwrap();
        exe_in(d.path(), "pw-record");
        let dirs = [d.path().to_path_buf()];
        let var = |name: &str| (name != "XDG_RUNTIME_DIR").then(|| os("/x"));
        let err = pw_record_env(&dirs, var).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(err.to_string().contains("XDG_RUNTIME_DIR"), "{err}");
        let var = |name: &str| (name != "HOME").then(|| os("/x"));
        assert!(pw_record_env(&dirs, var).is_ok());
    }

    #[test]
    fn poll_fd_con_datos_devuelve_true_enseguida() {
        let (mut a, b) = UnixStream::pair().unwrap();
        a.write_all(b"x").unwrap();
        let t0 = Instant::now();
        assert!(poll_fd(&b, Duration::from_secs(5)).unwrap());
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "no debía esperar el plazo"
        );
    }

    #[test]
    fn poll_fd_sin_datos_espera_el_plazo_y_devuelve_false() {
        let (_a, b) = UnixStream::pair().unwrap();
        let t0 = Instant::now();
        assert!(!poll_fd(&b, Duration::from_millis(50)).unwrap());
        // Sin cota superior: la VPS va cargada.
        assert!(
            t0.elapsed() >= Duration::from_millis(45),
            "{:?}",
            t0.elapsed()
        );
    }

    #[test]
    fn poll_fd_con_el_otro_extremo_cerrado_es_eof_y_devuelve_true() {
        let (a, b) = UnixStream::pair().unwrap();
        drop(a);
        assert!(poll_fd(&b, Duration::from_secs(5)).unwrap());
    }

    #[test]
    fn poll_fd_con_un_plazo_que_no_cabe_es_invalid_input() {
        let (_a, b) = UnixStream::pair().unwrap();
        let err = poll_fd(&b, Duration::MAX).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}
