//! Meet (F5-U07, F5-U08a, F5-U08b, W-12a; RF-07.13, RF-06.5, RF-02.1c, CC-01, R-4, R-47). El audio
//! vive solo en memoria; lo único que sale de aquí hacia el `.md` son líneas de texto. `StartMeet` y
//! `StopMeet` llegan de D-Bus (Linux) o de la tubería (Windows) por un [`MeetLink`] y los atiende
//! [`run_branch`], una rama del `select!` de `main`. Ninguna herramienta del modelo tiene un
//! `MeetLink` (RF-05).

use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dayana_common::dbus_api::MeetWire;
use dayana_common::sanitize_line;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::alerts::{AlertStore, Level};
use session::{MeetError, Presence, Session, SessionDeps};

pub mod capture;
#[cfg(target_os = "linux")]
pub mod factory;
pub mod queue;
pub mod session;

/// En qué está Meet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MeetState {
    #[default]
    Off,
    Recording,
    /// Parada pedida: se vacía la cola antes de cerrar.
    Finishing,
}

impl MeetState {
    /// El texto del cable (D-Bus y tubería).
    #[must_use]
    pub fn wire(self) -> MeetWire {
        match self {
            MeetState::Off => MeetWire::Off,
            MeetState::Recording => MeetWire::Recording,
            MeetState::Finishing => MeetWire::Finishing,
        }
    }
}

/// Lo que se publica de Meet. `pending` = segmentos en la cola más el que está en curso.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MeetView {
    pub state: MeetState,
    /// Inicio de la reunión, en segundos desde 1970; 0 con `Off`.
    pub started_at: u64,
    pub pending: u32,
}

/// Por qué terminó una reunión.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// Lo pidió el usuario.
    Stopped,
    /// 60 s sin el audio de Edge (D-10).
    NoEdge,
    /// No se pudo escribir el `.md`.
    WriteFailed,
    /// Dayana se cierra.
    Shutdown,
}

/// El final de una reunión.
#[derive(Debug)]
pub struct MeetEnd {
    pub path: PathBuf,
    pub reason: EndReason,
    /// Segmentos que quedaron sin hacer al cerrar (la cola más el que estaba en curso). No cuenta el
    /// transcrito cuya línea no se pudo escribir.
    pub untranscribed: usize,
    /// Lo perdido durante la reunión: segmentos (con su `dropped_line` o `failed_line` en el `.md`)
    /// y huecos de un canal (la captura se cortó o el VAD falló en algunas tramas; SF M5).
    pub lost: usize,
    /// La nota de la reunión quedó guardada.
    pub note_saved: bool,
    /// `AAAA-MM-DD HH:MM` local del inicio (el de la nota y el `.md`).
    pub stamp: String,
}

/// De quién es el audio: el micrófono (el usuario) o la salida de Edge (los demás).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Me,
    Others,
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Channel::Me => "Tú",
            Channel::Others => "Otros",
        })
    }
}

/// Un trozo de voz de un canal: f32 mono a 16 kHz y su desfase desde el inicio de la reunión.
pub struct Segment {
    pub channel: Channel,
    pub offset: Duration,
    pub audio: Vec<f32>,
}

impl fmt::Debug for Segment {
    /// Solo la longitud: las muestras no salen ni por un `{:?}` en el registro (RF-07.13).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Segment")
            .field("channel", &self.channel)
            .field("offset", &self.offset)
            .field("samples", &self.audio.len())
            .finish()
    }
}

