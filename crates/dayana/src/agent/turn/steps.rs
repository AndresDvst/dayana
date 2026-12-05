//! El bucle de herramientas: cada ronda del modelo, cada llamada y su registro.

use dayana_common::db::{Approval, NewAction, Outcome};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::agent::session::Session;
use crate::agent::{Part, Role};
use crate::exec::{CommandRunner, SCREENSHOT_ATTACHED, ToolOutput};
use crate::policy::Authorized;
use crate::policy::blacklist::segment_risks;
use crate::policy::caller::SudoRequest;
use crate::policy::recipients;
use crate::policy::risk::{Reason, Risk};
use crate::policy::windows::command::program_name;
use crate::policy::windows::elevate::elevation_detail;
use crate::providers::AssistantTurn;
use crate::redact::hide_params;
use crate::tools::sudo_windows::Elevation;
use crate::tools::{
    self, Action, DesktopAction, DriveAction, GmailAction, SystemAction, UNKNOWN_TOOL, command,
};
use crate::{drive, gmail};

use super::claims::claims_done;
use super::conversation::ask;
use super::finish::{fail, finish, internal, push_marker, text_of};
use super::gate::{approval_of, gate, summary};
use super::{
    CANCELLED_RESULT, MAX_STEPS, NO_VISION, ONE_SHOT, SHOT_NOTE, STOPPED, TurnCtx, TurnError,
    UNCLASSIFIED, UNVERIFIED, tool_result,
};

/// Cómo se lee en la salida de una herramienta que pudo dejar hecho algo que no se deshace, y el
/// `motivo` que lo marca en el registro (SF-M1).
pub(super) type UnknownCheck = (fn(&ToolOutput) -> bool, &'static str);

/// El correo (MC-02), el borrador (MC-06), la subida (MC-03) y los cambios de Drive (MC-04 y MC-07) pueden haberse hecho aunque
/// fallen; lo demás, no. Cada uno con su prefijo y su motivo.
pub(super) fn unknown_check(a: &Action) -> Option<UnknownCheck> {
    match a {
        // Un borrador nunca sale, pero puede quedar creado: que no se repita a ciegas (MC-06).
        Action::Gmail(GmailAction::Draft(_)) => {
            Some((gmail::drafted_unknown, gmail::MOTIVE_UNKNOWN_DRAFTED))
        }
        Action::Gmail(_) => Some((gmail::sent_unknown, gmail::MOTIVE_UNKNOWN)),
        Action::Drive(
            DriveAction::Rename { .. }
            | DriveAction::Move { .. }
            | DriveAction::Trash { .. }
            | DriveAction::Share { .. },
        ) => Some((drive::applied_unknown, drive::MOTIVE_UNKNOWN_APPLIED)),
        Action::Drive(_) => Some((drive::upload_unknown, drive::MOTIVE_UNKNOWN)),
        _ => None,
    }
}

/// Responde al modelo hasta que deje de pedir herramientas, como mucho `MAX_STEPS` rondas. Cada
/// llamada va en orden y de una en una. El asistente con llamadas se guarda con su nativo antes de
/// los resultados, y cada resultado va en su propio turno `Tool`.
pub(super) async fn answer<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    s: &mut Session,
    mut reply: Result<AssistantTurn, TurnError>,
) -> Result<String, TurnError> {
    let (db, now) = (ctx.db, ctx.now);
    let mut steps = 0;
    loop {
        let turn = match reply {
            Ok(turn) => turn,
            Err(e) => return fail(db, s, e, now),
        };
        let calls: Vec<(&str, &str, &Value)> = turn
            .parts()
            .iter()
            .filter_map(|p| match p {
                Part::ToolCall {
                    call_id,
                    name,
                    args,
                } => Some((call_id.as_str(), name.as_str(), args)),
                Part::Text(_) | Part::Image { .. } | Part::ToolResult { .. } => None,
            })
            .collect();
        if calls.is_empty() {
            let text = finish(db, s, &turn, now)?;
            // MA-01: sin ninguna ronda de herramientas en el turno, una acción «hecha» no está comprobada.
            // shortcut: steps cuenta rondas, no éxitos; contar solo resultados sin error si la G3 o el registro muestran que se cuela
            if steps == 0 && claims_done(&text_of(&turn)) {
                return Ok(format!("{text}{UNVERIFIED}"));
            }
            return Ok(text);
        }
        if steps == MAX_STEPS {
            // La ronda de más ni se ejecuta ni se guarda: el aviso cierra el turno.
            tracing::warn!(sesion = s.id().get(), "límite de pasos con herramientas");
            ctx.not_done();
            push_marker(db, s, STOPPED, now)?;
            return Ok(STOPPED.to_owned());
        }
        steps += 1;
        let native = turn.native().clone();
        s.push(
            db,
            Role::Assistant,
            turn.parts().to_vec(),
            Some(native),
            now,
        )
        .map_err(internal)?;
        // Las capturas del paso: van después de todos sus resultados, que la API exige seguidos.
        let mut shots = Vec::new();
        for (i, &(call_id, name, args)) in calls.iter().enumerate() {
            if ctx.cancel.is_cancelled() {
                let pending = calls[i..].iter().map(|c| c.0);
                return close_cancelled(ctx, s, pending, shots, TurnError::Cancelled);
            }
            let (out, shot, go_on) = call(ctx, s, name, args, shots.is_empty()).await;
            push_result(ctx, s, tool_result(call_id, &out))?;
            shots.extend(shot);
            // El turno no sigue, pero antes las llamadas pendientes reciben su respuesta.
            if let Err(e) = go_on {
                return close_cancelled(ctx, s, calls[i + 1..].iter().map(|c| c.0), shots, e);
            }
        }
        push_shots(ctx, s, shots)?;
        // Cancelado tras la última llamada: la petición da `Cancelled` y deja el marcador.
        reply = ask(ctx.router, s, ctx.cancel).await;
    }
}

