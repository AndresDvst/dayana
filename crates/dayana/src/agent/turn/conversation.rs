//! La conversación de un canal: sesión, compactación y el turno completo.

use std::cell::Cell;
use std::pin::pin;

use dayana_common::config::AppsOff;
use dayana_common::db::Db;
use dayana_common::dbus_api::WireMood;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::agent::compact::{COMPACT_AT, estimate_session, estimate_tokens, transcript};
use crate::agent::session::Session;
use crate::agent::{Channel, Part, Role, SessionId};
use crate::exec::CommandRunner;
use crate::google::GoogleApp;
use crate::providers::http::TURN_BUDGET;
use crate::providers::{AssistantTurn, Router, RouterError, Stop};
use crate::tools::{self};

use super::finish::{fail, internal, text_of};
use super::mood::mood_for;
use super::steps::answer;
use super::{
    COMPACT_BACKOFF, COMPACT_PROMPT, SUMMARY_CLOSE, SUMMARY_OPEN, SYSTEM_TEXT, SYSTEM_VOICE,
    ToolCtx, TurnCtx, TurnError, USER_DATA_UNREADABLE,
};

impl Default for Conversation {
    fn default() -> Self {
        Self::new()
    }
}

/// Los canales que conversan (F3-U07a): el de cada petición y el de cada `Conversation`. Las
/// sesiones `MeetSummary` y `Compaction` no pasan por aquí, así que no hay rama imposible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnChannel {
    Text,
    Voice,
}

impl TurnChannel {
    /// El canal de la sesión en la BD.
    pub fn channel(self) -> Channel {
        match self {
            TurnChannel::Text => Channel::Text,
            TurnChannel::Voice => Channel::Voice,
        }
    }
}

/// Sesión actual de un canal (texto o voz).
#[derive(Debug)]
pub struct Conversation {
    /// Decide el prompt y si la sesión rota a medianoche (F3-U07a).
    channel: TurnChannel,
    current: Option<Session>,
    /// Cuándo falló el último resumen; hasta `COMPACT_BACKOFF` después no se pide otro.
    compact_failed: Option<Instant>,
    /// La conversación tiene resultados de herramientas (ADR-18, CC-09.1). Solo sube (`|=` al acabar
    /// cada turno), sigue tras compactar y solo se borra al abrir una sesión nueva de verdad.
    tainted: bool,
    /// La emoción del último turno (MB-16): `None` al empezar cada `send` y si el turno falla.
    last_mood: Option<WireMood>,
}

impl Conversation {
    /// Conversación de texto.
    pub fn new() -> Self {
        Self::new_for(TurnChannel::Text)
    }

    /// Conversación de `channel`.
    pub fn new_for(channel: TurnChannel) -> Self {
        Self {
            channel,
            current: None,
            compact_failed: None,
            tainted: false,
            last_mood: None,
        }
    }

    /// Un turno completo: sesión → compactar si hace falta → modelo → texto para el usuario.
    ///
    /// - Si el resumen por umbral falla, se envía sin compactar; si se cancela durante el
    ///   resumen, devuelve `Cancelled` y la sesión no cambia.
    /// - Tras un resumen fallido no se pide otro durante `COMPACT_BACKOFF`.
    /// - Un `ContextTooLong` compacta y reintenta una vez; tras una compactación (lograda o
    ///   no) en el mismo turno, o sin poder compactar, es `StillTooLong`.
    /// - Cada petición al modelo tiene `TURN_BUDGET`; al vencer da `TimedOut`.
    /// - Las llamadas a herramientas se atienden en el bucle de `answer` (hasta `MAX_STEPS`).
    /// - Al cambiar el día local (`now`) se abre una sesión nueva, sin resumen (ADR-08).
    /// - Tras un `Internal` el siguiente `send` abre una sesión nueva.
    // shortcut: 8 parámetros por el `ToolCtx` nuevo; agrupar `input`/`new_session`/`now` en una estructura si crece.
    #[allow(clippy::too_many_arguments)]
    pub async fn send<R: CommandRunner>(
        &mut self,
        db: &Db,
        router: &Router,
        tools: &ToolCtx<'_, R>,
        input: &str,
        new_session: bool,
        now: &str,
        cancel: &CancellationToken,
    ) -> Result<String, TurnError> {
        self.last_mood = None;
        let result = self
            .run(db, router, tools, input, new_session, now, cancel)
            .await;
        if matches!(result, Err(TurnError::Internal)) {
            // La sesión puede acabar en un turno de usuario sin respuesta (p. ej. no se pudo
            // guardar el marcador): continuarla rompería la alternancia.
            self.current = None;
        }
        result
    }