/// `hh:mm:ss`; las horas pueden pasar de 99.
fn stamp(offset: Duration) -> String {
    let s = offset.as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// `[hh:mm:ss] Tú: texto`. El texto es de terceros y pasa por `sanitize_line` (sin tope: Whisper ya
/// lo acota), para que no fabrique líneas falsas en el `.md`.
#[must_use]
pub fn line(offset: Duration, channel: Channel, text: &str) -> String {
    let text = sanitize_line(text, usize::MAX);
    format!("[{}] {channel}: {text}", stamp(offset))
}

/// La captura del canal se cortó: no se pudo relanzar, el hilo cayó o el VAD se rompió (una vez
/// por caída).
#[must_use]
pub fn channel_lost_line(offset: Duration, channel: Channel) -> String {
    format!(
        "[{}] [sin audio de {channel}: se cortó la captura]",
        stamp(offset)
    )
}

/// La captura del canal volvió tras una caída.
#[must_use]
pub fn channel_back_line(offset: Duration, channel: Channel) -> String {
    format!("[{}] [vuelve el audio de {channel}]", stamp(offset))
}

/// La línea de un trozo que se tiró porque la cola iba llena.
#[must_use]
pub fn dropped_line(offset: Duration) -> String {
    format!("[{}] [audio no transcrito por retraso]", stamp(offset))
}

/// La línea de un trozo que Whisper no pudo transcribir: nunca se pierde en silencio.
#[must_use]
pub fn failed_line(offset: Duration) -> String {
    format!("[{}] [audio no transcrito: falló Whisper]", stamp(offset))
}

/// La última línea si Dayana se cierra con `n` trozos aún en la cola.
#[must_use]
pub fn closed_line(n: usize) -> String {
    format!("[Dayana se cerró: {n} partes sin transcribir]")
}

/// Lo más que espera `StartMeet` / `StopMeet` (RF-06.5): la isla nunca se queda colgada.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(5);
/// Lo que tiene la rama para arrancar una reunión: menos que `ANSWER_WITHIN`, para que su respuesta
/// llegue antes que el plazo de D-Bus y nunca quede grabando una reunión que la isla dio por fallida.
/// Con `CUT_GRACE`, 4,5 s: siempre menos que `ANSWER_WITHIN`.
const START_LIMIT: Duration = Duration::from_millis(3500);
/// Tras cortar `pw-dump` al vencer `START_LIMIT`, lo más que se espera a que `start` lo suelte todo.
const CUT_GRACE: Duration = Duration::from_secs(1);
/// Órdenes en vuelo entre D-Bus y la rama; la isla manda una cada vez.
const ORDERS_CAP: usize = 4;

pub const ALREADY: &str = "Ya estoy transcribiendo";
pub const NO_EDGE: &str = if cfg!(windows) {
    "La app de la reunión se ha cerrado: elígela otra vez"
} else {
    "No encuentro el audio de Microsoft Edge: entra en la llamada primero"
};
/// El PID pedido no vale (Windows): no es una app con ventana ahora mismo.
pub const BAD_APP: &str = "No puedo grabar esa app: elige una que tenga una ventana abierta";
/// El escritorio y el Explorador no se graban (W-12a).
const SHELL_APP: &str =
    "No grabo el escritorio ni el Explorador: sonaría casi todo el equipo. Elige la reunión";
/// De qué es el audio que se pierde con `EndReason::NoEdge`.
const AUDIO_OF: &str = if cfg!(windows) {
    "de la app de la reunión"
} else {
    "de Edge"
};
/// Sin rama de Meet (o ya cerrada).
pub const UNAVAILABLE: &str = "Meet no está disponible en este momento";
/// `StartMeet` con la app `meet` apagada en Ajustes → Apps (ADR-43).
pub const DISABLED: &str = "Meet está apagado en Ajustes → Apps";
const LATE: &str = "Meet no respondió a tiempo: inténtalo otra vez";
/// `StopMeet` sin respuesta en el plazo: la orden sigue en la cola y la rama la atiende.
pub const STOP_LATE: &str = "Dayana no respondió a tiempo; la parada sigue en curso";
pub const START_LATE: &str = "La reunión tardó demasiado en arrancar";

/// Una orden de la isla con su respuesta.
enum Order {
    /// Con el PID de la app elegida (Windows); `None` en Linux.
    Start(Option<u32>, oneshot::Sender<Result<(), &'static str>>),
    Stop(oneshot::Sender<bool>),
}

/// El lado de D-Bus: manda las órdenes y lee la vista, que dura entre reuniones (`Off` al arrancar).
#[derive(Clone)]
pub struct MeetLink {
    orders: mpsc::Sender<Order>,
    view: watch::Receiver<MeetView>,
    /// Una reunión está arrancando (la vista aún dice `Off`).
    starting: Arc<AtomicBool>,
}

/// El lado de la rama de `main`.
pub struct MeetBranch {
    orders: mpsc::Receiver<Order>,
    view: watch::Sender<MeetView>,
    starting: Arc<AtomicBool>,
}

/// Lo que la rama entrega a la fábrica de CADA reunión, para su `SessionDeps`.
pub struct Wires {
    /// El PID pedido (Windows). Llega de fuera: la fábrica lo comprueba.
    pub app: Option<u32>,
    /// La vista persistente de Meet: la sesión publica aquí.
    pub view: watch::Sender<MeetView>,
    /// Lo cancela `StopMeet`.
    pub stop: CancellationToken,
    /// Hijo del cierre del demonio (el plazo de arranque también lo usa para cortar `pw-dump`).
    pub shutdown: CancellationToken,
}

/// Una orden recibida, para las pruebas que hacen de rama.
#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Seen {
    Start(Option<u32>),
    Stop,
}

#[cfg(test)]
impl MeetBranch {
    /// Para escribir la vista sin rama (p. ej. `Finishing` fijo).
    pub(crate) fn view_for_test(&self) -> &watch::Sender<MeetView> {
        &self.view
    }

    /// La orden en cola, si la hay, y si quien la mandó sigue esperando la respuesta.
    pub(crate) fn try_next_for_test(&mut self) -> Option<(Seen, bool)> {
        Some(match self.orders.try_recv().ok()? {
            Order::Start(app, reply) => (Seen::Start(app), !reply.is_closed()),
            Order::Stop(reply) => (Seen::Stop, !reply.is_closed()),
        })
    }

    /// Espera la siguiente orden y la contesta (`Stop`: `answer.is_ok()`).
    pub(crate) async fn answer_next_for_test(&mut self, answer: Result<(), &'static str>) -> Seen {
        match self.orders.recv().await.expect("hay una orden") {
            Order::Start(app, reply) => {
                reply.send(answer).expect("alguien espera");
                Seen::Start(app)
            }
            Order::Stop(reply) => {
                reply.send(answer.is_ok()).expect("alguien espera");
                Seen::Stop
            }
        }
    }
}

/// Los dos extremos de Meet.
#[must_use]
pub fn link() -> (MeetLink, MeetBranch) {
    let (orders_tx, orders) = mpsc::channel(ORDERS_CAP);
    let (view, view_rx) = watch::channel(MeetView::default());
    let starting = Arc::new(AtomicBool::new(false));
    (
        MeetLink {
            orders: orders_tx,
            view: view_rx,
            starting: Arc::clone(&starting),
        },
        MeetBranch {
            orders,
            view,
            starting,
        },
    )
}

impl MeetLink {
    #[must_use]
    pub fn view(&self) -> watch::Receiver<MeetView> {
        self.view.clone()
    }

    /// Hay una reunión arrancando, en marcha o terminando (D-28: `ReloadConfig` espera).
    #[must_use]
    pub fn is_on(&self) -> bool {
        self.starting.load(Ordering::SeqCst) || self.view.borrow().state != MeetState::Off
    }

    /// Empieza una reunión. El error es un texto para el usuario, sin rutas ni datos del sistema.
    pub async fn start(&self) -> Result<(), &'static str> {
        self.start_with(None).await
    }

    /// Como [`MeetLink::start`], con la app elegida (Windows).
    pub async fn start_app(&self, pid: u32) -> Result<(), &'static str> {
        self.start_with(Some(pid)).await
    }

    async fn start_with(&self, app: Option<u32>) -> Result<(), &'static str> {
        let (reply, answer) = oneshot::channel();
        // Antes de encolar: ni un instante en el que `ReloadConfig` vea Meet libre (D-28). La rama
        // lo baja al acabar con esta orden.
        self.starting.store(true, Ordering::SeqCst);
        let deadline = tokio::time::Instant::now() + ANSWER_WITHIN;
        let order = Order::Start(app, reply);
        match tokio::time::timeout_at(deadline, self.orders.send(order)).await {
            Ok(Ok(())) => {}
            // Sin rama, o la orden no llegó a la cola: nadie bajaría la marca (R B8).
            Ok(Err(_)) => {
                self.starting.store(false, Ordering::SeqCst);
                return Err(UNAVAILABLE);
            }
            Err(_) => {
                self.starting.store(false, Ordering::SeqCst);
                tracing::warn!("meet: StartMeet no cupo en la cola en el plazo");
                return Err(LATE);
            }
        }
        // Ya en la cola: si vence aquí, la rama la ve caducada y baja la marca ella.
        match tokio::time::timeout_at(deadline, answer).await {
            Ok(Ok(answered)) => answered,
            Ok(Err(_)) => Err(UNAVAILABLE),
            Err(_) => {
                tracing::warn!("meet: StartMeet no tuvo respuesta en el plazo");
                Err(LATE)
            }
        }
    }

    /// Pide parar. `Ok(true)` si había una reunión; `Ok(false)` sin reunión (o sin rama, con su error
    /// en el registro: sin rama no puede haber reunión); `Err(STOP_LATE)` si la rama no contestó en
    /// el plazo (estaba arrancando una): la orden sigue viva y se atiende después.
    pub async fn stop(&self) -> Result<bool, &'static str> {
        let (reply, mut answer) = oneshot::channel();
        let sent = tokio::time::timeout(ANSWER_WITHIN, self.orders.send(Order::Stop(reply))).await;
        let answered = match sent {
            Ok(Ok(())) => tokio::time::timeout(ANSWER_WITHIN, &mut answer).await,
            Ok(Err(_)) => {
                tracing::error!("meet: StopMeet sin rama de Meet que lo atienda");
                return Ok(false);
            }
            Err(_) => {
                tracing::warn!("meet: StopMeet no cupo en la cola en el plazo");
                return Err(STOP_LATE);
            }
        };
        match answered {
            Ok(Ok(stopped)) => Ok(stopped),
            Ok(Err(_)) => {
                tracing::error!("meet: la rama de Meet soltó StopMeet sin contestar");
                Ok(false)
            }
            Err(_) => {
                tracing::warn!(
                    "meet: StopMeet no tuvo respuesta en el plazo; la parada sigue en cola"
                );
                // Se mantiene vivo el receptor: así la rama no la toma por caducada (y la cumple).
                // La respuesta ya no le llega a nadie: solo importa que el receptor siga vivo.
                tokio::spawn(async move { drop(answer.await) });
                Err(STOP_LATE)
            }
        }
    }
}

