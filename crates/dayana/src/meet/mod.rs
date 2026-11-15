//! Meet (F5-U07, F5-U08a, F5-U08b; RF-07.13, RF-06.5, RF-02.1c, CC-01, R-4, R-47). El audio vive
//! solo en memoria; lo único que sale de aquí hacia el `.md` son líneas de texto. `StartMeet` y
//! `StopMeet` llegan de D-Bus por un [`MeetLink`] y los atiende [`run_branch`], una rama del
//! `select!` de `main`. Ninguna herramienta del modelo tiene un `MeetLink` (RF-05).

use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use dayana_common::is_unsafe_char;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::alerts::{AlertStore, Level};
use crate::exec::CommandRunner;
use session::{MeetError, Session, SessionDeps};

pub mod capture;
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
    /// Segmentos perdidos durante la reunión, cada uno con su marca en el `.md` (`dropped_line` o
    /// `failed_line`).
    pub lost: usize,
    /// La nota de la reunión quedó guardada.
    pub note_saved: bool,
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

/// `[hh:mm:ss] Tú: texto`. El texto es de terceros: saltos, controles y bidi pasan a espacio, para
/// que no fabrique líneas falsas en el `.md`.
#[must_use]
pub fn line(offset: Duration, channel: Channel, text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if is_unsafe_char(c) { ' ' } else { c })
        .collect();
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
const START_LIMIT: Duration = Duration::from_secs(4);
/// Órdenes en vuelo entre D-Bus y la rama; la isla manda una cada vez.
const ORDERS_CAP: usize = 4;

pub const ALREADY: &str = "Ya estoy transcribiendo";
pub const NO_EDGE: &str = "No encuentro el audio de Microsoft Edge: entra en la llamada primero";
/// Sin rama de Meet (o ya cerrada).
pub const UNAVAILABLE: &str = "Meet no está disponible en este momento";
const LATE: &str = "Meet no respondió a tiempo: inténtalo otra vez";
pub const SAVED: &str = "Reunión guardada en Notas";
pub const WRITE_FAILED: &str = "No puedo escribir la transcripción";
pub const NOTE_FAILED: &str =
    "No pude guardar la nota de la reunión; la transcripción está en Documentos/Reuniones";

/// Una orden de D-Bus con su respuesta.
enum Order {
    Start(oneshot::Sender<Result<(), &'static str>>),
    Stop(oneshot::Sender<bool>),
}

/// El lado de D-Bus: manda las órdenes y lee la vista, que dura entre reuniones (`Off` al arrancar).
#[derive(Clone)]
pub struct MeetLink {
    orders: mpsc::Sender<Order>,
    view: watch::Receiver<MeetView>,
}

/// El lado de la rama de `main`.
pub struct MeetBranch {
    orders: mpsc::Receiver<Order>,
    view: watch::Sender<MeetView>,
}

/// Lo que la rama entrega a la fábrica de CADA reunión, para su `SessionDeps`.
pub struct Wires {
    /// La vista persistente de Meet: la sesión publica aquí.
    pub view: watch::Sender<MeetView>,
    /// Lo cancela `StopMeet`.
    pub stop: CancellationToken,
    /// Hijo del cierre del demonio (el plazo de arranque también lo usa para cortar `pw-dump`).
    pub shutdown: CancellationToken,
}

/// Los dos extremos de Meet.
#[must_use]
pub fn link() -> (MeetLink, MeetBranch) {
    let (orders_tx, orders) = mpsc::channel(ORDERS_CAP);
    let (view, view_rx) = watch::channel(MeetView::default());
    (
        MeetLink {
            orders: orders_tx,
            view: view_rx,
        },
        MeetBranch { orders, view },
    )
}

impl MeetLink {
    #[must_use]
    pub fn view(&self) -> watch::Receiver<MeetView> {
        self.view.clone()
    }

    /// Hay una reunión en marcha o terminando.
    #[must_use]
    pub fn is_on(&self) -> bool {
        self.view.borrow().state != MeetState::Off
    }