    // shortcut: los mismos 8 parámetros que `send`.
    #[allow(clippy::too_many_arguments)]
    async fn run<R: CommandRunner>(
        &mut self,
        db: &Db,
        router: &Router,
        tools: &ToolCtx<'_, R>,
        input: &str,
        new_session: bool,
        now: &str,
        cancel: &CancellationToken,
    ) -> Result<String, TurnError> {
        if input.trim().is_empty() {
            return Err(TurnError::EmptyInput);
        }
        let channel = self.channel;
        let session = match &mut self.current {
            // Sesión diaria solo en el texto (ADR-08): la `{fecha_hora}` del prompt es la del día en
            // curso. La de voz no rota a medianoche: la decide `new_session`.
            Some(s)
                if !new_session
                    && (self.channel == TurnChannel::Voice || same_day(s.started_at(), now)) =>
            {
                s
            }
            // Pedida, otro día o tras `Internal`: no lleva ningún resultado anterior.
            slot => {
                // Solo si se creó: un fallo de la BD no deja sin marca la sesión anterior.
                let off = offered_off(tools, cancel).await;
                let fresh = session(db, now, self.channel, off, None)?;
                self.tainted = false;
                slot.insert(fresh)
            }
        };
        let ctx = TurnCtx {
            db,
            router,
            tools,
            now,
            cancel,
            tainted: Cell::new(self.tainted),
            expired: Cell::new(false),
            logged: Default::default(),
        };
        let tokens = estimate_session(session) + estimate_tokens(input);
        let backoff = self
            .compact_failed
            .is_some_and(|at| at.elapsed() < COMPACT_BACKOFF);
        // Una sesión vacía no se compacta: una entrada enorme va tal cual. Una captura de un turno
        // anterior tampoco se reenvía en cada petición: se compacta y queda como `[imagen]` (F5-U06).
        let compacted =
            !session.turns().is_empty() && (tokens > COMPACT_AT || has_image(session)) && !backoff;
        let summary = if compacted {
            tracing::info!(
                sesion = session.id().get(),
                tokens,
                "se compacta la sesión antes de enviar"
            );
            // La entrada aún no está guardada: si se cancela, la sesión no cambia.
            match summarize(db, router, session, now, cancel).await {
                Ok(summary) => Some(summary),
                Err(TurnError::Cancelled) => return Err(TurnError::Cancelled),
                // Solo la captura obligaba a compactar: la transcripción literal, que ya la deja
                // como `[imagen]`, cabe y sustituye al resumen. Sin ella, la sesión quedaría con la
                // imagen (y sin poder enviarse si nadie acepta imágenes) durante la espera.
                Err(e) if tokens <= COMPACT_AT => {
                    tracing::warn!(sesion = session.id().get(), error = %e,
                        "no se pudo resumir la sesión con la captura; sigue con su transcripción");
                    Some(transcript(session))
                }
                // Sin esta salida, cada `send` volvería a pedir el resumen que falla. Con el
                // plazo vencido, el envío da `TimedOut` y deja su marcador.
                Err(e) => {
                    tracing::warn!(sesion = session.id().get(), error = %e,
                        "no se pudo resumir; se envía sin compactar");
                    self.compact_failed = Some(Instant::now());
                    None
                }
            }
        } else {
            None
        };
        match summary {
            Some(summary) => {
                let off = offered_off(tools, cancel).await;
                *session = resume(db, session, channel, off, &summary, input, now)?
            }
            None => {
                let user = vec![Part::Text(input.to_owned())];
                session
                    .push(db, Role::User, user, None, now)
                    .map_err(internal)?;
            }
        }
        let mut reply = ask(router, session, cancel).await;
        // `StillTooLong` aquí es el `ContextTooLong` del proveedor. Con el resumen en espera
        // tampoco se compacta.
        if !compacted && !backoff && matches!(reply, Err(TurnError::StillTooLong)) {
            tracing::info!(
                sesion = session.id().get(),
                tokens = estimate_session(session),
                "contexto demasiado largo; se compacta y se reintenta una vez"
            );
            // La entrada ya está guardada: el resumen la incluye y la sesión nueva la repite literal.
            let off = offered_off(tools, cancel).await;
            match summarize(db, router, session, now, cancel)
                .await
                .and_then(|summary| resume(db, session, channel, off, &summary, input, now))
            {
                Ok(fresh) => *session = fresh,
                // La sesión vieja acaba en un turno de usuario: el marcador mantiene la alternancia.
                Err(e) => {
                    if !matches!(e, TurnError::Cancelled) {
                        self.compact_failed = Some(Instant::now());
                    }
                    return fail(db, session, e, now);
                }
            }
            reply = ask(router, session, cancel).await;
        }
        let result = answer(&ctx, session, reply).await;
        // También si el turno acabó en error: los resultados ya están en la sesión.
        self.tainted |= ctx.tainted.get();
        if result.is_ok() {
            self.last_mood = mood_for(&ctx.logged.borrow());
        }
        result
    }