/// La rama de Meet de `main` (`run` no es `Send`: va en el `select!`, no en un `spawn`). Espera
/// `StartMeet`, pide a `make` lo de esa reunión, la arranca en `START_LIMIT` y la corre hasta el fin
/// sin dejar de contestar órdenes. `busy` es `MeetView != Off` (lo lee el controlador de voz para
/// callar los avisos hablados, U03b). Termina con `shutdown` (tras cerrar la reunión en curso) o
/// si se sueltan todos los `MeetLink`.
pub async fn run_branch<'a, P: Presence + 'a>(
    mut cmds: MeetBranch,
    mut make: impl FnMut(Wires) -> Result<SessionDeps<'a, P>, MeetError>,
    alerts: &AlertStore,
    busy: watch::Sender<bool>,
    shutdown: CancellationToken,
) {
    loop {
        let order = tokio::select! {
            biased;
            () = shutdown.cancelled() => return,
            order = cmds.orders.recv() => order,
        };
        let (app, reply) = match order {
            None => return,
            // Sin reunión no hay nada que parar (y uno caducado ni se contesta).
            Some(Order::Stop(reply)) => {
                if !reply.is_closed() {
                    answer(reply, false);
                }
                continue;
            }
            Some(Order::Start(app, reply)) => (app, reply),
        };
        // La isla ya dio la orden por fallida: no se graba nada que nadie pidió.
        if reply.is_closed() {
            cmds.starting.store(false, Ordering::SeqCst);
            continue;
        }
        // Ocupado desde ya: un `ReloadConfig` durante el arranque no corta la reunión (D-28).
        cmds.starting.store(true, Ordering::SeqCst);
        busy.send_replace(true);
        let stop = CancellationToken::new();
        let session_end = shutdown.child_token();
        let wires = Wires {
            app,
            view: cmds.view.clone(),
            stop: stop.clone(),
            shutdown: session_end.clone(),
        };
        let started = match make(wires) {
            Ok(deps) => start_in_time(deps, &session_end).await,
            Err(e) => Err(e),
        };
        // La vista ya dice `Recording` (o sigue en `Off` si falló): «arrancando» se acaba aquí.
        cmds.starting.store(false, Ordering::SeqCst);
        let session = match started {
            Ok(session) => session,
            Err(e) => {
                busy.send_replace(false);
                tracing::warn!("meet: la reunión no arrancó: {e}");
                answer(reply, Err(start_error_text(&e)));
                continue;
            }
        };
        tracing::info!("meet: empieza la transcripción de la reunión");
        answer(reply, Ok(()));
        let end = attend(
            session.run(),
            &mut cmds.orders,
            cmds.view.subscribe(),
            &stop,
            &cmds.starting,
        )
        .await;
        report(&end, &busy, alerts);
    }
}

