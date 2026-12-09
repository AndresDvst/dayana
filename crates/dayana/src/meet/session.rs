//! Sesión de Meet sin D-Bus (F5-U08a, W-12a; RF-07.13, RF-02.1b, RF-02.1c, D-10, D-21, D-22,
//! CC-01.3, ADR-37, R-48): el `.md`, la prioridad de la conversación, la vigilancia de la fuente de
//! «Otros» (Edge o la app elegida), el fin y la nota. El audio solo vive en memoria; al disco van
//! líneas de texto.
//!
//! `run` no es `Send` (`&Db` no es `Sync`): U08b la ejecuta como una rama del `select!` de `main`,
//! como `pipeline_branch`, no con `tokio::spawn`.

use std::fs::File;
use std::future::Future;
use std::io::{self, Write};
#[cfg(unix)]
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dayana_common::db::{Db, DbError, NewNote, NoteSource};
use dayana_voice::vad::SpeechDetector;
#[cfg(unix)]
use rustix::fs::{AtFlags, Mode, OFlags};
#[cfg(unix)]
use rustix::io::Errno;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, Interval, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use super::capture::ChannelThread;
use super::queue::MeetQueue;
use super::{
    Channel, EndReason, MeetEnd, MeetState, MeetView, Segment, channel_back_line,
    channel_lost_line, closed_line, dropped_line, failed_line, line,
};
#[cfg(unix)]
use crate::daemon::ensure_private_dir;
use crate::daemon::{StartError, State, TurnState, VoiceState, combined};
use crate::voice::capture::{Launcher, Source};
use crate::voice::stt::fallback::Fallback;
use crate::voice::stt::{Heard, SttError};
use crate::voice::text;
use crate::voice::voice_loop::NO_SPEECH_MAX;

/// Cada cuánto se mira si la fuente de «Otros» sigue ahí (el primer tic, a los 15 s de `start`).
pub const WATCH_EVERY: Duration = Duration::from_secs(15);
/// Tanto tiempo sin la fuente de «Otros» (el nodo de Edge o la app) termina la reunión (D-10).
pub const NO_EDGE_AFTER: Duration = Duration::from_secs(60);
/// Segmentos entre los hilos y la sesión; el resto espera en `MeetQueue`.
const CHANNEL_CAP: usize = 8;
/// `AAAA-MM-DD_HHMM.md` y de `_2` a `_99`.
const MAX_NAMES: u32 = 99;
const LEGEND: &str = "Transcripción automática de Dayana (Tú / Otros).";
/// Al terminar, intentos de un trozo con el Whisper local ocupado antes de darlo por perdido (con la
/// reunión en marcha no hay tope: cada intento ya espera `READY_TIMEOUT`).
const BUSY_TRIES_AT_END: u32 = 3;

/// Adonde va el `.md`: el `File` real hace `sync_data`; las pruebas meten un doble que falla.
pub trait Sink: Write + Send {
    fn sync(&mut self) -> io::Result<()>;
}

impl Sink for File {
    fn sync(&mut self) -> io::Result<()> {
        self.sync_data()
    }
}

/// Envuelve el `File` del `.md` (la costura para probar «falla al escribir»).
pub type WrapFile = Box<dyn FnOnce(File) -> Box<dyn Sink> + Send>;
/// Lanza la captura de «Otros» sobre lo que dio [`Presence::find`].
pub type OthersLauncher = Box<dyn FnMut(u64) -> io::Result<Box<dyn Source>> + Send>;
/// Un VAD nuevo; se llama una vez por canal.
pub type VadFactory = Box<dyn FnMut() -> io::Result<Box<dyn SpeechDetector>> + Send>;