    pub fn current(&self) -> Option<&Session> {
        self.current.as_ref()
    }

    /// La emoción del último turno para la señal `Mood` (MB-16, RF-06.8).
    pub fn last_mood(&self) -> Option<WireMood> {
        self.last_mood
    }
}

/// ¿Lleva la sesión alguna imagen?
fn has_image(session: &Session) -> bool {
    session
        .turns()
        .iter()
        .flat_map(|t| &t.parts)
        .any(|p| matches!(p, Part::Image { .. }))
}

/// `now` es `YYYY-MM-DD HH:MM` (`Db::local_now`): el día son los 10 primeros caracteres. Uno mal
/// formado nunca es el mismo día: se abre otra sesión antes que fechar mal el prompt.
fn same_day(started_at: &str, now: &str) -> bool {
    started_at
        .get(..10)
        .is_some_and(|day| now.get(..10) == Some(day))
}

/// Las apps que no se ofrecen en una sesión nueva: las apagadas y, sin cliente o sin su permiso
/// (`gmail.send`, `drive.file`), también Gmail (MC-02) y Drive (MC-03). La política sigue con las de
/// la configuración: si el modelo la pidiera igualmente, el 403 da `MissingPermission`.
/// Cancelar el turno no espera al *token*: esas apps no se ofrecen en esa sesión.
async fn offered_off<R: CommandRunner>(
    tools: &ToolCtx<'_, R>,
    cancel: &CancellationToken,
) -> AppsOff {
    let mut off = tools.apps_off;
    let google = [
        (GoogleApp::Gmail, tools.executor.gmail().map(|g| g.auth())),
        (GoogleApp::Drive, tools.executor.drive().map(|d| d.auth())),
    ];
    // Una sola cuenta: el primer `offered` trae el *token* y el segundo ya sabe los permisos.
    for (app, auth) in google {
        if off.is_off(app.app()) {
            continue;
        }
        let offered = match auth {
            Some(auth) => tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    tracing::warn!(app = app.name(), "turno cancelado antes de saber el permiso de Google; la herramienta no se ofrece en esta sesión");
                    false
                }
                offered = auth.offered(app) => offered,
            },
            None => false,
        };
        if !offered {
            off = off.with(app.app());
        }
    }
    off
}