/// `Session::start` en `START_LIMIT`: al vencer, corta la consulta (`pw-dump`) con `cut` (el cierre
/// de la sesión) y espera como mucho `CUT_GRACE`. Pasado el plazo nunca queda nada: ni sesión ni `.md`.
async fn start_in_time<'a, P: Presence + 'a>(
    deps: SessionDeps<'a, P>,
    cut: &CancellationToken,
) -> Result<Session<'a, P>, MeetError> {
    let start = Session::start(deps);
    tokio::pin!(start);
    tokio::select! {
        started = &mut start => return started,
        () = tokio::time::sleep(START_LIMIT) => cut.cancel(),
    }
    match tokio::time::timeout(CUT_GRACE, start).await {
        // Arrancó justo al vencer: se para y se borra su `.md`, que solo tiene la cabecera.
        Ok(Ok(late)) => {
            tracing::warn!("meet: la reunión arrancó tarde; se descarta");
            late.discard();
        }
        Ok(Err(e)) => tracing::warn!("meet: el arranque pasó del plazo: {e}"),
        Err(_) => tracing::warn!(
            plazo_s = CUT_GRACE.as_secs(),
            "meet: el arranque no soltó la consulta tras cortarlo; se abandona"
        ),
    }
    Err(MeetError::Late)
}