    /// Empieza una reunión. El error es un texto para el usuario, sin rutas ni datos del sistema.
    pub async fn start(&self) -> Result<(), &'static str> {
        let (reply, answer) = oneshot::channel();
        let asked = async {
            self.orders
                .send(Order::Start(reply))
                .await
                .map_err(|_| UNAVAILABLE)?;
            answer.await.map_err(|_| UNAVAILABLE)?
        };
        tokio::time::timeout(ANSWER_WITHIN, asked)
            .await
            .unwrap_or_else(|_| {
                tracing::warn!("meet: StartMeet no tuvo respuesta en el plazo");
                Err(LATE)
            })
    }

    /// Pide parar. `true` si había una reunión; `false` sin reunión (o sin rama, con su error en el
    /// registro: sin rama no puede haber reunión).
    pub async fn stop(&self) -> bool {
        let (reply, answer) = oneshot::channel();
        let asked = async {
            if self.orders.send(Order::Stop(reply)).await.is_err() {
                return Err(());
            }
            answer.await.map_err(|_| ())
        };
        match tokio::time::timeout(ANSWER_WITHIN, asked).await {
            Ok(Ok(stopped)) => stopped,
            Ok(Err(())) => {
                tracing::error!("meet: StopMeet sin rama de Meet que lo atienda");
                false
            }
            // La orden sigue en la cola: la rama la atiende al acabar el arranque en curso.
            Err(_) => {
                tracing::warn!("meet: StopMeet no tuvo respuesta en el plazo");
                false
            }
        }
    }
}

/// La rama de Meet de `main` (`run` no es `Send`: va en el `select!`, no en un `spawn`). Espera
/// `StartMeet`, pide a `make` lo de esa reunión, la arranca en `START_LIMIT` y la corre hasta el fin
/// sin dejar de contestar órdenes. `busy` es `MeetView != Off` (lo lee el controlador de voz para
/// callar los avisos hablados, U03b). Termina con `shutdown` (tras cerrar la reunión en curso) o
/// si se sueltan todos los `MeetLink`.
pub async fn run_branch<'a, R: CommandRunner + 'a>(
    mut cmds: MeetBranch,
    mut make: impl FnMut(Wires) -> Result<SessionDeps<'a, R>, MeetError>,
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
        let reply = match order {
            None => return,
            Some(Order::Stop(reply)) => {
                answer(reply, false);
                continue;
            }
            Some(Order::Start(reply)) => reply,
        };
        // La isla ya dio la orden por fallida: no se graba nada que nadie pidió.
        if reply.is_closed() {
            continue;
        }
        let stop = CancellationToken::new();
        let session_end = shutdown.child_token();
        let wires = Wires {
            view: cmds.view.clone(),
            stop: stop.clone(),
            shutdown: session_end.clone(),
        };
        let started = match make(wires) {
            Ok(deps) => start_in_time(deps, &session_end).await,
            Err(e) => Err(e),
        };
        let session = match started {
            Ok(session) => session,
            Err(e) => {
                tracing::warn!("meet: la reunión no arrancó: {e}");
                answer(reply, Err(start_error_text(&e)));
                continue;
            }
        };
        tracing::info!("meet: empieza la transcripción de la reunión");
        busy.send_replace(true);
        answer(reply, Ok(()));
        let end = attend(
            session.run(),
            &mut cmds.orders,
            cmds.view.subscribe(),
            &stop,
        )
        .await;
        busy.send_replace(false);
        tracing::info!(
            motivo = ?end.reason,
            sin_transcribir = end.untranscribed,
            perdidos = end.lost,
            "meet: la reunión terminó"
        );
        report(&end, alerts);
    }
}

