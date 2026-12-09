//! La puerta de las herramientas: clasificar, autorizar y pedir la aprobación (RF-05).

use std::time::Duration;

use dayana_common::db::{Approval, Outcome};
use dayana_common::{cut_chars, is_unsafe_char};
use tokio::sync::watch;

use crate::daemon::TurnState;
use crate::exec::CommandRunner;
#[cfg(windows)]
use crate::platform::windows::tools::Os;
use crate::policy::approval::{ApprovalId, Decision, DescribeError, describe_for};
use crate::policy::caller::{SudoLaunchError, SudoRequest, SudoWindowGuard, sudo_window_launch};
use crate::policy::recipients::{self, UnverifiedRecipients};
use crate::policy::risk::{PolicyEnv, Reason, Risk, UNRESOLVED_FOLDER, classify};
use crate::policy::{Authorized, Denied, authorize_for};
use crate::redact::hide_secrets;
use crate::tools::fs::PrepareError;
use crate::tools::{
    self, Action, DesktopAction, DriveAction, FsAction, GmailAction, Halted, NoteAction, command,
};

use super::steps::{Entry, Gate};
use super::{
    CANCELLED_RESULT, CHECK_FAILED, MAX_SUMMARY_CHARS, NOT_ASKED_AFTER_EXPIRY, RISK_CHANGED,
    SUDO_WINDOW_BUSY, SUDO_WINDOW_CLOSED, SUDO_WINDOW_FAILED, ToolCtx, TurnCtx,
};

/// `env` con la firma de `claude.exe` que ve `os`, solo para abrir Claude Code (`new`, `continue` y
/// `resume`); para el resto, `env` queda como está. Sin `os` no se puede lanzar nada (la herramienta da
/// `unavailable`), así que ahí no se lee.
#[cfg(windows)]
fn with_claude_sig(mut env: PolicyEnv, action: &Action, os: Option<&dyn Os>) -> PolicyEnv {
    if let (Action::ClaudeCode(c), Some(os)) = (action, os)
        && !matches!(c, tools::ClaudeAction::ListSessions { .. })
    {
        env.claude_sig = os.claude_signature();
    }
    env
}

/// Lo que decide el hilo de [`gate`] antes de preguntar.
enum Checked {
    Decided(Result<Authorized, Denied>),
    /// Con lo que verá la ventana si es un `sudo`, y solo entonces.
    Ask(
        Action,
        PolicyEnv,
        Option<Box<SudoRequest>>,
        UnverifiedRecipients,
    ),
    /// `prepare` la rechazó.
    Unprepared(PrepareError),
    /// Un `sudo` que no pasa la validación de F2-U11: el texto para el modelo.
    BadSudo(String),
}