/// El turno acaba a mitad de una ronda: las llamadas sin respuesta reciben `cancelado`, en orden,
/// después van las capturas ya hechas (su resultado dice «adjunta») y, al final, el marcador de
/// `err`. Así el historial sigue siendo válido para el proveedor.
fn close_cancelled<'a, R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    s: &mut Session,
    pending: impl Iterator<Item = &'a str>,
    shots: Vec<Part>,
    err: TurnError,
) -> Result<String, TurnError> {
    for call_id in pending {
        push_result(ctx, s, cancelled_result(call_id))?;
    }
    push_shots(ctx, s, shots)?;
    fail(ctx.db, s, err, ctx.now)
}

/// Las capturas del paso en un turno `User`, tras todos sus resultados (la API los exige seguidos).
/// Si no se puede guardar, es `Internal` y la sesión se descarta con su «adjunta».
fn push_shots<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    s: &mut Session,
    shots: Vec<Part>,
) -> Result<(), TurnError> {
    if shots.is_empty() {
        return Ok(());
    }
    let user = std::iter::once(Part::Text(SHOT_NOTE.to_owned()))
        .chain(shots)
        .collect();
    s.push(ctx.db, Role::User, user, None, ctx.now)
        .map_err(internal)?;
    Ok(())
}

/// Guarda un resultado en su propio turno `Tool`; desde ese momento la conversación lleva
/// contenido ajeno (ADR-18), también para las llamadas siguientes de la misma respuesta.
fn push_result<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    s: &mut Session,
    result: Part,
) -> Result<(), TurnError> {
    s.push(ctx.db, Role::Tool, vec![result], None, ctx.now)
        .map_err(internal)?;
    ctx.tainted.set(true);
    Ok(())
}

/// Resultado `cancelado` para una llamada (cierra el turno cortado al arrancar y al retomar;
/// ADR-59 de PN.5). `pub(crate)` porque lo usa `Session::load` desde `agent/session.rs`.
pub(crate) fn cancelled_result(call_id: &str) -> Part {
    Part::ToolResult {
        call_id: call_id.to_owned(),
        content: CANCELLED_RESULT.to_owned(),
        is_error: true,
    }
}

/// Datos de la fila de `actions` que no salen del resultado.
pub(super) struct Entry {
    /// `None`: no se llegó a clasificar (ver [`risk_columns`]).
    pub(super) risk: Option<Risk>,
    pub(super) approval: Approval,
    /// Va a `detail_json` como `{"motivo": …}`.
    pub(super) motive: Option<&'static str>,
    pub(super) duration_ms: Option<i64>,
    /// Solo un `sudo` de Windows: el `.exe`, su SHA-256 y sus parámetros, para `detail_json`.
    pub(super) elevation: Option<Elevation>,
}

/// Qué pasa con una acción antes de ejecutarla.
pub(super) enum Gate {
    Run(Authorized),
    /// Un `sudo`, con la copia de lo que mostró su ventana: se ejecuta solo si coincide (TD N1).
    RunSudo(Authorized, Box<SudoRequest>),
    /// No se ejecuta: lo que recibe el modelo y su fila.
    Stop(ToolOutput, Entry),
    /// Fallo de programa: el turno no sigue.
    Broken,
}

