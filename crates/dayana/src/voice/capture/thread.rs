//! Hilo de audio: modos, eventos, piezas y el trabajador.

use std::fmt;
use std::io;
use std::sync::mpsc::{Receiver, SendError, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dayana_voice::segment::{Ring, SILENCE_FRAMES, SegEvent, Segmenter};
use dayana_voice::vad::{SpeechDetector, VadError};
use dayana_voice::wake::{FRAME_SAMPLES, Refractory, SAMPLE_RATE, WakeDetector};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

use super::frames::{FrameReader, Next};
use super::source::Source;
use super::watchdog::{VadReport, Verdict, Watchdog, WatchdogTiming, is_access_denied};
use super::{LONG_FROM, POLL_MAX, POLL_MIN, VAD_FAIL_FRAMES};

/// Modo del hilo. Arranca en `DetectorOnly`. Para pararlo: `AudioThread::stop` o soltarlo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Solo detector (en reposo).
    DetectorOnly,
    /// Escucha una orden: VAD y segmentador; el detector sigue viendo todas las tramas.
    Listen,
    /// Escucha un dictado (PN4b): como `Listen`, pero la frase empieza sin el previo del anillo, que
    /// es audio de antes de pulsar el botón (RF-02.1c). El hilo lo guarda como `Listen`.
    Dictate,
}

/// Lo que el hilo manda al demonio. Hasta U03 no llevaba audio; `Phrase` sí (la única vía por la que
/// sale audio del hilo, y solo desde «detección − 10 tramas»: RF-02.1c), así que ya no es `Copy`.
/// Cada `SpeechStart` se cierra con `Phrase`, `SpeechDiscarded` o `VadFailed` (o con un cambio de
/// modo o un relanzamiento, que tiran la frase en curso).
#[derive(Clone, PartialEq)]
pub enum AudioEvent {
    /// Activación aceptada por el filtro refractario; `at` = muestras alimentadas hasta el final de
    /// la trama que la disparó (el contador sigue aunque se relance `pw-record`).
    Wake { at: u64 },
    /// El micrófono no da audio y se relanza `pw-record` (para la isla, F4). Va con los
    /// relanzamientos que dejan `error!`: el 1.º de la caída, el 3.º y cada 10.º después.
    Deaf { restarts: u32 },
    /// Como `Deaf`, pero el último motivo fue «acceso denegado»: el micrófono está apagado o la app
    /// no tiene permiso (#147). Mismo ritmo de avisos que `Deaf`.
    MicDenied { restarts: u32 },
    /// Tras una caída, vuelve a llegar audio seguido.
    Recovered,
    /// Solo en `Listen`: el VAD oyó la primera trama con voz de una frase.
    SpeechStart,
    /// Solo en `Listen`: frase completa (f32 mono a 16 kHz, con el previo y el silencio final que
    /// fija `Segmenter`).
    Phrase(Vec<f32>),
    /// Solo en `Listen`: la frase del último `SpeechStart` se tiró (corta, larga o cerrada sobre una
    /// trama que el VAD no pudo evaluar).
    SpeechDiscarded,
    /// Solo en `Listen`: el VAD lleva `VAD_FAIL_FRAMES` tramas seguidas fallando; una vez por racha.
    VadFailed,
}

impl fmt::Debug for AudioEvent {
    /// `Phrase(<n> muestras)`: el audio no sale ni por un `{:?}` en el registro.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioEvent::Wake { at } => f.debug_struct("Wake").field("at", at).finish(),
            AudioEvent::Deaf { restarts } => {
                f.debug_struct("Deaf").field("restarts", restarts).finish()
            }
            AudioEvent::MicDenied { restarts } => f
                .debug_struct("MicDenied")
                .field("restarts", restarts)
                .finish(),
            AudioEvent::Recovered => f.write_str("Recovered"),
            AudioEvent::SpeechStart => f.write_str("SpeechStart"),
            AudioEvent::Phrase(audio) => write!(f, "Phrase({} muestras)", audio.len()),
            AudioEvent::SpeechDiscarded => f.write_str("SpeechDiscarded"),
            AudioEvent::VadFailed => f.write_str("VadFailed"),
        }
    }
}

/// Abre una fuente nueva; el hilo la llama al principio y en cada relanzamiento. Un `Err` cuenta
/// como silencio: el vigilante decide cuándo reintentar.
pub type Launcher = Box<dyn FnMut() -> io::Result<Box<dyn Source>> + Send>;

/// Plazos del hilo.
#[derive(Debug, Clone, Copy)]
pub struct AudioConfig {
    /// Espera máxima de cada `poll` (100 ms en producción; entre 1 ms y 5 s).
    pub poll: Duration,
    pub watchdog: WatchdogTiming,
    /// Tiempo seguido en `DetectorOnly` tras el que se suelta la sesión del VAD (30 s en producción,
    /// AR-18). Soltarla en cada `DetectorOnly` la recargaría en cada vuelta de una conversación.
    // shortcut: 30 s fijos; ajustarlo si la recarga retrasa la escucha en el PC
    pub vad_release: Duration,
}

