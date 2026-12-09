//! El PDF adjunto en Windows (W-12c; PN-3, ADR-69 y ADR-70). El demonio abre el archivo una vez con
//! las reglas de ADR-68, lo copia a `<Dayana-tmp>\<aleatorio>\in.pdf` (`CREATE_NEW`, DACL N1) y lanza
//! `pdftotext.exe`, el de su propia carpeta, por el [`CommandRunner`] (que aplica la barrera). La
//! copia se borra siempre. Sin la barrera no hay otra vía.

use super::PdfError;
use super::pdf::{PDF_CAP, PDF_MAX_BYTES, PDF_TIMEOUT, outcome, pdf_argv};
use super::unsupported::{Attached, Refusal};
use crate::exec::{CmdEnv, CmdMode, CmdSpec, CommandRunner};
use crate::policy::paths::{Access, Protection};
use crate::policy::risk::PolicyEnv;
use crate::policy::windows::paths::{protection_windows, text_check};
use crate::policy::windows::wiring::{self, WinPolicy};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// El programa, siempre con extensión y en la carpeta del demonio: ni se busca por nombre ni en el PATH.
const PDF_EXE: &str = "pdftotext.exe";
/// El nombre de la copia, dentro de su carpeta aleatoria.
const COPY_NAME: &str = "in.pdf";
/// Lo que se espera a abrir y mirar el archivo (un marcador de nube sin descargar no vuelve solo).
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// Lo que se espera a la copia (la lectura puede bajar el archivo de la nube).
const COPY_TIMEOUT: Duration = Duration::from_secs(15);
/// Cada cuánto se mira la cancelación mientras se espera al hilo del archivo.
const POLL: Duration = Duration::from_millis(50);
/// `FILE_ATTRIBUTE_REPARSE_POINT`: enlace simbólico, unión o marcador; ninguno vale como `Dayana-tmp`.
const REPARSE_POINT: u32 = 0x400;
const NO_PDFTOTEXT: &str =
    "Para adjuntar PDF hace falta `pdftotext.exe` junto a Dayana; vuelve a ejecutar el instalador";
const NOT_PREPARED: &str = "no se pudo preparar `pdftotext`";
const NO_COPY: &str = "No se pudo copiar el PDF para leerlo";
const NO_POLICY: &str =
    "No se puede leer el PDF: falta la política de seguridad de Windows; reinicia Dayana";
const NO_TMP_DIR: &str = "No se puede leer el PDF: falta la carpeta temporal de Dayana \
     (Dayana-tmp); vuelve a ejecutar el instalador";
const TMP_NOT_REAL: &str = "No se puede leer el PDF: la carpeta temporal de Dayana (Dayana-tmp) \
     no es una carpeta normal";
const COPY_TOO_SLOW: &str = "Copiar el PDF tardó demasiado (¿está en la nube sin descargar?); \
     descárgalo e inténtalo de nuevo";
const TOO_BIG: &str = "El PDF pasa de 20 MiB";
/// Se cancela antes de lanzar `pdftotext`: no es un `Cancelled` porque el turno dejaría la fila de
/// un `pdftotext` que no se lanzó.
// shortcut: sale como rechazo y no como cancelación del turno; un `PdfError` de «cancelado sin
// lanzar» lo daría mejor, pero toca `agent/turn/attach.rs`; hacerlo con el próximo cambio del turno.
const CANCELLED_BEFORE_RUN: &str = "Se canceló antes de leer el PDF";

/// Añade `-eol unix` justo después del ejecutable: Xpdf en Windows saca CRLF si no se pide Unix.
fn pdf_argv_windows(prog: String, pdf: String) -> Vec<String> {
    let mut argv = pdf_argv(prog, pdf);
    argv.splice(1..1, ["-eol".to_owned(), "unix".to_owned()]);
    argv
}

/// Lee el adjunto de `path` con la política instalada (bloqueante: va en `spawn_blocking`).
pub(crate) fn read_attachment(
    path: &Path,
    _env: &PolicyEnv,
    cancel: &CancellationToken,
) -> Result<Attached, Refusal> {
    read_attachment_with(path, wiring::get(), cancel, OPEN_TIMEOUT)
}

/// [`read_attachment`] con la política y el plazo como parámetro; sin política, falla cerrado. Abrir y
/// leer los primeros bytes van en un hilo aparte y se esperan con plazo y atendiendo la cancelación.
fn read_attachment_with(
    path: &Path,
    wp: Option<&'static WinPolicy>,
    cancel: &CancellationToken,
    timeout: Duration,
) -> Result<Attached, Refusal> {
    let Some(wp) = wp else {
        tracing::warn!("adjunto: la política de Windows no está cargada");
        return Err(Refusal::NoPolicy);
    };
    let path = path.to_path_buf();
    run_bounded(cancel, timeout, move || open_attachment(&path, wp))?
}

/// Ejecuta `work` en un hilo y espera su resultado hasta `timeout`, mirando la cancelación cada
/// [`POLL`]. Pasado el plazo o cancelado, vuelve sin esperar al hilo.
// shortcut: un hilo atascado en el sistema (nube sin descargar) no se puede parar: sigue hasta que
// Windows lo suelte y entonces suelta lo que abrió; un tope de hilos del adjunto si se vieran muchos.
fn run_bounded<T: Send + 'static>(
    cancel: &CancellationToken,
    timeout: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Refusal> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("dayana-adjunto".to_owned())
        .spawn(move || {
            if tx.send(work()).is_err() {
                // Nadie espera ya: lo abierto se suelta aquí.
                tracing::debug!("adjunto: el resultado llegó cuando ya se había desistido");
            }
        })
        .map_err(|e| {
            tracing::warn!(error = %e, "adjunto: no se pudo lanzar el hilo");
            Refusal::Unreadable
        })?;
    let deadline = Instant::now() + timeout;
    loop {
        // Al volver, el turno mira la cancelación y devuelve `Cancelled`: aquí vale cualquier rechazo.
        if cancel.is_cancelled() {
            return Err(Refusal::Unreadable);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            tracing::warn!("adjunto: abrir el archivo pasó del plazo");
            return Err(Refusal::TimedOut);
        }
        match rx.recv_timeout(left.min(POLL)) {
            Ok(done) => return Ok(done),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                tracing::warn!("adjunto: el hilo del archivo se cayó");
                return Err(Refusal::Unreadable);
            }
        }
    }
}

/// El trabajo bloqueante de [`read_attachment_with`]: ADR-68 y los bytes mágicos.
fn open_attachment(path: &Path, wp: &WinPolicy) -> Result<Attached, Refusal> {
    let Some(input) = path.to_str() else {
        tracing::warn!("adjunto: la ruta no es texto");
        return Err(Refusal::Unreadable);
    };
    // El texto decide antes de abrir: abrir una UNC conecta por SMB y filtra NTLM.
    if text_check(input).is_some() {
        tracing::warn!("adjunto: ruta no admitida");
        return Err(Refusal::Unreadable);
    }
    let resolved = wp.resolver().resolve(input).map_err(|e| {
        tracing::warn!(error = %e, "adjunto: no se pudo abrir");
        Refusal::Unreadable
    })?;
    match protection_windows(input, &resolved, Access::Read, wp.kf(), wp.paths()) {
        Protection::Never => return Err(Refusal::Unreadable),
        // Sin leer su contenido (el archivo ya está abierto): como en Linux, el PDF se reconoce por
        // la extensión.
        Protection::Confirm => {
            let pdf = Path::new(&resolved.final_path)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
            return Err(if pdf {
                Refusal::PdfProtected
            } else {
                Refusal::Unsupported
            });
        }
        Protection::Free => {}
    }
    // Sin *handle* no se reabre por la ruta (TOCTOU).
    let Some(mut fd) = resolved.handle else {
        tracing::warn!("adjunto: el resolutor no dio un handle");
        return Err(Refusal::Unreadable);
    };
    let mut magic = Vec::new();
    (&mut fd).take(5).read_to_end(&mut magic).map_err(|e| {
        tracing::warn!(error = %e, "adjunto: no se pudieron leer los primeros bytes");
        Refusal::Unreadable
    })?;
    if magic != b"%PDF-" {
        return Err(Refusal::Unsupported);
    }
    Ok(Attached::Pdf {
        fd,
        real: PathBuf::from(resolved.final_path),
    })
}

