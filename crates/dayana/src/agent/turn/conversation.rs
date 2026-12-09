//! La conversación de un canal: sesión, compactación y el turno completo.

use std::cell::Cell;
use std::pin::pin;

use dayana_common::ATTACH_OPEN;
use dayana_common::config::AppsOff;
use dayana_common::db::Db;
use dayana_common::dbus_api::WireMood;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::agent::compact::{
    COMPACT_AT, IMAGE_TOKENS, estimate_session, estimate_tokens, transcript,
};
use crate::agent::session::Session;
use crate::agent::{Channel, Part, Role, SessionId};
use crate::exec::CommandRunner;
use crate::google::GoogleApp;
use crate::providers::http::TURN_BUDGET;
use crate::providers::{AssistantTurn, Router, RouterError, Stop};
use crate::tools::{self};

use super::attach::{self, user_parts};
use super::finish::{fail, internal, text_of};
use super::mood::mood_for;
use super::steps::answer;
use super::system::{OS_NAME, fill, installed_note};
use super::{
    COMPACT_BACKOFF, COMPACT_PROMPT, RESUME_OPEN, SUMMARY_CLOSE, SUMMARY_OPEN, SYSTEM_TEXT,
    SYSTEM_VOICE, ToolCtx, TurnCtx, TurnError, USER_DATA_UNREADABLE,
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
    /// Cuándo se retomó la sesión actual dentro de la vieja (ADR-59 de PN.5): `None` si la sesión
    /// empezó de cero o tras un `Internal` o `new_session`. La rotación del texto compara con
    /// `resumed_at.unwrap_or(started_at)`, así la retomada no rota en el primer envío.
    resumed_at: Option<String>,
    /// La nota `RESUME_OPEN` que va delante del primer `user` tras retomar (ADR-59 de PN.5). Se
    /// consume solo al guardar un `user` normal (rama `None`); no si ese envío compacta ni en el
    /// reintento por `StillTooLong`. La cancelación durante el resumen no la consume.
    resume_note: Option<String>,
}