impl Default for AudioConfig {
    fn default() -> Self {
        AudioConfig {
            poll: Duration::from_millis(100),
            watchdog: WatchdogTiming::default(),
            vad_release: Duration::from_secs(30),
        }
    }
}

/// `InvalidInput` si `poll` no está entre 1 ms y 5 s o algún plazo del vigilante es 0.
fn validate(config: &AudioConfig) -> io::Result<()> {
    let w = config.watchdog;
    if !(POLL_MIN..=POLL_MAX).contains(&config.poll) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "poll debe estar entre 1 ms y 5 s",
        ));
    }
    if [w.silence, w.second, w.then, w.recovery].contains(&Duration::ZERO) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "los plazos del vigilante deben ser > 0",
        ));
    }
    Ok(())
}

/// Las piezas que el hilo toma prestadas y devuelve al pararse, para relanzarlo sin recargarlas.
pub struct Pieces {
    pub detector: Box<dyn WakeDetector>,
    pub refractory: Refractory,
    pub ring: Ring,
    /// Solo se usa en `Listen` (en producción, `Vad`). Un `Err` cuenta como silencio (falla cerrado).
    /// Al cerrarse una racha de fallos sale un `warn!` («el VAD falló en <n> tramas en <r> racha(s)»),
    /// como mucho uno cada `VAD_WARN_EVERY`: las rachas de entretanto se suman al siguiente, y lo que
    /// quede se avisa al terminar el hilo. A las `VAD_FAIL_FRAMES` tramas seguidas, además, `error!`
    /// y `AudioEvent::VadFailed`. El hilo llama a `reset()` al pasar a `Listen` y en cada
    /// relanzamiento de la fuente.
    pub vad: Box<dyn SpeechDetector>,
    /// Solo se usa en `Listen`. Al pasar a `Listen` el hilo llama a `begin(&ring)`; al volver a
    /// `DetectorOnly`, a `reset()`; y en cada relanzamiento de `pw-record` en `Listen`, a
    /// `begin(&ring)` con el anillo ya vacío (la frase en curso no cruza una caída).
    pub segmenter: Segmenter,
}

/// El hilo en marcha. Soltarlo lo para igual que `stop` (sin esperar ni devolver las piezas).
pub struct AudioThread {
    handle: JoinHandle<Pieces>,
    mode: std::sync::mpsc::Sender<Mode>,
}

/// Lanza el hilo. Por cada trama: `Ring::push`, `detector.feed`, y si detecta, `Refractory::accept`
/// con el contador de muestras; una aceptada va por `events.try_send(AudioEvent::Wake)`. En `Listen`
/// además, `vad` y `segmenter.push` (por ese orden): salen `SpeechStart`, `Phrase` y
/// `SpeechDiscarded`. Con el canal lleno el evento se descarta con UN `warn!` cuyo texto contiene
/// «canal de eventos lleno»; un `Phrase` perdido así deja su propio `error!` («se perdió una frase»).
/// `Deaf`, `MicDenied` y `Recovered` no se descartan: el último se reintenta en cada vuelta hasta que entre.
/// En cada relanzamiento con éxito salvo el primero del hilo, `detector.reset()` y `ring.clear()`;
/// también en el primero si el anillo trae audio de un hilo anterior. Al abrir la primera fuente del
/// hilo, `refractory.reset()`.
/// Si el demonio suelta el receptor de eventos, el hilo termina. `InvalidInput` si `config` no vale.
pub fn spawn(
    launcher: Launcher,
    pieces: Pieces,
    events: mpsc::Sender<AudioEvent>,
    config: AudioConfig,
) -> io::Result<AudioThread> {
    validate(&config)?;
    let (mode, modes) = std::sync::mpsc::channel();
    let worker = Worker {
        launcher,
        pieces,
        events,
        samples: 0,
        opened: false,
        warned_full: false,
        edge: None,
        vad_streak: 0,
        vad_error: String::new(),
        vad_report: VadReport::default(),
        speech_at: 0,
        mode: Mode::DetectorOnly,
        idle: IdleRelease::new(config.vad_release),
        cause: silent(),
        denied: false,
        dropped: 0,
        dropped_at_listen: 0,
        first_frame_pending: false,
    };
    let handle = std::thread::Builder::new()
        .name("dayana-audio".into())
        .spawn(move || worker.run(&modes, config.poll, config))?;
    Ok(AudioThread { handle, mode })
}

/// Cómo se nombra la fuente de audio en el registro.
#[cfg(not(windows))]
const RECORDER: &str = "pw-record";
#[cfg(windows)]
const RECORDER: &str = "la captura WASAPI";

/// Motivo cuando la fuente está abierta pero no manda nada.
fn silent() -> String {
    format!("{RECORDER} no manda tramas")
}
const CLOSED: &str = "voz: el demonio soltó el canal de eventos; el hilo de audio termina";

/// Canales que se piden a la fuente (`pw-record` y WASAPI: mono).
const CHANNELS: usize = 1;