/// Por qué no arrancó una reunión. Ningún mensaje cita audio, texto ni el volcado de `pw-dump`.
#[derive(Debug, thiserror::Error)]
pub enum MeetError {
    #[error("no encuentro el audio de la app de la reunión")]
    NoEdge,
    /// El PID pedido por la tubería no es una app con ventana (W-12a).
    #[error("el proceso pedido no es una app con ventana")]
    BadApp,
    /// El PID pedido es el del escritorio o el Explorador: su loopback grabaría casi todo (RF-07.13).
    #[error("el proceso pedido es el escritorio o el Explorador")]
    Shell,
    #[error("no se pudo consultar el audio del sistema: {0}")]
    Dump(String),
    #[error("ya hay {MAX_NAMES} reuniones con el nombre de este minuto")]
    TooManyFiles,
    #[error(transparent)]
    Dir(StartError),
    #[error("no se pudo leer la hora local: {0}")]
    Clock(#[source] DbError),
    #[error("no se pudo crear el archivo de la reunión: {0}")]
    Create(#[source] io::Error),
    #[error("no se pudo arrancar la captura: {0}")]
    Capture(#[source] io::Error),
    /// Falta una pieza instalada (F5-U08b): el ayudante de Whisper o el modelo de Silero.
    #[error("falta {0}")]
    Missing(&'static str),
    /// El arranque pasó de su plazo (F5-U08b): se cortó y no queda nada de él.
    #[error("el arranque de la reunión pasó de su plazo")]
    Late,
}

/// Dónde está el audio de «Otros»: el nodo de Edge (Linux, `capture::EdgeDump`) o la app elegida
/// (Windows, `meet_win::AppPresence`). Se mira al arrancar y en cada tic.
pub trait Presence {
    /// El identificador que recibe `launch_others`; `Ok(None)` si no está. El error nunca cita datos
    /// del sistema.
    fn find(
        &mut self,
        cancel: &CancellationToken,
    ) -> impl Future<Output = Result<Option<u64>, String>>;
}

/// Todo lo que usa una sesión, inyectado para probarla con dobles.
pub struct SessionDeps<'a, P: Presence> {
    pub presence: P,
    pub launch_me: Launcher,
    pub launch_others: OthersLauncher,
    pub make_vad: VadFactory,
    /// Un `Fallback` propio, con el mismo `[voice].stt` y la ranura local compartida (ADR-37).
    pub fallback: Fallback,
    pub queue: MeetQueue,
    pub turn: watch::Receiver<TurnState>,
    pub voice: watch::Receiver<VoiceState>,
    pub db: &'a Db,
    /// La carpeta `Reuniones` de los documentos del usuario (su padre existe).
    pub dir: PathBuf,
    pub view: watch::Sender<MeetView>,
    /// Parada pedida: se vacía la cola y se cierra.
    pub stop: CancellationToken,
    /// Dayana se cierra: `closed_line(N)` sin vaciar la cola.
    pub shutdown: CancellationToken,
    /// `None` = el archivo tal cual.
    pub wrap_file: Option<WrapFile>,
}

/// Una reunión en marcha. Soltarla sin `run` deja la vista en `Off`.
#[must_use]
pub struct Session<'a, P: Presence> {
    presence: P,
    launch_me: Launcher,
    launch_others: OthersLauncher,
    make_vad: VadFactory,
    fallback: Fallback,
    rest: Rest,
    db: &'a Db,
    stop: CancellationToken,
    shutdown: CancellationToken,
    book: Book,
    /// El `.md`: `discard` lo borra.
    file: NewFile,
    path: PathBuf,
    /// `AAAA-MM-DD HH:MM` local del inicio.
    stamp: String,
    started: Instant,
    me: Chan,
    others: Chan,
    serial: u64,
    /// La última vez que se vio la fuente de «Otros».
    last_seen: Instant,
    tx: mpsc::Sender<Segment>,
    rx: mpsc::Receiver<Segment>,
    /// El segmento cortado por la voz (o sin ranura): se reintenta el primero (ADR-37).
    current: Option<Segment>,
    /// `Some` = Finishing: los hilos ya pararon y se vacía la cola.
    ending: Option<EndReason>,
    /// Hay una racha de «ocupado» ya avisada con `warn!`.
    busy_warned: bool,
    /// Hay una racha de «sin memoria» ya avisada con `warn!`.
    no_memory_warned: bool,
    /// Intentos del trozo actual con la ranura ocupada desde que la reunión termina.
    busy_at_end: u32,
}

/// El `.md` recién creado (en Linux, con el descriptor de su carpeta). Hasta que la sesión lo da por
/// bueno (`keep`), soltarlo lo borra: un `start` que falla o al que cancelan a medias no deja
/// huérfanos.
struct NewFile {
    #[cfg(unix)]
    dir_fd: OwnedFd,
    #[cfg(unix)]
    name: String,
    #[cfg(windows)]
    path: PathBuf,
    keep: bool,
}

impl Drop for NewFile {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        #[cfg(unix)]
        let removed = rustix::fs::unlinkat(&self.dir_fd, self.name.as_str(), AtFlags::empty());
        #[cfg(windows)]
        let removed = std::fs::remove_file(&self.path);
        if let Err(e) = removed {
            tracing::warn!("meet: no se pudo borrar el .md de una reunión que no arrancó: {e}");
        }
    }
}

/// El hilo de un canal y su VAD mientras no hay hilo.
#[derive(Default)]
struct Chan {
    thread: Option<ChannelThread>,
    vad: Option<Box<dyn SpeechDetector>>,
    /// No se pudo relanzar: ya hay una marca de «sin audio» en el `.md`.
    down: bool,
}

/// En reposo = nadie conversa con Dayana: solo entonces transcribe Meet (§0.2, punto 5).
fn at_rest(turn: TurnState, voice: VoiceState) -> bool {
    match combined(turn, voice) {
        State::Idle | State::Muted | State::PausedLocked | State::Deaf | State::VoiceOff => true,
        State::Thinking | State::Approval | State::Listening | State::Speaking => false,
    }
}

fn view_state(ending: Option<EndReason>) -> MeetState {
    match ending {
        Some(_) => MeetState::Finishing,
        None => MeetState::Recording,
    }
}

/// El estado combinado de la conversación, para saber cuándo deja el reposo.
struct Rest {
    turn: watch::Receiver<TurnState>,
    voice: watch::Receiver<VoiceState>,
    turn_open: bool,
    voice_open: bool,
    /// ¿Estaba en reposo la última vez que se miró?
    was: bool,
}

impl Rest {
    fn now(&self) -> bool {
        at_rest(*self.turn.borrow(), *self.voice.borrow())
    }

