//! Papelera, `open` y fondo de pantalla en Windows (W-08a, #38, y W-10c, #45; RF-05, RF-08.3, ADR-66
//! y ADR-70): de una
//! `Authorized` a la orden de un solo uso que ejecuta el hijo `dayana-win-ui --shell-op`. Sin `cfg`:
//! las pruebas corren en Linux con un doble; el [`ShellOpRunner`] real está en `pipe_server::os`.
//!
//! - Justo antes de lanzar vuelve a clasificar; si el riesgo cambió desde que se autorizó, no se lanza.
//! - La papelera solo sale con una aprobación, diga lo que diga la clasificación.
//! - Sin [`ShellOpRunner`] no se ejecuta nada.

use crate::exec::ToolOutput;
use crate::policy::Authorized;
use crate::policy::risk::{PolicyEnv, Risk, classify};
use crate::policy::windows::elevate::open_url_risk;
use crate::policy::windows::wiring;
use crate::tools::validate::normalize_url;
use crate::tools::{Action, CANCELLED, DesktopAction, FsAction, Halted, blocking, done};
use dayana_common::db::Outcome;
use dayana_common::image::check_image_file;
use dayana_common::shell_op::{EXIT_OK, ShellOp};
use std::fmt;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Lo más que se espera al hijo; vencido, se termina.
pub const RUN_TIMEOUT: Duration = Duration::from_secs(30);
/// Lo que se espera tras un «para» a saber qué hizo el hijo: puede haber borrado o abierto ya.
const CANCEL_GRACE: Duration = Duration::from_secs(2);

const NO_RUNNER: &str =
    "no hay proceso auxiliar para abrir, mandar a la papelera o cambiar el fondo; no se ejecutó";
const NOT_APPROVED: &str = "no está aprobado; no se ejecutó";
const UNKNOWN_END: &str = "no se sabe si llegó a hacerse";
const NO_EXTENSION: &str = "el archivo no tiene extensión (o la tiene con espacios) y Windows podría abrir otro con el mismo \
     nombre (un .exe o un .cmd de al lado); no se ejecutó";

/// Lanza el hijo de una orden. Es un trait para sustituirlo por un doble de prueba; no es una
/// frontera de seguridad: lo es `Authorized`.
// Oculto como `CommandRunner`: fuera de `Executor` nadie manda órdenes.
#[doc(hidden)]
pub trait ShellOpRunner: Send + Sync + fmt::Debug {
    /// Lanza el hijo, le entrega `op` y da su código de salida. Bloquea. Si vence `timeout`, lo
    /// termina y da `TimedOut`.
    fn run(&self, op: &ShellOp, timeout: Duration) -> io::Result<u32>;
}

/// Ejecuta la papelera, el `open` o el fondo autorizados.
pub async fn run(
    runner: Option<Arc<dyn ShellOpRunner>>,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    let (action, env) = (a.action().clone(), a.env().clone());
    run_with(runner, action, a.risk(), env, classify, cancel).await
}

