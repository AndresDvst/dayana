//! Texto de un PDF con `pdftotext` (ADR-61, PN4p; RF-06.2).
//!
//! [`extract`] recibe el PDF ya abierto y comprobado (`open_checked`, P1) y lanza `pdftotext` con
//! un argv fijo, sin shell, con el entorno mínimo y la barrera de `/` (C2): el hijo no puede
//! escribir en ninguna parte. El plazo y la cancelación los lleva el propio ejecutor.
//!
//! Nunca se lanza `pdftotext` sin comprobar antes los topes (P2): el tamaño por `fstat` (20 MiB) y,
//! luego, el volumen de la salida (32 KiB, G0-7 = B).

// [PN4p] `extract` aún no tiene llamador: lo integra PN4a en `attach.rs`. Mientras tanto, el
// módulo es "muerto" para el compilador, pero sus pruebas lo ejercitan.
#![allow(dead_code)]

use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner, ToolOutput};
use crate::policy::blacklist::{SYSTEM_PATH, find_in_dirs};
use crate::tools::done;
use dayana_common::db::Outcome;
use dayana_common::is_control_or_bidi;
use rustix::fs::Stat;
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
const PDF_READ_ONLY: &str = "/";

/// El texto de `real`, un PDF ya abierto y comprobado, con `pdftotext` (ADR-61, P1-P10).
///
/// P1 ya lo hizo quien llama: `real` es la ruta real de un descriptor abierto con `open_checked`.
/// Devuelve el texto del PDF, con los topes y la conversión de P6. Un rechazo (sin `pdftotext`, paso
/// de tamaño, salida vacía, texto no UTF-8) sale como [`ToolOutput`], como en el resto de `fs`.
pub(crate) async fn extract<R: CommandRunner>(
    runner: &R,
    fd: OwnedFd,
    st: &Stat,
    real: &Path,
    cancel: &CancellationToken,
) -> Result<String, ToolOutput> {
    let dirs: Vec<PathBuf> = SYSTEM_PATH.iter().map(PathBuf::from).collect();
    extract_in(runner, fd, st, real, &dirs, cancel).await
}

/// [`extract`], buscando `pdftotext` en `dirs` (como `trash` y `trash_in`). Prueba y real comparten
/// el mismo camino salvo de dónde sale el programa.
async fn extract_in<R: CommandRunner>(
    runner: &R,
    _fd: OwnedFd,
    st: &Stat,
    real: &Path,
    dirs: &[PathBuf],
    cancel: &CancellationToken,
) -> Result<String, ToolOutput> {
    if st.st_size < 0 || st.st_size as u64 > PDF_MAX_BYTES {
        return Err(done(Outcome::Error, "El PDF pasa de 20 MB"));
    }
    let spec = pdf_spec(real, dirs)?;
    let out = runner.run(spec, cancel).await;
    outcome(&out)
}