    /// Espera un cambio de cualquiera de los dos; sin emisores, espera para siempre.
    async fn changed(&mut self) {
        loop {
            tokio::select! {
                r = self.turn.changed(), if self.turn_open => match r {
                    Ok(()) => return,
                    Err(_) => self.turn_open = false,
                },
                r = self.voice.changed(), if self.voice_open => match r {
                    Ok(()) => return,
                    Err(_) => self.voice_open = false,
                },
                else => std::future::pending::<()>().await,
            }
        }
    }

    /// `true` si acaba de pasar de reposo a no reposo (una vez por transición).
    // shortcut: `watch` funde los cambios; una conversación más corta que una vuelta de Meet no se ve y la ranura sigue en Meet hasta vaciar la cola (M5); un canal de eventos si la voz da «ocupado» en el PC
    fn left(&mut self) -> bool {
        let now = self.now();
        let left = self.was && !now;
        self.was = now;
        left
    }
}

/// El `.md`, la cola y lo que se publica. Al soltarse, la vista vuelve a `Off` pase lo que pase.
struct Book {
    sink: Box<dyn Sink>,
    queue: MeetQueue,
    view: watch::Sender<MeetView>,
    started_at: u64,
    /// Una escritura falló: no se escribe más y la reunión termina.
    failed: bool,
    /// Segmentos perdidos, cada uno con su marca.
    lost: usize,
}

impl Book {
    /// Una línea entera y a disco. Tras el primer fallo no escribe nada más.
    fn write(&mut self, text: &str) {
        if self.failed {
            return;
        }
        // shortcut: write_all + sync_data en el hilo de tokio (unos ms por línea); spawn_blocking si la latencia de D-Bus se nota durante una reunión
        let written = self
            .sink
            .write_all(format!("{text}\n").as_bytes())
            .and_then(|()| self.sink.sync());
        if let Err(e) = written {
            tracing::error!("meet: no se pudo escribir la transcripción; la reunión termina: {e}");
            self.failed = true;
        }
    }

    /// A la cola; si no cabe, `dropped_line`: nunca se pierde en silencio.
    fn accept(&mut self, seg: Segment) {
        if let Err(lost) = self.queue.push(seg) {
            tracing::warn!(
                offset_s = lost.offset.as_secs(),
                "meet: la cola está llena; un trozo queda sin transcribir"
            );
            self.lost += 1;
            self.write(&dropped_line(lost.offset));
        }
    }

    /// Cuenta en `lost` el hueco de un hilo parado: cayó (sin VAD) o su VAD falló en algunas
    /// tramas, que contaron como silencio (SF M5). Devuelve el VAD.
    fn gap(&mut self, (vad, vad_failed): Stopped) -> Option<Box<dyn SpeechDetector>> {
        if vad.is_none() || vad_failed {
            self.lost += 1;
        }
        vad
    }