/// `Session::start` en `START_LIMIT`: al vencer, corta `pw-dump` con `cut` (el cierre de la sesión).
async fn start_in_time<'a, R: CommandRunner + 'a>(
    deps: SessionDeps<'a, R>,
    cut: &CancellationToken,
) -> Result<Session<'a, R>, MeetError> {
    let start = Session::start(deps);
    tokio::pin!(start);
    tokio::select! {
        started = &mut start => started,
        () = tokio::time::sleep(START_LIMIT) => {
            cut.cancel();
            match start.await {
                // shortcut: arrancó justo al vencer el plazo; se suelta y su `.md` queda solo con la cabecera, guardarla con `run` si se ve en la G3
                Ok(_late) => Err(MeetError::Dump("el arranque pasó del plazo".into())),
                Err(e) => Err(e),
            }
        }
    }
}

/// Corre la reunión contestando órdenes: otro `Start` es «ya estoy»; `Stop` cancela `stop` y
/// contesta cuando la vista deja `Recording` (quien pregunta después ya ve `finishing` u `off`).
async fn attend(
    run: impl Future<Output = MeetEnd>,
    orders: &mut mpsc::Receiver<Order>,
    mut view: watch::Receiver<MeetView>,
    stop: &CancellationToken,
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
                Some(Order::Start(reply)) => answer(reply, Err(ALREADY)),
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

/// El aviso del final de una reunión.
fn report(end: &MeetEnd, alerts: &AlertStore) {
    if end.reason == EndReason::WriteFailed {
        alerts.push(Level::Warn, WRITE_FAILED);
    } else if end.note_saved {
        alerts.push(Level::Info, SAVED);
    }
    if !end.note_saved {
        alerts.push(Level::Warn, NOTE_FAILED);
    }
}

/// El texto de D-Bus de un arranque fallido: fijo, sin rutas ni el `Display` del error.
fn start_error_text(e: &MeetError) -> &'static str {
    match e {
        MeetError::NoEdge => NO_EDGE,
        MeetError::Dump(_) => "No puedo consultar el audio del sistema: inténtalo otra vez",
        MeetError::TooManyFiles => {
            "Ya hay demasiadas reuniones de este minuto en Documentos/Reuniones"
        }
        MeetError::Dir(_) | MeetError::Clock(_) | MeetError::Create(_) => {
            "No puedo crear el archivo de la reunión en Documentos/Reuniones"
        }
        MeetError::Capture(_) => "No puedo arrancar la captura de audio de la reunión",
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

    fn end(reason: EndReason, note_saved: bool) -> MeetEnd {
        MeetEnd {
            path: PathBuf::from("/tmp/x.md"),
            reason,
            untranscribed: 0,
            lost: 0,
            note_saved,
        }
    }

    fn texts(alerts: &AlertStore) -> Vec<(Level, String)> {
        alerts
            .snapshot()
            .into_iter()
            .map(|(_, level, text)| (level, text))
            .collect()
    }

    #[test]
    fn the_end_of_a_meeting_leaves_one_alert_and_a_second_if_the_note_was_lost() {
        let cases = [
            (EndReason::Stopped, true, vec![(Level::Info, SAVED)]),
            (EndReason::NoEdge, true, vec![(Level::Info, SAVED)]),
            (EndReason::Shutdown, true, vec![(Level::Info, SAVED)]),
            (
                EndReason::WriteFailed,
                true,
                vec![(Level::Warn, WRITE_FAILED)],
            ),
            (EndReason::Stopped, false, vec![(Level::Warn, NOTE_FAILED)]),
            (
                EndReason::WriteFailed,
                false,
                vec![(Level::Warn, WRITE_FAILED), (Level::Warn, NOTE_FAILED)],
            ),
        ];
        for (reason, saved, want) in cases {
            let alerts = AlertStore::new();
            report(&end(reason, saved), &alerts);
            let want: Vec<(Level, String)> =
                want.into_iter().map(|(l, t)| (l, t.to_owned())).collect();
            assert_eq!(texts(&alerts), want, "{reason:?} nota={saved}");
        }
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
        ];
        assert_eq!(start_error_text(&errors[0]), NO_EDGE);
        for e in &errors {
            let text = start_error_text(e);
            assert!(!text.contains("/home"), "{e:?}: {text}");
            assert!(!text.is_empty());
        }
    }
}