/// Corre la reunión contestando órdenes: otro `Start` es «ya estoy»; `Stop` cancela `stop` y
/// contesta cuando la vista deja `Recording` (quien pregunta después ya ve `finishing` u `off`).
async fn attend(
    run: impl Future<Output = MeetEnd>,
    orders: &mut mpsc::Receiver<Order>,
    mut view: watch::Receiver<MeetView>,
    stop: &CancellationToken,
    starting: &AtomicBool,
) -> MeetEnd {
    tokio::pin!(run);
    let mut open = true;
    let mut stopping: Vec<oneshot::Sender<bool>> = Vec::new();
    loop {
        tokio::select! {
            end = &mut run => {
                stopping.into_iter().for_each(|reply| answer(reply, true));
                return end;
            }
            order = orders.recv(), if open => match order {
                Some(Order::Start(_, reply)) => {
                    // Lo subió `MeetLink::start`; con la vista en `Recording` no hace falta.
                    starting.store(false, Ordering::SeqCst);
                    answer(reply, Err(ALREADY));
                }
                // Uno caducado no para nada: nadie espera ya esa orden.
                Some(Order::Stop(reply)) if reply.is_closed() => {
                    tracing::debug!("meet: StopMeet caducado; se ignora");
                }
                Some(Order::Stop(reply)) => {
                    stop.cancel();
                    stopping.push(reply);
                }
                // Sin `MeetLink` nadie más pide nada; la reunión sigue hasta su fin.
                None => open = false,
            },
            // La rama guarda el emisor: `changed` no falla mientras corre la reunión.
            Ok(()) = view.changed(), if !stopping.is_empty() => {}
        }
        if view.borrow_and_update().state != MeetState::Recording {
            stopping.drain(..).for_each(|reply| answer(reply, true));
        }
    }
}