/// Clasifica, prepara, pregunta si toca y autoriza. `classify`, `prepare` y `authorize` leen el
/// disco: van en [`tools::blocking`], juntos si no hay nada que preguntar (G2 de U02, R M2), y
/// «para» no espera a un disco colgado (G2 de F2, R M1). Un pánico cuenta como prohibido, nunca como
/// permitido.
pub(super) async fn gate<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    action: Action,
    env: PolicyEnv,
    untyped: UnverifiedRecipients,
) -> Gate {
    let elevator = ctx.tools.executor.elevator();
    #[cfg(windows)]
    let os = ctx.tools.executor.os();
    let check = move || {
        // Antes de `classify`: la clasificación y la ventana ven la carpeta real, no un nombre
        // (F2-U17, D1).
        let action = match tools::claude_code::resolve(action, &env) {
            Ok(action) => action,
            // No se clasificó nada: lo que había era un nombre sin resolver, que `classify` niega.
            Err(e) => return (Risk::Deny(UNRESOLVED_FOLDER), Checked::Unprepared(e)),
        };
        // #124: la firma se lee justo antes de clasificar, y `classify` sigue siendo una función pura.
        #[cfg(windows)]
        let env = with_claude_sig(env, &action, os.as_deref());
        let risk = recipients::raise(classify(&action, &env), &action, &untyped);
        // Después de `classify`: lo prohibido no se lee ni para el diff (F2-U10).
        let action = match risk {
            Risk::Deny(_) => action,
            Risk::Allow | Risk::Confirm(_) => match tools::fs::prepare(action, &env) {
                Ok(action) => action,
                Err(e) => return (risk, Checked::Unprepared(e)),
            },
        };
        let checked = match risk {
            // Se valida antes de preguntar: lo que no se podría ejecutar no se le enseña al usuario.
            Risk::Confirm(Reason::Sudo) => match &action {
                Action::Command(c) => {
                    match command::sudo_request_with(&c.command, &c.why, &env, elevator.as_deref())
                    {
                        Ok(request) => Checked::Ask(action, env, Some(Box::new(request)), untyped),
                        Err(text) => Checked::BadSudo(text),
                    }
                }
                _ => Checked::BadSudo("solo un comando puede pedir sudo; no se ejecutó".into()),
            },
            Risk::Confirm(_) => Checked::Ask(action, env, None, untyped),
            Risk::Allow | Risk::Deny(_) => {
                Checked::Decided(authorize_for(action, &env, None, &untyped))
            }
        };
        (risk, checked)
    };
    // Solo lee el disco: al cancelar no hay nada hecho que esperar.
    match tools::blocking(check, ctx.cancel, Duration::ZERO).await {
        Ok((_, Checked::Decided(Ok(a)))) => Gate::Run(a),
        Ok((risk, Checked::Decided(Err(d)))) => denied(d, Approval::NotRequired, risk),
        Ok((risk, Checked::Ask(..))) if ctx.expired.get() => {
            let entry = Entry {
                risk: Some(risk),
                approval: Approval::NotRequired,
                motive: Some("no_preguntada_tras_caducar"),
                duration_ms: None,
                elevation: None,
            };
            Gate::Stop(
                tools::done(Outcome::NotExecuted, NOT_ASKED_AFTER_EXPIRY),
                entry,
            )
        }
        Ok((risk, Checked::Ask(action, env, sudo, untyped))) => {
            // Lo de Drive con `id` se pregunta con el archivo a la vista: nombre, tipo, tamaño y
            // dueño, leídos de la red antes de preguntar (MC-04), y la carpeta destino de `move` y
            // `upload` (MC-07); una respuesta de Gmail, con el destinatario y el asunto del original
            // (MC-06). Lo `Allow` nunca llega aquí.
            let executor = &ctx.tools.executor;
            let prepared = if has_drive_id(&action) {
                executor.prepare_drive(action, ctx.cancel).await
            } else if matches!(action, Action::Gmail(GmailAction::Reply(_))) {
                executor.prepare_gmail(action, ctx.cancel).await
            } else {
                Ok(action)
            };
            let action = match prepared {
                Ok(action) => action,
                Err(_) if ctx.cancel.is_cancelled() => return cancelled_unchecked(),
                Err(e) => return unprepared(e, risk),
            };
            approve(ctx, action, env, risk, sudo, untyped).await
        }
        Ok((risk, Checked::Unprepared(e))) => unprepared(e, risk),
        Ok((risk, Checked::BadSudo(text))) => {
            let entry = Entry {
                risk: Some(risk),
                approval: Approval::NotRequired,
                motive: Some("sudo_no_valido"),
                duration_ms: None,
                elevation: None,
            };
            Gate::Stop(tools::done(Outcome::NotExecuted, &text), entry)
        }
        Err(Halted::Cancelled) => cancelled_unchecked(),
        Err(Halted::Failed(e)) => {
            tracing::error!(error = %e, "falló la comprobación de la acción");
            denied(
                Denied::Forbidden(CHECK_FAILED),
                Approval::NotRequired,
                Risk::Deny(CHECK_FAILED),
            )
        }
    }
}

