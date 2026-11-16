//! `pw-record`, `pw-dump` y `--target` (la voz, M10, y Meet), y la fuente de bytes.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::REAP_LIMIT;
use crate::exec::{CmdSpec, CommandRunner};
use crate::policy::blacklist::SYSTEM_PATH;
use crate::reaper::{self, Own};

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

/// `pw-record` (o lo que haga de él) en marcha. Al soltarse mata al hijo y lo recoge (`std::process::Child`
/// no tiene `kill_on_drop`); luego suelta el `Own`.
pub struct Recorder {
    child: Child,
    stdout: ChildStdout,
    _own: Own,
}

impl Recorder {
    /// Pid del hijo (para las pruebas y el registro).
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Read for Recorder {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stdout.read(buf)
    }
}

impl AsFd for Recorder {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.stdout.as_fd()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let pid = self.child.id();
        // `kill` sobre un hijo que ya salió es inocuo. Si falla, no se espera: no hay garantía de
        // que vaya a salir, y bloquear aquí dejaría el hilo de audio colgado.
        let limit = match self.child.kill() {
            Ok(()) => REAP_LIMIT,
            Err(e) => {
                tracing::warn!(pid, "voz: no se pudo matar a pw-record: {e}");
                Duration::ZERO
            }
        };
        let end = Instant::now() + limit;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => {
                    tracing::debug!(pid, "voz: pw-record parado");
                    return;
                }
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
                Ok(None) => {
                    // El `Own` se suelta igual: el barrido del reaper lo recogerá cuando salga.
                    tracing::warn!(pid, "voz: pw-record no salió tras matarlo; se deja");
                    return;
                }
                Err(e) => {
                    tracing::warn!(pid, "voz: no se pudo recoger a pw-record: {e}");
                    return;
                }
            }
        }
    }
}

/// Lanza `cmd` con `env_clear()` + `cmd.env`, `current_dir("/")`, stdin y stderr a nulo y stdout
/// por tubería, dentro de `reaper::spawn_own`. `InvalidInput` si `cmd.program` no es absoluto.
pub fn spawn_recorder(cmd: &RecordCommand) -> io::Result<Recorder> {
    if !cmd.program.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el programa de captura debe ir con ruta absoluta",
        ));
    }
    let mut c = Command::new(&cmd.program);
    c.args(&cmd.args)
        .env_clear()
        .envs(cmd.env.iter().map(|(k, v)| (k, v)))
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // Como hijo propio (F2-U19): `reaper::sweep` no se lo quita.
    #[allow(clippy::disallowed_methods)]
    let (mut child, own) = reaper::spawn_own(|| c.spawn(), |c: &Child| Some(c.id()))?;
    let Some(stdout) = child.stdout.take() else {
        // No pasa con `Stdio::piped()`; si pasara, no se deja el hijo suelto.
        if let Err(e) = child.kill().and_then(|()| child.wait().map(drop)) {
            tracing::warn!(
                pid = child.id(),
                "voz: no se pudo matar al hijo sin stdout: {e}"
            );
        }
        return Err(io::Error::other("el hijo se lanzó sin stdout"));
    };
    tracing::info!(pid = child.id(), "voz: pw-record lanzado");
    Ok(Recorder {
        child,
        stdout,
        _own: own,
    })
}

/// Fuente de bytes con descriptor para `poll`: `Recorder` en producción, sockets en las pruebas.
pub trait Source: Read + AsFd + Send {
    /// Cómo salió el proceso detrás de la fuente, si lo hay y ya salió (solo para el registro).
    fn exit_status(&mut self) -> Option<ExitStatus> {
        None
    }
}

impl Source for Recorder {
    fn exit_status(&mut self) -> Option<ExitStatus> {
        // El EOF llega al cerrar el hijo su stdout, un instante antes de que salga: se le dan 50 ms.
        let end = Instant::now() + Duration::from_millis(50);
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(2)),
                Ok(None) => return None,
                Err(e) => {
                    tracing::debug!(pid = self.pid(), "voz: try_wait de pw-record: {e}");
                    return None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
