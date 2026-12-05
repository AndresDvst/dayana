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
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

/// El programa, siempre con extensión y en la carpeta del demonio: ni se busca por nombre ni en el PATH.
const PDF_EXE: &str = "pdftotext.exe";
/// El nombre de la copia, dentro de su carpeta aleatoria.
const COPY_NAME: &str = "in.pdf";
const NO_PDFTOTEXT: &str =
    "Para adjuntar PDF hace falta `pdftotext.exe` junto a Dayana; vuelve a ejecutar el instalador";
const NOT_PREPARED: &str = "no se pudo preparar `pdftotext`";
const NO_COPY: &str = "No se pudo copiar el PDF para leerlo";
const TOO_BIG: &str = "El PDF pasa de 20 MiB";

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
    read_attachment_with(path, wiring::get(), cancel)
}

/// [`read_attachment`] con la política como parámetro; sin ella, falla cerrado. La cancelación la
/// mira quien llama al volver.
fn read_attachment_with(
    path: &Path,
    wp: Option<&WinPolicy>,
    _cancel: &CancellationToken,
) -> Result<Attached, Refusal> {
    let Some(wp) = wp else {
        tracing::warn!("adjunto: la política de Windows no está cargada");
        return Err(Refusal::Unsupported);
    };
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
        // Sin leer nada de una ruta protegida: como en Linux, el PDF se reconoce por la extensión.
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
    let exe = std::env::current_exe().map_err(|e| {
        tracing::warn!(error = %e, "fs.pdf: no se supo la ruta del demonio");
        PdfError::Refused(NOT_PREPARED)
    })?;
    let Some(bin_dir) = exe.parent() else {
        tracing::warn!("fs.pdf: el ejecutable no tiene carpeta");
        return Err(PdfError::Refused(NOT_PREPARED));
    };
    let Some(tmp_dir) = wiring::get().and_then(|wp| wp.paths().tmp_dir.as_deref()) else {
        tracing::warn!("fs.pdf: no hay política o carpeta temporal");
        return Err(PdfError::Refused(NO_COPY));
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
    let exe = bin_dir.join(PDF_EXE);
    // Falla cerrado: sin `pdftotext.exe` no hay texto, y no se inventa un respaldo.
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
    // Copiar hasta 20 MiB es disco: fuera del hilo del *runtime*. Si el turno suelta el futuro a
    // media copia, la `TmpCopy` que devuelve el hilo se suelta sola y se borra.
    let tmp_dir = tmp_dir.to_path_buf();
    let copy = tokio::task::spawn_blocking(move || TmpCopy::new(fd, &tmp_dir))
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "fs.pdf: el hilo de la copia se cayó");
            PdfError::Refused(NO_COPY)
        })??;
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
        let refused = |what: &'static str| {
            move |e: io::Error| {
                tracing::warn!(error = %e, "fs.pdf: {what}");
                PdfError::Refused(NO_COPY)
            }
        };
        let meta = src.metadata().map_err(refused("no se pudo mirar el PDF"))?;
        if !meta.is_file() {
            return Err(PdfError::Refused("Eso no es un archivo normal"));
        }
        if meta.len() > PDF_MAX_BYTES {
            return Err(PdfError::Refused(TOO_BIG));
        }
        src.rewind()
            .map_err(refused("no se pudo volver al principio del PDF"))?;
        let dir = dayana_win32::create_child_input_dir(tmp_dir)
            .map_err(refused("no se pudo crear la carpeta de la copia"))?;
        // El guardián, ya: desde aquí cualquier salida borra lo creado.
        let copy = TmpCopy {
            file: dir.join(COPY_NAME),
            dir,
        };
        let (mut dst, _) = dayana_win32::create_child_input_file(&copy.dir, COPY_NAME)
            .map_err(refused("no se pudo crear la copia"))?;
        // El tope vale también para lo copiado: el original puede crecer después de mirarlo.
        let copied = io::copy(&mut src.take(PDF_MAX_BYTES + 1), &mut dst)
            .map_err(refused("no se pudo copiar el PDF"))?;
        if copied > PDF_MAX_BYTES {
            return Err(PdfError::Refused(TOO_BIG));
        }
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
    use std::io::{self, Read, Seek};
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::Duration;
    use tempfile::TempDir;
    use tokio::sync::Notify;

    const PDF: &[u8] = b"%PDF-1.7\ncontenido de prueba\n";
    const CAP: usize = 32 * 1024;
    const MAX_BYTES: u64 = 20 * 1024 * 1024;
    const NO_PDFTOTEXT: &str = "Para adjuntar PDF hace falta `pdftotext.exe` junto a Dayana; vuelve a ejecutar el instalador";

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

    /// `cmd` abre la copia como stdin de un bucle que no acaba: el hijo REAL, tras la barrera, la tiene
    /// abierta (sin compartir el borrado) cuando vence el plazo o se cancela. Al volver el *runner* ya
    /// tiene que haber salido, o la copia se quedaría en el disco. La abre por la redirección, que no
    /// enumera la carpeta (`type` y `dir` sí, y la DACL N1 lo prohíbe).
    #[tokio::test]
    #[ignore = "proceso real con la barrera, repetido: se comprueba en el PC"]
    async fn pdf_copy_held_by_the_real_child_is_deleted_after_timeout_and_cancel() {
        let f = fx();
        let cmd = dayana_win32::system_cmd_exe().expect("cmd.exe");
        let cmd = cmd.to_str().expect("utf8");
        for (round, by_cancel) in [false, false, false, true, true, true]
            .into_iter()
            .enumerate()
        {
            let copy = TmpCopy::new(f.open(), &f.tmp).expect("copia");
            let file = copy.file.clone();
            let mut argv = vec![cmd.to_owned(), "/d".into(), "/c".into(), "<".into()];
            argv.push(file.to_str().expect("utf8").to_owned());
            // El cuerpo no puede ser `rem`: en `cmd` real se come el `)` y el bloque queda sin cerrar.
            argv.extend(
                [
                    "(for", "/l", "%i", "in", "(0,0,1)", "do", "@if", "0==1", "echo", "x)",
                ]
                .map(String::from),
            );
            let spec = CmdSpec {
                argv,
                arg0: None,
                pipe: Vec::new(),
                env: CmdEnv::Clean(Vec::new()),
                workdir: f.bin.clone(),
                timeout: Duration::from_secs(if by_cancel { 20 } else { 1 }),
                mode: CmdMode::Capture,
                read_only: Vec::new(),
            };
            let cancel = CancellationToken::new();
            let mut held = false;
            let run = RealRunner.run(spec, &cancel);
            tokio::pin!(run);
            // Se sondea hasta ver la copia abierta por otro (error 32); entonces, si toca, se cancela.
            let out = loop {
                tokio::select! {
                    out = &mut run => break out,
                    () = tokio::time::sleep(Duration::from_millis(50)), if !held => {
                        let alone = File::options().read(true).share_mode(0).open(&file);
                        held = alone.is_err_and(|e| e.raw_os_error() == Some(32));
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

    fn attach(path: &Path, wp: Option<&WinPolicy>) -> Result<Attached, Refusal> {
        read_attachment_with(path, wp, &CancellationToken::new())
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
        let wp = policy(root.path(), Box::new(RealResolver));
        // Se reconoce por los bytes, no por la extensión.
        let path = put(root.path(), &["Documentos", "informe.dat"], PDF);
        match attach(&path, Some(&wp)) {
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
        let wp = policy(root.path(), Box::new(RealResolver));
        let path = put(root.path(), &[".ssh", "a.pdf"], PDF);
        assert_eq!(refusal(attach(&path, Some(&wp))), Refusal::PdfProtected);
    }

    #[test]
    fn a_non_pdf_in_a_protected_folder_is_unsupported() {
        let root = TempDir::new().expect("TempDir");
        let wp = policy(root.path(), Box::new(RealResolver));
        let path = put(root.path(), &[".ssh", "notas.txt"], b"secreto");
        // Por extensión, antes de abrir el archivo.
        assert_eq!(refusal(attach(&path, Some(&wp))), Refusal::Unsupported);
    }

    #[test]
    fn an_uppercase_pdf_in_a_protected_folder_is_pdf_protected() {
        let root = TempDir::new().expect("TempDir");
        let wp = policy(root.path(), Box::new(RealResolver));
        let path = put(root.path(), &[".ssh", "INFORME.PDF"], PDF);
        // `.PDF` cuenta igual; no se abre el contenido.
        assert_eq!(refusal(attach(&path, Some(&wp))), Refusal::PdfProtected);
    }

    #[test]
    fn garbage_informe_pdf_in_ssh_is_pdf_protected_by_extension() {
        let root = TempDir::new().expect("TempDir");
        let wp = policy(root.path(), Box::new(RealResolver));
        let path = put(
            root.path(),
            &[".ssh", "INFORME.PDF"],
            b"esto no empieza por %PDF",
        );
        // En carpeta protegida basta la extensión; no se miran los bytes mágicos.
        assert_eq!(refusal(attach(&path, Some(&wp))), Refusal::PdfProtected);
    }

    #[test]
    fn secrets_bin_is_never_attached() {
        let root = TempDir::new().expect("TempDir");
        let wp = policy(root.path(), Box::new(RealResolver));
        let path = put(
            root.path(),
            &["AppData", "Local", "Dayana", "secrets.bin"],
            PDF,
        );
        assert_eq!(refusal(attach(&path, Some(&wp))), Refusal::Unreadable);
    }

    #[test]
    fn other_files_are_still_unsupported_in_windows() {
        let root = TempDir::new().expect("TempDir");
        let wp = policy(root.path(), Box::new(RealResolver));
        let path = put(root.path(), &["nota.pdf"], b"solo texto");
        assert_eq!(refusal(attach(&path, Some(&wp))), Refusal::Unsupported);
    }

    #[test]
    fn without_a_policy_or_without_a_handle_nothing_is_attached() {
        let root = TempDir::new().expect("TempDir");
        let path = put(root.path(), &["a.pdf"], PDF);
        refusal(attach(&path, None));
        // Un resolutor sin *handle*: no se reabre por la ruta (TOCTOU).
        let wp = policy(
            root.path(),
            Box::new(crate::policy::windows::fakes::FakeResolver::identity()),
        );
        refusal(attach(&path, Some(&wp)));
    }

    /// Abrir una UNC conecta por SMB y filtra NTLM: no llega al resolutor.
    #[test]
    fn a_unc_attachment_is_refused_without_resolving_it() {
        struct Forbidden;
        impl PathResolver for Forbidden {
            fn resolve(&self, input: &str) -> io::Result<Resolved> {
                panic!("no se puede resolver {input}");
            }
        }
        let root = TempDir::new().expect("TempDir");
        let wp = policy(root.path(), Box::new(Forbidden));
        refusal(attach(Path::new(r"\\srv\share\a.pdf"), Some(&wp)));
    }
}