/// Una llamada: nombre → `parse` → [`gate`] → ejecutar o no, con su fila en `actions` si hubo
/// `Action` (RF-08.3). Da el resultado para el modelo, la imagen de una captura y `Err` si el turno
/// no puede seguir. `shot_allowed`: aún no hay captura en el paso.
pub(super) async fn call<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    s: &Session,
    name: &str,
    args: &Value,
    shot_allowed: bool,
) -> (ToolOutput, Option<Part>, Result<(), TurnError>) {
    // Contra las herramientas congeladas de la sesión, no contra las que conoce `parse`.
    if !s.tools().iter().any(|t| t.name == name) {
        tracing::debug!(tool = ?name, "herramienta desconocida");
        ctx.not_done();
        return (
            tools::done(Outcome::NotExecuted, UNKNOWN_TOOL),
            None,
            Ok(()),
        );
    }
    let env = ctx.tools.policy_env(ctx.tainted.get());
    let action = match Action::parse(name, args, &env) {
        Ok(action) => action,
        Err(e) => {
            // Con `?`: el texto puede llevar la `action` que mandó el modelo, y así va escapado.
            tracing::debug!(tool = name, error = ?e.message(), "argumentos no válidos");
            ctx.not_done();
            return (tools::done(Outcome::NotExecuted, e.message()), None, Ok(()));
        }
    };
    // RF-05.12: el turno del usuario ya está en `s` (`Conversation` lo guarda antes de `ask`).
    let untyped = recipients::unverified(&action, s.turns());
    let asked = summary(&action);
    let mut shot = None;
    let (out, entry, summary) = match gate(ctx, action, env, untyped).await {
        // Una sola por paso; y sin visión no se captura, porque la imagen no se podría enviar (C11).
        Gate::Run(a) if is_screenshot(&a) && !shot_allowed => {
            tracing::info!(tool = name, "otra captura en el mismo paso");
            not_run(&a, ONE_SHOT, "una_captura_por_paso")
        }
        Gate::Run(a) if is_screenshot(&a) && !ctx.router.vision_available() => {
            tracing::info!(tool = name, "captura sin proveedor que acepte imágenes");
            not_run(&a, NO_VISION, "sin_proveedor_de_imagenes")
        }
        Gate::Run(a) if is_screenshot(&a) => {
            let summary = summary(a.action());
            let entry = starting(name, &summary, &a);
            let run = async {
                match ctx.tools.executor.run_screenshot(a, ctx.cancel).await {
                    Ok(image) => {
                        shot = Some(image);
                        tools::done(Outcome::Ok, SCREENSHOT_ATTACHED)
                    }
                    Err(out) => out,
                }
            };
            let (out, entry) = timed(entry, run).await;
            (out, entry, summary)
        }
        // Con lo que se ejecuta: una carpeta pedida por nombre queda con su ruta (F2-U17, D1).
        Gate::Run(a) => {
            let summary = summary(a.action());
            let (out, entry) = match power_first(ctx, s, name, &summary, &a, None) {
                Err((out, e)) => return (out, None, Err(e)),
                Ok(Some(stopped)) => stopped,
                Ok(None) => {
                    let entry = starting(name, &summary, &a);
                    // Las notas necesitan la `Db` del turno, que el ejecutor no tiene (F2-U18, N1).
                    if matches!(a.action(), Action::Notes(_)) {
                        let run = async { tools::notes::run(ctx.db, &a, s.channel(), ctx.now) };
                        timed(entry, run).await
                    } else {
                        // El registro distingue «no salió» de «puede haber salido» (SF-M1): sin
                        // columna nueva, en el motivo, como `sigue_en_segundo_plano`.
                        let check = unknown_check(a.action());
                        let (out, entry) =
                            timed(entry, ctx.tools.executor.run(a, ctx.cancel)).await;
                        let unknown = check.filter(|(said, _)| said(&out)).map(|(_, m)| m);
                        let motive = entry.motive.or(unknown);
                        (out, Entry { motive, ..entry })
                    }
                }
            };
            (out, entry, summary)
        }
        Gate::RunSudo(a, shown) => {
            let summary = summary(a.action());
            let (out, entry) = match power_first(ctx, s, name, &summary, &a, Some(&shown)) {
                Err((out, e)) => return (out, None, Err(e)),
                Ok(Some(stopped)) => stopped,
                Ok(None) => {
                    let entry = starting(name, &summary, &a);
                    let mut elevation = None;
                    let run = async {
                        let (out, record) =
                            ctx.tools.executor.run_sudo(a, &shown, ctx.cancel).await;
                        elevation = record;
                        out
                    };
                    let (out, entry) = timed(entry, run).await;
                    (out, Entry { elevation, ..entry })
                }
            };
            (out, entry, summary)
        }
        Gate::Stop(out, entry) => {
            tracing::info!(
                tool = name,
                approval = entry.approval.as_sql(),
                "no se ejecuta"
            );
            (out, entry, asked)
        }
        Gate::Broken => {
            let out = tools::done(
                Outcome::NotExecuted,
                "no se pudo pedir la aprobación; no se ejecutó",
            );
            return (out, None, Err(TurnError::Internal));
        }
    };
    let logged = log(ctx, s, name, &summary, &out, entry);
    (out, shot, logged)
}