/// El texto de `fd`, un PDF ya abierto con ADR-68. La carpeta de `pdftotext.exe` es la del demonio
/// (`current_exe()`) y la de la copia, `Paths::tmp_dir` de la política instalada; sin una de las dos,
/// `Refused`. `real` no se pasa al hijo: lo que lee es la copia. Misma firma que en Linux.
pub(crate) async fn extract<R: CommandRunner>(
    runner: &R,
    fd: File,
    _real: &Path,
    cancel: &CancellationToken,
) -> Result<String, PdfError> {
    extract_wired(runner, fd, std::env::current_exe(), wiring::get(), cancel).await
}

/// [`extract`] con el ejecutable del demonio y la política como parámetro.
async fn extract_wired<R: CommandRunner>(
    runner: &R,
    fd: File,
    exe: io::Result<PathBuf>,
    wp: Option<&WinPolicy>,
    cancel: &CancellationToken,
) -> Result<String, PdfError> {
    let exe = exe.map_err(|e| {
        tracing::warn!(error = %e, "fs.pdf: no se supo la ruta del demonio");
        PdfError::Refused(NOT_PREPARED)
    })?;
    let Some(bin_dir) = exe.parent() else {
        tracing::warn!("fs.pdf: el ejecutable no tiene carpeta");
        return Err(PdfError::Refused(NOT_PREPARED));
    };
    let Some(wp) = wp else {
        tracing::warn!("fs.pdf: la política de Windows no está cargada");
        return Err(PdfError::Refused(NO_POLICY));
    };
    let Some(tmp_dir) = wp.paths().tmp_dir.as_deref() else {
        tracing::warn!("fs.pdf: la política no tiene carpeta temporal");
        return Err(PdfError::Refused(NO_TMP_DIR));
    };
    extract_in(runner, fd, bin_dir, tmp_dir, cancel).await
}

/// [`extract`] con las dos carpetas como parámetro: `bin_dir` (donde está `pdftotext.exe`, también la
/// carpeta de trabajo del hijo) y `tmp_dir` (`Dayana-tmp`, que ya existe).
async fn extract_in<R: CommandRunner>(
    runner: &R,
    fd: File,
    bin_dir: &Path,
    tmp_dir: &Path,
    cancel: &CancellationToken,
) -> Result<String, PdfError> {
    extract_timed(runner, fd, (bin_dir, tmp_dir), cancel, COPY_TIMEOUT).await
}

/// [`extract_in`] con el plazo de la copia como parámetro.
async fn extract_timed<R: CommandRunner>(
    runner: &R,
    fd: File,
    (bin_dir, tmp_dir): (&Path, &Path),
    cancel: &CancellationToken,
    copy_timeout: Duration,
) -> Result<String, PdfError> {
    let exe = bin_dir.join(PDF_EXE);
    // Falla cerrado: sin `pdftotext.exe` no hay texto, y no se inventa un respaldo.
    // shortcut: del exe solo se mira que sea un archivo (sin suma ni firma) y `Dayana-tmp` solo se
    // vacía al arrancar con la tubería; comprobar la suma de `pdftotext.exe` en W-13b.
    match std::fs::metadata(&exe) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err(PdfError::Refused(NO_PDFTOTEXT)),
        Err(e) => {
            tracing::warn!(error = %e, "fs.pdf: no se encontró pdftotext.exe");
            return Err(PdfError::Refused(NO_PDFTOTEXT));
        }
    }
    let exe = exe.into_os_string().into_string().map_err(|_| {
        tracing::warn!("fs.pdf: la ruta de pdftotext.exe no es texto");
        PdfError::Refused(NOT_PREPARED)
    })?;
    // Copiar hasta 20 MiB es disco: fuera del hilo del *runtime*, con plazo y atendiendo la
    // cancelación. Si se desiste a media copia, la `TmpCopy` que devuelva el hilo al acabar se suelta
    // sola y se borra.
    let tmp_dir = tmp_dir.to_path_buf();
    let copy = blocking_bounded(cancel, copy_timeout, move || TmpCopy::new(fd, &tmp_dir)).await;
    let copy = match copy {
        Ok(copy) => copy?,
        Err(Stop::Cancelled) => return Err(PdfError::Refused(CANCELLED_BEFORE_RUN)),
        Err(Stop::TimedOut) => {
            tracing::warn!("fs.pdf: la copia pasó del plazo");
            return Err(PdfError::Refused(COPY_TOO_SLOW));
        }
        Err(Stop::Crashed) => return Err(PdfError::Refused(NO_COPY)),
    };
    // Cancelado justo al acabar la copia: el *runner* no lanzaría nada y el turno anotaría un
    // `pdftotext` que no se lanzó. La copia se borra al soltarse.
    if cancel.is_cancelled() {
        return Err(PdfError::Refused(CANCELLED_BEFORE_RUN));
    }
    let Some(pdf) = copy.file.to_str() else {
        tracing::warn!("fs.pdf: la ruta de la copia no es texto");
        return Err(PdfError::Refused(NO_COPY));
    };
    let spec = CmdSpec {
        argv: pdf_argv_windows(exe, pdf.to_owned()),
        arg0: None,
        pipe: Vec::new(),
        // El entorno mínimo y el confinamiento los pone la barrera del *runner* (ADR-67).
        env: CmdEnv::Clean(Vec::new()),
        workdir: bin_dir.to_path_buf(),
        timeout: PDF_TIMEOUT,
        mode: CmdMode::CaptureUpTo(PDF_CAP),
        read_only: Vec::new(),
    };
    let out = runner.run(spec, cancel).await;
    outcome(&out)
}

/// Por qué [`blocking_bounded`] no dio el resultado.
#[derive(Debug, PartialEq, Eq)]
enum Stop {
    Cancelled,
    TimedOut,
    Crashed,
}

/// `work` en `spawn_blocking`, con plazo y atendiendo la cancelación. Una tarea bloqueante no se puede
/// abortar: al desistir sigue hasta el final y su resultado se suelta (y con él, lo que abrió).
async fn blocking_bounded<T: Send + 'static>(
    cancel: &CancellationToken,
    timeout: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Stop> {
    if cancel.is_cancelled() {
        return Err(Stop::Cancelled);
    }
    let task = tokio::task::spawn_blocking(work);
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Stop::Cancelled),
        done = tokio::time::timeout(timeout, task) => match done {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(e)) => {
                tracing::error!(error = %e, "fs.pdf: el hilo bloqueante se cayó");
                Err(Stop::Crashed)
            }
            Err(_elapsed) => Err(Stop::TimedOut),
        },
    }
}

/// Un fallo de la copia: el motivo, al registro; al usuario, un texto fijo.
fn copy_failed(what: &'static str) -> impl FnOnce(io::Error) -> PdfError {
    move |e| {
        tracing::warn!(error = %e, "fs.pdf: {what}");
        PdfError::Refused(NO_COPY)
    }
}

/// `Dayana-tmp` tiene que existir y ser una carpeta de verdad: ni enlace simbólico, ni unión, ni
/// marcador de nube, que llevarían la copia a otro sitio.
// shortcut: queda una ventana entre esta comprobación y la creación de la carpeta de la copia;
// `Dayana-tmp` solo la escribe el usuario (ADR-69). Un único *handle* sin seguir enlaces, si se ve.
fn check_tmp_dir(dir: &Path) -> Result<(), PdfError> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() && m.file_attributes() & REPARSE_POINT == 0 => Ok(()),
        Ok(_) => Err(PdfError::Refused(TMP_NOT_REAL)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(PdfError::Refused(NO_TMP_DIR)),
        Err(e) => Err(copy_failed("no se pudo mirar Dayana-tmp")(e)),
    }
}

/// Copia `src` a `dst` con el tope de [`PDF_MAX_BYTES`]: el original puede crecer después de mirarlo.
fn copy_capped(src: impl Read, dst: &mut impl Write) -> Result<(), PdfError> {
    let copied = io::copy(&mut src.take(PDF_MAX_BYTES + 1), dst)
        .map_err(copy_failed("no se pudo copiar el PDF"))?;
    if copied > PDF_MAX_BYTES {
        return Err(PdfError::Refused(TOO_BIG));
    }
    Ok(())
}

/// La copia `<Dayana-tmp>\<aleatorio>\in.pdf`, que el hijo solo puede leer. Al soltarla se borran el
/// archivo y su carpeta, pase lo que pase.
// shortcut: si algo aún tiene abierta la copia (un hijo que no murió), no se borra y queda hasta que
// el demonio vacíe `Dayana-tmp` al arrancar; reintentar si en el PC se ven restos.
struct TmpCopy {
    dir: PathBuf,
    file: PathBuf,
}