/// ¿Es una acción de Drive sobre un archivo o una carpeta concretos, que se prepara con red? Una
/// subida, solo si va a una carpeta que no es `root` (MC-07).
pub(super) fn has_drive_id(a: &Action) -> bool {
    match a {
        Action::Drive(DriveAction::Upload { folder, .. }) => {
            folder.as_ref().is_some_and(|f| !f.is_root())
        }
        Action::Drive(
            DriveAction::Download { .. }
            | DriveAction::Rename { .. }
            | DriveAction::Move { .. }
            | DriveAction::Trash { .. }
            | DriveAction::Share { .. },
        ) => true,
        _ => false,
    }
}

/// «Para» antes de saber el riesgo: no se preguntó ni se ejecutó nada, y la fila queda sin
/// clasificar.
pub(super) fn cancelled_unchecked() -> Gate {
    let entry = Entry {
        risk: None,
        approval: Approval::NotRequired,
        motive: Some("cancelada_al_comprobar"),
        duration_ms: None,
        elevation: None,
    };
    Gate::Stop(tools::done(Outcome::Cancelled, CANCELLED_RESULT), entry)
}

/// «Para» mientras se reautorizaba, tras contestar: no se ejecutó. Si lo había aprobado, la fila
/// queda `cancelada` con quien lo aprobó; si no (`refusal`), con lo que contestó.
pub(super) fn cancelled_after_answer(
    refusal: Option<Denied>,
    answer: Approval,
    shown: Risk,
) -> Gate {
    if let Some(d) = refusal {
        return denied(d, answer, shown);
    }
    let entry = Entry {
        risk: Some(shown),
        approval: answer,
        motive: Some("cancelada_antes_de_ejecutar"),
        duration_ms: None,
        elevation: None,
    };
    Gate::Stop(tools::done(Outcome::Cancelled, CANCELLED_RESULT), entry)
}

/// Lo que `prepare` rechazó (un enlace, un binario…): no se pregunta, el modelo sabe por qué y la
/// fila lo distingue: denegación, fallo de disco o rechazo.
fn unprepared(e: PrepareError, risk: Risk) -> Gate {
    let (text, outcome) = match e {
        PrepareError::Forbidden(why) => {
            return denied(Denied::Forbidden(why), Approval::NotRequired, risk);
        }
        PrepareError::Refused(text) => (text, Outcome::NotExecuted),
        PrepareError::Failed(text) => (text, Outcome::Error),
    };
    let entry = Entry {
        risk: Some(risk),
        approval: Approval::NotRequired,
        motive: Some("no_se_pudo_preparar"),
        duration_ms: None,
        elevation: None,
    };
    Gate::Stop(tools::done(outcome, &text), entry)
}