/// Sesión de `channel` con el prompt congelado: `SYSTEM_TEXT` o `SYSTEM_VOICE`
/// y, al final, las notas «sobre ti» (F2-U18, N7). La sesión `Compaction` no pasa por aquí: no lleva
/// datos del usuario.
fn session(
    db: &Db,
    now: &str,
    channel: TurnChannel,
    apps_off: AppsOff,
    from: Option<SessionId>,
) -> Result<Session, TurnError> {
    let base = match channel {
        TurnChannel::Text => SYSTEM_TEXT,
        TurnChannel::Voice => SYSTEM_VOICE,
    };
    let mut prompt = base.replace("{fecha_hora}", now);
    match tools::notes::about_user_block(db) {
        Ok(Some(block)) => {
            // Los dos prompts acaban en salto de línea: con este queda una línea en blanco antes.
            prompt.push('\n');
            prompt.push_str(&block);
        }
        Ok(None) => {}
        // Sin el bloque solo falta contexto: no se pierde ni se oculta ningún dato, y un fallo al leer
        // las notas no debe impedir hablar con Dayana. La línea fija evita que el modelo dé por hecho
        // que no hay notas (SF M1).
        Err(e) => {
            tracing::warn!(
                error = %e,
                "no se pudieron leer las notas «sobre ti»; la sesión empieza sin ellas"
            );
            prompt.push('\n');
            prompt.push_str(USER_DATA_UNREADABLE);
        }
    }
    Session::new(
        db,
        channel.channel(),
        prompt.into(),
        tools::specs_for(apps_off).into(),
        now,
        from,
    )
    .map_err(internal)
}

/// Pide el resumen de toda la sesión en una sesión `Compaction` propia, sin herramientas.
async fn summarize(
    db: &Db,
    router: &Router,
    old: &Session,
    now: &str,
    cancel: &CancellationToken,
) -> Result<String, TurnError> {
    let mut req = Session::new(
        db,
        Channel::Compaction,
        COMPACT_PROMPT.into(),
        Vec::new().into(),
        now,
        None,
    )
    .map_err(internal)?;
    let user = vec![Part::Text(transcript(old))];
    req.push(db, Role::User, user, None, now)
        .map_err(internal)?;
    // El resumen no se guarda aquí: es el primer turno de la sesión nueva.
    let turn = ask(router, &req, cancel).await?;
    let text = text_of(&turn);
    // Un resumen cortado, rechazado o vacío perdería parte de la conversación sin avisar.
    match turn.stop() {
        Stop::EndTurn if !text.trim().is_empty() => Ok(text),
        stop => {
            tracing::warn!(sesion = old.id().get(), ?stop, "resumen no utilizable");
            // Cortado: la conversación no cabe ni resumida.
            Err(if stop == Stop::MaxTokens {
                TurnError::StillTooLong
            } else {
                TurnError::Invalid
            })
        }
    }
}

/// Sesión nueva del mismo canal que continúa `old`: un solo turno de usuario con el resumen y la
/// entrada literal, para no perder sus palabras exactas.
fn resume(
    db: &Db,
    old: &Session,
    channel: TurnChannel,
    apps_off: AppsOff,
    summary: &str,
    input: &str,
    now: &str,
) -> Result<Session, TurnError> {
    let mut s = session(db, now, channel, apps_off, Some(old.id()))?;
    // El resumen no puede cerrar su bloque ni abrir otro: sus marcos se neutralizan.
    let summary = summary
        .replace("[Fin del resumen", "(Fin del resumen")
        .replace(
            "[Resumen de la conversación anterior",
            "(Resumen de la conversación anterior",
        );
    let first = format!("{SUMMARY_OPEN}\n{summary}\n{SUMMARY_CLOSE}\n\n{input}");
    s.push(db, Role::User, vec![Part::Text(first)], None, now)
        .map_err(internal)?;
    Ok(s)
}

/// Una petición al modelo con su propio plazo, `TURN_BUDGET`. Al vencer se cancela por el camino
/// normal, para que quien llama deje el marcador, y da `TimedOut`. `StillTooLong` es el
/// `ContextTooLong` del proveedor.
pub(super) async fn ask(
    router: &Router,
    session: &Session,
    cancel: &CancellationToken,
) -> Result<AssistantTurn, TurnError> {
    let timer = cancel.child_token();
    let reply = {
        let mut req = pin!(router.complete(session, &timer));
        tokio::select! {
            biased;
            reply = &mut req => reply,
            () = tokio::time::sleep(TURN_BUDGET) => {
                timer.cancel();
                req.await
            }
        }
    };
    reply.map_err(|e| match e {
        // Una cancelación que no pidió el usuario es el plazo.
        RouterError::Cancelled if timer.is_cancelled() && !cancel.is_cancelled() => {
            TurnError::TimedOut
        }
        RouterError::Cancelled => TurnError::Cancelled,
        RouterError::ContextTooLong => TurnError::StillTooLong,
        e => TurnError::Router(e),
    })
}