/// [`run`] con las piezas sueltas: `authorized` es el riesgo con que se autorizó (`Confirm` solo si
/// hubo aprobación) y `now` vuelve a clasificar.
async fn run_with(
    runner: Option<Arc<dyn ShellOpRunner>>,
    action: Action,
    authorized: Risk,
    env: PolicyEnv,
    now: impl FnOnce(&Action, &PolicyEnv) -> Risk + Send + 'static,
    cancel: &CancellationToken,
) -> ToolOutput {
    let Some(runner) = runner else {
        return done(Outcome::NotExecuted, NO_RUNNER);
    };
    // Aunque un fallo de `classify` diera `Allow` a un borrado, sin aprobación no sale (RF-05).
    if matches!(action, Action::Fs(FsAction::Trash { .. }))
        && !matches!(authorized, Risk::Confirm(_))
    {
        tracing::error!(?authorized, "papelera: llegó al ejecutor sin aprobación");
        return done(Outcome::NotExecuted, NOT_APPROVED);
    }
    if cancel.is_cancelled() {
        return done(Outcome::Cancelled, CANCELLED);
    }
    let stop = cancel.clone();
    // Clasificar mira el disco y el hijo se espera bloqueando: fuera del hilo de tokio.
    let job = move || {
        let risk = now(&action, &env);
        if let Err(changed) = wiring::recheck(authorized, risk) {
            tracing::warn!(?authorized, now = ?risk, "el riesgo cambió antes de ejecutar");
            return done(Outcome::Error, changed);
        }
        let op = match order(&action) {
            Ok(op) => op,
            Err(why) => return done(Outcome::Error, format!("{why}; no se ejecutó")),
        };
        // `ShellExecuteExW` probaría `x.exe` o `x.cmd` y lo aprobado fue `x` (ADR-70). Una carpeta ya
        // lleva su `\` final.
        if let (Action::Desktop(DesktopAction::OpenPath { path }), ShellOp::Open { target }) =
            (&action, &op)
            && !target.ends_with('\\')
            && (path.extension().is_none()
                || path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_none_or(|e| e.chars().any(char::is_whitespace)))
        {
            return done(Outcome::NotExecuted, NO_EXTENSION);
        }
        // Un «para» durante la clasificación todavía llega a tiempo.
        if stop.is_cancelled() {
            return done(Outcome::Cancelled, CANCELLED);
        }
        report(&op, runner.run(&op, RUN_TIMEOUT))
    };
    ended(blocking(job, cancel, CANCEL_GRACE).await)
}

/// Abre `target` con el hijo, sin clasificar: quien llama ya lo validó (P2-T2, el `.lnk` de una app del
/// menú Inicio). Sin [`ShellOpRunner`] no se ejecuta nada.
pub async fn open_target(
    runner: Option<Arc<dyn ShellOpRunner>>,
    target: String,
    cancel: &CancellationToken,
) -> ToolOutput {
    let Some(runner) = runner else {
        return done(Outcome::NotExecuted, NO_RUNNER);
    };
    let op = ShellOp::Open { target };
    ended(
        blocking(
            move || report(&op, runner.run(&op, RUN_TIMEOUT)),
            cancel,
            CANCEL_GRACE,
        )
        .await,
    )
}

/// Lo que recibe el modelo cuando la tarea del hijo se cancela o se rompe.
fn ended(joined: Result<ToolOutput, Halted>) -> ToolOutput {
    match joined {
        Ok(out) => out,
        Err(Halted::Cancelled) => done(Outcome::Cancelled, format!("cancelado; {UNKNOWN_END}")),
        Err(Halted::Failed(e)) => {
            tracing::warn!(panico = e.is_panic(), "falló la tarea de la orden");
            done(Outcome::Error, format!("falló la orden; {UNKNOWN_END}"))
        }
    }
}

/// La orden del hijo para una acción ya autorizada y reclasificada.
fn order(action: &Action) -> Result<ShellOp, &'static str> {
    match action {
        Action::Fs(FsAction::Trash { path }) => Ok(ShellOp::Trash {
            path: utf8(path)?.to_owned(),
        }),
        Action::Desktop(DesktopAction::OpenUrl { url }) => {
            // La misma normalización de `parse`; lo que sale tiene que seguir cumpliendo A6.
            let target = normalize_url(url).map_err(|_| "la URL no es válida")?;
            match open_url_risk(&target) {
                Risk::Deny(why) => Err(why),
                Risk::Allow | Risk::Confirm(_) => Ok(ShellOp::Open { target }),
            }
        }
        Action::Desktop(DesktopAction::OpenPath { path }) => {
            let text = utf8(path)?;
            // Sin el archivo, el shell probaría otros nombres (`x` → `x.exe`): no se le da la ocasión.
            let meta = std::fs::metadata(path).map_err(|e| {
                tracing::warn!(kind = ?e.kind(), "open: no se pudo mirar la ruta");
                "la ruta no existe o no se puede leer"
            })?;
            let target = if meta.is_dir() {
                // Con `\` final el shell abre la carpeta y no un `carpeta.exe` de al lado (ADR-70).
                format!(r"{}\", text.trim_end_matches(['\\', '/']))
            } else {
                text.to_owned()
            };
            Ok(ShellOp::Open { target })
        }
        Action::Desktop(DesktopAction::Wallpaper { path }) => {
            let text = utf8(path)?;
            // shortcut: entre esta comprobación, la del hijo y la lectura del shell el archivo o un
            // antepasado puede cambiar (TOCTOU; `IDesktopWallpaper` solo admite una ruta): otro
            // archivo de fondo o, con un enlace a una UNC, una conexión SMB. Si llega a importar,
            // poner de fondo una copia en una carpeta de Dayana.
            check_image_file(path).map_err(|e| {
                tracing::warn!(kind = ?e.kind(), "fondo: la imagen no pasó la comprobación");
                not_usable_image(e.kind())
            })?;
            Ok(ShellOp::Wallpaper {
                path: text.to_owned(),
            })
        }
        _ => Err("no es una acción de abrir, de papelera ni de fondo"),
    }
}