/// Pide la aprobación de lo `Confirm` y autoriza con la decisión. Solo se ejecuta si al reclasificar
/// sale el mismo riesgo que vio el usuario (SEC BAJO-2). Con `sudo`, la contesta su ventana, que se
/// lanza en cuanto la pendiente tiene id (F2-U11).
async fn approve<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    action: Action,
    env: PolicyEnv,
    shown: Risk,
    sudo: Option<Box<SudoRequest>>,
    untyped: UnverifiedRecipients,
) -> Gate {
    let why = match &action {
        Action::Command(c) => c.why.as_str(),
        _ => "",
    };
    // En Windows el texto lleva además el `.exe` y sus parámetros exactos (ADR-66).
    let described = describe_for(&action, &shown, why, &untyped).and_then(|text| match &sudo {
        Some(request) => text.with_sudo(request),
        None => Ok(text),
    });
    let text = match described {
        Ok(text) => text,
        // Lo que no cabe entero en la ventana no se pregunta: el usuario no lo vería todo.
        Err(DescribeError::TooLong) => {
            let out = tools::done(
                Outcome::NotExecuted,
                "la acción no cabe en la ventana de aprobación (demasiados destinatarios o un texto \
                 demasiado largo); no se ejecutó; divídela en partes más pequeñas",
            );
            // No se le preguntó: nadie vio la ventana para cancelarla.
            let entry = Entry {
                risk: Some(shown),
                approval: Approval::NotRequired,
                motive: Some("no_cabe_en_la_ventana"),
                duration_ms: None,
                elevation: None,
            };
            return Gate::Stop(out, entry);
        }
        Err(DescribeError::NotConfirm) => {
            tracing::error!(risk = ?shown, "se pidió aprobar algo que no es `Confirm`");
            return Gate::Broken;
        }
        // `gate` prepara toda escritura, con su plan, antes de llegar aquí.
        Err(DescribeError::NotPrepared) => {
            tracing::error!("se pidió aprobar una escritura sin preparar o con el plan de otra");
            return Gate::Broken;
        }
    };
    // La copia que irá hasta `pkexec`: la ventana se cierra antes de ejecutar (G2 de U11).
    let shown_sudo = sudo.clone();
    let mut window: Option<SudoWindowGuard> = None;
    let mut window_failed = None;
    let decision = {
        let _asking = Asking::start(ctx.tools.state);
        match sudo {
            None => ctx.tools.approvals.request(text, ctx.cancel).await,
            Some(request) => {
                // Sin ventana nadie puede contestar: se deja de esperar ya, sin depender de `answer`.
                let stop = ctx.cancel.child_token();
                let open = |id| match open_sudo_window(ctx.tools, id, *request) {
                    Ok(guard) => window = Some(guard),
                    Err(failed) => {
                        window_failed = Some(failed);
                        stop.cancel();
                    }
                };
                ctx.tools.approvals.request_with(text, &stop, open).await
            }
        }
    };
    if decision == Decision::Expired {
        tracing::warn!(
            accion = action.kind(),
            "aprobación caducada: en el resto del turno no se vuelve a preguntar"
        );
        ctx.expired.set(true);
    }
    if let Some((text, motive)) = window_failed {
        // Nadie vio la petición: no hubo nada que aprobar ni rechazar (SF M2).
        let entry = Entry {
            risk: Some(shown),
            approval: Approval::NotRequired,
            motive: Some(motive),
            duration_ms: None,
            elevation: None,
        };
        return Gate::Stop(tools::done(Outcome::NotExecuted, text), entry);
    }
    let unanswered = decision == Decision::Rejected
        && window
            .as_ref()
            .is_some_and(SudoWindowGuard::closed_unanswered);
    // Se cierra aquí, con la decisión ya tomada y antes de lanzar `pkexec`.
    drop(window);
    if unanswered {
        let entry = Entry {
            risk: Some(shown),
            approval: Approval::Rejected,
            motive: Some("ventana_cerrada_sin_contestar"),
            duration_ms: None,
            elevation: None,
        };
        return Gate::Stop(tools::done(Outcome::NotExecuted, SUDO_WINDOW_CLOSED), entry);
    }
    // `authorize` gasta la decisión: lo que la fila necesita de la respuesta se saca antes, y lo
    // que diría sin aprobación, por si se cancela antes de que conteste.
    let answer = answered(&decision);
    // Sin aprobador (`--text` en Windows) el «no» no es de nadie: se dice tal cual, sin «rechazó».
    // Es el único sitio que lo decide: `authorize` solo conoce `Rejected`.
    let rejected = if ctx.tools.approvals.has_approver() {
        Denied::Rejected
    } else {
        Denied::NoApprover
    };
    let refusal = match &decision {
        Decision::Approved(_) => None,
        Decision::Rejected => Some(rejected),
        Decision::Expired => Some(Denied::Expired),
        Decision::Cancelled => Some(Denied::Cancelled),
    };
    let check = move || authorize_for(action, &env, Some(decision), &untyped);
    match tools::blocking(check, ctx.cancel, Duration::ZERO).await {
        Ok(Ok(a)) if a.risk() == shown => match shown_sudo {
            Some(request) => Gate::RunSudo(a, request),
            None => Gate::Run(a),
        },
        Ok(Ok(a)) => {
            tracing::warn!(?shown, now = ?a.risk(), "el riesgo cambió tras la aprobación");
            let entry = Entry {
                risk: Some(a.risk()),
                approval: answer,
                motive: Some("riesgo_cambiado"),
                duration_ms: None,
                elevation: None,
            };
            Gate::Stop(tools::done(Outcome::NotExecuted, RISK_CHANGED), entry)
        }
        Ok(Err(Denied::Rejected)) => denied(rejected, answer, shown),
        Ok(Err(d)) => denied(d, answer, shown),
        Err(Halted::Cancelled) => cancelled_after_answer(refusal, answer, shown),
        Err(Halted::Failed(e)) => {
            tracing::error!(error = %e, "falló la comprobación de la acción");
            denied(Denied::Forbidden(CHECK_FAILED), answer, shown)
        }
    }
}