impl TmpCopy {
    /// Copia `src` (entero, desde el principio) y cierra la copia. No crea `tmp_dir`.
    fn new(mut src: File, tmp_dir: &Path) -> Result<TmpCopy, PdfError> {
        let meta = src
            .metadata()
            .map_err(copy_failed("no se pudo mirar el PDF"))?;
        if !meta.is_file() {
            return Err(PdfError::Refused("Eso no es un archivo normal"));
        }
        if meta.len() > PDF_MAX_BYTES {
            return Err(PdfError::Refused(TOO_BIG));
        }
        src.rewind()
            .map_err(copy_failed("no se pudo volver al principio del PDF"))?;
        check_tmp_dir(tmp_dir)?;
        let dir = dayana_win32::create_child_input_dir(tmp_dir)
            .map_err(copy_failed("no se pudo crear la carpeta de la copia"))?;
        // El guardián, ya: desde aquí cualquier salida borra lo creado.
        let copy = TmpCopy {
            file: dir.join(COPY_NAME),
            dir,
        };
        let (mut dst, _) = dayana_win32::create_child_input_file(&copy.dir, COPY_NAME)
            .map_err(copy_failed("no se pudo crear la copia"))?;
        copy_capped(src, &mut dst)?;
        // `dst` se cierra al salir: se abrió sin compartir y el hijo no podría leerlo.
        Ok(copy)
    }
}