/// El final de una reunión: baja `busy` y DESPUÉS empuja los avisos, con su hora de inicio (Info
/// solo si no se perdió nada). Ese orden va aquí dentro y no en quien llama: así la voz ya no está
/// en Meet al recibir el aviso, y lo dice (PT M2, A4).
fn report(end: &MeetEnd, busy: &watch::Sender<bool>, alerts: &AlertStore) {
    busy.send_replace(false);
    let at = end
        .stamp
        .split_once(' ')
        .map_or(end.stamp.as_str(), |(_, hm)| hm);
    let missed = end.lost + end.untranscribed;
    let parts = |n: usize| match n {
        0 => String::new(),
        1 => " con 1 parte perdida o sin transcribir".to_owned(),
        n => format!(" con {n} partes perdidas o sin transcribir"),
    };
    let clean = end.reason == EndReason::Stopped && missed == 0;
    if clean {
        tracing::info!("meet: la reunión terminó");
    } else {
        tracing::warn!(
            motivo = ?end.reason,
            sin_transcribir = end.untranscribed,
            perdidos = end.lost,
            "meet: la reunión terminó con pérdidas o sin parada pedida"
        );
    }
    if end.reason == EndReason::WriteFailed {
        alerts.push(
            Level::Warn,
            &format!("No puedo escribir la transcripción de la reunión de las {at}"),
        );
    } else if end.note_saved {
        match end.reason {
            _ if clean => alerts.push(Level::Info, &format!("Reunión guardada en Notas ({at})")),
            EndReason::NoEdge => alerts.push(
                Level::Warn,
                &format!(
                    "Reunión de las {at} guardada{}: se perdió el audio {AUDIO_OF} durante un minuto",
                    parts(missed)
                ),
            ),
            EndReason::Shutdown => alerts.push(
                Level::Warn,
                &format!(
                    "Reunión de las {at} guardada al cerrarse Dayana{}",
                    parts(missed)
                ),
            ),
            EndReason::Stopped | EndReason::WriteFailed => alerts.push(
                Level::Warn,
                &format!("Reunión de las {at} guardada{}", parts(missed)),
            ),
        }
    }
    if !end.note_saved {
        // Con el motivo y lo perdido: es el único aviso que queda si tampoco hubo nota (SF M5).
        let lost_audio = format!(" (se perdió el audio {AUDIO_OF})");
        let why = match end.reason {
            EndReason::Stopped => "",
            EndReason::NoEdge => &lost_audio,
            EndReason::WriteFailed => " (falló la escritura)",
            EndReason::Shutdown => " (Dayana se cerró)",
        };
        alerts.push(
            Level::Warn,
            &format!(
                "No pude guardar la nota de la reunión de las {at}{why}{}; la transcripción está en Documentos/Reuniones",
                parts(missed)
            ),
        );
    }
}

/// El texto de D-Bus de un arranque fallido: fijo, sin rutas ni el `Display` del error.
fn start_error_text(e: &MeetError) -> &'static str {
    match e {
        MeetError::NoEdge => NO_EDGE,
        MeetError::BadApp => BAD_APP,
        MeetError::Shell => SHELL_APP,
        MeetError::Dump(_) => "No puedo consultar el audio del sistema: inténtalo otra vez",
        MeetError::TooManyFiles => {
            "Ya hay demasiadas reuniones de este minuto en Documentos/Reuniones"
        }
        MeetError::Dir(_) | MeetError::Clock(_) | MeetError::Create(_) => {
            "No puedo crear el archivo de la reunión en Documentos/Reuniones"
        }
        MeetError::Capture(_) => "No puedo arrancar la captura de audio de la reunión",
        MeetError::Missing(_) => {
            "Falta el modelo de voz o el ayudante de Whisper: revisa la instalación"
        }
        MeetError::Late => START_LATE,
    }
}

