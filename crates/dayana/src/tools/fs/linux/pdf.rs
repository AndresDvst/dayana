//! Texto de un PDF con `pdftotext` (ADR-61, PN4p; RF-06.2).
//!
//! [`extract`] recibe el PDF ya abierto y comprobado (`open_checked`, P1) y lanza `pdftotext` con
//! un argv fijo, sin shell, con el entorno mínimo y la barrera de `/` (C2): el hijo no puede
//! escribir en ninguna parte. El plazo y la cancelación los lleva el propio ejecutor.
//!
//! Nunca se lanza `pdftotext` sin comprobar antes los topes (P2): el tamaño por `fstat` (20 MiB) y,
//! luego, el volumen de la salida (32 KiB, G0-7 = B).

use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner};
use crate::policy::blacklist::{SYSTEM_PATH, find_in_dirs};
use dayana_common::is_unsafe_char;
use rustix::fs::{FileType, Stat, fstat};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Lo más que puede medir el PDF (20 MiB): se mira por `fstat` antes de lanzar nada.
const PDF_MAX_BYTES: u64 = 20 * 1024 * 1024;
/// Páginas que se leen como mucho (`-l 20`).
const PDF_PAGES: usize = 20;
/// Lo que espera `pdftotext` a terminar.
const PDF_TIMEOUT: Duration = Duration::from_secs(15);
/// Lo más que se lee de la salida del PDF (G0-7 = B, §7 del plan): 32 KiB por canal.
const PDF_CAP: usize = 32 * 1024;
/// La barrera del hijo (C2): solo lectura en `/`, o sea, sin escritura en ninguna parte. Va aquí
/// para que la prueba de la barrera use exactamente el mismo valor que `pdf_spec`.
///
/// R-130: Landlock con ABI 3 solo impide **escribir**; un poppler explotado todavía podría **leer**
/// rutas sensibles (`~/.ssh`) o `connect()` al bus de sesión o a ssh-agent. Queda abierto hasta un
/// ABI que también restrinja la lectura.
const PDF_READ_ONLY: &str = "/";

/// El nombre del programa, en un solo sitio (así la búsqueda literal del plan da una línea).
const PDF_PROGRAM: &str = "pdftotext";

/// Por qué no se pudo devolver el texto de un PDF.
///
/// El turno lo traduce a `TurnError::AttachRefused`/`AttachFailed` (`agent/turn/attach.rs`). La
/// separación importa por dos lados: si `pdftotext` **llegó a lanzarse** (todo salvo `Refused`), el
/// turno deja su fila en `actions` (RF-08.3); y `Refused`/`Unusable` son casos que el modelo puede
/// explicar y el usuario corregir, mientras que `Failed` son fallos de la extracción.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PdfError {
    /// Antes de lanzar nada: sin `pdftotext`, no es un archivo normal, pasa de 20 MiB o la ruta no
    /// es texto. No se ejecutó nada.
    Refused(&'static str),
    /// `pdftotext` se lanzó y no dio texto útil: códigos 1 y 3, salida vacía o no UTF-8.
    Unusable {
        msg: &'static str,
        exit_code: Option<i32>,
    },
    /// `pdftotext` se lanzó (o se intentó) y no llegó a buen término: no arrancó, plazo agotado,
    /// señal u otro código.
    Failed { msg: String, exit_code: Option<i32> },
    /// El usuario pidió parar mientras corría `pdftotext`.
    Cancelled,
}

impl PdfError {
    /// El texto que ve el modelo, sin depender del tipo que lo envuelva al final. Solo lo usan las
    /// pruebas: el demonio traduce el `PdfError` a `TurnError` y de ahí sale el mensaje.
    #[cfg(test)]
    pub(crate) fn message(&self) -> &str {
        match self {
            PdfError::Refused(msg) | PdfError::Unusable { msg, .. } => msg,
            PdfError::Failed { msg, .. } => msg,
            PdfError::Cancelled => crate::tools::CANCELLED,
        }
    }
}

/// El texto de `fd`, un PDF ya abierto y comprobado con `open_checked` (P1), lanzando `pdftotext`
/// (ADR-61, P1-P10). `real` es la ruta real de ese descriptor.
///
/// Vuelve a calcular el `fstat` del descriptor y exige que sea un archivo normal: `extract` no se
/// fía del tipo que ya miró quien llama.
pub(crate) async fn extract<R: CommandRunner>(
    runner: &R,
    fd: OwnedFd,
    real: &Path,
    cancel: &CancellationToken,
) -> Result<String, PdfError> {
    extract_in(runner, fd, real, &search_dirs(), cancel).await
}

/// Dónde se busca `pdftotext`: `SYSTEM_PATH`.
fn search_dirs() -> Vec<PathBuf> {
    // Las pruebas del turno, dentro del crate, ponen una carpeta con un `pdftotext` que nunca se
    // ejecuta (el *runner* es un doble): la VPS no tiene `poppler-utils`.
    #[cfg(test)]
    if let Some(dirs) = TEST_DIRS.with(|d| d.borrow().clone()) {
        return dirs;
    }
    SYSTEM_PATH.iter().map(PathBuf::from).collect()
}