/// Lo que recibe el modelo si [`check_image_file`] rechaza el fondo.
fn not_usable_image(kind: io::ErrorKind) -> &'static str {
    match kind {
        io::ErrorKind::InvalidData => "el archivo no es una imagen (PNG, JPEG, WebP, GIF o BMP)",
        io::ErrorKind::NotFound => "la imagen no existe",
        io::ErrorKind::InvalidInput => "no es una ruta local válida",
        io::ErrorKind::PermissionDenied => {
            "la imagen pasa por un enlace o una unión, o no se puede leer"
        }
        _ => "no se pudo comprobar la imagen",
    }
}

/// Sin conversión con pérdida: una ruta que no es Unicode podría acabar nombrando otro archivo.
fn utf8(path: &Path) -> Result<&str, &'static str> {
    path.to_str().ok_or("la ruta no es texto válido")
}

/// Lo que recibe el modelo. En el registro, `op` sale sin la ruta ni el destino.
fn report(op: &ShellOp, ran: io::Result<u32>) -> ToolOutput {
    match ran {
        Ok(code) => {
            let (outcome, content) = if code == u32::from(EXIT_OK) {
                let ok = match op {
                    ShellOp::Trash { .. } => "movido a la papelera",
                    ShellOp::Open { .. } => "pedí a Windows abrirlo; no compruebo qué muestra",
                    ShellOp::Wallpaper { .. } => "fondo de pantalla cambiado",
                };
                (Outcome::Ok, ok.to_owned())
            } else {
                tracing::warn!(%op, code, "el proceso auxiliar terminó con error");
                let why = format!(
                    "no se confirmó que se hiciera (el proceso auxiliar salió con el código {code})"
                );
                (Outcome::Error, why)
            };
            ToolOutput {
                content,
                outcome,
                exit_code: Some(code.cast_signed()),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            tracing::warn!(%op, "el proceso auxiliar no terminó a tiempo");
            done(
                Outcome::Error,
                format!("se agotó el tiempo límite; {UNKNOWN_END}"),
            )
        }
        Err(e) => {
            tracing::warn!(%op, kind = ?e.kind(), code = e.raw_os_error(), "falló el proceso auxiliar");
            done(
                Outcome::Error,
                format!("falló el proceso auxiliar; {UNKNOWN_END}"),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::risk::Reason;
    use crate::policy::windows::elevate::open_path_risk;
    use std::path::PathBuf;
    use std::sync::Mutex;

    const DELETE: Risk = Risk::Confirm(Reason::Delete);

    /// Apunta cada orden y contesta lo que se le diga; no toca el sistema.
    #[derive(Debug)]
    struct Rec {
        seen: Mutex<Vec<(ShellOp, Duration)>>,
        answer: Result<u32, io::ErrorKind>,
    }

    impl Rec {
        fn new(answer: Result<u32, io::ErrorKind>) -> Arc<Self> {
            Arc::new(Rec {
                seen: Mutex::new(Vec::new()),
                answer,
            })
        }

        fn ops(&self) -> Vec<ShellOp> {
            let seen = self.seen.lock().expect("cerrojo");
            seen.iter().map(|(op, _)| op.clone()).collect()
        }
    }

    impl ShellOpRunner for Rec {
        fn run(&self, op: &ShellOp, timeout: Duration) -> io::Result<u32> {
            let mut seen = self.seen.lock().expect("cerrojo");
            seen.push((op.clone(), timeout));
            self.answer.map_err(io::Error::from)
        }
    }

    fn trash(path: impl Into<PathBuf>) -> Action {
        Action::Fs(FsAction::Trash { path: path.into() })
    }

    fn url(url: &str) -> Action {
        Action::Desktop(DesktopAction::OpenUrl { url: url.into() })
    }

    fn open(path: impl Into<PathBuf>) -> Action {
        Action::Desktop(DesktopAction::OpenPath { path: path.into() })
    }

    /// Ejecuta `action`, autorizada con `authorized`, cuando al reclasificar sale `now`.
    async fn go(rec: &Arc<Rec>, action: Action, authorized: Risk, now: Risk) -> ToolOutput {
        let runner: Arc<dyn ShellOpRunner> = rec.clone();
        run_with(
            Some(runner),
            action,
            authorized,
            PolicyEnv::for_tests("/home/x", 1),
            move |_, _| now,
            &CancellationToken::new(),
        )
        .await
    }

    #[tokio::test]
    async fn an_approved_trash_reaches_the_runner_once_with_the_path() {
        let rec = Rec::new(Ok(0));
        let out = go(&rec, trash(r"C:\Users\x\a.txt"), DELETE, DELETE).await;
        assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
        assert_eq!(out.exit_code, Some(0));
        let seen = rec.seen.lock().expect("cerrojo").clone();
        let want = ShellOp::Trash {
            path: r"C:\Users\x\a.txt".to_owned(),
        };
        assert_eq!(seen, vec![(want, RUN_TIMEOUT)]);
    }

    #[tokio::test]
    async fn a_trash_without_approval_never_calls_even_if_classified_as_free() {
        let rec = Rec::new(Ok(0));
        let out = go(&rec, trash(r"C:\x\a"), Risk::Allow, Risk::Allow).await;
        assert_eq!(out.outcome, Outcome::NotExecuted, "{out:?}");
        assert!(rec.ops().is_empty());
    }

    #[tokio::test]
    async fn a_risk_that_changed_since_authorizing_never_calls() {
        let rec = Rec::new(Ok(0));
        for (authorized, now) in [
            (Risk::Allow, Risk::Confirm(Reason::Execute)),
            (Risk::Allow, Risk::Deny("no")),
            (DELETE, Risk::Confirm(Reason::ProtectedPath)),
        ] {
            let out = go(&rec, url("https://example.com/"), authorized, now).await;
            assert_eq!(out.outcome, Outcome::Error, "{out:?}");
            assert_eq!(out.content, wiring::RISK_CHANGED);
        }
        assert!(rec.ops().is_empty());
    }

    #[tokio::test]
    async fn without_a_runner_nothing_is_executed() {
        let out = run_with(
            None,
            trash(r"C:\x\a"),
            DELETE,
            PolicyEnv::for_tests("/home/x", 1),
            |_, _| DELETE,
            &CancellationToken::new(),
        )
        .await;
        assert_eq!(out.outcome, Outcome::NotExecuted);
        assert!(out.content.contains("no se ejecutó"), "{}", out.content);
    }

    #[tokio::test]
    async fn a_turn_already_cancelled_never_calls() {
        let rec = Rec::new(Ok(0));
        let cancel = CancellationToken::new();
        cancel.cancel();
        let out = run_with(
            Some(rec.clone()),
            trash(r"C:\x\a"),
            DELETE,
            PolicyEnv::for_tests("/home/x", 1),
            |_, _| DELETE,
            &cancel,
        )
        .await;
        assert_eq!(out.outcome, Outcome::Cancelled);
        assert!(rec.ops().is_empty());
    }

    #[tokio::test]
    async fn the_url_is_sent_normalized() {
        let rec = Rec::new(Ok(0));
        let out = go(&rec, url("HTTPS://Example.com"), Risk::Allow, Risk::Allow).await;
        assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
        let want = ShellOp::Open {
            target: "https://example.com/".to_owned(),
        };
        assert_eq!(rec.ops(), vec![want]);
    }

    /// Aunque la reclasificación los dejara pasar, aquí tampoco salen (A6).
    #[tokio::test]
    async fn a_url_that_is_not_openable_never_calls() {
        let rec = Rec::new(Ok(0));
        let long = format!("https://example.com/{}", "a".repeat(237));
        assert_eq!(long.len(), 257);
        for bad in [
            "file:///C:/x",
            "ms-settings:",
            "search-ms:query=x",
            r"\\srv\x",
            long.as_str(),
        ] {
            assert!(matches!(open_url_risk(bad), Risk::Deny(_)), "{bad}");
            let out = go(&rec, url(bad), Risk::Allow, Risk::Allow).await;
            assert_eq!(out.outcome, Outcome::Error, "{bad}: {out:?}");
        }
        assert!(rec.ops().is_empty());
    }

    #[tokio::test]
    async fn a_folder_goes_with_a_final_backslash_and_a_file_as_is() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "x").expect("archivo");
        let folder = dir.path().to_str().expect("UTF-8").to_owned();
        let rec = Rec::new(Ok(0));
        for path in [folder.clone(), format!("{folder}/")] {
            go(&rec, open(path), Risk::Allow, Risk::Allow).await;
        }
        go(&rec, open(&file), Risk::Allow, Risk::Allow).await;
        let target = |t: String| ShellOp::Open { target: t };
        assert_eq!(
            rec.ops(),
            vec![
                target(format!(r"{folder}\")),
                target(format!(r"{folder}\")),
                target(file.to_str().expect("UTF-8").to_owned()),
            ]
        );
    }

    /// `ShellExecuteExW` puede resolver `x` a un `x.exe` o `x.cmd` de al lado, y `informe.v2 final`
    /// a `informe.v2 final.cmd`: se aprobó `x`.
    #[tokio::test]
    async fn a_file_without_extension_is_never_handed_to_the_shell() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bare = dir.path().join("x");
        std::fs::write(&bare, "x").expect("archivo");
        let spaced = dir.path().join("informe.v2 final");
        std::fs::write(&spaced, "x").expect("archivo");
        let rec = Rec::new(Ok(0));
        let confirm = Risk::Confirm(Reason::Execute);
        for risk in [Risk::Allow, confirm] {
            let out = go(&rec, open(&bare), risk, risk).await;
            assert_eq!(out.outcome, Outcome::NotExecuted, "{out:?}");
            assert!(
                out.content.contains("no tiene extensión"),
                "{}",
                out.content
            );
        }
        for risk in [Risk::Allow, confirm] {
            let out = go(&rec, open(&spaced), risk, risk).await;
            assert_eq!(out.outcome, Outcome::NotExecuted, "{out:?}");
        }
        assert!(rec.ops().is_empty());
    }

    #[tokio::test]
    async fn a_missing_file_is_never_handed_to_the_shell() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rec = Rec::new(Ok(0));
        let out = go(&rec, open(dir.path().join("x")), Risk::Allow, Risk::Allow).await;
        assert_eq!(out.outcome, Outcome::Error, "{out:?}");
        assert!(rec.ops().is_empty());
    }

    #[tokio::test]
    async fn a_link_file_asks_first_and_goes_once_approved() {
        let dir = tempfile::tempdir().expect("tempdir");
        let link = dir.path().join("x.lnk");
        std::fs::write(&link, "x").expect("archivo");
        let risk = open_path_risk(r"C:\x\x.lnk", &|| false);
        assert_eq!(risk, Risk::Confirm(Reason::Execute));
        let rec = Rec::new(Ok(0));
        let out = go(&rec, open(&link), risk, risk).await;
        assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
        assert_eq!(rec.ops().len(), 1);
    }

    fn wallpaper(path: impl Into<PathBuf>) -> Action {
        Action::Desktop(DesktopAction::Wallpaper { path: path.into() })
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\r";

    #[tokio::test]
    async fn a_wallpaper_image_reaches_the_runner_with_its_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.png");
        std::fs::write(&file, PNG).expect("imagen");
        let protected = Risk::Confirm(Reason::ProtectedPath);
        for risk in [Risk::Allow, protected] {
            let rec = Rec::new(Ok(0));
            let out = go(&rec, wallpaper(&file), risk, risk).await;
            assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
            assert_eq!(out.content, "fondo de pantalla cambiado");
            let want = ShellOp::Wallpaper {
                path: file.to_str().expect("UTF-8").to_owned(),
            };
            assert_eq!(rec.ops(), vec![want]);
        }
    }

    /// Aunque la reclasificación lo dejara pasar: solo un archivo regular con cabecera de imagen.
    #[tokio::test]
    async fn what_is_not_a_local_image_never_reaches_the_runner() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = dir.path().join("a.png");
        std::fs::write(&fake, "texto").expect("archivo");
        let rec = Rec::new(Ok(0));
        for (path, why) in [
            (fake, "no es una imagen"),
            (dir.path().to_path_buf(), "no es una imagen"),
            (dir.path().join("no-existe.png"), "no existe"),
            (PathBuf::from(r"\\srv\x\a.png"), "no es una ruta local"),
        ] {
            let out = go(&rec, wallpaper(&path), Risk::Allow, Risk::Allow).await;
            assert_eq!(out.outcome, Outcome::Error, "{path:?}: {out:?}");
            assert!(out.content.contains(why), "{path:?}: {}", out.content);
        }
        assert!(rec.ops().is_empty());
    }

    /// Lo que se le dice al modelo por cada error de la comprobación de la imagen, incluidos los que en
    /// Linux no se dan (`PermissionDenied`: punto de reanálisis) y el resto (`_`).
    #[test]
    fn each_image_check_error_has_its_own_text_for_the_model() {
        for (kind, text) in [
            (
                io::ErrorKind::InvalidData,
                "el archivo no es una imagen (PNG, JPEG, WebP, GIF o BMP)",
            ),
            (io::ErrorKind::NotFound, "la imagen no existe"),
            (io::ErrorKind::InvalidInput, "no es una ruta local válida"),
            (
                io::ErrorKind::PermissionDenied,
                "la imagen pasa por un enlace o una unión, o no se puede leer",
            ),
            (io::ErrorKind::TimedOut, "no se pudo comprobar la imagen"),
            (io::ErrorKind::Other, "no se pudo comprobar la imagen"),
        ] {
            assert_eq!(not_usable_image(kind), text, "{kind:?}");
        }
    }

    #[tokio::test]
    async fn a_wallpaper_whose_risk_changed_never_calls() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.png");
        std::fs::write(&file, PNG).expect("imagen");
        let rec = Rec::new(Ok(0));
        let protected = Risk::Confirm(Reason::ProtectedPath);
        let out = go(&rec, wallpaper(&file), Risk::Allow, protected).await;
        assert_eq!(out.content, wiring::RISK_CHANGED, "{out:?}");
        assert!(rec.ops().is_empty());
    }

    #[tokio::test]
    async fn a_failing_child_is_an_error_with_its_code() {
        let rec = Rec::new(Ok(1));
        let out = go(&rec, trash(r"C:\secreto\a"), DELETE, DELETE).await;
        assert_eq!(out.outcome, Outcome::Error, "{out:?}");
        assert_eq!(out.exit_code, Some(1));
        assert!(!out.content.contains("secreto"), "{}", out.content);
    }

    #[tokio::test]
    async fn an_expired_or_broken_child_says_the_end_is_unknown() {
        for kind in [io::ErrorKind::TimedOut, io::ErrorKind::BrokenPipe] {
            let rec = Rec::new(Err(kind));
            let out = go(&rec, trash(r"C:\x\a"), DELETE, DELETE).await;
            assert_eq!(out.outcome, Outcome::Error, "{kind:?}: {out:?}");
            assert!(out.content.contains(UNKNOWN_END), "{}", out.content);
            assert_eq!(out.exit_code, None);
        }
    }
}