/// Cómo retomar, si toca (ADR-59 de PN.5). El trabajador resuelve la cabeza de la cadena, la
/// valida y, si la sesión de origen no está en memoria, ya ha soltado la voz al esperar la
/// decisión del usuario; trae la `Session` ya cargada (con `Session::load`), y `run` la adopta
/// sin releer la BD.
///
/// Lo que pide un turno: texto, si abre sesión nueva, si retoma una vieja y un adjunto futuro.
/// Reemplaza los 8 parámetros de `send`/`run` que había antes (ADR-59 de PN.5).
#[derive(Debug)]
pub struct Input<'a> {
    pub text: &'a str,
    pub new_session: bool,
    /// La sesión a retomar ya cargada y validada por el trabajador; `None` sigue el flujo de
    /// siempre. `new_session` y `resume` son excluyentes (lo impone `dbus.rs`).
    pub resume: Option<Session>,
    /// La ruta absoluta de un adjunto (PN4a, ADR-61); `None` sin adjunto. La lee `run` antes de
    /// elegir la sesión.
    pub attachment: Option<&'a str>,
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
            resumed_at: None,
            resume_note: None,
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
    /// - Con `input.resume` retoma una sesión vieja dentro de ella misma (ADR-59 de PN.5): el
    ///   trabajador ya resolvió la cabeza y soltó la voz; aquí se adopta la sesión cargada.
    pub async fn send<R: CommandRunner>(
        &mut self,
        db: &Db,
        router: &Router,
        tools: &ToolCtx<'_, R>,
        input: Input<'_>,
        now: &str,
        cancel: &CancellationToken,
    ) -> Result<String, TurnError> {
        self.last_mood = None;
        // Un `Internal` deja la conversación inservible: se suelta al terminar el turno (el
        // siguiente `send` abre una sesión nueva). Retomar ya carga dentro de `run`, así que no
        // hay que distinguir de dónde vino el fallo.
        let result = self.run(db, router, tools, input, now, cancel).await;
        if matches!(result, Err(TurnError::Internal)) {
            self.current = None;
            self.resumed_at = None;
            self.resume_note = None;
        }
        result
    }

    async fn run<R: CommandRunner>(
        &mut self,
        db: &Db,
        router: &Router,
        tools: &ToolCtx<'_, R>,
        mut input: Input<'_>,
        now: &str,
        cancel: &CancellationToken,
    ) -> Result<String, TurnError> {
        // Un texto vacío vale si hay un adjunto: el adjunto por sí solo es una entrada válida.
        if input.text.trim().is_empty() && input.attachment.is_none() {
            return Err(TurnError::EmptyInput);
        }
        let channel = self.channel;
        // Primero se decide y después se escribe (§0.2 punto 4): un adjunto rechazado sale aquí
        // sin tocar `sessions` ni `turns` (solo un `pdftotext` lanzado deja su fila en `actions`).
        let mut attached = match input.attachment {
            Some(path) => Some(attach::read(db, router, tools, path, now, cancel).await?),
            None => None,
        };
        let user_parts = user_parts(input.text, attached.as_ref());
        // El trabajador ya validó y cargó la sesión a retomar (y soltó la voz si hacía
        // falta); aquí solo se adopta. Se llama `resume_in` para no tapar la función `resume`.
        let resume_in = input.resume.take();
        let session = if let Some(loaded) = resume_in {
            // Retomar dentro de una vieja: la cargada es la que sigue viva.
            // shortcut: una sesión retomada conserva su prompt congelado sin la línea de apps apagadas
            // (§9: no se edita); la barrera APP_OFF sigue negando. Se pone al día al compactar o al
            // abrir sesión nueva; mejorarlo si el modelo insiste en buscar otro camino.
            self.resumed_at = Some(now.to_owned());
            self.resume_note = Some(resume_note(&loaded, now));
            self.tainted = true;
            self.compact_failed = None;
            self.current.insert(loaded)
        } else {
            match &mut self.current {
                // Sesión diaria solo en el texto (ADR-08): la `{fecha_hora}` del prompt es la del
                // día en curso. La de voz no rota a medianoche: la decide `new_session`.
                Some(s)
                    if !input.new_session
                        && (self.channel == TurnChannel::Voice
                            || same_day(
                                self.resumed_at.as_deref().unwrap_or(s.started_at()),
                                now,
                            )) =>
                {
                    s
                }
                // Pedida, otro día, tras `Internal` o sin sesión en memoria: se abre una nueva.
                slot => {
                    // Solo si se creó: un fallo de la BD no deja sin marca la sesión anterior.
                    let apps = offered_off(tools, cancel).await;
                    let fresh = session(db, now, self.channel, apps, None)?;
                    self.tainted = false;
                    self.resumed_at = None;
                    self.resume_note = None;
                    slot.insert(fresh)
                }
            }
        };
        // Un archivo es contenido ajeno (CC-09.1, R-116): la marca va **después** de elegir la
        // sesión, porque abrir una nueva la borra, y en `self` y no solo en `ctx`, para que el
        // `return fail(…)` del reintento por `StillTooLong` tampoco la pierda.
        self.tainted |= attached.is_some();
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
        let tokens = estimate_session(session)
            + user_parts
                .iter()
                .map(|p| match p {
                    Part::Text(t) => estimate_tokens(t),
                    // Solo la imagen de este envío: una de un turno anterior ya obliga a compactar
                    // (`has_image`).
                    Part::Image { .. } => IMAGE_TOKENS,
                    _ => 0,
                })
                .sum::<usize>();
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
            // Al compactar se abre una sesión nueva con el prompt de hoy: la nota de retomar no
            // va (la sesión nueva ya trae la fecha actual), y el retomar se consume.
            Some(summary) => {
                let apps = offered_off(tools, cancel).await;
                *session = resume(db, session, channel, apps, &summary, &user_parts, now)?;
                self.resumed_at = None;
                self.resume_note = None;
            }
            // Envío normal: si se retomó, la nota `RESUME_OPEN` va delante del `user`.
            None => {
                let mut parts = Vec::with_capacity(user_parts.len() + 1);
                if let Some(note) = self.resume_note.take() {
                    parts.push(Part::Text(note));
                }
                parts.extend(user_parts.iter().cloned());
                session
                    .push(db, Role::User, parts, None, now)
                    .map_err(internal)?;
            }
        }
        // La fila del adjunto, ya con la sesión y el turno guardados (§0.2 punto 5).
        // Si el turno sale antes, el `Drop` de `Attachment` la deja sin sesión.
        if let Some(a) = &mut attached {
            a.log(session);
        }
        let mut reply = ask(router, session, cancel).await;
        // `StillTooLong` aquí es el `ContextTooLong` del proveedor. Con el resumen en espera
        // tampoco se compacta. El reintento no consume la nota de retomar (esta ya se consumió).
        if !compacted && !backoff && matches!(reply, Err(TurnError::StillTooLong)) {
            tracing::info!(
                sesion = session.id().get(),
                tokens = estimate_session(session),
                "contexto demasiado largo; se compacta y se reintenta una vez"
            );
            // La entrada ya está guardada: el resumen la incluye y la sesión nueva la repite literal.
            let apps = offered_off(tools, cancel).await;
            match summarize(db, router, session, now, cancel)
                .await
                .and_then(|summary| resume(db, session, channel, apps, &summary, &user_parts, now))
            {
                Ok(fresh) => {
                    *session = fresh;
                    self.resumed_at = None;
                    self.resume_note = None;
                }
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

    /// El id de la sesión actual, si la hay. Lo usa el trabajador para saber si la voz la tiene
    /// antes de soltarla al retomar (ADR-59 de PN.5).
    pub fn current_id(&self) -> Option<SessionId> {
        self.current.as_ref().map(Session::id)
    }

    /// Suelta la sesión de memoria sin tocar la BD (queda tal cual, solo se añade). Lo llama el
    /// trabajador al retomar si `voice.current()` es esa sesión, para que no haya dos `Session` en
    /// memoria para la misma fila (chocarían en `UNIQUE(session_id, seq)`). La orden siguiente de
    /// la voz abre otra (ADR-59 de PN.5).
    pub fn release(&mut self) {
        self.current = None;
        self.resumed_at = None;
        self.resume_note = None;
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

/// La nota `RESUME_OPEN` para el primer `user` tras retomar (ADR-59 de PN.5): la fecha actual y
/// la de inicio de la sesión, más el aviso de que lo que quedó sin terminar entonces no se hizo.
/// Se sustituyen `{now}` y `{started_at}` en `RESUME_OPEN` (vive en `dayana-common`).
fn resume_note(session: &Session, now: &str) -> String {
    RESUME_OPEN
        .replace("{now}", now)
        .replace("{started_at}", session.started_at())
}

/// Las apps que no se ofrecen en una sesión nueva: las apagadas y, sin cliente o sin su permiso
/// (`gmail.send`, `drive`), también Gmail (MC-02) y Drive (MC-03). La política sigue con las de
/// la configuración: si el modelo la pidiera igualmente, el 403 da `MissingPermission`.
/// Cancelar el turno no espera al *token*: esas apps no se ofrecen en esa sesión.
async fn offered_off<R: CommandRunner>(
    tools: &ToolCtx<'_, R>,
    cancel: &CancellationToken,
) -> AppsState {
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
    AppsState {
        not_offered: off,
        off_in_settings: tools.apps_off,
    }
}

/// Las apps de una sesión nueva, con nombre para no cruzar los dos conjuntos.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct AppsState {
    /// No se ofrecen sus herramientas: apagadas o sin cliente/permiso (`offered_off`).
    pub(super) not_offered: AppsOff,
    /// Solo las apagadas en Ajustes → Apps: las únicas que el prompt nombra (MA-01).
    pub(super) off_in_settings: AppsOff,
}

/// AR-11 (CC-11): sin esta línea el modelo cree que la app no existe y busca otro camino.
pub(super) const APPS_OFF_LINE: &str = "Apagadas en Ajustes → Apps: {apps}. Si te piden algo de ellas, responde «Eso está apagado en Ajustes → Apps» y no lo intentes con otra herramienta.";

/// Sesión de `channel` con el prompt congelado: `SYSTEM_TEXT` o `SYSTEM_VOICE` (con lo que añade la
/// plataforma), la línea
/// `APPS_OFF_LINE` con `apps.off_in_settings` y, al final, las notas «sobre ti» (F2-U18, N7).
/// Las herramientas son las de `specs_for(apps.not_offered)`. La sesión `Compaction` no pasa por aquí: no lleva
/// datos del usuario.
pub(super) fn session(
    db: &Db,
    now: &str,
    channel: TurnChannel,
    apps: AppsState,
    from: Option<SessionId>,
) -> Result<Session, TurnError> {
    let AppsState {
        not_offered,
        off_in_settings,
    } = apps;
    // Una app apagada en Ajustes nunca se ofrece.
    debug_assert!(off_in_settings.iter().all(|app| not_offered.is_off(app)));
    let base = match channel {
        TurnChannel::Text => SYSTEM_TEXT,
        TurnChannel::Voice => SYSTEM_VOICE,
    };
    let mut prompt = fill(base, now, OS_NAME, installed_note());
    // Solo las de la configuración: una app sin permiso no está «apagada» (MA-01).
    if !off_in_settings.is_empty() {
        let names: Vec<&str> = off_in_settings.iter().map(|app| app.name()).collect();
        prompt.push('\n');
        prompt.push_str(&APPS_OFF_LINE.replace("{apps}", &names.join(", ")));
        prompt.push('\n');
    }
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
        tools::specs_for(not_offered).into(),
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
    apps: AppsState,
    summary: &str,
    user_parts: &[Part],
    now: &str,
) -> Result<Session, TurnError> {
    let mut s = session(db, now, channel, apps, Some(old.id()))?;
    // El resumen no puede cerrar su bloque ni abrir otro: sus marcos se neutralizan.
    let summary = summary
        .replace("[Fin del resumen", "(Fin del resumen")
        .replace(
            "[Resumen de la conversación anterior",
            "(Resumen de la conversación anterior",
        );
    let head = format!("{SUMMARY_OPEN}\n{summary}\n{SUMMARY_CLOSE}");
    // El resumen va delante de lo escrito, en el mismo `Text`, como siempre. El marco de un adjunto
    // sin texto se queda en su propia parte: `transcript()` y la ventana lo reconocen por su inicio.
    let mut parts = user_parts.to_vec();
    match parts.first_mut() {
        Some(Part::Text(t)) if !t.starts_with(ATTACH_OPEN) => *t = format!("{head}\n\n{t}"),
        _ => parts.insert(0, Part::Text(head)),
    }
    s.push(db, Role::User, parts, None, now).map_err(internal)?;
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