impl Drop for TmpCopy {
    fn drop(&mut self) {
        for removed in [
            std::fs::remove_file(&self.file),
            std::fs::remove_dir(&self.dir),
        ] {
            match removed {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    tracing::warn!(error = %e, "fs.pdf: no se pudo borrar la copia temporal");
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    #![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

    use super::*;
    use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, RealRunner};
    use crate::platform::windows::path_resolver::RealResolver;
    use crate::policy::windows::paths::{KnownFolders, PathResolver, Resolved};
    use dayana_common::paths::Paths;
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tempfile::TempDir;
    use tokio::sync::Notify;

    const PDF: &[u8] = b"%PDF-1.7\ncontenido de prueba\n";
    const CAP: usize = 32 * 1024;
    const MAX_BYTES: u64 = 20 * 1024 * 1024;
    const NO_PDFTOTEXT: &str = "Para adjuntar PDF hace falta `pdftotext.exe` junto a Dayana; vuelve a ejecutar el instalador";
    /// Un PDF mínimo con una línea de texto; el contenido real lo comprueba `pdftotext` en el PC.
    fn tiny_pdf(text: &str) -> Vec<u8> {
        let stream = format!("BT /F1 18 Tf 20 100 Td ({text}) Tj ET");
        format!(
            "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
             2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
             3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Contents 4 0 R\
             /Resources<</Font<</F1 5 0 R>>>>>>endobj\n\
             4 0 obj<</Length {}>>stream\n{stream}\nendstream endobj\n\
             5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj\n\
             trailer<</Root 1 0 R/Size 6>>\n%%EOF\n",
            stream.len()
        )
        .into_bytes()
    }

    /// Lo que vio el doble en el momento de la llamada: con la copia todavía en el disco.
    #[derive(Clone)]
    struct Call {
        spec: CmdSpec,
        copy: PathBuf,
        content: Option<Vec<u8>>,
        dacl: Option<String>,
    }

    /// Doble de `CommandRunner`: apunta cada llamada y devuelve `out`. Con `hang`, no termina nunca.
    struct Fake {
        out: CmdOutput,
        hang: bool,
        called: Notify,
        calls: Mutex<Vec<Call>>,
    }

    impl Fake {
        fn new(out: CmdOutput) -> Fake {
            Fake {
                out,
                hang: false,
                called: Notify::new(),
                calls: Mutex::default(),
            }
        }

        fn calls(&self) -> Vec<Call> {
            self.calls.lock().expect("registro").clone()
        }
    }

    impl CommandRunner for Fake {
        async fn run(&self, spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
            // La copia es el penúltimo argumento (`… -- <copia> -`).
            let copy = PathBuf::from(&spec.argv[spec.argv.len() - 2]);
            let call = Call {
                content: std::fs::read(&copy).ok(),
                dacl: dayana_win32::file_dacl_sddl(&copy).ok(),
                copy,
                spec,
            };
            self.calls.lock().expect("registro").push(call);
            self.called.notify_one();
            if self.hang {
                std::future::pending::<()>().await;
            }
            self.out.clone()
        }
    }

    fn output(stdout: &[u8]) -> CmdOutput {
        CmdOutput {
            stdout: stdout.to_vec(),
            stderr: Vec::new(),
            discarded_bytes: 0,
            launch_error: None,
            signal: None,
            exit_code: Some(0),
            timed_out: false,
            cancelled: false,
            left_running: false,
        }
    }

    fn exit(code: i32) -> CmdOutput {
        CmdOutput {
            exit_code: Some(code),
            ..output(b"")
        }
    }

    /// `bin\pdftotext.exe` (de mentira: nunca se ejecuta), `Dayana-tmp` vacía y un PDF.
    struct Fx {
        root: TempDir,
        bin: PathBuf,
        tmp: PathBuf,
        pdf: PathBuf,
    }

    fn fx() -> Fx {
        let root = TempDir::new().expect("TempDir");
        let bin = root.path().join("bin");
        let tmp = root.path().join("Dayana-tmp");
        let pdf = root.path().join("doc.pdf");
        std::fs::create_dir(&bin).expect("bin");
        std::fs::create_dir(&tmp).expect("tmp");
        std::fs::write(bin.join("pdftotext.exe"), b"falso").expect("exe");
        std::fs::write(&pdf, PDF).expect("pdf");
        Fx {
            root,
            bin,
            tmp,
            pdf,
        }
    }

    impl Fx {
        /// El PDF abierto y con el cursor movido, como tras mirar los bytes mágicos.
        fn open(&self) -> File {
            let mut f = File::open(&self.pdf).expect("abrir");
            f.read_exact(&mut [0u8; 12]).expect("magia");
            f
        }

        async fn go(&self, fake: &Fake, fd: File) -> Result<String, PdfError> {
            extract_in(fake, fd, &self.bin, &self.tmp, &CancellationToken::new()).await
        }

        /// Lo que queda dentro de `Dayana-tmp`.
        fn leftovers(&self) -> Vec<PathBuf> {
            std::fs::read_dir(&self.tmp)
                .expect("Dayana-tmp sigue ahí")
                .map(|e| e.expect("entrada").path())
                .collect()
        }

        fn assert_clean(&self) {
            assert_eq!(self.leftovers(), Vec::<PathBuf>::new(), "queda la copia");
        }
    }

    // ---- argv de Windows ----

    #[test]
    fn pdf_argv_windows_puts_eol_unix_right_after_the_program_and_before_the_pdf_path() {
        let pdf = r"C:\Dayana-tmp\abc\in.pdf".to_owned();
        let argv = pdf_argv_windows("C:\\bin\\pdftotext.exe".to_owned(), pdf.clone());
        assert_eq!(argv.get(1).map(String::as_str), Some("-eol"));
        assert_eq!(argv.get(2).map(String::as_str), Some("unix"));
        let eol = argv.iter().position(|a| a == "-eol").expect("-eol");
        let pdf_pos = argv.iter().position(|a| a == &pdf).expect("ruta del PDF");
        assert!(eol < pdf_pos, "-eol unix debe ir antes de la ruta del PDF");
    }

    // ---- éxito: el `CmdSpec` exacto y la copia ----

    #[tokio::test]
    async fn pdf_success_runs_the_exact_spec_on_a_copy_and_leaves_tmp_empty() {
        let f = fx();
        let fake = Fake::new(output(b"hola"));
        assert_eq!(f.go(&fake, f.open()).await, Ok("hola".to_owned()));

        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        let c = &calls[0];
        let exe = f.bin.join("pdftotext.exe");
        assert!(exe.is_absolute());
        let expected = [
            exe.to_str().expect("utf8"),
            "-eol",
            "unix",
            "-q",
            "-enc",
            "UTF-8",
            "-nopgbrk",
            "-l",
            "20",
            "--",
            c.copy.to_str().expect("utf8"),
            "-",
        ];
        assert_eq!(c.spec.argv, expected);
        assert_eq!(c.spec.arg0, None);
        assert!(c.spec.pipe.is_empty());
        assert_eq!(
            c.spec.env,
            CmdEnv::Clean(Vec::new()),
            "el entorno mínimo lo pone la barrera"
        );
        assert_eq!(c.spec.workdir, f.bin);
        assert_eq!(c.spec.timeout, Duration::from_secs(15));
        assert_eq!(c.spec.mode, CmdMode::CaptureUpTo(CAP));
        assert!(c.spec.read_only.is_empty());

        // `<Dayana-tmp>\<aleatorio>\in.pdf`, con el contenido entero aunque el cursor no estuviera al principio.
        assert_eq!(c.copy.file_name().and_then(|n| n.to_str()), Some("in.pdf"));
        assert_eq!(
            c.copy.parent().and_then(Path::parent),
            Some(f.tmp.as_path())
        );
        assert_eq!(c.content.as_deref(), Some(PDF));
        f.assert_clean();
        assert_eq!(std::fs::read(&f.pdf).expect("el original sigue"), PDF);
    }

    #[tokio::test]
    async fn pdf_each_extraction_uses_a_fresh_subfolder() {
        let f = fx();
        let fake = Fake::new(output(b"x"));
        f.go(&fake, f.open()).await.expect("primera");
        f.go(&fake, f.open()).await.expect("segunda");
        let calls = fake.calls();
        assert_ne!(calls[0].copy.parent(), calls[1].copy.parent());
        f.assert_clean();
    }

    #[tokio::test]
    async fn pdf_output_over_32_kib_is_cut_on_a_char_boundary_and_says_so() {
        let f = fx();
        // El tope parte una "é": queda solo su primer byte.
        let mut raw = "a".repeat(CAP - 1).into_bytes();
        raw.push(0xC3);
        let fake = Fake::new(CmdOutput {
            discarded_bytes: 5 * 1024,
            ..output(&raw)
        });
        let text = f.go(&fake, f.open()).await.expect("debía leer");
        assert_eq!(
            text,
            format!(
                "{}\n(recortado: 32 KiB de unos 37 KiB)",
                "a".repeat(CAP - 1)
            )
        );
        f.assert_clean();
    }

    // ---- rechazos antes de lanzar ----

    #[tokio::test]
    async fn pdf_without_pdftotext_exe_refuses_in_spanish_and_never_runs() {
        let f = fx();
        std::fs::remove_file(f.bin.join("pdftotext.exe")).expect("quitar");
        // Uno sin `.exe` no vale: no se busca por nombre ni en el PATH.
        std::fs::write(f.bin.join("pdftotext"), b"falso").expect("sin extensión");
        let fake = Fake::new(output(b"no debe llegar"));
        assert_eq!(
            f.go(&fake, f.open()).await,
            Err(PdfError::Refused(NO_PDFTOTEXT))
        );
        assert!(fake.calls().is_empty());
        f.assert_clean();
    }

    #[tokio::test]
    async fn pdf_size_boundary_is_20_mib() {
        let f = fx();
        let sized = |len: u64| {
            File::options()
                .write(true)
                .open(&f.pdf)
                .expect("abrir")
                .set_len(len)
                .expect("set_len");
            File::open(&f.pdf).expect("abrir")
        };
        let fake = Fake::new(output(b"hola"));
        f.go(&fake, sized(MAX_BYTES))
            .await
            .expect("justo 20 MiB pasa");
        assert_eq!(
            f.go(&fake, sized(MAX_BYTES + 1)).await,
            Err(PdfError::Refused("El PDF pasa de 20 MiB"))
        );
        assert_eq!(fake.calls().len(), 1, "el grande no se lanza");
        f.assert_clean();
    }

    #[tokio::test]
    async fn pdf_a_directory_handle_is_refused_before_launching() {
        let f = fx();
        let dir = RealResolver
            .resolve(&f.root.path().to_string_lossy())
            .expect("resolver")
            .handle
            .expect("handle");
        let fake = Fake::new(output(b"x"));
        assert_eq!(
            f.go(&fake, dir).await,
            Err(PdfError::Refused("Eso no es un archivo normal"))
        );
        assert!(fake.calls().is_empty());
        f.assert_clean();
    }

    #[tokio::test]
    async fn pdf_if_the_copy_cannot_be_made_nothing_runs() {
        let f = fx();
        let not_a_dir = f.root.path().join("archivo");
        std::fs::write(&not_a_dir, b"").expect("archivo");
        let fake = Fake::new(output(b"x"));
        let got = extract_in(
            &fake,
            f.open(),
            &f.bin,
            &not_a_dir,
            &CancellationToken::new(),
        )
        .await;
        assert!(matches!(got, Err(PdfError::Refused(_))), "{got:?}");
        assert!(
            fake.calls().is_empty(),
            "sin copia no se lanza, y el original no se pasa"
        );
    }

    // ---- la copia se borra siempre ----

    #[tokio::test]
    async fn pdf_runner_failure_from_the_barrier_is_an_error_and_tmp_is_empty() {
        let f = fx();
        let fake = Fake::new(CmdOutput {
            launch_error: Some("no se pudo aplicar la barrera".to_owned()),
            exit_code: None,
            ..output(b"")
        });
        assert_eq!(
            f.go(&fake, f.open()).await,
            Err(PdfError::Failed {
                msg: "no se pudo lanzar `pdftotext`: no se pudo aplicar la barrera".to_owned(),
                exit_code: None,
            })
        );
        let calls = fake.calls();
        assert_eq!(calls.len(), 1, "fallo cerrado: no hay segundo intento");
        assert_eq!(calls[0].content.as_deref(), Some(PDF), "la copia existió");
        f.assert_clean();
    }

    #[tokio::test]
    async fn pdf_timeout_is_an_error_and_tmp_is_empty() {
        let f = fx();
        let fake = Fake::new(CmdOutput {
            timed_out: true,
            exit_code: None,
            ..output(b"")
        });
        assert_eq!(
            f.go(&fake, f.open()).await,
            Err(PdfError::Failed {
                msg: "`pdftotext` tardó más de 15 s; no se leyó el PDF".to_owned(),
                exit_code: None,
            })
        );
        assert_eq!(fake.calls().len(), 1);
        f.assert_clean();
    }

    #[tokio::test]
    async fn pdf_every_other_bad_run_leaves_tmp_empty() {
        let cases = [
            (
                CmdOutput {
                    cancelled: true,
                    exit_code: None,
                    ..output(b"")
                },
                PdfError::Cancelled,
            ),
            (
                exit(1),
                PdfError::Unusable {
                    msg: "`pdftotext` no pudo leer el PDF; puede estar dañado o protegido",
                    exit_code: Some(1),
                },
            ),
            (
                exit(3),
                PdfError::Unusable {
                    msg: "El PDF no permite copiar su texto",
                    exit_code: Some(3),
                },
            ),
            (
                exit(99),
                PdfError::Failed {
                    msg: "`pdftotext` falló (código 99); no se leyó el PDF".to_owned(),
                    exit_code: Some(99),
                },
            ),
            (
                CmdOutput {
                    left_running: true,
                    exit_code: None,
                    ..output(b"")
                },
                PdfError::Failed {
                    msg: "`pdftotext` no terminó y no se pudo parar; no se leyó el PDF".to_owned(),
                    exit_code: None,
                },
            ),
            (
                output(&[0xff, 0xfe]),
                PdfError::Unusable {
                    msg: "El texto del PDF no es UTF-8 válido; no se leyó",
                    exit_code: Some(0),
                },
            ),
        ];
        for (out, expected) in cases {
            let f = fx();
            let fake = Fake::new(out);
            assert_eq!(f.go(&fake, f.open()).await, Err(expected));
            f.assert_clean();
        }
    }

    /// Si el turno suelta el futuro a media ejecución, la copia tampoco queda.
    #[tokio::test]
    async fn pdf_dropping_the_extraction_mid_run_leaves_tmp_empty() {
        let f = fx();
        let fake = Fake {
            hang: true,
            ..Fake::new(output(b""))
        };
        tokio::select! {
            got = f.go(&fake, f.open()) => panic!("no debía terminar: {got:?}"),
            () = fake.called.notified() => {}
        }
        f.assert_clean();
    }

    #[tokio::test]
    #[ignore = "Wine 10 no guarda la DACL de un archivo: se comprueba en el PC"]
    async fn pdf_copy_has_the_n1_dacl() {
        let f = fx();
        let fake = Fake::new(output(b"x"));
        f.go(&fake, f.open()).await.expect("debía leer");
        let sddl = fake.calls()[0].dacl.clone().expect("DACL de la copia");
        let marker = dayana_win32::MARKER_SID;
        let user = dayana_win32::current_user_sid().expect("sid");
        assert!(sddl.starts_with("D:P("), "no protegida: {sddl}");
        let aces: Vec<&str> = sddl[4..].trim_end_matches(')').split(")(").collect();
        assert_eq!(aces.len(), 4, "{sddl}");
        // La primera, la denegación; Windows puede escribir la máscara en hexadecimal o en letras.
        let deny: Vec<&str> = aces[0].split(';').collect();
        assert_eq!((deny[0], deny[5]), ("D", marker), "{sddl}");
        assert_eq!(mask(deny[2]), 0x000D_0156, "{sddl}");
        for ace in [
            format!("A;;FR;;;{marker}"),
            format!("A;;FA;;;{user}"),
            "A;;;;;OW".to_owned(),
        ] {
            assert!(aces.contains(&ace.as_str()), "falta {ace}: {sddl}");
        }
    }

    /// La máscara de una ACE en SDDL: `0x…` o las parejas de letras de los bits que usa N1.
    fn mask(rights: &str) -> u32 {
        if let Some(hex) = rights.strip_prefix("0x") {
            return u32::from_str_radix(hex, 16).expect("hex");
        }
        rights.as_bytes().chunks(2).fold(0, |acc, pair| {
            acc | match pair {
                b"DC" => 0x2,
                b"LC" => 0x4,
                b"RP" => 0x10,
                b"DT" => 0x40,
                b"CR" => 0x100,
                b"SD" => 0x1_0000,
                b"WD" => 0x4_0000,
                b"WO" => 0x8_0000,
                other => panic!("derecho inesperado: {other:?} en {rights}"),
            }
        })
    }

    /// `cmd` abre `file` como stdin de un bucle que no acaba: el hijo REAL, tras la barrera, la tiene
    /// abierta (sin compartir el borrado) hasta `secs` s o hasta que se le mate. La abre por la
    /// redirección, que no enumera la carpeta (`type` y `dir` sí, y la DACL N1 lo prohíbe).
    fn hold_spec(f: &Fx, file: &Path, secs: u64) -> CmdSpec {
        let cmd = dayana_win32::system_cmd_exe().expect("cmd.exe");
        let mut argv = vec![
            cmd.to_str().expect("utf8").to_owned(),
            "/d".into(),
            "/c".into(),
            "<".into(),
            file.to_str().expect("utf8").to_owned(),
        ];
        // El cuerpo no puede ser `rem`: en `cmd` real se come el `)` y el bloque queda sin cerrar.
        argv.extend(
            [
                "(for", "/l", "%i", "in", "(0,0,1)", "do", "@if", "0==1", "echo", "x)",
            ]
            .map(String::from),
        );
        CmdSpec {
            argv,
            arg0: None,
            pipe: Vec::new(),
            env: CmdEnv::Clean(Vec::new()),
            workdir: f.bin.clone(),
            timeout: Duration::from_secs(secs),
            mode: CmdMode::Capture,
            read_only: Vec::new(),
        }
    }

    /// Si otro la tiene abierta sin compartir el borrado (error 32).
    fn held_by_another(file: &Path) -> bool {
        File::options()
            .read(true)
            .share_mode(0)
            .open(file)
            .is_err_and(|e| e.raw_os_error() == Some(32))
    }

    /// Al volver el *runner* real, el hijo ya tiene que haber salido tras el plazo o la cancelación, o
    /// la copia se quedaría en el disco.
    #[tokio::test]
    #[ignore = "proceso real con la barrera, repetido: se comprueba en el PC"]
    async fn pdf_copy_held_by_the_real_child_is_deleted_after_timeout_and_cancel() {
        let f = fx();
        for (round, by_cancel) in [false, false, false, true, true, true]
            .into_iter()
            .enumerate()
        {
            let copy = TmpCopy::new(f.open(), &f.tmp).expect("copia");
            let file = copy.file.clone();
            let spec = hold_spec(&f, &file, if by_cancel { 20 } else { 1 });
            let cancel = CancellationToken::new();
            let mut held = false;
            let run = RealRunner.run(spec, &cancel);
            tokio::pin!(run);
            // Se sondea hasta ver la copia abierta por otro (error 32); entonces, si toca, se cancela.
            let out = loop {
                tokio::select! {
                    out = &mut run => break out,
                    () = tokio::time::sleep(Duration::from_millis(50)), if !held => {
                        held = held_by_another(&file);
                        if held && by_cancel {
                            cancel.cancel();
                        }
                    }
                }
            };
            assert!(
                held,
                "vuelta {round}: el hijo nunca tuvo la copia abierta: código {:?}, stderr {:?}, \
                 stdout {:?}, {out:?}",
                out.exit_code,
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&out.stdout),
            );
            assert_eq!(
                (out.cancelled, out.timed_out),
                (by_cancel, !by_cancel),
                "vuelta {round}: {out:?}"
            );
            assert!(!out.left_running, "vuelta {round}: {out:?}");
            drop(copy);
            f.assert_clean();
        }
    }

    /// Soltar el futuro del *runner* real (el turno abandonado) mata al hijo: el doble de
    /// `supervise_win` ya lo prueba, esto lo prueba con la barrera y el *job* de verdad.
    #[tokio::test]
    #[ignore = "proceso real con la barrera: se comprueba en el PC"]
    async fn pdf_dropping_the_real_runner_future_kills_the_child() {
        let f = fx();
        let copy = TmpCopy::new(f.open(), &f.tmp).expect("copia");
        let file = copy.file.clone();
        let spec = hold_spec(&f, &file, 60);
        let cancel = CancellationToken::new();
        {
            let run = RealRunner.run(spec, &cancel);
            tokio::pin!(run);
            let give_up = tokio::time::Instant::now() + Duration::from_secs(10);
            // Se suelta el futuro en cuanto el hijo tiene la copia abierta.
            while !held_by_another(&file) {
                assert!(
                    tokio::time::Instant::now() < give_up,
                    "el hijo nunca tuvo la copia abierta"
                );
                tokio::select! {
                    out = &mut run => panic!("no debía terminar: {out:?}"),
                    () = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
        }
        // `TerminateJobObject` es asíncrono: se espera a que suelte la copia.
        let give_up = tokio::time::Instant::now() + Duration::from_secs(5);
        while held_by_another(&file) {
            assert!(
                tokio::time::Instant::now() < give_up,
                "el hijo sigue vivo tras soltar el futuro"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        drop(copy);
        f.assert_clean();
    }

    /// `CaptureUpTo(32 KiB)` con el ejecutor real: guarda el tope exacto y cuenta lo demás.
    #[tokio::test]
    #[ignore = "proceso real con la barrera: se comprueba en el PC"]
    async fn pdf_capture_up_to_32_kib_with_the_real_runner_keeps_the_cap_and_counts_the_rest() {
        let f = fx();
        let cmd = dayana_win32::system_cmd_exe().expect("cmd.exe");
        let argv = [
            cmd.to_str().expect("utf8"),
            "/d",
            "/c",
            "for",
            "/l",
            "%i",
            "in",
            "(1,1,6000)",
            "do",
            "@echo",
            "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        ];
        let spec = CmdSpec {
            argv: argv.map(String::from).to_vec(),
            arg0: None,
            pipe: Vec::new(),
            env: CmdEnv::Clean(Vec::new()),
            workdir: f.bin.clone(),
            timeout: Duration::from_secs(20),
            mode: CmdMode::CaptureUpTo(CAP),
            read_only: Vec::new(),
        };
        let out = RealRunner.run(spec, &CancellationToken::new()).await;
        assert_eq!(out.launch_error, None, "{out:?}");
        assert_eq!(out.exit_code, Some(0), "{out:?}");
        assert_eq!(out.stdout.len(), CAP, "no guardó el tope exacto");
        assert!(out.discarded_bytes > 0, "no contó lo descartado: {out:?}");
        assert!(!out.timed_out && !out.cancelled && !out.left_running);
    }

    /// Lanza `argv` con la barrera real, sin leer nada de su salida más que el resultado.
    async fn run_child(workdir: &Path, argv: Vec<String>) -> CmdOutput {
        let spec = CmdSpec {
            argv,
            arg0: None,
            pipe: Vec::new(),
            env: CmdEnv::Clean(Vec::new()),
            workdir: workdir.to_path_buf(),
            timeout: Duration::from_secs(20),
            mode: CmdMode::Capture,
            read_only: Vec::new(),
        };
        RealRunner.run(spec, &CancellationToken::new()).await
    }

    /// La carpeta `Dayana-tmp` que dejó el instalador, con sus ACE (denegación al marcador y `OW`): la
    /// que usa el demonio. Sin ella, la prueba se salta con aviso.
    fn installed_tmp() -> Option<PathBuf> {
        let local = dayana_win32::known_folder(dayana_win32::KnownFolder::LocalAppData).ok()?;
        let tmp = local.join("Dayana-tmp");
        if tmp.is_dir() {
            return Some(tmp);
        }
        eprintln!(
            "SE SALTA: {} no existe; ejecuta el instalador",
            tmp.display()
        );
        None
    }

    /// La barrera real sobre la copia: el hijo la LEE (control positivo) y no puede cambiarla ni tocar
    /// su carpeta. Las negativas usan órdenes que no enumeran la carpeta (`echo >`, `echo >>`), así que
    /// solo la DACL N1 puede pararlas; renombrar, cambiar la DACL y quitar la carpeta (que sí
    /// enumeran) se comprueban por el estado final, sin control positivo propio.
    #[tokio::test]
    #[ignore = "PC real: barrera, DACL N1 y la carpeta del instalador (Wine no guarda las DACL)"]
    async fn pdf_real_barrier_reads_the_copy_and_cannot_change_it() {
        let Some(tmp) = installed_tmp() else { return };
        let f = fx();
        let copy = TmpCopy::new(f.open(), &tmp).expect("copia");
        let (file, dir) = (copy.file.clone(), copy.dir.clone());
        let system = dayana_win32::system_dir().expect("System32");
        let (cmd, icacls) = (system.join("cmd.exe"), system.join("icacls.exe"));
        let (file_s, dir_s) = (file.to_str().expect("utf8"), dir.to_str().expect("utf8"));
        let other = dir.join("otro.txt");
        let other_s = other.to_str().expect("utf8");
        let run = |exe: &Path, args: &[&str]| {
            let mut argv = vec![exe.to_str().expect("utf8").to_owned()];
            if exe == cmd {
                argv.extend(["/d".to_owned(), "/c".to_owned()]);
            }
            argv.extend(args.iter().map(|a| (*a).to_owned()));
            run_child(&f.bin, argv)
        };
        let (dacl_file, dacl_dir) = (
            dayana_win32::file_dacl_sddl(&file).expect("DACL archivo"),
            dayana_win32::file_dacl_sddl(&dir).expect("DACL carpeta"),
        );

        // Control positivo: sin esto, las negativas no probarían nada.
        let read = run(&cmd, &["findstr", ".", "<", file_s]).await;
        assert_eq!(
            read.exit_code,
            Some(0),
            "el hijo no leyó la copia: {read:?}"
        );
        assert!(
            String::from_utf8_lossy(&read.stdout).contains("contenido de prueba"),
            "{read:?}"
        );

        // Negativas que no enumeran: escribir, añadir y crear al lado.
        for args in [
            ["echo", "x", ">>", file_s],
            ["echo", "x", ">", file_s],
            ["echo", "x", ">", other_s],
        ] {
            let out = run(&cmd, &args).await;
            assert_ne!(out.exit_code, Some(0), "{args:?} no debía poder: {out:?}");
        }
        // Las que enumeran: solo cuenta el estado final.
        run(&cmd, &["ren", file_s, "otro.pdf"]).await;
        run(&icacls, &[file_s, "/grant", "*S-1-1-0:F"]).await;
        run(&cmd, &["rd", "/s", "/q", dir_s]).await;

        assert_eq!(std::fs::read(&file).expect("la copia sigue"), PDF);
        let names: Vec<_> = std::fs::read_dir(&dir)
            .expect("la carpeta sigue")
            .map(|e| e.expect("entrada").file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from("in.pdf")], "algo cambió");
        assert_eq!(
            dayana_win32::file_dacl_sddl(&file).expect("DACL"),
            dacl_file
        );
        assert_eq!(dayana_win32::file_dacl_sddl(&dir).expect("DACL"), dacl_dir);
        drop(copy);
        assert!(!dir.exists(), "la copia no se borró");
    }

    /// De extremo a extremo con el `pdftotext.exe` REAL y rutas con caracteres que no son ASCII (el
    /// nombre de usuario con tilde es lo normal): adjuntar, copiar, barrera y texto con fin de línea
    /// Unix. La ruta del exe va en `DAYANA_PDFTOTEXT_EXE`; sin ella se salta con aviso.
    #[tokio::test]
    #[ignore = "PC real: pdftotext.exe real tras la barrera; ruta en DAYANA_PDFTOTEXT_EXE"]
    async fn pdf_end_to_end_with_the_real_pdftotext_and_non_ascii_paths() {
        let Some(real_exe) = std::env::var_os("DAYANA_PDFTOTEXT_EXE") else {
            eprintln!("SE SALTA: falta DAYANA_PDFTOTEXT_EXE (ruta de pdftotext.exe)");
            return;
        };
        let root = TempDir::new().expect("TempDir");
        let base = dayana_win32::final_path(root.path())
            .expect("final_path")
            .join("ñandú");
        let wp: &'static WinPolicy = Box::leak(Box::new(policy(&base, Box::new(RealResolver))));
        let bin = base.join("bin ñ");
        let tmp = wp.paths().tmp_dir.clone().expect("tmp_dir");
        std::fs::create_dir_all(&bin).expect("bin");
        std::fs::create_dir_all(&tmp).expect("tmp");
        std::fs::copy(&real_exe, bin.join("pdftotext.exe")).expect("copiar el exe");
        let pdf = put(
            &base,
            &["Documentos", "informe ñ.pdf"],
            &tiny_pdf("Hola mundo PDF"),
        );

        let cancel = CancellationToken::new();
        let attached = read_attachment_with(&pdf, Some(wp), &cancel, OPEN_TIMEOUT);
        let Ok(Attached::Pdf { fd, real }) = attached else {
            panic!("no se adjuntó el PDF");
        };
        let exe = Ok(bin.join("no-se-usa.exe"));
        let text = extract_wired(&RealRunner, fd, exe, Some(wp), &cancel).await;
        let text = text.expect("pdftotext real");
        assert!(text.contains("Hola mundo PDF"), "{text:?} de {real:?}");
        assert!(!text.contains('\r'), "quedó un CR: {text:?}");
        assert_eq!(
            std::fs::read_dir(&tmp).expect("Dayana-tmp").count(),
            0,
            "queda la copia"
        );
    }

    // ---- abrir el adjunto con ADR-68 ----

    /// Una política con las carpetas conocidas dentro de la carpeta temporal de la prueba.
    pub(crate) fn policy(root: &Path, resolver: Box<dyn PathResolver + Send + Sync>) -> WinPolicy {
        let home = root.join("home");
        let roaming = home.join("AppData").join("Roaming");
        let local = home.join("AppData").join("Local");
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let kf = KnownFolders::new(
            &s(&home),
            &s(&roaming),
            &s(&local),
            &s(&root.join("pd")),
            &s(&root.join("pf")),
            &s(&root.join("sys")),
        )
        .expect("carpetas");
        WinPolicy::new(
            kf,
            Paths::resolve_windows(&home, &roaming, &local),
            resolver,
        )
    }

    /// Crea `root\home\<parts>` con `content`.
    pub(crate) fn put(root: &Path, parts: &[&str], content: &[u8]) -> PathBuf {
        let path = parts.iter().fold(root.join("home"), |p, part| p.join(part));
        std::fs::create_dir_all(path.parent().expect("padre")).expect("carpetas");
        std::fs::write(&path, content).expect("archivo");
        path
    }

    /// La política vive todo el proceso, como la instalada: la fuga es solo de la prueba.
    fn leak(wp: WinPolicy) -> &'static WinPolicy {
        Box::leak(Box::new(wp))
    }

    fn attach(path: &Path, wp: Option<&'static WinPolicy>) -> Result<Attached, Refusal> {
        read_attachment_with(path, wp, &CancellationToken::new(), OPEN_TIMEOUT)
    }

    fn refusal(r: Result<Attached, Refusal>) -> Refusal {
        match r {
            Ok(_) => panic!("debía rechazarse"),
            Err(e) => e,
        }
    }

    #[test]
    fn a_pdf_in_a_free_folder_comes_back_with_its_open_handle() {
        let root = TempDir::new().expect("TempDir");
        let wp = leak(policy(root.path(), Box::new(RealResolver)));
        // Se reconoce por los bytes, no por la extensión.
        let path = put(root.path(), &["Documentos", "informe.dat"], PDF);
        match attach(&path, Some(wp)) {
            Ok(Attached::Pdf { mut fd, real }) => {
                assert!(real.ends_with("informe.dat"), "{}", real.display());
                fd.rewind().expect("rewind");
                let mut got = Vec::new();
                fd.read_to_end(&mut got).expect("leer");
                assert_eq!(got, PDF);
            }
            Ok(_) => panic!("no es un PDF"),
            Err(e) => panic!("rechazado: {e:?}"),
        }
    }

    #[test]
    fn a_pdf_in_a_protected_folder_is_refused() {
        let root = TempDir::new().expect("TempDir");
        let wp = leak(policy(root.path(), Box::new(RealResolver)));
        let path = put(root.path(), &[".ssh", "a.pdf"], PDF);
        assert_eq!(refusal(attach(&path, Some(wp))), Refusal::PdfProtected);
    }

    /// La rama `Confirm` sin PDF: por extensión y sin leer el contenido (el archivo sí se abre).
    #[test]
    fn a_non_pdf_in_a_protected_folder_is_unsupported() {
        let root = TempDir::new().expect("TempDir");
        let wp = leak(policy(root.path(), Box::new(RealResolver)));
        let path = put(root.path(), &[".ssh", "notas.txt"], b"secreto");
        assert_eq!(refusal(attach(&path, Some(wp))), Refusal::Unsupported);
    }

    /// Solo `.pdf` exacto (sin mirar mayúsculas) cuenta como PDF protegido; las variantes que se le
    /// parecen, no.
    #[test]
    fn in_a_protected_folder_only_the_exact_pdf_extension_is_pdf_protected() {
        let root = TempDir::new().expect("TempDir");
        let wp = leak(policy(root.path(), Box::new(RealResolver)));
        for (name, want) in [
            ("a.pdf", Refusal::PdfProtected),
            ("A.PdF", Refusal::PdfProtected),
            ("a.pdf.txt", Refusal::Unsupported),
            ("a.pdfx", Refusal::Unsupported),
            ("pdf", Refusal::Unsupported),
            // Punto final: Win32 lo lee como otro nombre y el texto ya lo rechaza.
            ("a.pdf.", Refusal::Unreadable),
        ] {
            let path = put(root.path(), &[".ssh", name], PDF);
            assert_eq!(refusal(attach(&path, Some(wp))), want, "{name}");
        }
    }

    #[test]
    fn garbage_informe_pdf_in_ssh_is_pdf_protected_by_extension() {
        let root = TempDir::new().expect("TempDir");
        let wp = leak(policy(root.path(), Box::new(RealResolver)));
        let path = put(
            root.path(),
            &[".ssh", "INFORME.PDF"],
            b"esto no empieza por %PDF",
        );
        // En carpeta protegida basta la extensión (`.PDF` cuenta igual); no se miran los bytes mágicos.
        assert_eq!(refusal(attach(&path, Some(wp))), Refusal::PdfProtected);
    }

    #[test]
    fn secrets_bin_is_never_attached() {
        let root = TempDir::new().expect("TempDir");
        let wp = leak(policy(root.path(), Box::new(RealResolver)));
        let path = put(
            root.path(),
            &["AppData", "Local", "Dayana", "secrets.bin"],
            PDF,
        );
        assert_eq!(refusal(attach(&path, Some(wp))), Refusal::Unreadable);
    }

    #[test]
    fn other_files_are_still_unsupported_in_windows() {
        let root = TempDir::new().expect("TempDir");
        let wp = leak(policy(root.path(), Box::new(RealResolver)));
        let path = put(root.path(), &["nota.pdf"], b"solo texto");
        assert_eq!(refusal(attach(&path, Some(wp))), Refusal::Unsupported);
    }

    #[test]
    fn without_a_policy_or_without_a_handle_nothing_is_attached() {
        let root = TempDir::new().expect("TempDir");
        let path = put(root.path(), &["a.pdf"], PDF);
        assert_eq!(refusal(attach(&path, None)), Refusal::NoPolicy);
        // Un resolutor sin *handle*: no se reabre por la ruta (TOCTOU).
        let wp = leak(policy(
            root.path(),
            Box::new(crate::policy::windows::fakes::FakeResolver::identity()),
        ));
        assert_eq!(refusal(attach(&path, Some(wp))), Refusal::Unreadable);
    }

    /// Abrir una UNC conecta por SMB y filtra NTLM: no llega al resolutor.
    #[test]
    fn a_unc_attachment_is_refused_without_resolving_it() {
        // Marca en vez de `panic!`: un pánico en el hilo del adjunto también acaba en `Unreadable`
        // y la prueba pasaría aunque se quitara el `text_check`.
        struct Forbidden(std::sync::Arc<AtomicBool>);
        impl PathResolver for Forbidden {
            fn resolve(&self, input: &str) -> io::Result<Resolved> {
                self.0.store(true, Ordering::SeqCst);
                Err(io::Error::other(format!("no se puede resolver {input}")))
            }
        }
        let root = TempDir::new().expect("TempDir");
        let called = std::sync::Arc::new(AtomicBool::new(false));
        let wp = leak(policy(root.path(), Box::new(Forbidden(called.clone()))));
        let got = refusal(attach(Path::new(r"\\srv\share\a.pdf"), Some(wp)));
        assert_eq!(got, Refusal::Unreadable);
        assert!(!called.load(Ordering::SeqCst), "la UNC llegó al resolutor");
    }

    // ---- plazo y cancelación al abrir el adjunto ----

    /// Un resolutor que no vuelve en `hang`, como un marcador de nube sin descargar.
    struct Slow {
        hang: Duration,
    }

    impl PathResolver for Slow {
        fn resolve(&self, _input: &str) -> io::Result<Resolved> {
            std::thread::sleep(self.hang);
            Err(io::Error::other("tarde"))
        }
    }

    #[test]
    fn opening_the_attachment_gives_up_at_the_deadline_with_a_clear_message() {
        let root = TempDir::new().expect("TempDir");
        let wp = leak(policy(
            root.path(),
            Box::new(Slow {
                hang: Duration::from_secs(5),
            }),
        ));
        let path = put(root.path(), &["a.pdf"], PDF);
        let started = Instant::now();
        let got = read_attachment_with(
            &path,
            Some(wp),
            &CancellationToken::new(),
            Duration::from_millis(200),
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "no esperó al hilo"
        );
        let got = refusal(got);
        assert_eq!(got, Refusal::TimedOut);
        assert!(got.message().contains("nube"), "{}", got.message());
    }

    #[test]
    fn opening_the_attachment_returns_soon_after_a_cancel() {
        let root = TempDir::new().expect("TempDir");
        let wp = leak(policy(
            root.path(),
            Box::new(Slow {
                hang: Duration::from_secs(5),
            }),
        ));
        let path = put(root.path(), &["a.pdf"], PDF);
        let cancel = CancellationToken::new();
        let later = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            later.cancel();
        });
        let started = Instant::now();
        let got = read_attachment_with(&path, Some(wp), &cancel, Duration::from_secs(60));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "no atendió la cancelación"
        );
        refusal(got);
    }

    #[test]
    fn every_refusal_has_its_own_true_message() {
        let all = [
            Refusal::Unsupported,
            Refusal::NoPolicy,
            Refusal::TimedOut,
            Refusal::Unreadable,
            Refusal::PdfProtected,
        ];
        let mut messages: Vec<&str> = all.iter().map(Refusal::message).collect();
        messages.sort_unstable();
        messages.dedup();
        assert_eq!(messages.len(), all.len(), "dos rechazos dicen lo mismo");
        assert!(
            Refusal::Unsupported
                .message()
                .contains("solo se pueden adjuntar PDF")
        );
        assert!(Refusal::NoPolicy.message().contains("política"));
        assert!(Refusal::PdfProtected.message().contains("enlace duro"));
    }

    // ---- plazo y cancelación de la copia ----

    #[tokio::test]
    async fn blocking_bounded_gives_up_at_the_deadline_and_on_cancel_without_waiting() {
        let slow = || std::thread::sleep(Duration::from_secs(2));
        let started = Instant::now();
        assert_eq!(
            blocking_bounded(&CancellationToken::new(), Duration::from_millis(100), slow).await,
            Err(Stop::TimedOut)
        );
        let cancel = CancellationToken::new();
        let later = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            later.cancel();
        });
        assert_eq!(
            blocking_bounded(&cancel, Duration::from_secs(60), slow).await,
            Err(Stop::Cancelled)
        );
        assert!(started.elapsed() < Duration::from_secs(2), "esperó al hilo");
    }

    #[tokio::test]
    async fn blocking_bounded_does_not_even_start_if_already_cancelled() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let ran = std::sync::Arc::new(AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&ran);
        let got = blocking_bounded(&cancel, Duration::from_secs(5), move || {
            flag.store(true, Ordering::SeqCst);
        })
        .await;
        assert_eq!(got, Err(Stop::Cancelled));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!ran.load(Ordering::SeqCst));
    }

    /// Cancelado antes de copiar: no se copia, no se lanza nada y no sale `Cancelled` (el turno
    /// anotaría un `pdftotext` que no se lanzó).
    #[tokio::test]
    async fn pdf_cancelled_before_the_copy_neither_copies_nor_launches_nor_reports_a_run() {
        let f = fx();
        let fake = Fake::new(output(b"no debe llegar"));
        let cancel = CancellationToken::new();
        cancel.cancel();
        let got = extract_in(&fake, f.open(), &f.bin, &f.tmp, &cancel).await;
        assert_eq!(got, Err(PdfError::Refused(CANCELLED_BEFORE_RUN)));
        assert!(fake.calls().is_empty());
        f.assert_clean();
    }

    // ---- la copia ----

    #[test]
    fn a_copy_that_fails_after_creating_its_folder_leaves_nothing_behind() {
        let f = fx();
        // Abierto solo para escribir: `metadata` y `rewind` van, pero leer da «acceso denegado», ya con
        // la carpeta y el archivo de la copia creados.
        let write_only = File::options().write(true).open(&f.pdf).expect("abrir");
        let got = TmpCopy::new(write_only, &f.tmp).err();
        assert_eq!(got, Some(PdfError::Refused(NO_COPY)));
        f.assert_clean();
    }

    #[test]
    fn copy_capped_refuses_an_original_that_grew_past_20_mib() {
        let at_limit = io::repeat(0).take(MAX_BYTES);
        assert_eq!(copy_capped(at_limit, &mut io::sink()), Ok(()));
        let grown = io::repeat(0).take(MAX_BYTES + 1);
        assert_eq!(
            copy_capped(grown, &mut io::sink()),
            Err(PdfError::Refused("El PDF pasa de 20 MiB"))
        );
        // Aunque siga creciendo, no lee sin fin.
        assert_eq!(
            copy_capped(io::repeat(0), &mut io::sink()),
            Err(PdfError::Refused("El PDF pasa de 20 MiB"))
        );
    }

    #[test]
    fn a_missing_dayana_tmp_has_its_own_message_and_creates_nothing() {
        let f = fx();
        let missing = f.root.path().join("no-existe");
        let got = TmpCopy::new(f.open(), &missing).err();
        assert_eq!(got, Some(PdfError::Refused(NO_TMP_DIR)));
        assert!(!missing.exists());
    }

    #[test]
    fn a_dayana_tmp_that_is_a_link_is_refused_before_copying() {
        let f = fx();
        let target = f.root.path().join("destino");
        std::fs::create_dir(&target).expect("destino");
        let link = f.root.path().join("Dayana-tmp-enlace");
        // Crear enlaces pide privilegio, y Wine no los guarda como Windows: sin un enlace de verdad no
        // hay nada que probar.
        let made = std::os::windows::fs::symlink_dir(&target, &link)
            .and_then(|()| std::fs::symlink_metadata(&link));
        if !made.is_ok_and(|m| m.file_attributes() & REPARSE_POINT != 0) {
            eprintln!("SE SALTA: no se pudo crear un enlace de verdad");
            return;
        }
        let got = TmpCopy::new(f.open(), &link).err();
        assert_eq!(got, Some(PdfError::Refused(TMP_NOT_REAL)));
        assert_eq!(
            std::fs::read_dir(&target).expect("destino").count(),
            0,
            "se copió al otro lado del enlace"
        );
    }

    // ---- el cableado de `extract` y el paso de adjuntar a extraer ----

    #[tokio::test]
    async fn extract_wired_takes_the_exe_folder_and_the_policy_tmp_dir() {
        let f = fx();
        let wp = policy(f.root.path(), Box::new(RealResolver));
        let tmp = wp.paths().tmp_dir.clone().expect("tmp_dir");
        std::fs::create_dir_all(&tmp).expect("tmp");
        let fake = Fake::new(output(b"hola"));
        let exe = Ok(f.bin.join("dayana.exe"));
        let got = extract_wired(&fake, f.open(), exe, Some(&wp), &CancellationToken::new()).await;
        assert_eq!(got, Ok("hola".to_owned()));
        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].spec.argv[0],
            f.bin.join("pdftotext.exe").to_str().expect("utf8"),
            "el exe es el de la carpeta del demonio"
        );
        assert_eq!(calls[0].spec.workdir, f.bin);
        assert_eq!(
            calls[0].copy.parent().and_then(Path::parent),
            Some(tmp.as_path())
        );
        assert_eq!(std::fs::read_dir(&tmp).expect("tmp").count(), 0);
    }

    #[tokio::test]
    async fn extract_wired_fails_closed_without_exe_policy_or_tmp_dir() {
        let f = fx();
        let fake = Fake::new(output(b"no debe llegar"));
        let cancel = CancellationToken::new();
        let exe = || Ok(f.bin.join("dayana.exe"));
        let no_exe = io::Error::other("sin exe");
        assert_eq!(
            extract_wired(&fake, f.open(), Err(no_exe), None, &cancel).await,
            Err(PdfError::Refused(NOT_PREPARED))
        );
        assert_eq!(
            extract_wired(&fake, f.open(), Ok(PathBuf::from(r"C:\")), None, &cancel).await,
            Err(PdfError::Refused(NOT_PREPARED)),
            "un exe sin carpeta"
        );
        assert_eq!(
            extract_wired(&fake, f.open(), exe(), None, &cancel).await,
            Err(PdfError::Refused(NO_POLICY))
        );
        // Una política sin carpeta temporal (la de Linux no la tiene).
        let kf = policy(f.root.path(), Box::new(RealResolver)).kf().clone();
        let paths = Paths::resolve(&f.root.path().join("home"), None, None);
        let linux = WinPolicy::new(kf, paths, Box::new(RealResolver));
        assert_eq!(
            extract_wired(&fake, f.open(), exe(), Some(&linux), &cancel).await,
            Err(PdfError::Refused(NO_TMP_DIR))
        );
        assert!(fake.calls().is_empty());
    }

    /// Lo que hace el turno con un PDF adjunto en Windows: `read_attachment` da el `Attached::Pdf` y
    /// ese *handle* es el que `extract` copia y lee, no la ruta (la rama del turno solo lo reenvía).
    #[tokio::test]
    async fn an_attached_pdf_flows_into_extract_as_the_same_open_handle() {
        let f = fx();
        let wp = leak(policy(f.root.path(), Box::new(RealResolver)));
        let tmp = wp.paths().tmp_dir.clone().expect("tmp_dir");
        std::fs::create_dir_all(&tmp).expect("tmp");
        let path = put(f.root.path(), &["Documentos", "informe.pdf"], PDF);
        let cancel = CancellationToken::new();
        let attached = attach(&path, Some(wp));
        let Ok(Attached::Pdf { fd, real }) = attached else {
            panic!("no se adjuntó el PDF");
        };
        let fake = Fake::new(output(b"texto del pdf"));
        let exe = Ok(f.bin.join("dayana.exe"));
        let got = extract_wired(&fake, fd, exe, Some(wp), &cancel).await;
        assert_eq!(got, Ok("texto del pdf".to_owned()));
        let calls = fake.calls();
        assert_eq!(
            calls[0].content.as_deref(),
            Some(PDF),
            "la copia es del PDF abierto"
        );
        assert!(
            calls[0]
                .spec
                .argv
                .iter()
                .all(|a| !a.contains("informe.pdf")),
            "el hijo no ve la ruta original ({})",
            real.display()
        );
    }
}