/// Primera trama de una escucha: lo que el hilo cree que entrega la fuente y lo que llegó de
/// verdad (muestras, pico y RMS; nunca audio). Si no coinciden, el fallo está en la captura.
fn first_frame_line(frame: &[f32]) -> String {
    let peak = frame.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    let rms = (frame
        .iter()
        .map(|s| f64::from(*s) * f64::from(*s))
        .sum::<f64>()
        / frame.len().max(1) as f64)
        .sqrt();
    format!(
        "voz: primera trama de la escucha: {} muestras (se esperan {FRAME_SAMPLES}, {} bytes), \
         {CHANNELS} canal, {SAMPLE_RATE} Hz pedidos a la fuente, pico {peak:.4}, RMS {rms:.4}",
        frame.len(),
        super::FRAME_BYTES
    )
}

/// Estado del hilo de audio.
struct Worker {
    launcher: Launcher,
    pieces: Pieces,
    events: mpsc::Sender<AudioEvent>,
    /// Muestras alimentadas desde que arrancó el hilo; sigue tras un relanzamiento.
    samples: u64,
    /// Ya hubo una fuente abierta: las siguientes son un flujo nuevo y piden `detector.reset()`.
    opened: bool,
    /// Ya se avisó de que el canal está lleno (se vuelve a avisar tras un envío que entre).
    warned_full: bool,
    /// El último `Deaf` / `MicDenied` / `Recovered` que no cupo en el canal: se reintenta en cada vuelta hasta que
    /// entre. Si se perdiera, la isla se quedaría en «sin audio» (o al revés) para siempre.
    edge: Option<AudioEvent>,
    /// Tramas seguidas en que el VAD falló, y su último error (para el aviso al cerrarse la racha).
    vad_streak: u32,
    vad_error: String,
    vad_report: VadReport,
    /// `samples` al empezar la trama del último `SpeechStart`: la duración de un descarte (M8).
    speech_at: u64,
    /// El modo vigente; en `DetectorOnly` ni el VAD ni el segmentador corren.
    mode: Mode,
    /// Cuenta el tiempo seguido en `DetectorOnly` para soltar el VAD (AR-18).
    idle: IdleRelease,
    /// Por qué murió (o no se abrió) la última fuente; va en el `error!` del vigilante.
    cause: String,
    /// El último motivo fue «acceso denegado» (#147); lo borra abrir bien la fuente o una trama.
    denied: bool,
    /// Muestras descartadas por la cola de la fuente actual, leídas con la última trama (#151).
    dropped: u64,
    /// Lo que valía `dropped` al entrar en `Listen`.
    dropped_at_listen: u64,
    /// Falta el `debug!` de la primera trama de la escucha en curso.
    first_frame_pending: bool,
}

/// Llama una vez a `release` del VAD cuando lleva `after` seguido en `DetectorOnly`; volver a
/// `Listen` rearma la cuenta. El reloj entra por parámetro (pruebas).
struct IdleRelease {
    after: Duration,
    /// Desde cuándo está en `DetectorOnly`; `None` en `Listen`.
    since: Option<Instant>,
    released: bool,
}

impl IdleRelease {
    fn new(after: Duration) -> IdleRelease {
        IdleRelease {
            after,
            since: None,
            released: false,
        }
    }

    /// Se llama tras `apply_modes` con el modo final: basta mirar ese, porque entre los modos
    /// intermedios no corre ninguna trama de VAD (un `Listen` que se deshace en el mismo `poll` no
    /// carga nada que soltar).
    fn tick(&mut self, vad: &mut dyn SpeechDetector, mode: Mode, now: Instant) {
        if mode == Mode::Listen {
            self.since = None;
            self.released = false;
            return;
        }
        let since = *self.since.get_or_insert(now);
        if !self.released && now.duration_since(since) >= self.after {
            vad.release();
            self.released = true;
        }
    }
}

/// Qué pasó en una vuelta de lectura.
enum Step {
    Going,
    /// La fuente murió (EOF o error): se suelta y el vigilante decide cuándo relanzar.
    Dead,
    /// El demonio soltó el receptor de eventos: nadie escucha, el hilo termina.
    Closed,
}

impl Worker {
    fn run(mut self, modes: &Receiver<Mode>, timeout: Duration, config: AudioConfig) -> Pieces {
        let mut watchdog = Watchdog::new(config.watchdog, Instant::now());
        let mut reader = self.open();
        // Sin `AudioThread` (soltado o `stop`) nadie manda: el micrófono no se queda sin dueño.
        while self.apply_modes(modes) {
            if self.events.is_closed() {
                tracing::error!("{CLOSED}");
                break;
            }
            self.idle
                .tick(self.pieces.vad.as_mut(), self.mode, Instant::now());
            if let Some(edge) = self.edge.take()
                && let Step::Closed = self.emit(edge)
            {
                break;
            }
            match reader.as_mut() {
                Some(r) => match self.step(r, timeout, &mut watchdog) {
                    Step::Going => {}
                    Step::Dead => reader = None,
                    Step::Closed => break,
                },
                // Sin fuente no hay descriptor que esperar: se duerme lo mismo que un `poll`.
                None => std::thread::sleep(config.poll),
            }
            watchdog.set_denied(self.denied);
            if let Verdict::Restart { restarts, log } = watchdog.check(Instant::now()) {
                if log {
                    let event = if self.denied {
                        tracing::error!(
                            restarts,
                            "voz: el micrófono está apagado o sin permiso; se relanza {RECORDER} \
                             (relanzamiento {restarts}; último motivo: {})",
                            self.cause
                        );
                        AudioEvent::MicDenied { restarts }
                    } else {
                        tracing::error!(
                            restarts,
                            "voz: el micrófono no da audio; se relanza {RECORDER} (relanzamiento \
                             {restarts}; último motivo: {})",
                            self.cause
                        );
                        AudioEvent::Deaf { restarts }
                    };
                    if let Step::Closed = self.emit(event) {
                        break;
                    }
                }
                // Primero muere el hijo viejo: nunca hay dos micrófonos abiertos.
                drop(reader.take());
                reader = self.open();
            }
        }
        // Mata y recoge al hijo antes de devolver las piezas.
        drop(reader);
        self.end_vad_streak();
        if let Some(lost) = self.vad_report.flush() {
            self.warn_vad(lost);
        }
        // Ningún audio se queda dentro de las piezas devueltas.
        self.pieces.segmenter.reset();
        self.pieces
    }

