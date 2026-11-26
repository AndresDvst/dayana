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

/// Cómo retomar, si toca (ADR-59 de PN.5). El trabajador resuelve la cabeza, valida y carga la
/// sesión (escribiendo el cierre del cortado) y pasa la `Session` ya cargada a `Conversation::run`,
/// que la adopta sin releer. `Id` es para los caminos que no pasan por el trabajador (pruebas
/// directas de `Conversation`): `run` la resuelve con `Session::load`.
#[derive(Debug)]
pub enum ResumeInput {
    /// La cabeza que ya validó el trabajador; `run` la carga con `Session::load`.
    Id(SessionId),
    /// La sesión ya cargada (y validada) por el trabajador; `run` la adopta sin releer.
    Loaded(Session),
}

/// Lo que pide un turno: texto, si abre sesión nueva, si retoma una vieja y un adjunto futuro.
/// Reemplaza los 8 parámetros de `send`/`run` que había antes (ADR-59 de PN.5).
#[derive(Debug)]
pub struct Input<'a> {
    pub text: &'a str,
    pub new_session: bool,
    /// Cómo retomar, si toca; `None` sigue el flujo de siempre. `new_session` y `resume` son
    /// excluyentes (lo impone `dbus.rs`): el enum reemplaza la comprobación de tres capas.
    pub resume: Option<ResumeInput>,
    /// Reserva para PN4a (adjuntos); hoy siempre `None`. `Send` lo deja en `""`.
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
    /// - Con `input.resume` retoma una sesión vieja dentro de ella misma (ADR-59 de PN.5); el
    ///   trabajador ya resolvió la cabeza de la cadena. Si la de texto ya es esa sesión, se sigue
    ///   en memoria con `tainted = true`; si no, la carga y la adopta.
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
        // MEDIO 4: distinguir el `Internal` que rompe la sesión actual del que viene de
        // `Session::load` de OTRA sesión (antes de adoptar). El primero debe soltar
        // `current` (la sesión está corrupta); el segundo no toca la conversación de texto
        // en curso. La heurística: si se pedía retomar por `Id` una sesión distinta a la de
        // memoria y el id no cambió tras `run`, fue un `Session::load` fallido antes de
        // adoptar → no se suelta. En el resto de `Internal` se suelta.
        let before = self.current.as_ref().map(|s| s.id());
        let was_resume_other = input.resume.as_ref().map_or(false, |r| match r {
            ResumeInput::Id(id) => Some(*id) != before,
            // El trabajador ya cargó la sesión; si algo falla, la actual se corrompe.
            ResumeInput::Loaded(_) => false,
        });
        let result = self.run(db, router, tools, input, now, cancel).await;
        if matches!(result, Err(TurnError::Internal)) {
            let after = self.current.as_ref().map(|s| s.id());
            if !(was_resume_other && after == before) {
                self.current = None;
            }
            // `resumed_at` y la nota siempre se limpian tras un `Internal`.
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
        if input.text.trim().is_empty() {
            return Err(TurnError::EmptyInput);
        }
        let channel = self.channel;
        // El trabajador ya cargó la sesión (y escribió el cierre del cortado) o solo sabemos el id
        // (pruebas directas de `Conversation`); en el segundo caso `run` la carga con `Session::load`.
        // Se llama `resume_in` para no tapar la función `resume` de más abajo.
        let resume_in = input.resume.take();
        let loaded = matches!(resume_in, Some(ResumeInput::Loaded(_)) if !input.new_session);
        let resume_id: Option<SessionId> = match &resume_in {
            Some(ResumeInput::Id(id)) if !input.new_session => Some(*id),
            _ => None,
        };
        let session = if loaded {
            let Some(ResumeInput::Loaded(s)) = resume_in else {
                unreachable!()
            };
            // Adopta la cargada, sustituyendo la de memoria si la hay. La nota de retomar va para
            // que el primer `user` la lleve (ADR-59 de PN.5).
            self.resumed_at = Some(now.to_owned());
            self.resume_note = Some(resume_note(&s, now));
            self.tainted = true;
            self.compact_failed = None;
            self.current.insert(s)
        } else {
            match &mut self.current {
                // Retomar por `Id` con sesión de texto en memoria (ADR-59 de PN.5): si ya es esa
                // sesión, se sigue con ella (tainted); si no, se carga y se adopta. `new_session`
                // no entra aquí (lo decide el brazo de abajo).
                Some(s)
                    if let Some(target) = resume_id
                        && s.id() == target =>
                {
                    // Es la misma: se sigue en memoria, ahora tainted. La nota de retomar también
                    // va, para que el primer `user` la lleve (ADR-59 de PN.5).
                    self.tainted = true;
                    self.resumed_at = Some(now.to_owned());
                    self.resume_note = Some(resume_note(s, now));
                    s
                }
                Some(s) if let Some(target) = resume_id => {
                    // Carga la cabeza de la cadena que ya validó el trabajador; cierra el turno
                    // cortado al cargar y la adopta. La sesión de texto que hubiera antes se suelta
                    // de memoria y queda en la BD tal cual (solo se añade).
                    let loaded = Session::load(db, target)?;
                    self.resumed_at = Some(now.to_owned());
                    self.resume_note = Some(resume_note(&loaded, now));
                    self.tainted = true;
                    self.compact_failed = None;
                    *s = loaded;
                    s
                }
                // Sesión diaria solo en el texto (ADR-08): la `{fecha_hora}` del prompt es la del
                // día en curso. La de voz no rota a medianoche: la decide `new_session`. La
                // retomada compara con `resumed_at.unwrap_or(started_at)`.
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
                // Pedida, otro día, tras `Internal` o al retomar otra sesión: no lleva resultados
                // anteriores. El retomar anterior se pierde (se abrió una nueva de verdad). Si no
                // hay sesión en memoria (la primera vez o tras `Internal`) y se pide retomar por
                // `Id`, se carga la cabeza de la cadena (ADR-59 de PN.5).
                slot => {
                    if let Some(target) = resume_id
                        && slot.is_none()
                    {
                        let loaded = Session::load(db, target)?;
                        self.resumed_at = Some(now.to_owned());
                        self.resume_note = Some(resume_note(&loaded, now));
                        self.tainted = true;
                        self.compact_failed = None;
                        slot.insert(loaded)
                    } else {
                        // Solo si se creó: un fallo de la BD no deja sin marca la sesión anterior.
                        let off = offered_off(tools, cancel).await;
                        let fresh = session(db, now, self.channel, off, None)?;
                        self.tainted = false;
                        self.resumed_at = None;
                        self.resume_note = None;
                        slot.insert(fresh)
                    }
                }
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
        let tokens = estimate_session(session) + estimate_tokens(input.text);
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
                let off = offered_off(tools, cancel).await;
                *session = resume(db, session, channel, off, &summary, input.text, now)?;
                self.resumed_at = None;
                self.resume_note = None;
            }
            // Envío normal: si se retomó, la nota `RESUME_OPEN` va delante del `user`.
            None => {
                let user = if let Some(note) = self.resume_note.take() {
                    vec![Part::Text(note), Part::Text(input.text.to_owned())]
                } else {
                    vec![Part::Text(input.text.to_owned())]
                };
                session
                    .push(db, Role::User, user, None, now)
                    .map_err(internal)?;
            }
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
            let off = offered_off(tools, cancel).await;
            match summarize(db, router, session, now, cancel)
                .await
                .and_then(|summary| resume(db, session, channel, off, &summary, input.text, now))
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