/// Lo que recibe el modelo si no se pudo escribir la fila «pedida» de una orden de energía.
const POWER_NOT_LOGGED: &str = "no se pudo registrar la orden; no se ejecutó";

/// RF-08.3 (M3): con apagar, reiniciar o cerrar sesión el demonio puede morir antes de `log`, así
/// que la fila «pedida» va antes. `Ok(None)`: no es de energía, o ya está su fila y se lanza.
/// `Ok(Some)`: un «para» llegó tras escribirla; no se lanza y esta es la segunda fila (SF M2).
/// `Err`: no se pudo escribir y no se lanza.
fn power_first<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    s: &Session,
    name: &str,
    summary: &str,
    a: &Authorized,
    sudo: Option<&SudoRequest>,
) -> Result<Option<(ToolOutput, Entry)>, (ToolOutput, TurnError)> {
    if !is_power(a, sudo) {
        return Ok(None);
    }
    // `en_curso` es el motivo de la fila «pedida»: `POWER_NOT_LOGGED` solo lo recibe el modelo si
    // esta fila no se escribe.
    let (out, requested, _) = not_run(a, POWER_NOT_LOGGED, "en_curso");
    log(ctx, s, name, summary, &out, requested).map_err(|e| (out, e))?;
    tracing::info!(tool = name, "orden de energía registrada antes de lanzarla");
    if !ctx.cancel.is_cancelled() {
        return Ok(None);
    }
    let entry = Entry {
        risk: Some(a.risk()),
        approval: approval_of(a),
        motive: Some("cancelada_antes_de_ejecutar"),
        duration_ms: None,
        elevation: None,
    };
    Ok(Some((
        tools::done(Outcome::Cancelled, CANCELLED_RESULT),
        entry,
    )))
}

/// Órdenes tras las que el demonio puede no llegar a escribir su fila: apagar, reiniciar y cerrar
/// sesión de `system`, y un comando (o lo que lanza un `sudo`) con algún tramo `Power` según la
/// política (`systemctl poweroff`, `reboot`, `loginctl terminate-session`…).
///
/// Convención del registro: una fila con motivo `en_curso` sin otra posterior de la misma orden
/// quiere decir «se lanzó o iba a lanzarse; resultado desconocido» (por ejemplo, el equipo se apagó).
// shortcut: una «pedida» sola no distingue «se lanzó y el equipo se apagó» de «el demonio murió antes de lanzarla», y la real no apunta a su «pedida» (se emparejan por orden y resumen); guardar el arranque del demonio o la referencia si el registro tiene que distinguirlas.
pub(super) fn is_power(a: &Authorized, sudo: Option<&SudoRequest>) -> bool {
    let command = match (a.action(), sudo) {
        (
            Action::System(SystemAction::Poweroff | SystemAction::Reboot | SystemAction::Logout),
            _,
        ) => return true,
        // En Windows un `sudo` queda fuera del *job* y puede no volver (o apagar sin decirlo): siempre.
        (_, Some(_)) if cfg!(windows) => return true,
        // Sin `shlex`, que es de Linux (las rutas llevan `\`): decide el nombre del programa.
        (Action::Command(line), None)
            if cfg!(windows)
                && line
                    .command
                    .split_whitespace()
                    .next()
                    .is_some_and(windows_power) =>
        {
            return true;
        }
        // El riesgo de un `sudo` es `Sudo`, que tapa el `Power` de dentro: se mira lo que lanza.
        (_, Some(request)) => match shlex::try_join(request.argv().iter().map(String::as_str)) {
            Ok(command) => command,
            // Ante la duda, la fila va antes: de más no se pierde nada.
            Err(_) => return true,
        },
        (Action::Command(line), None) => line.command.clone(),
        _ => return false,
    };
    segment_risks(&command, a.env()).contains(&Risk::Confirm(Reason::Power))
}