/// Lanza la ventana `--sudo <id>` en la ranura; la ventana vive lo que viva el guard. `Err` es
/// `(texto para el modelo, motivo de la fila)`.
fn open_sudo_window<R: CommandRunner>(
    tools: &ToolCtx<'_, R>,
    id: ApprovalId,
    request: SudoRequest,
) -> Result<SudoWindowGuard, (&'static str, &'static str)> {
    // En Windows la lanza el `SudoSpawner` de la ranura, con su *nonce* (W-08a, ADR-65).
    let launched = if cfg!(windows) {
        tools.sudo.launch_spawned(id, request)
    } else {
        let Some(launch) = sudo_window_launch(tools.daemon_exe, id, |name| std::env::var_os(name))
        else {
            tracing::error!(exe = ?tools.daemon_exe, "el demonio no tiene carpeta: no hay ventana sudo");
            return Err(SUDO_WINDOW_FAILED);
        };
        // Se ejecuta dentro de `SudoSlot::launch`, que lo apunta con `reaper::spawn_own` (F2-U19).
        #[allow(clippy::disallowed_methods)]
        let spawn = || launch.command().spawn();
        tools.sudo.launch(id, request, spawn)
    };
    match launched {
        Ok(guard) => Ok(guard),
        Err(SudoLaunchError::Busy) => Err(SUDO_WINDOW_BUSY),
        Err(e) => {
            tracing::warn!(error = ?e, "no se pudo lanzar la ventana sudo");
            Err(SUDO_WINDOW_FAILED)
        }
    }
}

/// Publica `TurnState::Approval` mientras se espera la decisión y deja el estado anterior al soltarse,
/// también si se suelta el futuro (SEC BAJO-3).
struct Asking<'a> {
    state: &'a watch::Sender<TurnState>,
    before: TurnState,
}

impl<'a> Asking<'a> {
    fn start(state: &'a watch::Sender<TurnState>) -> Self {
        let before = state.send_replace(TurnState::Approval);
        Asking { state, before }
    }
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.state.send_replace(self.before);
    }
}

/// Lo que no se ejecuta. `answer` es la respuesta del usuario (`NotRequired` si no se le preguntó).
pub(super) fn denied(d: Denied, answer: Approval, risk: Risk) -> Gate {
    let (approval, outcome) = denied_row(d, answer);
    // Si `authorize` lo prohibió al reclasificar, se registra el motivo que dio.
    let risk = match d {
        Denied::Forbidden(why) => Risk::Deny(why),
        _ => risk,
    };
    // Aprobado y denegado al reclasificar: el porqué va en `detail_json`.
    let motive = match (approval, d) {
        (Approval::Approved(_), Denied::Forbidden(_)) => Some("prohibida_al_reclasificar"),
        (Approval::Approved(_), _) => Some("riesgo_cambiado"),
        // Nadie rechazó nada: la fila lo distingue de un «no» del usuario.
        (_, Denied::NoApprover) => Some("sin_aprobador"),
        _ => None,
    };
    let entry = Entry {
        risk: Some(risk),
        approval,
        motive,
        duration_ms: None,
        elevation: None,
    };
    Gate::Stop(tools::done(outcome, denied_text(d)), entry)
}

/// La aprobación de la fila según lo que respondió el usuario.
pub(super) fn answered(decision: &Decision) -> Approval {
    match decision {
        Decision::Approved(granted) => Approval::Approved(granted.by()),
        Decision::Rejected => Approval::Rejected,
        Decision::Expired => Approval::Expired,
        Decision::Cancelled => Approval::Cancelled,
    }
}