#[cfg(test)]
thread_local! {
    /// Solo en pruebas: sustituye a `SYSTEM_PATH` en [`search_dirs`] en este hilo. Vale porque las
    /// pruebas del turno corren en el *runtime* de un solo hilo de `#[tokio::test]`: con
    /// `flavor = "multi_thread"` la búsqueda podría caer en otro hilo y no verlo.
    pub(crate) static TEST_DIRS: std::cell::RefCell<Option<Vec<PathBuf>>> =
        const { std::cell::RefCell::new(None) };
}

/// [`extract`], buscando `pdftotext` en `dirs` (como `trash` y `trash_in`). Prueba y real comparten
/// el mismo camino salvo de dónde sale el programa.
// cargo clippy: `fd` se consume para que el descriptor siga vivo mientras el hijo lo necesita.
async fn extract_in<R: CommandRunner>(
    runner: &R,
    fd: OwnedFd,
    real: &Path,
    dirs: &[PathBuf],
    cancel: &CancellationToken,
) -> Result<String, PdfError> {
    // Aún no se lanzó nada: es un rechazo previo, sin fila (el detalle, al registro).
    let st = fstat(&fd).map_err(|e| {
        tracing::warn!("fs.pdf: no se pudo mirar el PDF: {e}");
        PdfError::Refused("No se pudo mirar el PDF")
    })?;
    check_regular(&st)?;
    check_size(&st)?;
    let spec = pdf_spec(real, dirs)?;
    let out = runner.run(spec, cancel).await;
    outcome(&out)
}

/// El `fstat` tiene que decir que es un archivo normal (ni carpeta, ni dispositivo, ni FIFO).
fn check_regular(st: &Stat) -> Result<(), PdfError> {
    match FileType::from_raw_mode(st.st_mode) {
        FileType::RegularFile => Ok(()),
        _ => Err(PdfError::Refused("Eso no es un archivo normal")),
    }
}

/// P2: el paso de tamaño, antes de lanzar nada.
fn check_size(st: &Stat) -> Result<(), PdfError> {
    if st.st_size < 0 || st.st_size as u64 > PDF_MAX_BYTES {
        return Err(PdfError::Refused("El PDF pasa de 20 MiB"));
    }
    Ok(())
}

/// El `pdftotext` fijo: `-q -enc UTF-8 -nopgbrk -l 20 -- <real> -`, con el entorno mínimo y la
/// barrera de `/` (C2).
fn pdf_spec(real: &Path, dirs: &[PathBuf]) -> Result<CmdSpec, PdfError> {
    // Falla cerrado: sin `pdftotext` no hay texto, y no se inventa un respaldo.
    let prog = match find_in_dirs(PDF_PROGRAM, dirs) {
        Ok(found) => found.into_iter().next().ok_or_else(no_pdftotext)?,
        Err(e) => {
            tracing::warn!("fs.pdf: no se pudo buscar pdftotext: {e}");
            return Err(no_pdftotext());
        }
    };
    // El programa resuelto tiene que ser texto: si no, no se lanza.
    let prog = prog
        .to_str()
        .ok_or(PdfError::Refused("no se pudo preparar `pdftotext`"))?
        .to_owned();
    let path = real
        .to_str()
        .ok_or(PdfError::Refused("la ruta del PDF no es texto; no se leyó"))?;
    let env = vec![
        ("PATH".to_owned(), SYSTEM_PATH.join(":")),
        ("LANG".to_owned(), "C.UTF-8".to_owned()),
    ];
    Ok(CmdSpec {
        argv: vec![
            prog,
            "-q".to_owned(),
            "-enc".to_owned(),
            "UTF-8".to_owned(),
            "-nopgbrk".to_owned(),
            "-l".to_owned(),
            PDF_PAGES.to_string(),
            "--".to_owned(),
            // shortcut: pdftotext abre por ruta (R-129); pasar el descriptor por stdin si SEC lo pide
            path.to_owned(),
            "-".to_owned(),
        ],
        arg0: None,
        pipe: Vec::new(),
        env: CmdEnv::Clean(env),
        workdir: PathBuf::from("/"),
        timeout: PDF_TIMEOUT,
        mode: CmdMode::CaptureUpTo(PDF_CAP),
        read_only: vec![PathBuf::from(PDF_READ_ONLY)],
    })
}

/// Lo que se le dice al modelo si no está `pdftotext`.
fn no_pdftotext() -> PdfError {
    PdfError::Refused(
        "Para adjuntar PDF hace falta `pdftotext` (paquete `poppler-utils`); vuelve a ejecutar el instalador",
    )
}