/// Contesta a D-Bus; si ya nadie espera (venció su plazo), solo queda en el registro de depuración.
fn answer<T>(reply: oneshot::Sender<T>, value: T) {
    if reply.send(value).is_err() {
        tracing::debug!("meet: la respuesta llegó cuando D-Bus ya no esperaba");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    fn end(reason: EndReason, note_saved: bool, lost: usize, untranscribed: usize) -> MeetEnd {
        MeetEnd {
            path: PathBuf::from("/tmp/x.md"),
            reason,
            untranscribed,
            lost,
            note_saved,
            stamp: "2026-11-15 09:05".to_owned(),
        }
    }

    fn texts(alerts: &AlertStore) -> Vec<(Level, String)> {
        alerts
            .snapshot()
            .into_iter()
            .map(|a| (a.level, a.text))
            .collect()
    }

    const NOTE_LOST: &str = "No pude guardar la nota de la reunión de las 09:05; la transcripción está en Documentos/Reuniones";

    #[test]
    fn only_a_clean_stop_is_info_and_every_loss_is_a_warn_with_the_start_time() {
        use EndReason::{NoEdge, Shutdown, Stopped, WriteFailed};
        let (info, warn) = (Level::Info, Level::Warn);
        type Case = (EndReason, bool, usize, usize, Vec<(Level, &'static str)>);
        let cases: [Case; 11] = [
            (
                Stopped,
                true,
                0,
                0,
                vec![(info, "Reunión guardada en Notas (09:05)")],
            ),
            (
                Stopped,
                true,
                2,
                0,
                vec![(
                    warn,
                    "Reunión de las 09:05 guardada con 2 partes perdidas o sin transcribir",
                )],
            ),
            (
                Stopped,
                true,
                0,
                1,
                vec![(
                    warn,
                    "Reunión de las 09:05 guardada con 1 parte perdida o sin transcribir",
                )],
            ),
            (
                NoEdge,
                true,
                0,
                0,
                vec![(
                    warn,
                    "Reunión de las 09:05 guardada: se perdió el audio de Edge durante un minuto",
                )],
            ),
            (
                NoEdge,
                true,
                1,
                2,
                vec![(
                    warn,
                    "Reunión de las 09:05 guardada con 3 partes perdidas o sin transcribir: se perdió el audio de Edge durante un minuto",
                )],
            ),
            (
                Shutdown,
                true,
                0,
                4,
                vec![(
                    warn,
                    "Reunión de las 09:05 guardada al cerrarse Dayana con 4 partes perdidas o sin transcribir",
                )],
            ),
            (
                WriteFailed,
                true,
                0,
                0,
                vec![(
                    warn,
                    "No puedo escribir la transcripción de la reunión de las 09:05",
                )],
            ),
            (Stopped, false, 0, 0, vec![(warn, NOTE_LOST)]),
            (
                WriteFailed,
                false,
                0,
                0,
                vec![
                    (
                        warn,
                        "No puedo escribir la transcripción de la reunión de las 09:05",
                    ),
                    (
                        warn,
                        "No pude guardar la nota de la reunión de las 09:05 (falló la escritura); la transcripción está en Documentos/Reuniones",
                    ),
                ],
            ),
            // SF M5: sin nota, el aviso dice también el motivo y lo perdido.
            (
                Shutdown,
                false,
                1,
                2,
                vec![(
                    warn,
                    "No pude guardar la nota de la reunión de las 09:05 (Dayana se cerró) con 3 partes perdidas o sin transcribir; la transcripción está en Documentos/Reuniones",
                )],
            ),
            (
                NoEdge,
                false,
                0,
                0,
                vec![(
                    warn,
                    "No pude guardar la nota de la reunión de las 09:05 (se perdió el audio de Edge); la transcripción está en Documentos/Reuniones",
                )],
            ),
        ];
        for (reason, saved, lost, untranscribed, want) in cases {
            let alerts = AlertStore::new();
            report(
                &end(reason, saved, lost, untranscribed),
                &watch::Sender::new(true),
                &alerts,
            );
            let want: Vec<(Level, String)> = want
                .into_iter()
                .map(|(l, t)| (l, t.replace("de Edge", AUDIO_OF)))
                .collect();
            assert_eq!(
                texts(&alerts),
                want,
                "{reason:?} nota={saved} {lost}+{untranscribed}"
            );
        }
    }

    /// A4 de PT: en el instante de empujar el aviso, `busy` ya es `false`. Si `report` empujara
    /// antes de bajarlo, el gancho leería `true` y esto fallaría.
    #[test]
    fn report_lowers_busy_before_pushing_any_alert() {
        let busy = watch::Sender::new(true);
        let seen = busy.subscribe();
        let at_push = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Arc::clone(&at_push);
        let alerts = AlertStore::with_push_hook(move || {
            log.lock().expect("mutex").push(*seen.borrow());
        });
        // Sin nota: dos avisos, los dos con `busy` ya abajo.
        report(&end(EndReason::WriteFailed, false, 0, 0), &busy, &alerts);
        assert_eq!(*at_push.lock().expect("mutex"), [false, false]);
        assert!(!*busy.borrow());
    }

    /// A1 del cierre de F5: dos finales con el mismo texto (p. ej. dos reuniones del mismo minuto)
    /// se dicen los dos; ninguno se descarta en silencio.
    #[test]
    fn the_same_end_twice_is_announced_twice() {
        let (tx, mut said) = mpsc::channel(8);
        let alerts = AlertStore::with_announcer(tx);
        report(
            &end(EndReason::Stopped, true, 0, 0),
            &watch::Sender::new(true),
            &alerts,
        );
        report(
            &end(EndReason::Stopped, true, 0, 0),
            &watch::Sender::new(true),
            &alerts,
        );
        let mut got = Vec::new();
        while let Ok(t) = said.try_recv() {
            got.push(t);
        }
        assert_eq!(got, ["Reunión guardada en Notas (09:05)"; 2]);
        assert_eq!(alerts.snapshot().len(), 1);
    }

    #[test]
    fn two_meetings_in_a_row_leave_two_alerts() {
        let alerts = AlertStore::new();
        report(
            &end(EndReason::Stopped, true, 0, 0),
            &watch::Sender::new(true),
            &alerts,
        );
        let mut second = end(EndReason::Stopped, true, 0, 0);
        second.stamp = "2026-11-15 10:30".to_owned();
        report(&second, &watch::Sender::new(true), &alerts);
        assert_eq!(alerts.snapshot().len(), 2, "{:?}", texts(&alerts));
    }

    #[test]
    fn start_errors_reach_dbus_as_fixed_texts_without_paths() {
        let secret_path = "/home/ana/Documentos/Reuniones";
        let errors = [
            MeetError::NoEdge,
            MeetError::Dump(format!("algo en {secret_path}")),
            MeetError::TooManyFiles,
            MeetError::Create(io::Error::other(secret_path)),
            MeetError::Capture(io::Error::other(secret_path)),
            MeetError::Missing("el modelo de voz o el ayudante de Whisper"),
            MeetError::Late,
        ];
        assert_eq!(start_error_text(&errors[0]), NO_EDGE);
        assert_eq!(
            start_error_text(&errors[5]),
            "Falta el modelo de voz o el ayudante de Whisper: revisa la instalación"
        );
        assert_eq!(start_error_text(&errors[6]), START_LATE);
        assert_ne!(start_error_text(&errors[4]), start_error_text(&errors[5]));
        for e in &errors {
            let text = start_error_text(e);
            assert!(!text.contains("/home"), "{e:?}: {text}");
            assert!(!text.is_empty());
        }
    }

    /// M2 de la G2: un `Stop` cuyo emisor ya no espera no para la reunión.
    #[tokio::test]
    async fn a_stop_nobody_waits_for_does_not_stop_the_meeting() {
        let (link, mut branch) = link();
        let stop = CancellationToken::new();
        let (finish, finished) = oneshot::channel::<()>();
        let run = async move {
            drop(finished.await);
            end(EndReason::Stopped, true, 0, 0)
        };
        let (stale, gone) = oneshot::channel();
        drop(gone);
        link.orders.send(Order::Stop(stale)).await.expect("orden");
        // El `Start` de después se contesta: la rama ya vio el `Stop` caducado (orden FIFO).
        let (reply, start_answer) = oneshot::channel();
        link.orders
            .send(Order::Start(None, reply))
            .await
            .expect("orden");
        let attended = attend(
            run,
            &mut branch.orders,
            branch.view.subscribe(),
            &stop,
            &branch.starting,
        );
        tokio::pin!(attended);
        tokio::select! {
            _ = &mut attended => panic!("la reunión terminó sola"),
            answer = start_answer => assert_eq!(answer.expect("respuesta"), Err(ALREADY)),
        }
        assert!(!stop.is_cancelled(), "un Stop caducado no para nada");
        drop(finish);
        attended.await;
    }

    /// R B8 del cierre: un `StartMeet` que no cabe en la cola no deja Meet «arrancando» para siempre.
    #[tokio::test(start_paused = true)]
    async fn a_start_that_never_reaches_the_queue_clears_starting() {
        let (link, _branch) = link();
        for _ in 0..ORDERS_CAP {
            let (reply, _) = oneshot::channel();
            link.orders.send(Order::Stop(reply)).await.expect("orden");
        }
        assert_eq!(link.start().await, Err(LATE));
        assert!(!link.is_on(), "la marca de arranque quedó puesta");
    }

    /// M6 y M11 de la G2: un `StopMeet` sin respuesta en el plazo da `STOP_LATE` y la parada se
    /// cumple cuando la rama vuelve a atender.
    #[tokio::test(start_paused = true)]
    async fn a_stop_with_no_answer_in_time_is_stop_late_and_is_carried_out_later() {
        let (link, mut branch) = link();
        // La rama está ocupada (no lee la cola): vence el plazo.
        assert_eq!(link.stop().await, Err(STOP_LATE));
        let stop = CancellationToken::new();
        let ends = stop.clone();
        let run = async move {
            ends.cancelled().await;
            end(EndReason::Stopped, true, 0, 0)
        };
        let attended = attend(
            run,
            &mut branch.orders,
            branch.view.subscribe(),
            &stop,
            &branch.starting,
        );
        tokio::time::timeout(Duration::from_secs(1), attended)
            .await
            .expect("la parada pendiente terminó la reunión");
        assert!(stop.is_cancelled());
    }
}