    /// Abre una fuente; un `Err` es silencio para el vigilante, que lo registra con el motivo.
    fn open(&mut self) -> Option<FrameReader<Box<dyn Source>>> {
        match (self.launcher)() {
            Ok(source) => {
                if !self.opened {
                    // Hilo nuevo: `samples` vuelve a 0; sin esto, una marca del hilo nuevo dentro de
                    // [última aceptada, última + ventana) se descartaría como repetida.
                    self.pieces.refractory.reset();
                }
                // Anillo con audio en la 1.ª fuente = piezas de un hilo anterior (cada trama pasa por
                // el anillo y solo se vacía aquí): también es un flujo nuevo. Contrato: el anillo
                // solo se vacía en `open()`; si algún día se vaciara al parar (privacidad), este
                // criterio fallaría y habría que pasar a un campo explícito en `Pieces`.
                if self.opened || !self.pieces.ring.is_empty() {
                    // Flujo nuevo: ni el estado del detector ni el audio previo a la caída se mezclan.
                    self.pieces.detector.reset();
                    self.pieces.vad.reset();
                    self.pieces.ring.clear();
                    if self.mode == Mode::Listen {
                        // La frase en curso no cruza la caída: se empieza con el anillo vacío.
                        self.pieces.segmenter.begin(&self.pieces.ring);
                    }
                }
                self.opened = true;
                // Fuente nueva, cola nueva: su cuenta de descartes empieza en 0.
                self.dropped = 0;
                self.dropped_at_listen = 0;
                self.cause = silent();
                self.denied = false;
                Some(FrameReader::new(source))
            }
            Err(e) => {
                tracing::debug!("voz: no se pudo lanzar {RECORDER}: {e}");
                self.cause = format!("no se pudo lanzar {RECORDER}: {e}");
                self.denied = is_access_denied(&e);
                None
            }
        }
    }

    /// Espera datos un `poll` como mucho y, si hay, hace una lectura.
    fn step(
        &mut self,
        reader: &mut FrameReader<Box<dyn Source>>,
        timeout: Duration,
        watchdog: &mut Watchdog,
    ) -> Step {
        match reader.inner.wait_readable(timeout) {
            Ok(false) => return Step::Going,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Step::Going,
            Ok(true) => {}
            Err(e) => {
                let denied = is_access_denied(&e);
                return self.died(reader, format!("poll de la captura falló: {e}"), denied);
            }
        }
        match reader.next_frame() {
            Ok(Next::Frame(frame)) => {
                self.denied = false;
                if watchdog.frame(Instant::now()) {
                    tracing::info!("voz: el micrófono vuelve a dar audio");
                    if let Step::Closed = self.emit(AudioEvent::Recovered) {
                        return Step::Closed;
                    }
                }
                self.dropped = reader.inner.dropped_samples();
                self.feed(&frame)
            }
            Ok(Next::Pending) => Step::Going,
            Ok(Next::Eof) => self.died(reader, format!("{RECORDER} cerró su salida"), false),
            Err(e) => {
                let denied = is_access_denied(&e);
                self.died(reader, format!("error al leer de {RECORDER}: {e}"), denied)
            }
        }
    }

    /// La fuente murió por `what`: se apunta el motivo (con el `ExitStatus` si el hijo ya salió).
    fn died(
        &mut self,
        reader: &mut FrameReader<Box<dyn Source>>,
        what: String,
        denied: bool,
    ) -> Step {
        self.denied = denied;
        self.cause = match reader.inner.exit_status() {
            Some(status) => format!("{what} ({status})"),
            None => what,
        };
        tracing::debug!("voz: la fuente de audio murió: {}", self.cause);
        Step::Dead
    }