/// Mapea el [`CmdOutput`] en el orden de P5 y limpia el texto (P6).
fn outcome(out: &CmdOutput) -> Result<String, PdfError> {
    // El stderr nunca llega al texto ni a los mensajes: solo su tamaño, al registro.
    if !out.stderr.is_empty() {
        tracing::warn!(
            bytes = out.stderr.len(),
            "fs.pdf: pdftotext escribió en stderr"
        );
    }
    if let Some(e) = &out.launch_error {
        return Err(PdfError::Failed {
            msg: format!("no se pudo lanzar `pdftotext`: {e}"),
            exit_code: None,
        });
    }
    if out.left_running {
        return Err(PdfError::Failed {
            msg: "`pdftotext` no terminó y no se pudo parar; no se leyó el PDF".to_owned(),
            exit_code: out.exit_code,
        });
    }
    if out.cancelled {
        return Err(PdfError::Cancelled);
    }
    if out.timed_out {
        return Err(PdfError::Failed {
            msg: "`pdftotext` tardó más de 15 s; no se leyó el PDF".to_owned(),
            exit_code: out.exit_code,
        });
    }
    if out.signal.is_some() {
        return Err(PdfError::Failed {
            msg: "`pdftotext` terminó por una señal; no se leyó el PDF".to_owned(),
            exit_code: out.exit_code,
        });
    }
    match out.exit_code {
        // 1: no se pudo abrir o leer el PDF.
        Some(1) => Err(PdfError::Unusable {
            msg: "`pdftotext` no pudo leer el PDF; puede estar dañado o protegido",
            exit_code: Some(1),
        }),
        // 3: el PDF no permite copiar el texto (permisos).
        Some(3) => Err(PdfError::Unusable {
            msg: "El PDF no permite copiar su texto",
            exit_code: Some(3),
        }),
        // Otro código distinto de 0.
        Some(code) if code != 0 => Err(PdfError::Failed {
            msg: format!("`pdftotext` falló (código {code}); no se leyó el PDF"),
            exit_code: Some(code),
        }),
        None => Err(PdfError::Failed {
            msg: "`pdftotext` no terminó bien; no se leyó el PDF".to_owned(),
            exit_code: None,
        }),
        Some(_) => text(out),
    }
}

/// El texto ya limpio (P6), o el rechazo si no queda nada legible o no es UTF-8.
fn text(out: &CmdOutput) -> Result<String, PdfError> {
    // Solo se considera recortado si el tope llenó el stdout **y** quedaban datos: un stderr
    // descartado con un stdout corto no es un recorte del texto.
    let raw = &out.stdout;
    let more = raw.len() == PDF_CAP && out.discarded_bytes > 0;
    let len = match std::str::from_utf8(raw) {
        Ok(_) => raw.len(),
        Err(e) if more && e.error_len().is_none() => e.valid_up_to(),
        Err(_) => {
            return Err(PdfError::Unusable {
                msg: "El texto del PDF no es UTF-8 válido; no se leyó",
                exit_code: Some(0),
            });
        }
    };
    let slice = raw.get(..len).unwrap_or(raw);
    let clean = clean_text(slice);
    if clean.trim().is_empty() {
        return Err(PdfError::Unusable {
            msg: "Ese PDF no tiene texto que pueda leer; puede ser escaneado",
            exit_code: Some(0),
        });
    }
    if !more {
        return Ok(clean);
    }
    let total = raw.len().saturating_add(out.discarded_bytes);
    Ok(format!(
        "{clean}\n(recortado: {} KiB de unos {} KiB)",
        PDF_CAP / 1024,
        total.div_ceil(1024)
    ))
}