/// ¿`program` (un nombre o una ruta de Windows) apaga, reinicia o cierra la sesión?
pub(super) fn windows_power(program: &str) -> bool {
    matches!(
        program_name(program).as_str(),
        "shutdown" | "logoff" | "slidetoshutdown"
    )
}

fn is_screenshot(a: &Authorized) -> bool {
    matches!(a.action(), Action::Desktop(DesktopAction::Screenshot))
}

/// Una acción autorizada que el turno no ejecuta: `text` para el modelo y su fila con `motive`.
fn not_run(a: &Authorized, text: &str, motive: &'static str) -> (ToolOutput, Entry, String) {
    let entry = Entry {
        risk: Some(a.risk()),
        approval: approval_of(a),
        motive: Some(motive),
        duration_ms: None,
        elevation: None,
    };
    (
        tools::done(Outcome::NotExecuted, text),
        entry,
        summary(a.action()),
    )
}

/// La fila de lo que se va a ejecutar, sin la duración.
fn starting(tool: &str, summary: &str, a: &Authorized) -> Entry {
    // shortcut: si el demonio muere de golpe (SIGKILL, OOM, corte de luz) o un cierre pasa de
    // SHUTDOWN_GRACE, queda esta línea en journald (con la aprobación) pero no la fila; escribir
    // antes una fila «en_curso» como power_first si alguna vez falta en actions una acción que
    // journald sí tiene.
    tracing::info!(tool, resumen = %summary, approval = approval_of(a).as_sql(), "se ejecuta");
    Entry {
        risk: Some(a.risk()),
        approval: approval_of(a),
        motive: None,
        duration_ms: None,
        elevation: None,
    }
}

/// Espera a `run` y anota en la fila lo que tardó.
///
/// Invariante (G2 de F2, SF BAJO-3): toda ejecución real pasa por aquí, y solo ella pone
/// `duration_ms`; `insert_action` lo usa para saber si un `error` llegó a lanzarse.
async fn timed(entry: Entry, run: impl Future<Output = ToolOutput>) -> (ToolOutput, Entry) {
    let start = Instant::now();
    let out = run.await;
    // Desborda a los 292 millones de años: saturar no oculta nada.
    let ms = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
    // `actions` no tiene un estado para «sigue en segundo plano»: va en el motivo (M2).
    let motive = entry
        .motive
        .or(command::left_running(&out).then_some("sigue_en_segundo_plano"));
    let entry = Entry {
        duration_ms: Some(ms),
        motive,
        ..entry
    };
    (out, entry)
}

/// Guarda la fila de la acción. Sin ella el turno no sigue: lo ejecutado debe quedar registrado.
pub(super) fn log<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    s: &Session,
    tool: &str,
    summary: &str,
    out: &ToolOutput,
    entry: Entry,
) -> Result<(), TurnError> {
    let detail = match &entry.elevation {
        Some(e) => Some(elevation_detail(
            &e.exe,
            &e.sha256,
            &hide_params(&e.exe, &e.params),
            out.outcome.as_sql(),
            entry.approval.as_sql(),
            entry.motive,
        )),
        None => entry.motive.map(|m| json!({ "motivo": m }).to_string()),
    };
    let (risk, needs_approval) = risk_columns(entry.risk);
    let row = NewAction {
        // shortcut: la hora del turno (la de sus turnos), no la de la acción; usar `Db::local_now()` si el registro necesita la hora exacta.
        ts: ctx.now,
        session_id: Some(s.id().get()),
        tool,
        summary,
        detail_json: detail.as_deref(),
        risk: &risk,
        needs_approval,
        approval: entry.approval,
        outcome: out.outcome,
        exit_code: out.exit_code,
        duration_ms: entry.duration_ms,
    };
    match ctx.db.insert_action(&row) {
        Ok(_) => {
            ctx.logged.borrow_mut().push((out.outcome, entry.approval));
            Ok(())
        }
        Err(e) => {
            tracing::error!(
                tool,
                resumen = %summary,
                outcome = out.outcome.as_sql(),
                error = %e,
                "no se pudo registrar la acción"
            );
            Err(TurnError::Internal)
        }
    }
}

/// `actions.risk` y `needs_approval` de una fila: todo `Confirm` pide aprobación, y la BD rechaza que
/// se ejecute sin ella (TD N3). Sin clasificar no se ejecutó nada: no cuenta como crítica.
pub(super) fn risk_columns(risk: Option<Risk>) -> (String, bool) {
    match risk {
        Some(risk) => (risk.as_log(), matches!(risk, Risk::Confirm(_))),
        None => (UNCLASSIFIED.to_owned(), false),
    }
}