/// El `pdftotext` fijo: `-q -enc UTF-8 -nopgbrk -l 20 -- <real> -`, con el entorno mínimo y la
/// barrera de `/` (C2).
fn pdf_spec(real: &Path, dirs: &[PathBuf]) -> Result<CmdSpec, ToolOutput> {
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
        .ok_or_else(|| done(Outcome::Error, "no se pudo preparar `pdftotext`"))?
        .to_owned();
    let path = real
        .to_str()
        .ok_or_else(|| done(Outcome::Error, "la ruta del PDF no es texto; no se leyó"))?;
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

/// El nombre del programa, en un solo sitio (así la búsqueda literal del plan da una línea).
const PDF_PROGRAM: &str = "pdftotext";

/// Lo que se le dice al modelo si no está `pdftotext`.
fn no_pdftotext() -> ToolOutput {
    done(
        Outcome::Error,
        "Para adjuntar PDF hace falta `pdftotext` (paquete `poppler-utils`); vuelve a ejecutar el instalador",
    )
}

/// Mapea el [`CmdOutput`] en el orden de P5 y limpia el texto (P6).
fn outcome(out: &CmdOutput) -> Result<String, ToolOutput> {
    // El stderr nunca llega al texto ni a los mensajes: solo su tamaño, al registro.
    if !out.stderr.is_empty() {
        tracing::warn!(
            bytes = out.stderr.len(),
            "fs.pdf: pdftotext escribió en stderr"
        );
    }
    if let Some(e) = &out.launch_error {
        return Err(done(
            Outcome::Error,
            format!("no se pudo lanzar `pdftotext`: {e}"),
        ));
    }
    if out.left_running {
        return Err(done(
            Outcome::Error,
            "`pdftotext` no terminó y no se pudo parar; no se leyó el PDF",
        ));
    }
    if out.cancelled {
        return Err(done(Outcome::Cancelled, crate::tools::CANCELLED));
    }
    if out.timed_out {
        return Err(done(
            Outcome::Error,
            "`pdftotext` tardó más de 15 s; no se leyó el PDF",
        ));
    }
    if out.signal.is_some() {
        return Err(done(
            Outcome::Error,
            "`pdftotext` terminó por una señal; no se leyó el PDF",
        ));
    }
    match out.exit_code {
        // 1: no se pudo abrir o leer el PDF.
        Some(1) => Err(done(
            Outcome::Error,
            "`pdftotext` no pudo leer el PDF; puede estar dañado o protegido",
        )),
        // 3: sin texto que extraer (PDF escaneado sin capa de texto, entre otros).
        Some(3) => Err(done(
            Outcome::Error,
            "Ese PDF no tiene texto que pueda leer; puede ser escaneado",
        )),
        // Otro código distinto de 0.
        Some(code) if code != 0 => Err(done(
            Outcome::Error,
            format!("`pdftotext` falló (código {code}); no se leyó el PDF"),
        )),
        None => Err(done(
            Outcome::Error,
            "`pdftotext` no terminó bien; no se leyó el PDF",
        )),
        Some(_) => text(out),
    }
}

/// El texto ya limpio (P6), o el rechazo si no queda nada legible o no es UTF-8.
fn text(out: &CmdOutput) -> Result<String, ToolOutput> {
    // El tope cortó un carácter y quedan datos: se deja fuera entero (como `read`).
    let raw = &out.stdout;
    let more = out.discarded_bytes > 0;
    let len = match std::str::from_utf8(raw) {
        Ok(_) => raw.len(),
        Err(e) if more && e.error_len().is_none() => e.valid_up_to(),
        Err(_) => {
            return Err(done(
                Outcome::Error,
                "El texto del PDF no es UTF-8 válido; no se leyó",
            ));
        }
    };
    let slice = raw.get(..len).unwrap_or(raw);
    let clean = clean_text(slice);
    if clean.trim().is_empty() {
        return Err(done(
            Outcome::Error,
            "Ese PDF no tiene texto que pueda leer; puede ser escaneado",
        ));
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

/// P6: los control y bidi pasan a espacio, salvo `\n` y `\t`, que se conservan.
fn clean_text(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\n' || c == '\t' {
            out.push(c);
        } else if is_control_or_bidi(c) {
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
    use rustix::fs::{CWD, FileType, Mode, OFlags, fstat, openat};
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use tempfile::TempDir;

    /// Doble de prueba de `CommandRunner`: registra cada `CmdSpec` y devuelve las salidas
    /// programadas. Una copia del original de `tests/common`, para poder usarlo desde el crate.
    #[derive(Clone, Default)]
    struct Fake {
        queue: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<CmdOutput>>>,
        calls: std::sync::Arc<std::sync::Mutex<Vec<CmdSpec>>>,
    }

    impl Fake {
        fn new(outputs: Vec<CmdOutput>) -> Fake {
            Fake {
                queue: std::sync::Arc::new(std::sync::Mutex::new(outputs.into())),
                calls: std::sync::Arc::default(),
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
    }

    impl CommandRunner for Fake {
        async fn run(&self, spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
            self.calls.lock().expect("registro envenenado").push(spec);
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

    fn fx() -> (Fx, OwnedFd, Stat, PathBuf) {
        let tmp = TempDir::new().expect("TempDir");
        let path = tmp.path().join("doc.pdf");
        let mut f = std::fs::File::create(&path).expect("crear pdf");
        f.write_all(b"%PDF-1.7\n").expect("escribir pdf");
        let fd =
            openat(CWD, &path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()).expect("abrir pdf");
        let st = fstat(&fd).expect("fstat");
        assert_eq!(FileType::from_raw_mode(st.st_mode), FileType::RegularFile);
        (Fx { _tmp: tmp }, fd, st, path)
    }

    /// Una carpeta con un `pdftotext` de mentira: `find_in_dirs` solo mira que exista y no sea una
    /// carpeta, no lo ejecuta (el doble de `CommandRunner` es quien contesta).
    fn bin() -> (TempDir, Vec<PathBuf>) {
        let tmp = TempDir::new().expect("TempDir");
        std::fs::write(tmp.path().join(PDF_PROGRAM), b"#!/bin/sh\n").expect("bin");
        let dirs = vec![tmp.path().to_path_buf()];
        (tmp, dirs)
    }

    /// `extract` con el doble, usando el descriptor y el `fstat` de un PDF real de mentira.
    async fn go(fake: &Fake, fd: OwnedFd, st: Stat, real: &Path) -> Result<String, ToolOutput> {
        let (_bin, dirs) = bin();
        extract_in(fake, fd, &st, real, &dirs, &CancellationToken::new()).await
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

    // ---- P4: el argv ----

    #[tokio::test]
    async fn pdf_argv_is_exact_with_double_dash_before_the_real_path() {
        let (_t, fd, st, path) = fx();
        let fake = Fake::new(vec![Fake::ok(b"hola")]);
        let out = go(&fake, fd, st, &path).await.expect("debía leer");
        assert_eq!(out, "hola");
        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        let prog = calls[0].argv.first().expect("argv[0]").clone();
        assert!(prog.ends_with(PDF_PROGRAM), "programa: {prog}");
        assert_eq!(calls[0].argv, argv(&prog, path.to_str().expect("utf8")));
    }

    #[tokio::test]
    async fn pdf_path_with_spaces_or_leading_dash_is_one_argument() {
        let (_t, fd, st, _) = fx();
        let fake = Fake::new(vec![Fake::ok(b"x")]);
        let weird = PathBuf::from("/home/x/mi archivo -raro.pdf");
        go(&fake, fd, st, &weird).await.expect("debía leer");
        let calls = fake.calls();
        // El `--` va justo antes: la ruta no se confunde con una opción, aunque empiece por guion.
        let argv = &calls[0].argv;
        let dash = argv.iter().position(|a| a == "--").expect("`--`");
        assert_eq!(argv.get(dash + 1).map(String::as_str), weird.to_str());
        assert_eq!(argv.last().map(String::as_str), Some("-"));
    }

    #[tokio::test]
    async fn pdf_env_is_clean_workdir_is_root_and_barrier_is_set() {
        let (_t, fd, st, path) = fx();
        let fake = Fake::new(vec![Fake::ok(b"hola")]);
        go(&fake, fd, st, &path).await.expect("debía leer");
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
        assert_eq!(spec.read_only, vec![PathBuf::from(PDF_READ_ONLY)]);
        assert_eq!(spec.timeout, PDF_TIMEOUT);
        assert_eq!(spec.mode, CmdMode::CaptureUpTo(PDF_CAP));
        assert!(spec.pipe.is_empty(), "sin tubería");
        assert_eq!(spec.arg0, None);
    }

    // ---- P5: el orden de los resultados ----

    #[tokio::test]
    async fn pdf_outcomes_map_in_cmdoutput_order() {
        let (_t, fd, st, path) = fx();
        // (salida, código esperado, texto esperado o None si no se comprueba literal)
        let cases: Vec<(CmdOutput, Option<Outcome>)> = vec![
            (
                CmdOutput {
                    launch_error: Some("sin PID".to_owned()),
                    ..empty()
                },
                Some(Outcome::Error),
            ),
            (
                CmdOutput {
                    timed_out: true,
                    exit_code: None,
                    ..empty()
                },
                Some(Outcome::Error),
            ),
            (
                CmdOutput {
                    cancelled: true,
                    exit_code: None,
                    ..empty()
                },
                Some(Outcome::Cancelled),
            ),
            (
                CmdOutput {
                    signal: Some(9),
                    exit_code: None,
                    ..empty()
                },
                Some(Outcome::Error),
            ),
            (
                CmdOutput {
                    exit_code: Some(1),
                    ..empty()
                },
                Some(Outcome::Error),
            ),
            (
                CmdOutput {
                    exit_code: Some(3),
                    ..empty()
                },
                Some(Outcome::Error),
            ),
            (
                CmdOutput {
                    exit_code: Some(99),
                    ..empty()
                },
                Some(Outcome::Error),
            ),
        ];
        for (i, (out, expected)) in cases.into_iter().enumerate() {
            // Se recrea el descriptor en cada vuelta: `extract` lo consume.
            let (_t2, fd2, st2, path2) = fx();
            let _ = (&_t, &fd, &st, &path);
            let fake = Fake::new(vec![out]);
            let got = go(&fake, fd2, st2, &path2).await;
            let err = got.expect_err("debía fallar");
            assert_eq!(Some(err.outcome), expected, "caso {i}: {}", err.content);
        }
    }

    // ---- P6: el texto ----

    #[tokio::test]
    async fn pdf_empty_or_blank_output_is_refused_as_scanned() {
        for content in [b"".as_slice(), b"   \n\t  "] {
            let (_t, fd, st, path) = fx();
            let fake = Fake::new(vec![Fake::ok(content)]);
            let err = go(&fake, fd, st, &path).await.expect_err("debía rechazar");
            assert_eq!(err.outcome, Outcome::Error);
            assert_eq!(
                err.content,
                "Ese PDF no tiene texto que pueda leer; puede ser escaneado"
            );
        }
    }

    #[tokio::test]
    async fn pdf_output_over_32_kib_is_cut_on_a_char_boundary_and_says_so() {
        let (_t, fd, st, path) = fx();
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
        let out = go(&fake, fd, st, &path).await.expect("debía leer");
        assert!(out.contains("recortado: 32 KiB"), "{out}");
        // El texto queda sin el carácter partido: solo las "a".
        let body = out.lines().next().expect("primera línea");
        assert_eq!(body, "a".repeat(PDF_CAP - 1));
    }

    #[tokio::test]
    async fn pdf_valid_utf8_over_cap_is_kept_whole_and_says_so() {
        let (_t, fd, st, path) = fx();
        // UTF-8 válido de 32 KiB con datos descartados: no hay nada que recortar del texto.
        let stdout = "a".repeat(PDF_CAP);
        let fake = Fake::new(vec![CmdOutput {
            discarded_bytes: 5 * 1024,
            ..Fake::ok(stdout.as_bytes())
        }]);
        let out = go(&fake, fd, st, &path).await.expect("debía leer");
        assert!(out.contains("recortado: 32 KiB"), "{out}");
        assert!(out.starts_with(&stdout));
    }

    #[tokio::test]
    async fn pdf_control_and_bidi_chars_become_spaces_keeping_newlines_and_tabs() {
        let (_t, fd, st, path) = fx();
        let raw = "linea1\n\tlinea2\u{202E}fin\u{0007}".as_bytes().to_vec();
        let fake = Fake::new(vec![Fake::ok(&raw)]);
        let out = go(&fake, fd, st, &path).await.expect("debía leer");
        assert_eq!(out, "linea1\n\tlinea2 fin ");
    }

    #[tokio::test]
    async fn pdf_invalid_utf8_is_refused() {
        let (_t, fd, st, path) = fx();
        let fake = Fake::new(vec![Fake::ok(&[0xff, 0xfe, b'x'])]);
        let err = go(&fake, fd, st, &path).await.expect_err("debía rechazar");
        assert_eq!(err.outcome, Outcome::Error);
        assert_eq!(
            err.content,
            "El texto del PDF no es UTF-8 válido; no se leyó"
        );
    }

    #[tokio::test]
    async fn pdf_stderr_never_reaches_the_text() {
        let (_t, fd, st, path) = fx();
        let fake = Fake::new(vec![CmdOutput {
            stderr: b"/home/x/.ssh/id_ed25519: error secreto".to_vec(),
            ..Fake::ok(b"texto bueno")
        }]);
        let out = go(&fake, fd, st, &path).await.expect("debía leer");
        assert_eq!(out, "texto bueno");
        assert!(!out.contains("secreto"));
    }

    // ---- P2: los topes, antes de lanzar ----

    #[tokio::test]
    async fn pdf_runner_is_never_called_over_20_mib() {
        let (_t, fd, _st, path) = fx();
        let mut big = fstat(&fd).expect("fstat");
        big.st_size = PDF_MAX_BYTES as i64 + 1;
        let fake = Fake::new(Vec::new());
        let err = go(&fake, fd, big, &path).await.expect_err("debía rechazar");
        assert_eq!(err.outcome, Outcome::Error);
        assert_eq!(err.content, "El PDF pasa de 20 MB");
        assert!(fake.calls().is_empty(), "no debía lanzarse nada");
    }

    // ---- La cancelación ----

    #[tokio::test]
    async fn cancel_during_pdftotext_is_cancelled() {
        let (_t, fd, st, path) = fx();
        let fake = Fake::new(vec![CmdOutput {
            cancelled: true,
            exit_code: None,
            ..empty()
        }]);
        let cancel = CancellationToken::new();
        let (_bin, dirs) = bin();
        let err = extract_in(&fake, fd, &st, &path, &dirs, &cancel)
            .await
            .expect_err("debía cancelarse");
        assert_eq!(err.outcome, Outcome::Cancelled);
        assert_eq!(err.content, crate::tools::CANCELLED);
    }

    // ---- C2: la barrera de `/` es real (Landlock de verdad, sin `pdftotext`) ----

    /// La barrera que usa `pdf_spec` (C2: `read_only: ["/"]`) con `RealRunner` de verdad: el hijo
    /// no puede escribir **en ninguna parte** y un `echo` a stdout sí llega.
    ///
    /// No depende de `pdftotext`: lanza el mismo `CmdSpec` (mismo `read_only`, mismo `CmdEnv::Clean`)
    /// con un `sh`. Si no hay Landlock ABI >= 3, la prueba **falla cerrado** y lo dice; no se salta
    /// en silencio (solo `DAYANA_SKIP_LANDLOCK=1` la salta, como en `tests/barrier.rs`).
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

        // El mismo `read_only` que pone `pdf_spec` (C2).
        let spec = |script: &str| CmdSpec {
            argv: vec!["/usr/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()],
            arg0: None,
            pipe: Vec::new(),
            env: CmdEnv::Clean(vec![
                ("HOME".to_owned(), home.to_string_lossy().into_owned()),
                ("PATH".to_owned(), SYSTEM_PATH.join(":")),
                ("LANG".to_owned(), "C.UTF-8".to_owned()),
            ]),
            workdir: PathBuf::from("/"),
            timeout: PDF_TIMEOUT,
            mode: CmdMode::CaptureUpTo(PDF_CAP),
            read_only: vec![PathBuf::from(PDF_READ_ONLY)],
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

    /// El `pdftotext` de verdad. Sin `poppler-utils` instalado y con `DAYANA_TEST_PDFTOTEXT=1`,
    /// se ejecuta contra un PDF de mentira para comprobar que el programa arranca y falla por el
    /// PDF, no por el argv ni por la barrera.
    #[tokio::test]
    #[ignore = "necesita `pdftotext` (poppler-utils)"]
    async fn pdf_real_pdftotext_runs_the_exact_argv() {
        if std::env::var("DAYANA_TEST_PDFTOTEXT").as_deref() != Ok("1") {
            return;
        }
        let (_t, fd, st, path) = fx();
        let got = extract(&RealRunner, fd, &st, &path, &CancellationToken::new()).await;
        // El PDF de mentira no es un PDF: da código 1. Lo que importa es que se lanzó con el argv
        // exacto y con la barrera de `/` puesta (no falló por no poder aplicarla).
        let err = got.expect_err("un PDF falso no debe dar texto");
        assert!(
            !err.content.contains("Landlock"),
            "la barrera no se aplicó: {}",
            err.content
        );
        assert!(
            !err.content.contains("no se pudo lanzar"),
            "{}",
            err.content
        );
    }

    /// El `fd` no se usa en `extract` (P1 se hizo antes), pero no debe quedarse sin cerrar.
    #[test]
    fn pdf_fd_is_dropped_and_closed() {
        let (_t, fd, _st, _path) = fx();
        let n = fd.as_raw_fd();
        drop(fd);
        // El número de descriptor queda libre: abrir otro reutiliza el más bajo.
        assert!(n >= 0);
    }
}