/// P6: lo que no debe esconderse en el texto (control, bidi y ancho cero) pasa a espacio, salvo
/// `\n` y `\t`, que se conservan.
fn clean_text(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\n' || c == '\t' {
            out.push(c);
        } else if is_unsafe_char(c) {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

    use super::*;
    use crate::exec::RealRunner;
    use rustix::fs::{CWD, Mode, OFlags, openat};
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    /// Doble de prueba de `CommandRunner`: registra cada `CmdSpec` y su token, y devuelve las salidas
    /// programadas. Una copia del original de `tests/common`, para poder usarlo desde el crate.
    #[derive(Clone, Default)]
    struct Fake {
        queue: Arc<Mutex<std::collections::VecDeque<CmdOutput>>>,
        calls: Arc<Mutex<Vec<CmdSpec>>>,
        /// El token de cada llamada, para comprobar que llega **el mismo** que se pasó.
        tokens: Arc<Mutex<Vec<CancellationToken>>>,
    }

    impl Fake {
        fn new(outputs: Vec<CmdOutput>) -> Fake {
            Fake {
                queue: Arc::new(Mutex::new(outputs.into())),
                calls: Arc::default(),
                tokens: Arc::default(),
            }
        }

        /// Salida con ese `stdout` y código 0, sin errores.
        fn ok(stdout: &[u8]) -> CmdOutput {
            CmdOutput {
                stdout: stdout.to_vec(),
                ..empty()
            }
        }

        fn calls(&self) -> Vec<CmdSpec> {
            self.calls.lock().expect("registro envenenado").clone()
        }

        fn token(&self, i: usize) -> CancellationToken {
            self.tokens.lock().expect("tokens envenenados")[i].clone()
        }
    }

    impl CommandRunner for Fake {
        async fn run(&self, spec: CmdSpec, cancel: &CancellationToken) -> CmdOutput {
            self.calls.lock().expect("registro envenenado").push(spec);
            self.tokens
                .lock()
                .expect("tokens envenenados")
                .push(cancel.clone());
            self.queue
                .lock()
                .expect("cola envenenada")
                .pop_front()
                .unwrap_or_else(|| CmdOutput {
                    launch_error: Some("cola vacía".to_owned()),
                    ..empty()
                })
        }
    }

    fn empty() -> CmdOutput {
        CmdOutput {
            stdout: Vec::new(),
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

    /// Un PDF de mentira: existe en el disco para poder abrirlo, pero su contenido no se mira
    /// (`pdftotext` es el doble).
    struct Fx {
        _tmp: TempDir,
    }

    fn fx() -> (Fx, OwnedFd, PathBuf) {
        let tmp = TempDir::new().expect("TempDir");
        let path = tmp.path().join("doc.pdf");
        let mut f = std::fs::File::create(&path).expect("crear pdf");
        f.write_all(b"%PDF-1.7\n").expect("escribir pdf");
        let fd =
            openat(CWD, &path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()).expect("abrir pdf");
        (Fx { _tmp: tmp }, fd, path)
    }

    /// Una carpeta con un `pdftotext` de mentira: `find_in_dirs` solo mira que exista y no sea una
    /// carpeta, no lo ejecuta (el doble de `CommandRunner` es quien contesta).
    fn bin() -> (TempDir, Vec<PathBuf>) {
        let tmp = TempDir::new().expect("TempDir");
        std::fs::write(tmp.path().join(PDF_PROGRAM), b"#!/bin/sh\n").expect("bin");
        let dirs = vec![tmp.path().to_path_buf()];
        (tmp, dirs)
    }

    /// Una carpeta **sin** `pdftotext`: la búsqueda no encuentra nada.
    fn empty_dirs() -> (TempDir, Vec<PathBuf>) {
        let tmp = TempDir::new().expect("TempDir");
        let dirs = vec![tmp.path().to_path_buf()];
        (tmp, dirs)
    }

    /// `extract` con el doble, usando el descriptor de un PDF real de mentira.
    async fn go(fake: &Fake, fd: OwnedFd, real: &Path) -> Result<String, PdfError> {
        let (_bin, dirs) = bin();
        extract_in(fake, fd, real, &dirs, &CancellationToken::new()).await
    }

    /// El argv esperado, con el programa resuelto que se le pase.
    fn argv(prog: &str, real: &str) -> Vec<String> {
        [
            prog, "-q", "-enc", "UTF-8", "-nopgbrk", "-l", "20", "--", real, "-",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
    }

    // ---- ALTO (pr-test-analyzer): sin `pdftotext` el rechazo es exacto y no se lanza nada ----

    #[tokio::test]
    async fn pdf_without_pdftotext_refuses_exactly_and_never_runs() {
        let (_t, fd, path) = fx();
        let fake = Fake::new(vec![Fake::ok(b"no deberia llegar")]);
        let (_bin, dirs) = empty_dirs();
        let err = extract_in(&fake, fd, &path, &dirs, &CancellationToken::new())
            .await
            .expect_err("sin pdftotext debía rechazar");
        assert_eq!(
            err,
            PdfError::Refused(
                "Para adjuntar PDF hace falta `pdftotext` (paquete `poppler-utils`); vuelve a ejecutar el instalador"
            )
        );
        assert!(
            fake.calls().is_empty(),
            "sin pdftotext no debía lanzarse el runner"
        );
    }

    // ---- P4: el argv ----

    #[tokio::test]
    async fn pdf_argv_is_exact_with_double_dash_before_the_real_path() {
        let (_t, fd, path) = fx();
        let fake = Fake::new(vec![Fake::ok(b"hola")]);
        let out = go(&fake, fd, &path).await.expect("debía leer");
        assert_eq!(out, "hola");
        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        let prog = calls[0].argv.first().expect("argv[0]").clone();
        assert!(prog.ends_with(PDF_PROGRAM), "programa: {prog}");
        assert_eq!(calls[0].argv, argv(&prog, path.to_str().expect("utf8")));
    }

    #[tokio::test]
    async fn pdf_path_with_spaces_or_leading_dash_is_one_argument() {
        let (_t, fd, _) = fx();
        let fake = Fake::new(vec![Fake::ok(b"x")]);
        let weird = PathBuf::from("/home/x/mi archivo -raro.pdf");
        go(&fake, fd, &weird).await.expect("debía leer");
        let calls = fake.calls();
        // El `--` va justo antes: la ruta no se confunde con una opción, aunque empiece por guion.
        let argv = &calls[0].argv;
        let dash = argv.iter().position(|a| a == "--").expect("`--`");
        assert_eq!(argv.get(dash + 1).map(String::as_str), weird.to_str());
        assert_eq!(argv.last().map(String::as_str), Some("-"));
    }

    #[tokio::test]
    async fn pdf_env_is_clean_workdir_is_root_and_barrier_is_set() {
        let (_t, fd, path) = fx();
        let fake = Fake::new(vec![Fake::ok(b"hola")]);
        go(&fake, fd, &path).await.expect("debía leer");
        let spec = &fake.calls()[0];
        let CmdEnv::Clean(vars) = &spec.env;
        assert_eq!(
            vars,
            &vec![
                ("PATH".to_owned(), SYSTEM_PATH.join(":")),
                ("LANG".to_owned(), "C.UTF-8".to_owned()),
            ]
        );
        assert_eq!(spec.workdir, PathBuf::from("/"));
        // El valor literal, no `PDF_READ_ONLY`: así la aserción no se autoengaña si cambia la constante.
        assert_eq!(spec.read_only, vec![PathBuf::from("/")]);
        assert_eq!(spec.timeout, PDF_TIMEOUT);
        assert_eq!(spec.mode, CmdMode::CaptureUpTo(PDF_CAP));
        assert!(spec.pipe.is_empty(), "sin tubería");
        assert_eq!(spec.arg0, None);
    }

    // ---- P5: el orden de los resultados ----

    /// El caso de la tabla: la salida del doble y el error exacto que debe producir (`None` si la
    /// salida es válida y se espera texto).
    fn case(out: CmdOutput, expected: PdfError) -> (CmdOutput, Option<PdfError>) {
        (out, Some(expected))
    }

    #[tokio::test]
    async fn pdf_outcomes_map_in_cmdoutput_order() {
        let cases: Vec<(CmdOutput, Option<PdfError>)> = vec![
            // launch_error gana a todo lo demás.
            case(
                CmdOutput {
                    launch_error: Some("sin PID".to_owned()),
                    cancelled: true,
                    timed_out: true,
                    ..empty()
                },
                PdfError::Failed {
                    msg: "no se pudo lanzar `pdftotext`: sin PID".to_owned(),
                    exit_code: None,
                },
            ),
            // left_running gana a cancelled y a timed_out.
            case(
                CmdOutput {
                    left_running: true,
                    cancelled: true,
                    exit_code: None,
                    ..empty()
                },
                PdfError::Failed {
                    msg: "`pdftotext` no terminó y no se pudo parar; no se leyó el PDF".to_owned(),
                    exit_code: None,
                },
            ),
            // cancelled gana a timed_out.
            case(
                CmdOutput {
                    cancelled: true,
                    timed_out: true,
                    exit_code: None,
                    ..empty()
                },
                PdfError::Cancelled,
            ),
            case(
                CmdOutput {
                    timed_out: true,
                    exit_code: None,
                    ..empty()
                },
                PdfError::Failed {
                    msg: "`pdftotext` tardó más de 15 s; no se leyó el PDF".to_owned(),
                    exit_code: None,
                },
            ),
            // La señal gana al código de salida.
            case(
                CmdOutput {
                    signal: Some(9),
                    exit_code: Some(0),
                    ..empty()
                },
                PdfError::Failed {
                    msg: "`pdftotext` terminó por una señal; no se leyó el PDF".to_owned(),
                    exit_code: Some(0),
                },
            ),
            // Código 1: no pudo leer el PDF (rechazo, no fallo de extracción).
            case(
                CmdOutput {
                    exit_code: Some(1),
                    ..empty()
                },
                PdfError::Unusable {
                    msg: "`pdftotext` no pudo leer el PDF; puede estar dañado o protegido",
                    exit_code: Some(1),
                },
            ),
            // Código 3: permisos (rechazo).
            case(
                CmdOutput {
                    exit_code: Some(3),
                    ..empty()
                },
                PdfError::Unusable {
                    msg: "El PDF no permite copiar su texto",
                    exit_code: Some(3),
                },
            ),
            // Otro código: fallo, con el código guardado.
            case(
                CmdOutput {
                    exit_code: Some(99),
                    ..empty()
                },
                PdfError::Failed {
                    msg: "`pdftotext` falló (código 99); no se leyó el PDF".to_owned(),
                    exit_code: Some(99),
                },
            ),
            // Código 0 con texto: se lee.
            (
                CmdOutput {
                    exit_code: Some(0),
                    stdout: b"hola".to_vec(),
                    ..empty()
                },
                None,
            ),
        ];
        for (i, (out, expected)) in cases.into_iter().enumerate() {
            let (_t, fd, path) = fx();
            let fake = Fake::new(vec![out]);
            let got = go(&fake, fd, &path).await;
            match expected {
                None => assert_eq!(got.expect("debía leer"), "hola", "caso {i}"),
                Some(expected) => {
                    let err = got.expect_err("caso {i}: debía fallar");
                    assert_eq!(err, expected, "caso {i}");
                }
            }
        }
    }

    #[tokio::test]
    async fn pdf_cancel_token_is_the_one_passed_in() {
        let (_t, fd, path) = fx();
        let fake = Fake::new(vec![Fake::ok(b"x")]);
        let cancel = CancellationToken::new();
        let (_bin, dirs) = bin();
        // El token llega igual aunque la extracción acabe con texto: se espera `Ok`.
        extract_in(&fake, fd, &path, &dirs, &cancel)
            .await
            .expect("debía leer");
        // El doble recibe el mismo token: cancelarlo desde fuera y ver que lo nota.
        let got = fake.token(0);
        assert!(!got.is_cancelled(), "todavía no se canceló");
        cancel.cancel();
        assert!(
            got.is_cancelled(),
            "el doble debía notar la cancelación del mismo token"
        );
    }

    // ---- P6: el texto ----

    #[tokio::test]
    async fn pdf_empty_or_blank_output_is_refused_as_scanned() {
        for content in [b"".as_slice(), b"   \n\t  "] {
            let (_t, fd, path) = fx();
            let fake = Fake::new(vec![Fake::ok(content)]);
            let err = go(&fake, fd, &path).await.expect_err("debía rechazar");
            assert_eq!(
                err,
                PdfError::Unusable {
                    msg: "Ese PDF no tiene texto que pueda leer; puede ser escaneado",
                    exit_code: Some(0),
                }
            );
        }
    }

    #[tokio::test]
    async fn pdf_output_over_32_kib_is_cut_on_a_char_boundary_and_says_so() {
        let (_t, fd, path) = fx();
        // El tope parte un carácter multibyte: los primeros bytes de "é" (0xC3) quedan al final y
        // el resto se descartó. El corte debe caer en el límite de carácter, no a mitad de "é".
        let mut stdout = "a".repeat(PDF_CAP - 1);
        stdout.push('é');
        let mut raw = stdout.into_bytes();
        raw.pop(); // "é" queda partido: solo su primer byte
        assert_eq!(raw.len(), PDF_CAP);
        let fake = Fake::new(vec![CmdOutput {
            discarded_bytes: 5 * 1024,
            ..Fake::ok(&raw)
        }]);
        let out = go(&fake, fd, &path).await.expect("debía leer");
        assert!(out.contains("recortado: 32 KiB"), "{out}");
        // El texto queda sin el carácter partido: solo las "a".
        let body = out.lines().next().expect("primera línea");
        assert_eq!(body, "a".repeat(PDF_CAP - 1));
    }

    #[tokio::test]
    async fn pdf_valid_utf8_over_cap_is_kept_whole_and_says_so() {
        let (_t, fd, path) = fx();
        // UTF-8 válido de 32 KiB con datos descartados: no hay nada que recortar del texto.
        let stdout = "a".repeat(PDF_CAP);
        let fake = Fake::new(vec![CmdOutput {
            discarded_bytes: 5 * 1024,
            ..Fake::ok(stdout.as_bytes())
        }]);
        let out = go(&fake, fd, &path).await.expect("debía leer");
        assert!(out.contains("recortado: 32 KiB"), "{out}");
        assert!(out.starts_with(&stdout));
    }

    /// MEDIO 3: con el stdout corto, un stderr descartado **no** es un recorte del texto.
    #[tokio::test]
    async fn pdf_short_stdout_with_discarded_bytes_is_not_flagged_as_cut() {
        let (_t, fd, path) = fx();
        let fake = Fake::new(vec![CmdOutput {
            stderr: vec![b'e'; 4 * 1024],
            discarded_bytes: 4 * 1024,
            ..Fake::ok(b"texto corto")
        }]);
        let out = go(&fake, fd, &path).await.expect("debía leer");
        assert_eq!(out, "texto corto");
        assert!(!out.contains("recortado"), "{out}");
    }

    #[tokio::test]
    async fn pdf_control_and_bidi_chars_become_spaces_keeping_newlines_and_tabs() {
        let (_t, fd, path) = fx();
        // Incluye un ancho cero U+200B: `is_unsafe_char` lo tacha igual que los control y bidi.
        let raw = "linea1\n\tlinea2\u{202E}fin\u{0007}x\u{200B}y"
            .as_bytes()
            .to_vec();
        let fake = Fake::new(vec![Fake::ok(&raw)]);
        let out = go(&fake, fd, &path).await.expect("debía leer");
        assert_eq!(out, "linea1\n\tlinea2 fin x y");
    }

    #[tokio::test]
    async fn pdf_invalid_utf8_is_refused() {
        let (_t, fd, path) = fx();
        let fake = Fake::new(vec![Fake::ok(&[0xff, 0xfe, b'x'])]);
        let err = go(&fake, fd, &path).await.expect_err("debía rechazar");
        assert_eq!(
            err,
            PdfError::Unusable {
                msg: "El texto del PDF no es UTF-8 válido; no se leyó",
                exit_code: Some(0),
            }
        );
    }

    #[tokio::test]
    async fn pdf_stderr_never_reaches_the_text() {
        let (_t, fd, path) = fx();
        let fake = Fake::new(vec![CmdOutput {
            stderr: b"/home/x/.ssh/id_ed25519: error secreto".to_vec(),
            ..Fake::ok(b"texto bueno")
        }]);
        let out = go(&fake, fd, &path).await.expect("debía leer");
        assert_eq!(out, "texto bueno");
        assert!(!out.contains("secreto"));
    }

    /// MEDIO 12: el stderr no asoma tampoco en los mensajes de error (códigos 1 y 99, launch_error).
    #[tokio::test]
    async fn pdf_stderr_never_reaches_error_messages() {
        let secret = b"/home/x/.ssh/id_ed25519: error secreto".to_vec();
        let cases = vec![
            CmdOutput {
                exit_code: Some(1),
                stderr: secret.clone(),
                ..empty()
            },
            CmdOutput {
                exit_code: Some(99),
                stderr: secret.clone(),
                ..empty()
            },
            CmdOutput {
                launch_error: Some("sin PID".to_owned()),
                stderr: secret,
                ..empty()
            },
        ];
        for (i, out) in cases.into_iter().enumerate() {
            let (_t, fd, path) = fx();
            let fake = Fake::new(vec![out]);
            let err = go(&fake, fd, &path).await.expect_err("debía fallar");
            assert!(
                !err.message().contains("secreto"),
                "caso {i}: {}",
                err.message()
            );
            assert!(
                !err.message().contains(".ssh"),
                "caso {i}: {}",
                err.message()
            );
        }
    }

    // ---- P1/P2: el tipo y el tamaño, antes de lanzar ----

    /// MEDIO 1: un descriptor que no es archivo normal se rechaza sin lanzar nada.
    #[tokio::test]
    async fn pdf_non_regular_fd_is_refused_before_launching() {
        let tmp = TempDir::new().expect("TempDir");
        // Un descriptor de carpeta: existe, pero no es un archivo normal.
        let fd = openat(
            CWD,
            tmp.path(),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY,
            Mode::empty(),
        )
        .expect("abrir carpeta");
        let fake = Fake::new(vec![Fake::ok(b"x")]);
        let real = PathBuf::from("/tmp/noes.pdf");
        let (_bin, dirs) = bin();
        let err = extract_in(&fake, fd, &real, &dirs, &CancellationToken::new())
            .await
            .expect_err("una carpeta no es un PDF");
        assert_eq!(err, PdfError::Refused("Eso no es un archivo normal"));
        assert!(fake.calls().is_empty(), "no debía lanzarse nada");
    }

    /// MEDIO 15: justo 20 MiB pasa; 20 MiB + 1 byte no (con un archivo de verdad y su `fstat`).
    #[tokio::test]
    async fn pdf_size_boundary_is_20_mib() {
        // Justo 20 MiB: pasa el tope y se llega a lanzar el doble.
        let tmp = TempDir::new().expect("TempDir");
        let ok_path = tmp.path().join("ok.pdf");
        std::fs::File::create(&ok_path)
            .expect("crear")
            .set_len(PDF_MAX_BYTES)
            .expect("set_len 20 MiB");
        let fd = openat(
            CWD,
            &ok_path,
            OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .expect("abrir");
        let fake = Fake::new(vec![Fake::ok(b"hola")]);
        go(&fake, fd, &ok_path)
            .await
            .expect("justo 20 MiB debe pasar");

        // 20 MiB + 1: se rechaza antes de lanzar.
        let big_path = tmp.path().join("grande.pdf");
        std::fs::File::create(&big_path)
            .expect("crear")
            .set_len(PDF_MAX_BYTES + 1)
            .expect("set_len 20 MiB + 1");
        let fd = openat(
            CWD,
            &big_path,
            OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .expect("abrir");
        let fake = Fake::new(Vec::new());
        let err = go(&fake, fd, &big_path)
            .await
            .expect_err("20 MiB + 1 debe rechazarse");
        assert_eq!(err, PdfError::Refused("El PDF pasa de 20 MiB"));
        assert!(fake.calls().is_empty(), "no debía lanzarse nada");
    }

    // ---- La cancelación ----

    #[tokio::test]
    async fn cancel_during_pdftotext_is_cancelled() {
        let (_t, fd, path) = fx();
        let fake = Fake::new(vec![CmdOutput {
            cancelled: true,
            exit_code: None,
            ..empty()
        }]);
        let cancel = CancellationToken::new();
        let (_bin, dirs) = bin();
        let err = extract_in(&fake, fd, &path, &dirs, &cancel)
            .await
            .expect_err("debía cancelarse");
        assert_eq!(err, PdfError::Cancelled);
        assert_eq!(err.message(), crate::tools::CANCELLED);
    }

    // ---- C2: la barrera de `/` es real (Landlock de verdad, sin `pdftotext`) ----

    /// La barrera que usa `pdf_spec` (C2: `read_only: ["/"]`) con `RealRunner` de verdad: el hijo
    /// no puede escribir **en ninguna parte** y un `echo` a stdout sí llega.
    ///
    /// No depende de `pdftotext`: toma el `CmdSpec` que construye `pdf_spec` y solo cambia el
    /// programa por un `sh -c` (mismo `read_only`, misma barrera, mismo `CmdEnv::Clean`). Si no hay
    /// Landlock ABI >= 3, la prueba **falla cerrado** y lo dice; solo `DAYANA_SKIP_LANDLOCK=1` la
    /// salta, como en `tests/barrier.rs`.
    #[tokio::test]
    async fn pdf_read_only_barrier_denies_writes_everywhere() {
        if !landlock_ready() {
            return;
        }
        let tmp = TempDir::new().expect("TempDir");
        let root = tmp.path().canonicalize().expect("canonicalize");
        // Un `$HOME` de mentira con las carpetas que protegemos en la vida real.
        let home = root.join("home");
        for d in ["Documentos", ".ssh"] {
            std::fs::create_dir_all(home.join(d)).expect("carpeta");
        }
        std::fs::write(home.join("f.txt"), "uno\n").expect("f.txt");
        std::fs::write(home.join(".ssh/id_ed25519"), "clave\n").expect("clave");

        // El mismo `CmdSpec` que `pdf_spec`, cambiando el programa por `sh -c` para el guion.
        let (_bin, dirs) = bin();
        let spec = |script: &str| {
            let mut spec = pdf_spec(Path::new("/dev/null"), &dirs).expect("spec");
            spec.argv = vec!["/usr/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()];
            spec.env = CmdEnv::Clean(vec![
                ("HOME".to_owned(), home.to_string_lossy().into_owned()),
                ("PATH".to_owned(), SYSTEM_PATH.join(":")),
                ("LANG".to_owned(), "C.UTF-8".to_owned()),
            ]);
            spec
        };

        // 1) Escrituras que deben fallar en todos los sitios: `$HOME`, `$HOME/Documentos` y `$HOME/.ssh`.
        for (i, target) in [
            "$HOME/nuevo.txt",
            "$HOME/Documentos/nuevo.txt",
            "$HOME/.ssh/nuevo.txt",
        ]
        .iter()
        .enumerate()
        {
            let script = format!(r#"echo x > {target}"#);
            let out = RealRunner
                .run(spec(&script), &CancellationToken::new())
                .await;
            assert!(
                out.launch_error.is_none(),
                "caso {i}: {:?}",
                out.launch_error
            );
            assert_ne!(
                out.exit_code,
                Some(0),
                "caso {i}: la escritura debía fallar: {script}"
            );
        }
        // Nada se creó.
        for f in [
            home.join("nuevo.txt"),
            home.join("Documentos/nuevo.txt"),
            home.join(".ssh/nuevo.txt"),
        ] {
            assert!(!f.exists(), "no debía existir {}", f.display());
        }
        // La clave sigue igual byte a byte.
        assert_eq!(
            std::fs::read_to_string(home.join(".ssh/id_ed25519")).expect("clave"),
            "clave\n"
        );

        // 2) Lo de solo lectura y la salida normal siguen funcionando: `echo` a stdout llega.
        let out = RealRunner
            .run(
                spec(r#"echo hola && cat "$HOME/f.txt""#),
                &CancellationToken::new(),
            )
            .await;
        assert!(out.launch_error.is_none(), "{:?}", out.launch_error);
        assert_eq!(
            out.exit_code,
            Some(0),
            "{:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "hola\nuno\n");

        // 3) Borrar tampoco: `rm` de la clave debe fallar y la clave seguir ahí.
        let script = r#"rm "$HOME/.ssh/id_ed25519""#;
        let out = RealRunner
            .run(spec(script), &CancellationToken::new())
            .await;
        assert_ne!(out.exit_code, Some(0), "rm debía fallar");
        assert!(home.join(".ssh/id_ed25519").exists(), "la clave se borró");
    }

    /// `true` si hay Landlock con ABI >= 3 (núcleo >= 6.2 y módulo activo). Si no, **falla**,
    /// salvo con `DAYANA_SKIP_LANDLOCK=1`: entonces avisa y devuelve `false`. Misma regla que
    /// `crates/dayana/tests/barrier.rs`, para que C2 no se salte en silencio.
    fn landlock_ready() -> bool {
        let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        let mut nums = release
            .split(['.', '-', '+'])
            .map(|n| n.parse::<u32>().ok());
        let kernel_ok = match (nums.next().flatten(), nums.next().flatten()) {
            (Some(major), Some(minor)) => (major, minor) >= (6, 2),
            _ => false,
        };
        let lsm = std::fs::read_to_string("/sys/kernel/security/lsm").unwrap_or_default();
        if kernel_ok && lsm.contains("landlock") {
            return true;
        }
        assert!(
            std::env::var("DAYANA_SKIP_LANDLOCK").as_deref() == Ok("1"),
            "sin Landlock ABI >= 3 (núcleo {release:?}, lsm {lsm:?}); con DAYANA_SKIP_LANDLOCK=1 se salta"
        );
        eprintln!("AVISO: sin Landlock ABI >= 3; se salta la prueba por DAYANA_SKIP_LANDLOCK=1");
        false
    }

    // ---- C1: el `pdftotext` real (se salta sin el binario) ----

    /// El `pdftotext` de verdad. Con `poppler-utils` instalado y `DAYANA_TEST_PDFTOTEXT=1`, se
    /// ejecuta contra un PDF de mentira: el programa arranca y falla **por el PDF** (código 1), no
    /// por el argv ni por la barrera. Se exige el mensaje exacto del código 1.
    #[tokio::test]
    #[ignore = "necesita `pdftotext` (poppler-utils)"]
    async fn pdf_real_pdftotext_runs_the_exact_argv() {
        if std::env::var("DAYANA_TEST_PDFTOTEXT").as_deref() != Ok("1") {
            return;
        }
        let (_t, fd, path) = fx();
        let got = extract(&RealRunner, fd, &path, &CancellationToken::new()).await;
        let err = got.expect_err("un PDF falso no debe dar texto");
        // El PDF de mentira no es un PDF: `pdftotext` da código 1. Se exige ese mensaje exacto, para
        // no confundirlo con un fallo de la barrera o del lanzamiento.
        assert_eq!(
            err,
            PdfError::Unusable {
                msg: "`pdftotext` no pudo leer el PDF; puede estar dañado o protegido",
                exit_code: Some(1),
            }
        );
    }
}