    /// `pending` = la cola más el segmento en curso (`held`).
    fn publish(&self, state: MeetState, held: bool) {
        let pending = self.queue.pending() + usize::from(held);
        let view = MeetView {
            state,
            started_at: self.started_at,
            // Más de 4 000 millones de segmentos no caben en memoria: saturar no oculta nada.
            pending: u32::try_from(pending).unwrap_or(u32::MAX),
        };
        self.view.send_if_modified(|v| {
            let changed = *v != view;
            *v = view;
            changed
        });
    }
}

impl Drop for Book {
    fn drop(&mut self) {
        self.view.send_replace(MeetView::default());
    }
}

impl<'a, P: Presence> Session<'a, P> {
    /// La fuente de «Otros» (sin ella, `NoEdge` antes de crear nada), la carpeta privada, el `.md`
    /// privado con su cabecera, los dos VAD y los dos hilos; publica `Recording(t, 0)`. Si falla
    /// después de crear el `.md`, lo borra y para lo que hubiera lanzado.
    // shortcut: Vad::load y el fsync bloquean el runtime unos ms al arrancar; spawn_blocking si StartMeet tarda > 100 ms en el PC
    pub async fn start(deps: SessionDeps<'a, P>) -> Result<Session<'a, P>, MeetError> {
        let SessionDeps {
            mut presence,
            mut launch_me,
            mut launch_others,
            mut make_vad,
            fallback,
            queue,
            turn,
            voice,
            db,
            dir,
            view,
            stop,
            shutdown,
            wrap_file,
        } = deps;
        let serial = presence
            .find(&shutdown)
            .await
            .map_err(MeetError::Dump)?
            .ok_or(MeetError::NoEdge)?;
        make_dir(&dir)?;
        let stamp = db.local_now().map_err(MeetError::Clock)?;
        // Desde aquí, cualquier salida (error o cancelación del futuro) borra el `.md`.
        let (mut new_file, path, file) = create_file(&dir, &stamp)?;
        let mut sink: Box<dyn Sink> = match wrap_file {
            Some(wrap) => wrap(file),
            None => Box::new(file),
        };
        if let Err(e) = sink
            .write_all(format!("# Reunión {stamp}\n\n{LEGEND}\n\n").as_bytes())
            .and_then(|()| sink.sync())
        {
            return Err(MeetError::Create(e));
        }
        let (tx, rx) = mpsc::channel(CHANNEL_CAP);
        let spawn = |channel, source: io::Result<Box<dyn Source>>, vad| {
            ChannelThread::spawn(channel, source?, vad?, Duration::ZERO, tx.clone())
        };
        let me = match spawn(Channel::Me, launch_me(), make_vad()) {
            Ok(thread) => thread,
            Err(e) => return Err(MeetError::Capture(e)),
        };
        let others = match spawn(Channel::Others, launch_others(serial), make_vad()) {
            Ok(thread) => thread,
            Err(e) => {
                if let Err(join) = tokio::task::spawn_blocking(move || me.stop()).await {
                    tracing::error!("meet: el hilo de captura cayó: {join}");
                }
                return Err(MeetError::Capture(e));
            }
        };
        // Un reloj anterior a 1970 da 0: el valor solo se muestra.
        let started_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let started = Instant::now();
        let mut rest = Rest {
            turn,
            voice,
            turn_open: true,
            voice_open: true,
            was: true,
        };
        rest.was = rest.now();
        let book = Book {
            sink,
            queue,
            view,
            started_at,
            failed: false,
            lost: 0,
        };
        book.publish(MeetState::Recording, false);
        new_file.keep = true;
        Ok(Session {
            presence,
            launch_me,
            launch_others,
            make_vad,
            fallback,
            rest,
            db,
            stop,
            shutdown,
            book,
            file: new_file,
            path,
            stamp,
            started,
            me: Chan {
                thread: Some(me),
                ..Chan::default()
            },
            others: Chan {
                thread: Some(others),
                ..Chan::default()
            },
            serial,
            last_seen: started,
            tx,
            rx,
            current: None,
            ending: None,
            busy_warned: false,
            no_memory_warned: false,
            busy_at_end: 0,
        })
    }

    /// El `.md` de la reunión.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Descarta una reunión que no llega a correr (arrancó tarde, F5-U08b): para lo lanzado, vuelve
    /// la vista a `Off` y borra su `.md` (solo tiene la cabecera) con `unlinkat` sobre la carpeta.
    pub fn discard(mut self) {
        self.file.keep = false;
    }

    /// El bucle hasta la parada, `NoEdge`, un fallo de escritura o el cierre; después, la nota.
    pub async fn run(mut self) -> MeetEnd {
        let mut tick = tokio::time::interval_at(self.started + WATCH_EVERY, WATCH_EVERY);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let reason = loop {
            if self.shutdown.is_cancelled() {
                break EndReason::Shutdown;
            }
            if self.book.failed {
                break EndReason::WriteFailed;
            }
            if self.ending.is_none() && self.stop.is_cancelled() {
                self.finishing(EndReason::Stopped).await;
                continue;
            }
            // También entre segmento y segmento: con la cola cargada, la fuente se sigue vigilando.
            if self.ending.is_none() && due(&mut tick).await {
                self.on_tick().await;
                continue;
            }
            let state = view_state(self.ending);
            if let Some(seg) = self.next_ready() {
                self.book.publish(state, true);
                self.transcribe(seg).await;
                // Cola vacía: el Whisper local se suelta (CC-01.3; recargarlo cuesta < 1 s).
                if self.current.is_none() && self.book.queue.pending() == 0 {
                    self.fallback.release().await;
                }
                continue;
            }
            if let Some(reason) = self.ending
                && self.current.is_none()
                && self.book.queue.pending() == 0
            {
                break reason;
            }
            self.book.publish(state, self.current.is_some());
            tokio::select! {
                biased;
                () = self.shutdown.cancelled() => {}
                () = self.stop.cancelled(), if self.ending.is_none() => {}
                () = self.rest.changed() => {
                    if self.rest.left() {
                        self.fallback.release().await;
                    }
                }
                Some(seg) = self.rx.recv() => self.book.accept(seg),
                _ = tick.tick(), if self.ending.is_none() => self.on_tick().await,
            }
        };
        stop_all(&mut self.me, &mut self.others, &mut self.rx, &mut self.book).await;
        let untranscribed = self.book.queue.pending() + usize::from(self.current.is_some());
        if reason == EndReason::Shutdown {
            self.book.write(&closed_line(untranscribed));
        }
        self.fallback.release().await;
        let note_saved = self.note();
        // La vista vuelve a `Off` al soltarse `book`, al salir de aquí.
        MeetEnd {
            path: self.path.clone(),
            reason,
            untranscribed,
            lost: self.book.lost,
            note_saved,
            stamp: self.stamp.clone(),
        }
    }

    /// Para los hilos y pasa a `Finishing`: se vacía la cola y se cierra con `reason`.
    async fn finishing(&mut self, reason: EndReason) {
        stop_all(&mut self.me, &mut self.others, &mut self.rx, &mut self.book).await;
        self.ending = Some(reason);
        self.book
            .publish(MeetState::Finishing, self.current.is_some());
    }

    async fn on_tick(&mut self) {
        if self.watch().await {
            self.finishing(EndReason::NoEdge).await;
        }
    }

    /// El siguiente segmento si la conversación está en reposo: primero el guardado.
    fn next_ready(&mut self) -> Option<Segment> {
        if !self.rest.now() {
            return None;
        }
        self.current.take().or_else(|| self.book.queue.pop())
    }

    /// Transcribe un segmento y escribe su línea. Si la conversación deja el reposo o Dayana se
    /// cierra, corta la petición y el segmento vuelve a `current`; al dejar el reposo, `release`.
    /// Una parada se atiende enseguida (los hilos paran y se publica `Finishing`), pero la
    /// petición en vuelo termina.
    async fn transcribe(&mut self, seg: Segment) {
        let cancel = CancellationToken::new();
        let mut cut = false;
        let result = {
            let request = self.fallback.transcribe(&seg.audio, &cancel);
            tokio::pin!(request);
            loop {
                tokio::select! {
                    biased;
                    r = &mut request => break r,
                    () = self.shutdown.cancelled(), if !cancel.is_cancelled() => cancel.cancel(),
                    () = self.rest.changed(), if !cancel.is_cancelled() => {
                        if self.rest.left() {
                            cut = true;
                            cancel.cancel();
                        }
                    }
                    () = self.stop.cancelled(), if self.ending.is_none() => {
                        stop_all(&mut self.me, &mut self.others, &mut self.rx, &mut self.book)
                            .await;
                        self.ending = Some(EndReason::Stopped);
                        self.book.publish(MeetState::Finishing, true);
                    }
                    // Los hilos no esperan a Whisper.
                    Some(other) = self.rx.recv() => {
                        self.book.accept(other);
                        self.book.publish(view_state(self.ending), true);
                    }
                }
            }
        };
        let interrupted = matches!(result, Err(SttError::Cancelled)) && cancel.is_cancelled();
        if !interrupted && !matches!(result, Err(SttError::NoMemory)) {
            self.no_memory_warned = false;
        }
        if !interrupted && !matches!(result, Err(SttError::Busy)) {
            if self.busy_warned {
                tracing::info!("meet: el Whisper local vuelve a estar libre");
            }
            self.busy_warned = false;
            self.busy_at_end = 0;
        }
        match result {
            // Cortado por la voz o por el cierre: ni línea ni error; se reintenta o se cuenta.
            Err(SttError::Cancelled) if interrupted => self.current = Some(seg),
            // La ranura la tiene otro (ADR-37): no es un fallo de Whisper; se reintenta. Un `warn!`
            // por racha. Al terminar, con tope, para que la reunión no se quede en `Finishing`.
            Err(SttError::Busy) => {
                if !self.busy_warned {
                    tracing::warn!("meet: el Whisper local está ocupado por otra transcripción");
                    self.busy_warned = true;
                }
                if self.ending.is_some() {
                    self.busy_at_end += 1;
                }
                if self.busy_at_end >= BUSY_TRIES_AT_END {
                    tracing::warn!(
                        channel = %seg.channel,
                        offset_s = seg.offset.as_secs(),
                        "meet: el Whisper local siguió ocupado al terminar; un trozo queda sin transcribir"
                    );
                    self.busy_at_end = 0;
                    self.book.lost += 1;
                    self.book.write(&failed_line(seg.offset));
                } else {
                    tracing::debug!("meet: se reintenta el trozo con el Whisper local ocupado");
                    self.current = Some(seg);
                }
            }
            // Sin RAM para el Whisper local (W-13a): el trozo se pierde, sin reintento y sin remoto.
            // Un `warn!` por racha.
            Err(SttError::NoMemory) => {
                if !self.no_memory_warned {
                    tracing::warn!(
                        "meet: sin memoria para el Whisper local; los trozos se pierden"
                    );
                    self.no_memory_warned = true;
                }
                self.book.lost += 1;
                self.book.write(&failed_line(seg.offset));
            }
            Ok(heard) if keep(&heard) => {
                self.book
                    .write(&line(seg.offset, seg.channel, heard.text.trim()));
            }
            Ok(_) | Err(SttError::Empty) => {}
            Err(e) => {
                tracing::warn!(
                    channel = %seg.channel,
                    offset_s = seg.offset.as_secs(),
                    "meet: Whisper no pudo transcribir un trozo: {e}"
                );
                self.book.lost += 1;
                self.book.write(&failed_line(seg.offset));
            }
        }
        if cut {
            self.fallback.release().await;
        }
    }

    /// El tic de vigilancia. `true` si lleva `NO_EDGE_AFTER` sin la fuente de «Otros». Una parada o
    /// un cierre cortan la consulta y no cuentan como «sin fuente».
    async fn watch(&mut self) -> bool {
        let cancel = CancellationToken::new();
        let found = {
            let find = self.presence.find(&cancel);
            tokio::pin!(find);
            loop {
                tokio::select! {
                    biased;
                    r = &mut find => break r,
                    () = self.stop.cancelled(), if !cancel.is_cancelled() => cancel.cancel(),
                    () = self.shutdown.cancelled(), if !cancel.is_cancelled() => cancel.cancel(),
                }
            }
        };
        if cancel.is_cancelled() {
            return false;
        }
        match found {
            Ok(Some(serial)) => {
                self.last_seen = Instant::now();
                let dead = self
                    .others
                    .thread
                    .as_ref()
                    .is_none_or(ChannelThread::is_finished);
                if serial != self.serial {
                    tracing::info!("meet: cambió la fuente de «Otros»; se relanza");
                }
                if serial != self.serial || dead {
                    self.serial = serial;
                    self.restart(Channel::Others).await;
                }
            }
            // Una consulta que falla cuenta como «sin fuente».
            found => {
                if let Err(e) = found {
                    tracing::warn!("meet: {e}");
                }
                if self.last_seen.elapsed() >= NO_EDGE_AFTER {
                    tracing::warn!("meet: un minuto sin el audio de «Otros»; la reunión termina");
                    return true;
                }
            }
        }
        if self
            .me
            .thread
            .as_ref()
            .is_none_or(ChannelThread::is_finished)
        {
            self.restart(Channel::Me).await;
        }
        false
    }

    /// Para el hilo del canal (si lo hay) y lo relanza con su VAD y `base` = el tiempo transcurrido.
    /// Si no se puede, lo marca una vez en el `.md` y lo intenta el tic siguiente.
    async fn restart(&mut self, channel: Channel) {
        let base = self.started.elapsed();
        let chan = match channel {
            Channel::Me => &mut self.me,
            Channel::Others => &mut self.others,
        };
        // Un solo hueco por relanzamiento: si el hilo parado ya lo contó, el fallo al relanzar no
        // suma otro (R BAJO).
        let lost_before = self.book.lost;
        if let Some(thread) = chan.thread.take() {
            chan.vad = stop_thread(thread, &mut self.rx, &mut self.book).await;
            // Pánico o VAD roto: hubo un hueco de audio (ya contado en `lost`); se marca y se
            // relanza con un VAD nuevo.
            if chan.vad.is_none() && !chan.down {
                chan.down = true;
                self.book.write(&channel_lost_line(base, channel));
            }
        }
        let vad = match chan.vad.take() {
            Some(vad) => Ok(vad),
            None => (self.make_vad)(),
        };
        let source = match channel {
            Channel::Me => (self.launch_me)(),
            Channel::Others => (self.launch_others)(self.serial),
        };
        let spawned = match (source, vad) {
            (Ok(source), Ok(vad)) => {
                ChannelThread::spawn(channel, source, vad, base, self.tx.clone())
            }
            (Err(e), Ok(vad)) => {
                chan.vad = Some(vad);
                Err(e)
            }
            (_, Err(e)) => Err(e),
        };
        match spawned {
            Ok(thread) => {
                chan.thread = Some(thread);
                if chan.down {
                    chan.down = false;
                    self.book.write(&channel_back_line(base, channel));
                }
            }
            Err(e) if chan.down => {
                tracing::debug!(channel = %channel, "meet: la captura sigue sin relanzarse: {e}");
            }
            Err(e) => {
                tracing::warn!(channel = %channel, "meet: no se pudo relanzar la captura: {e}");
                chan.down = true;
                if self.book.lost == lost_before {
                    self.book.lost += 1;
                }
                self.book.write(&channel_lost_line(base, channel));
            }
        }
    }

    /// La nota de la reunión (P-30): sin resumen ni recordatorio. `true` si quedó guardada.
    fn note(&self) -> bool {
        let title = format!("Reunión {}", self.stamp);
        let body = format!("Transcripción: {}", self.path.display());
        let note = NewNote {
            created_at: &self.stamp,
            title: &title,
            body: &body,
            remind_local: None,
            source: NoteSource::Meet,
            about_user: false,
        };
        match self.db.insert_note(&note) {
            Ok(_) => true,
            Err(e) => {
                tracing::error!("meet: no se pudo guardar la nota de la reunión: {e}");
                false
            }
        }
    }
}

/// ¿Toca ya el tic? Sin esperar (`Interval::tick` es seguro ante cancelación).
async fn due(tick: &mut Interval) -> bool {
    tokio::select! {
        biased;
        _ = tick.tick() => true,
        () = std::future::ready(()) => false,
    }
}

/// Se escribe si hay voz (`None` cuenta como voz) y no es ruido ni alucinación de vídeo. «Dayana» y
/// un «gracias» suelto se quedan: en Meet los dice otra persona.
fn keep(heard: &Heard) -> bool {
    heard.no_speech.is_none_or(|p| p <= NO_SPEECH_MAX) && !text::is_noise(&heard.text)
}

/// Para y une los dos hilos a la vez (R M4) y pasa a la cola lo que dejaron en el canal.
async fn stop_all(
    me: &mut Chan,
    others: &mut Chan,
    rx: &mut mpsc::Receiver<Segment>,
    book: &mut Book,
) {
    let (a, b) = (me.thread.take(), others.thread.take());
    let both = async { tokio::join!(stop_join(a), stop_join(b)) };
    tokio::pin!(both);
    // Sin dejar de vaciar el canal: con él lleno, un hilo espera en `blocking_send` y no para.
    let (vad_me, vad_others) = loop {
        tokio::select! {
            stopped = &mut both => break stopped,
            Some(seg) = rx.recv() => book.accept(seg),
        }
    };
    for (chan, stopped) in [(me, vad_me), (others, vad_others)] {
        if let Some(stopped) = stopped {
            chan.vad = book.gap(stopped);
        }
    }
    while let Ok(seg) = rx.try_recv() {
        book.accept(seg);
    }
}

/// Lo que dejó un hilo al pararse: su VAD (`None` si cayó o se le rompió) y si falló en tramas.
type Stopped = (Option<Box<dyn SpeechDetector>>, bool);

/// Para un hilo en `spawn_blocking`; `None` si no había hilo.
async fn stop_join(thread: Option<ChannelThread>) -> Option<Stopped> {
    let thread = thread?;
    let vad_failed = thread.vad_failed_flag();
    let stopped = match tokio::task::spawn_blocking(move || thread.stop()).await {
        Ok(vad) => vad,
        Err(e) => {
            tracing::error!("meet: el hilo de captura cayó: {e}");
            None
        }
    };
    Some((stopped, vad_failed.load(Ordering::SeqCst)))
}

/// Para un hilo sin dejar de vaciar el canal (con el canal lleno, el hilo espera en `blocking_send`
/// y no vería la parada). Devuelve el VAD; `None` si el hilo cayó o se le rompió el VAD.
async fn stop_thread(
    thread: ChannelThread,
    rx: &mut mpsc::Receiver<Segment>,
    book: &mut Book,
) -> Option<Box<dyn SpeechDetector>> {
    let join = stop_join(Some(thread));
    tokio::pin!(join);
    loop {
        tokio::select! {
            stopped = &mut join => return stopped.and_then(|s| book.gap(s)),
            Some(seg) = rx.recv() => book.accept(seg),
        }
    }
}

/// La carpeta de las reuniones, privada (su padre tiene que existir en Windows).
fn make_dir(dir: &Path) -> Result<(), MeetError> {
    #[cfg(unix)]
    return ensure_private_dir(dir).map_err(MeetError::Dir);
    // La DACL privada al crear; una que ya existe tiene que ser real y no escribible por otros (D-95).
    #[cfg(windows)]
    return dayana_win32::create_private_dir(dir).map_err(MeetError::Create);
}

/// La parte `AAAA-MM-DD_HHMM` de los nombres.
fn file_stem(stamp: &str) -> Result<String, MeetError> {
    let stem = stamp.replacen(' ', "_", 1).replace(':', "");
    // La hora sale de SQLite: aun así, ni `/` ni `..` en un nombre de archivo.
    if stem.is_empty()
        || !stem
            .chars()
            .all(|c| c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(MeetError::Create(io::Error::other(
            "la hora local no tiene la forma AAAA-MM-DD HH:MM",
        )));
    }
    Ok(stem)
}

/// `stem.md` y de `stem_2.md` a `stem_99.md`.
fn file_names(stem: &str) -> impl Iterator<Item = String> {
    (1..=MAX_NAMES).map(move |n| {
        if n == 1 {
            format!("{stem}.md")
        } else {
            format!("{stem}_{n}.md")
        }
    })
}

/// `AAAA-MM-DD_HHMM.md` nuevo dentro de `dir`; si existe, `_2` … `_99`. Con DACL privada al crear
/// (`create_private_file_shared_read`: se puede leer en caliente, no escribir ni borrar), aunque la
/// carpeta `Reuniones` ya existiera con permisos amplios.
#[cfg(windows)]
fn create_file(dir: &Path, stamp: &str) -> Result<(NewFile, PathBuf, File), MeetError> {
    for name in file_names(&file_stem(stamp)?) {
        match dayana_win32::create_private_file_shared_read(dir, &name) {
            Ok((file, path)) => {
                let new = NewFile {
                    path: path.clone(),
                    keep: false,
                };
                return Ok((new, path, file));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(MeetError::Create(e)),
        }
    }
    Err(MeetError::TooManyFiles)
}

/// `AAAA-MM-DD_HHMM.md` nuevo y 0600 dentro de `dir`; si existe, `_2` … `_99`. Se abre relativo a
/// un descriptor de `dir` sin seguir enlaces y comprobado (privado y propio), así que nadie puede
/// cambiar la carpeta entre `ensure_private_dir` y la apertura; nunca abre un archivo que ya exista
/// ni un enlace con ese nombre. El `NewFile` lo borra si la reunión no llega a arrancar.
#[cfg(unix)]
fn create_file(dir: &Path, stamp: &str) -> Result<(NewFile, PathBuf, File), MeetError> {
    let create = |e: Errno| MeetError::Create(e.into());
    let stem = file_stem(stamp)?;
    let dir_fd = rustix::fs::open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(create)?;
    let meta = rustix::fs::fstat(&dir_fd).map_err(create)?;
    if meta.st_uid != rustix::process::getuid().as_raw() || meta.st_mode & 0o077 != 0 {
        return Err(MeetError::Create(io::Error::other(
            "la carpeta de reuniones dejó de ser privada",
        )));
    }
    for name in file_names(&stem) {
        match rustix::fs::openat(
            &dir_fd,
            name.as_str(),
            OFlags::WRONLY
                | OFlags::APPEND
                | OFlags::CREATE
                | OFlags::EXCL
                | OFlags::NOFOLLOW
                | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        ) {
            Ok(fd) => {
                let path = dir.join(&name);
                let new = NewFile {
                    dir_fd,
                    name,
                    keep: false,
                };
                return Ok((new, path, File::from(fd)));
            }
            Err(Errno::EXIST) => {}
            Err(e) => return Err(create(e)),
        }
    }
    Err(MeetError::TooManyFiles)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAMP: &str = "2026-11-15 09:05";

    /// Una carpeta `Reuniones` privada dentro de un tempdir (el tempdir solo no garantiza el modo).
    fn meetings_dir(base: &tempfile::TempDir) -> PathBuf {
        let dir = base.path().join("Reuniones");
        make_dir(&dir).expect("crear la carpeta");
        dir
    }

    #[test]
    fn the_names_go_from_stem_to_stem_99_and_no_further() {
        let names: Vec<String> = file_names("2026-11-15_0905").collect();
        assert_eq!(names.len(), MAX_NAMES as usize);
        assert_eq!(names[0], "2026-11-15_0905.md");
        assert_eq!(names[1], "2026-11-15_0905_2.md");
        assert_eq!(names[98], "2026-11-15_0905_99.md");
    }

    #[test]
    fn a_stamp_that_could_leave_the_folder_is_refused() {
        assert_eq!(file_stem(STAMP).expect("hora válida"), "2026-11-15_0905");
        for bad in ["", "../x", "2026-11-15 09:05/../x", "a b"] {
            assert!(file_stem(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_existing_md_makes_the_next_one_jump_to_2_and_then_3() {
        let base = tempfile::tempdir().expect("tempdir");
        let dir = meetings_dir(&base);
        let first = dir.join("2026-11-15_0905.md");
        std::fs::write(&first, b"ajeno").expect("preexistente");
        let (new2, path2, file2) = create_file(&dir, STAMP).expect("segundo nombre");
        assert_eq!(path2, dir.join("2026-11-15_0905_2.md"));
        let (new3, path3, file3) = create_file(&dir, STAMP).expect("tercer nombre");
        assert_eq!(path3, dir.join("2026-11-15_0905_3.md"));
        // Nunca se toca el que ya existía.
        assert_eq!(std::fs::read(&first).expect("sigue"), b"ajeno");
        drop((file2, file3, new2, new3));
    }

    #[test]
    fn with_the_99_names_taken_it_says_too_many_files() {
        let base = tempfile::tempdir().expect("tempdir");
        let dir = meetings_dir(&base);
        for name in file_names("2026-11-15_0905") {
            std::fs::write(dir.join(name), b"x").expect("preexistente");
        }
        assert!(matches!(
            create_file(&dir, STAMP),
            Err(MeetError::TooManyFiles)
        ));
    }

    #[test]
    fn a_new_md_is_deleted_on_drop_unless_the_session_keeps_it() {
        let base = tempfile::tempdir().expect("tempdir");
        let dir = meetings_dir(&base);
        // Como `discard`: primero se cierra el handle (el `Book`), después cae el `NewFile`.
        let (new, path, file) = create_file(&dir, STAMP).expect("crear");
        assert!(path.exists());
        drop(file);
        drop(new);
        assert!(!path.exists(), "un arranque que falla no deja huérfanos");

        let (mut new, path, file) = create_file(&dir, STAMP).expect("crear");
        new.keep = true; // lo que hace `start` al darlo por bueno
        drop(file);
        drop(new);
        assert!(path.exists(), "una reunión en marcha conserva su .md");
    }

    #[cfg(unix)]
    #[test]
    fn on_linux_the_md_is_0600_and_a_wide_open_folder_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir().expect("tempdir");
        let dir = meetings_dir(&base);
        let (new, path, file) = create_file(&dir, STAMP).expect("crear");
        let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        drop((file, new));

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert!(matches!(
            create_file(&dir, STAMP),
            Err(MeetError::Create(_))
        ));
    }

    /// D-95 y ADR-37 en el PC real: la carpeta nace con DACL privada, y el `.md` se puede leer pero no
    /// escribir, borrar ni renombrar mientras la sesión lo tiene abierto; `discard` (soltar el handle y
    /// el `NewFile`) sí lo borra.
    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: DACL y modos de compartición de NTFS"]
    fn on_windows_the_folder_dacl_is_private_and_the_md_is_locked_until_discard() {
        let base = tempfile::tempdir().expect("tempdir");
        let dir = base.path().join("Reuniones");
        make_dir(&dir).expect("crear la carpeta");
        make_dir(&dir).expect("una segunda llamada la acepta");
        let sddl = dayana_win32::file_dacl_sddl(&dir).expect("leer la DACL");
        // Sin entradas para Todos, Usuarios ni Usuarios autenticados.
        for broad in [";;;WD)", ";;;BU)", ";;;AU)"] {
            assert!(!sddl.contains(broad), "{broad}: {sddl}");
        }

        let (new, path, file) = create_file(&dir, STAMP).expect("crear");
        // Con la sesión viva, ni borrar ni renombrar.
        assert!(std::fs::remove_file(&path).is_err(), "no debe borrarse");
        assert!(
            std::fs::rename(&path, dir.join("otro.md")).is_err(),
            "no debe renombrarse"
        );
        // Leer en caliente sí (FILE_SHARE_READ, #140); escribir, borrar o renombrar, no.
        assert!(
            std::fs::read(&path).is_ok(),
            "debe poder leerse en caliente"
        );
        let w = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect_err("no debe abrirse para escribir");
        assert_eq!(w.raw_os_error(), Some(32), "{w}");
        assert!(path.exists());

        // `discard`: se suelta el handle y cae el `NewFile` con `keep == false`.
        drop(file);
        drop(new);
        assert!(!path.exists(), "discard borra el .md");

        // Protegida (sin herencia). Al final porque Wine no devuelve la marca `P`: solo Windows real.
        assert!(sddl.starts_with("D:P"), "{sddl}");
    }
}