/// `approval` y `outcome` de lo denegado: la aprobación sale de lo que respondió el usuario.
pub(super) fn denied_row(d: Denied, approval: Approval) -> (Approval, Outcome) {
    match d {
        // Aprobó quien no podía hacerlo: cuenta como un «no».
        Denied::WrongApprover => (Approval::Rejected, Outcome::NotExecuted),
        Denied::Cancelled => (approval, Outcome::AuthCancelled),
        Denied::Rejected
        | Denied::NoApprover
        | Denied::Expired
        | Denied::NotAsked
        | Denied::Forbidden(_) => (approval, Outcome::NotExecuted),
    }
}

pub(super) fn approval_of(a: &Authorized) -> Approval {
    match a.approval() {
        Some(granted) => Approval::Approved(granted.by()),
        None => Approval::NotRequired,
    }
}

/// Lo que recibe el modelo cuando algo no se ejecuta; el turno sigue y puede responder otra cosa.
pub(super) fn denied_text(d: Denied) -> String {
    match d {
        // AR-23: NVIDIA decía «rechazada (probablemente por permisos o aprobación del sistema)»;
        // hay que decir que lo rechazó el usuario.
        Denied::Rejected => {
            "el usuario rechazó esta acción a propósito; no se ejecutó, no hubo ningún error \
             ni fallo. Díselo así, sin inventar motivos, y no lo intentes por otro camino"
                .to_owned()
        }
        Denied::NoApprover => {
            "no hay forma de aprobar en este modo; no se ejecutó y no lo intentes por otro camino"
                .to_owned()
        }
        Denied::WrongApprover => {
            "no lo aprobó la ventana que corresponde; no se ejecutó".to_owned()
        }
        Denied::Expired => {
            "nadie lo aprobó a tiempo; no se ejecutó y no lo pidas otra vez en este turno"
                .to_owned()
        }
        Denied::Cancelled => "se canceló la aprobación; no se ejecutó".to_owned(),
        Denied::NotAsked => RISK_CHANGED.to_owned(),
        Denied::Forbidden(why) => format!("no permitido: {why}"),
    }
}

/// Resumen fijo de la acción para `actions.summary` y el registro: sin secretos conocidos
/// (`hide_secrets`), saneado y de `MAX_SUMMARY_CHARS` como mucho. Nunca lleva contenido de
/// archivos, del portapapeles ni el cuerpo de una nota; sí el título de una nota nueva y la consulta
/// de `notes.search`, porque sirven para el registro.
pub(super) fn summary(a: &Action) -> String {
    let full = match a {
        Action::Command(c) => c.command.clone(),
        Action::Fs(FsAction::Write { path, content, .. }) => {
            format!("Write {{ path: {path:?}, {} bytes }}", content.len())
        }
        Action::Desktop(DesktopAction::ClipboardWrite { content }) => {
            format!("ClipboardWrite {{ {} bytes }}", content.len())
        }
        Action::Notes(NoteAction::Add { title, .. }) => format!("Add {{ title: {title:?} }}"),
        // shortcut: el resto va con su `Debug`, que hoy no lleva contenido; una variante nueva con contenido saldría entera: desglosar el grupo al añadir en él una variante con texto del usuario o del modelo.
        Action::Fs(f) => format!("{f:?}"),
        Action::Desktop(d) => format!("{d:?}"),
        Action::System(x) => format!("{x:?}"),
        Action::ClaudeCode(c) => format!("{c:?}"),
        Action::Notes(n) => format!("{n:?}"),
        Action::Calendar(c) => format!("{c:?}"),
        // El `Debug` de `Mail` no lleva el cuerpo: solo a quién y el asunto (RF-08.3).
        Action::Gmail(g) => format!("{g:?}"),
        Action::Drive(d) => format!("{d:?}"),
    };
    let hidden = hide_secrets(&full);
    cut_chars(
        hidden
            .chars()
            .map(|c| if is_unsafe_char(c) { '\u{FFFD}' } else { c }),
        MAX_SUMMARY_CHARS,
    )
}