    /// Aplica en orden los modos pendientes; `false` si se soltó el `AudioThread`. No se funden: un
    /// `DetectorOnly` y un `Listen` dentro del mismo `poll` también reinician la escucha (U07b).
    fn apply_modes(&mut self, modes: &Receiver<Mode>) -> bool {
        loop {
            match modes.try_recv() {
                Ok(m) => self.switch(m),
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
    }

    /// Cambia de modo: al entrar en `Listen` el segmentador parte del anillo; al salir, lo suelta.
    fn switch(&mut self, mode: Mode) {
        let fresh = mode == Mode::Dictate;
        let mode = if fresh { Mode::Listen } else { mode };
        if mode == self.mode {
            return;
        }
        // Al salir de `Listen` el VAD cierra su informe (#151); `release` o el `Drop` llegarían tarde.
        if self.mode == Mode::Listen {
            self.pieces.vad.end_listen();
            tracing::debug!(
                "voz: la cola de captura descartó {} muestras durante la escucha",
                self.listen_drops()
            );
        }
        self.mode = mode;
        self.end_vad_streak();
        if mode == Mode::Listen {
            self.dropped_at_listen = self.dropped;
            self.first_frame_pending = true;
            // El estado de Silero de la escucha anterior no vale para este audio.
            self.pieces.vad.reset();
            // El anillo no se vacía: `open()` lo usa para reconocer las piezas de otro hilo.
            let empty = Ring::new();
            let pre = if fresh { &empty } else { &self.pieces.ring };
            self.pieces.segmenter.begin(pre);
        } else {
            self.pieces.segmenter.reset();
        }
    }

    /// Una trama: anillo, detector y, si es una activación nueva, el evento; en `Listen`, además,
    /// VAD y segmentador.
    fn feed(&mut self, frame: &[f32]) -> Step {
        let p = &mut self.pieces;
        p.ring.push(frame);
        self.samples = self.samples.saturating_add(FRAME_SAMPLES as u64);
        if p.detector.feed(frame) && p.refractory.accept(self.samples) {
            // MA-07: la puntuación de cada activación aceptada, para diagnosticar dobles disparos.
            match p.detector.last_score() {
                Some(s) => tracing::info!("voz: «Dayana» aceptada (puntuación {s:.2})"),
                None => tracing::info!("voz: «Dayana» aceptada (sin puntuación)"),
            }
            if let Step::Closed = self.emit(AudioEvent::Wake { at: self.samples }) {
                return Step::Closed;
            }
        }
        if self.mode != Mode::Listen {
            return Step::Going;
        }
        if std::mem::take(&mut self.first_frame_pending) {
            tracing::debug!("{}", first_frame_line(frame));
        }
        let voice = match self.pieces.vad.is_speech(frame) {
            Ok(voice) => {
                self.end_vad_streak();
                voice
            }
            Err(e) => {
                if let Step::Closed = self.vad_failed(&e) {
                    return Step::Closed;
                }
                false
            }
        };
        let frames = self.samples.saturating_sub(self.speech_at) / FRAME_SAMPLES as u64;
        let event = match self.pieces.segmenter.push(frame, voice) {
            None => return Step::Going,
            Some(SegEvent::SpeechStart) => {
                // Desde el principio de esta trama, la primera con voz.
                self.speech_at = self.samples.saturating_sub(FRAME_SAMPLES as u64);
                AudioEvent::SpeechStart
            }
            // Cerrada sobre una trama sin veredicto: su silencio final no es fiable (puede ir truncada).
            Some(SegEvent::Phrase(_)) if self.vad_streak > 0 => {
                self.discarded("el VAD falló", SILENCE_FRAMES)
            }
            Some(SegEvent::Phrase(audio)) => AudioEvent::Phrase(audio),
            // Una larga se descarta al pasar del máximo; una corta, al cerrarla su silencio, mucho
            // antes (véase `LONG_FROM`).
            Some(SegEvent::Discarded) if frames >= LONG_FROM => {
                self.discarded("demasiado larga", 0)
            }
            Some(SegEvent::Discarded) => self.discarded("demasiado corta", SILENCE_FRAMES),
        };
        self.emit(event)
    }

    /// Muestras que la cola de la fuente descartó desde que empezó la escucha.
    fn listen_drops(&self) -> u64 {
        self.dropped.saturating_sub(self.dropped_at_listen)
    }

    /// `info!` con el motivo y lo que duró la voz desde el `SpeechStart`, sin las `silence` tramas
    /// de silencio que la cerraron (nunca el audio).
    fn discarded(&self, why: &str, silence: usize) -> AudioEvent {
        let spoken = self
            .samples
            .saturating_sub(self.speech_at)
            .saturating_sub((silence * FRAME_SAMPLES) as u64);
        let secs = spoken as f64 / f64::from(SAMPLE_RATE);
        tracing::info!("voz: frase descartada: {why} ({secs:.1} s)");
        AudioEvent::SpeechDiscarded
    }

    /// Una trama en que el VAD falló: cuenta para la racha; a las `VAD_FAIL_FRAMES`, `error!` y
    /// `VadFailed` (una vez por racha).
    fn vad_failed(&mut self, e: &VadError) -> Step {
        self.vad_streak = self.vad_streak.saturating_add(1);
        self.vad_error = e.to_string();
        if self.vad_streak != VAD_FAIL_FRAMES {
            return Step::Going;
        }
        tracing::error!(
            "voz: el VAD lleva {VAD_FAIL_FRAMES} tramas seguidas fallando ({}); la escucha no oye",
            self.vad_error
        );
        self.vad_report.alerted(Instant::now());
        self.emit(AudioEvent::VadFailed)
    }

    /// Cierra la racha de fallos del VAD, si la hay; avisa si `VadReport` lo permite.
    fn end_vad_streak(&mut self) {
        if self.vad_streak > 0 {
            let frames = std::mem::take(&mut self.vad_streak);
            if let Some(lost) = self.vad_report.closed(frames, Instant::now()) {
                self.warn_vad(lost);
            }
        }
    }

    fn warn_vad(&self, (streaks, frames): (u32, u64)) {
        tracing::warn!(
            "voz: el VAD falló en {frames} tramas en {streaks} racha(s) desde el último aviso \
             (último error: {}); contaron como silencio",
            self.vad_error
        );
    }

    /// `try_send`: con el canal lleno se descarta (un solo `warn!` hasta que vuelva a entrar uno),
    /// salvo `Deaf` / `MicDenied` / `Recovered`, que quedan en `edge` para la vuelta siguiente. Un borde nuevo
    /// sustituye al pendiente: solo cuenta el último nivel, y así no llegan desordenados.
    fn emit(&mut self, event: AudioEvent) -> Step {
        if matches!(
            event,
            AudioEvent::Deaf { .. } | AudioEvent::MicDenied { .. } | AudioEvent::Recovered
        ) {
            self.edge = None;
        }
        match self.events.try_send(event) {
            Ok(()) => self.warned_full = false,
            Err(TrySendError::Full(
                edge @ (AudioEvent::Deaf { .. }
                | AudioEvent::MicDenied { .. }
                | AudioEvent::Recovered),
            )) => {
                self.edge = Some(edge);
            }
            Err(TrySendError::Full(AudioEvent::Phrase(audio))) => {
                tracing::error!(
                    samples = audio.len(),
                    "voz: se perdió una frase: el canal de eventos está lleno"
                );
            }
            Err(TrySendError::Full(_)) => {
                if !self.warned_full {
                    tracing::warn!("voz: canal de eventos lleno; se descartan eventos");
                    self.warned_full = true;
                }
            }
            Err(TrySendError::Closed(_)) => {
                tracing::error!("{CLOSED}");
                return Step::Closed;
            }
        }
        Step::Going
    }
}

impl AudioThread {
    /// Cambia el modo. Error si el hilo ya terminó.
    pub fn set_mode(&self, mode: Mode) -> Result<(), SendError<Mode>> {
        self.mode.send(mode)
    }

    /// El hilo ya terminó (parado, sin receptor de eventos o por un pánico).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }

    /// Para el hilo, espera a que mate y recoja a `pw-record` y devuelve las piezas. Puede bloquear
    /// hasta ~2 s (la recogida del hijo): desde código async, llamarlo con `spawn_blocking`.
    pub fn stop(self) -> std::thread::Result<Pieces> {
        let AudioThread { handle, mode } = self;
        // Al caer el emisor, el hilo ve `Disconnected` en su próxima vuelta (≤ un `poll`).
        drop(mode);
        handle.join()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Doble que solo cuenta las llamadas a `release`.
    struct Releases(Arc<AtomicUsize>);

    impl SpeechDetector for Releases {
        fn is_speech(&mut self, _: &[f32]) -> Result<bool, VadError> {
            Ok(false)
        }
        fn reset(&mut self) {}
        fn release(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Doble del detector de «Dayana»: nunca detecta.
    struct NoWake;

    impl WakeDetector for NoWake {
        fn feed(&mut self, _: &[f32]) -> bool {
            false
        }
        fn reset(&mut self) {}
    }

    /// VAD que anota las tramas que recibe (el índice va en la muestra 0), marca voz en `voiced` y
    /// cuenta las llamadas a `end_listen`.
    struct Spy {
        seen: Arc<std::sync::Mutex<Vec<Vec<f32>>>>,
        voiced: std::ops::Range<usize>,
        ends: Arc<AtomicUsize>,
    }

    impl SpeechDetector for Spy {
        fn is_speech(&mut self, frame: &[f32]) -> Result<bool, VadError> {
            self.seen.lock().expect("mutex").push(frame.to_vec());
            Ok(self.voiced.contains(&(frame[0] as usize)))
        }
        fn reset(&mut self) {}
        fn end_listen(&mut self) {
            self.ends.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn frame_n(n: usize) -> Vec<f32> {
        let mut f = vec![0.0; FRAME_SAMPLES];
        f[0] = n as f32;
        f
    }

    #[allow(clippy::type_complexity)] // en pruebas, una tupla de ayudas
    fn worker_with_spy(
        voiced: std::ops::Range<usize>,
    ) -> (
        Worker,
        Arc<std::sync::Mutex<Vec<Vec<f32>>>>,
        Arc<AtomicUsize>,
        mpsc::Receiver<AudioEvent>,
    ) {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ends = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel(64);
        let pieces = Pieces {
            detector: Box::new(NoWake),
            refractory: Refractory::new(dayana_voice::wake::REFRACTORY_SAMPLES),
            ring: Ring::new(),
            vad: Box::new(Spy {
                seen: seen.clone(),
                voiced,
                ends: ends.clone(),
            }),
            segmenter: Segmenter::new(),
        };
        let worker = Worker {
            launcher: Box::new(|| Err(io::Error::other("sin fuente"))),
            pieces,
            events: tx,
            samples: 0,
            opened: false,
            warned_full: false,
            edge: None,
            vad_streak: 0,
            vad_error: String::new(),
            vad_report: VadReport::default(),
            speech_at: 0,
            mode: Mode::DetectorOnly,
            idle: IdleRelease::new(Duration::from_secs(30)),
            cause: silent(),
            denied: false,
            dropped: 0,
            dropped_at_listen: 0,
            first_frame_pending: false,
        };
        (worker, seen, ends, rx)
    }

    /// #151: el VAD cierra su informe al SALIR de `Listen`, no al entrar ni al repetir el modo.
    #[test]
    fn end_listen_se_llama_al_salir_de_listen() {
        let (mut w, _, ends, _rx) = worker_with_spy(0..0);
        let count = || ends.load(Ordering::SeqCst);
        w.switch(Mode::DetectorOnly);
        w.switch(Mode::Listen);
        w.switch(Mode::Listen);
        assert_eq!(count(), 0, "avisó sin haber salido de Listen");
        w.switch(Mode::DetectorOnly);
        assert_eq!(count(), 1);
        w.switch(Mode::DetectorOnly);
        assert_eq!(count(), 1, "avisó dos veces por la misma escucha");
        w.switch(Mode::Dictate);
        w.switch(Mode::DetectorOnly);
        assert_eq!(count(), 2);
    }

    /// #151: las tramas que llegan tras pasar a `Listen` llegan intactas y en orden al VAD, y la
    /// frase que sale lleva el previo del anillo y esas mismas tramas, sin huecos.
    #[test]
    fn tras_listen_el_vad_y_el_segmentador_ven_las_tramas_intactas_y_en_orden() {
        // Voz en las tramas 30..=45 (16 seguidas, más que `MIN_PHRASE_FRAMES`).
        let (mut w, seen, _, mut rx) = worker_with_spy(30..46);
        for n in 0..20 {
            assert!(matches!(w.feed(&frame_n(n)), Step::Going));
        }
        assert!(
            seen.lock().expect("mutex").is_empty(),
            "el VAD corrió en reposo"
        );
        w.switch(Mode::Listen);
        let last = 46 + SILENCE_FRAMES;
        for n in 20..last {
            assert!(matches!(w.feed(&frame_n(n)), Step::Going));
        }
        let seen = seen.lock().expect("mutex");
        let ids: Vec<usize> = seen.iter().map(|f| f[0] as usize).collect();
        assert_eq!(
            ids,
            (20..last).collect::<Vec<_>>(),
            "faltan o sobran tramas"
        );
        assert!(
            seen.iter()
                .all(|f| f.len() == FRAME_SAMPLES && f[1..].iter().all(|v| *v == 0.0))
        );
        assert_eq!(rx.try_recv(), Ok(AudioEvent::SpeechStart));
        let Ok(AudioEvent::Phrase(audio)) = rx.try_recv() else {
            panic!("debía salir la frase");
        };
        // Previo (10 tramas: 20..30) + tramas 30..last, en orden.
        let got: Vec<usize> = audio.chunks(FRAME_SAMPLES).map(|c| c[0] as usize).collect();
        assert_eq!(got, (20..last).collect::<Vec<_>>());
    }

    /// Fuente que da una trama y dice cuántas muestras descartó su cola.
    struct Dropping {
        data: io::Cursor<Vec<u8>>,
        dropped: u64,
    }

    impl io::Read for Dropping {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.data.read(buf)
        }
    }

    impl Source for Dropping {
        fn dropped_samples(&self) -> u64 {
            self.dropped
        }
        fn wait_readable(&mut self, _: Duration) -> io::Result<bool> {
            Ok(true)
        }
    }

    /// #151: los descartes de la cola se cuentan desde que empieza la escucha; la fuente que no
    /// dice nada descarta 0.
    #[test]
    fn los_descartes_de_la_cola_se_cuentan_por_escucha() {
        let (mut w, _, _, _rx) = worker_with_spy(0..0);
        let bytes: Vec<u8> = frame_n(0).iter().flat_map(|s| s.to_le_bytes()).collect();
        let source: Box<dyn Source> = Box::new(Dropping {
            data: io::Cursor::new(bytes.repeat(2)),
            dropped: 100,
        });
        assert_eq!(source.dropped_samples(), 100);
        let mut reader = FrameReader::new(source);
        let mut dog = Watchdog::new(WatchdogTiming::default(), Instant::now());
        // Antes de la escucha: la cola ya había descartado 100.
        assert!(matches!(
            w.step(&mut reader, Duration::ZERO, &mut dog),
            Step::Going
        ));
        assert_eq!(w.dropped, 100);
        w.switch(Mode::Listen);
        assert_eq!(w.listen_drops(), 0, "contó lo de antes de la escucha");
        w.dropped = 130;
        assert_eq!(w.listen_drops(), 30);
        // Una fuente nueva vuelve a empezar la cuenta (nunca sale un número negativo).
        w.dropped = 5;
        assert_eq!(w.listen_drops(), 0);
        struct Plain;
        impl io::Read for Plain {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Ok(0)
            }
        }
        impl Source for Plain {
            fn wait_readable(&mut self, _: Duration) -> io::Result<bool> {
                Ok(true)
            }
        }
        assert_eq!(Plain.dropped_samples(), 0);
    }

    /// #151: la primera trama de la escucha se anota una vez por escucha, con el formato que se
    /// espera y lo que llegó.
    #[test]
    fn la_primera_trama_de_cada_escucha_se_anota_una_vez() {
        let (mut w, _, _, _rx) = worker_with_spy(0..0);
        w.switch(Mode::Listen);
        assert!(w.first_frame_pending);
        assert!(matches!(w.feed(&frame_n(3)), Step::Going));
        assert!(!w.first_frame_pending, "no anotó la primera trama");
        w.switch(Mode::DetectorOnly);
        w.switch(Mode::Listen);
        assert!(
            w.first_frame_pending,
            "la escucha siguiente no rearmó el aviso"
        );
        let line = first_frame_line(&frame_n(3));
        assert!(
            line.contains("512 muestras (se esperan 512, 2048 bytes)"),
            "{line}"
        );
        assert!(line.contains("1 canal, 16000 Hz"), "{line}");
        assert!(line.contains("pico 3.0000"), "{line}");
        let short = first_frame_line(&[0.5; 100]);
        assert!(short.contains("100 muestras (se esperan 512"), "{short}");
    }

    /// W-09c T2: en Windows no hay `pw-record`; ningún texto de producción lo nombra fuera de la
    /// definición de `RECORDER` para Linux.
    #[test]
    fn pw_record_solo_se_nombra_en_la_definicion_de_linux() {
        let code = include_str!("thread.rs")
            .split(concat!("#[cfg(", "test)]"))
            .next()
            .unwrap_or_default();
        let lines: Vec<&str> = code
            .lines()
            .filter(|l| !l.trim_start().starts_with("//") && l.contains(concat!("pw-", "record")))
            .collect();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("const RECORDER"), "{lines:?}");
    }

    /// AR-18: el VAD se suelta una sola vez tras 30 s seguidos en `DetectorOnly`; `Listen` rearma.
    #[test]
    fn el_vad_se_suelta_una_vez_tras_30_s_seguidos_en_detector_only() {
        let n = Arc::new(AtomicUsize::new(0));
        let mut vad = Releases(n.clone());
        let mut idle = IdleRelease::new(Duration::from_secs(30));
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let count = || n.load(Ordering::SeqCst);

        idle.tick(&mut vad, Mode::DetectorOnly, at(0));
        idle.tick(&mut vad, Mode::DetectorOnly, at(29));
        assert_eq!(count(), 0, "soltó antes de 30 s");
        idle.tick(&mut vad, Mode::DetectorOnly, at(30));
        assert_eq!(count(), 1, "no soltó a los 30 s");
        idle.tick(&mut vad, Mode::DetectorOnly, at(300));
        assert_eq!(count(), 1, "soltó más de una vez seguida");

        // Una conversación en medio rearma la cuenta.
        idle.tick(&mut vad, Mode::Listen, at(301));
        idle.tick(&mut vad, Mode::DetectorOnly, at(302));
        idle.tick(&mut vad, Mode::DetectorOnly, at(331));
        assert_eq!(count(), 1, "soltó antes de 30 s tras volver de Listen");
        idle.tick(&mut vad, Mode::DetectorOnly, at(332));
        assert_eq!(count(), 2);
    }

    /// Un `Listen` corto entre dos `DetectorOnly` no suma tiempo de uno y otro.
    #[test]
    fn listen_rearma_la_cuenta_aunque_dure_poco() {
        let n = Arc::new(AtomicUsize::new(0));
        let mut vad = Releases(n.clone());
        let mut idle = IdleRelease::new(Duration::from_secs(30));
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        idle.tick(&mut vad, Mode::DetectorOnly, at(0));
        idle.tick(&mut vad, Mode::DetectorOnly, at(20));
        idle.tick(&mut vad, Mode::Listen, at(21));
        idle.tick(&mut vad, Mode::DetectorOnly, at(22));
        idle.tick(&mut vad, Mode::DetectorOnly, at(40));
        assert_eq!(n.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn poll_fuera_de_1_ms_a_5_s_o_plazos_a_cero_no_valen() {
        let ok = AudioConfig::default();
        assert!(validate(&ok).is_ok());
        for poll in [Duration::from_millis(1), Duration::from_secs(5)] {
            assert!(validate(&AudioConfig { poll, ..ok }).is_ok(), "{poll:?}");
        }
        for poll in [
            Duration::ZERO,
            Duration::from_micros(999),
            Duration::from_millis(5_001),
        ] {
            let err = validate(&AudioConfig { poll, ..ok }).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{poll:?}");
        }
        let zeroed: [fn(&mut WatchdogTiming); 4] = [
            |w| w.silence = Duration::ZERO,
            |w| w.second = Duration::ZERO,
            |w| w.then = Duration::ZERO,
            |w| w.recovery = Duration::ZERO,
        ];
        for (i, zero) in zeroed.iter().enumerate() {
            let mut cfg = ok;
            zero(&mut cfg.watchdog);
            let err = validate(&cfg).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "plazo {i}");
        }
    }
}
