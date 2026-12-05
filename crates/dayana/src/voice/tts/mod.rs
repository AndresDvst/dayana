//! Voz de salida: Piper en modo carpeta y `pw-play` por frase en Linux (F3-U05; RF-02.3, RF-08.1,
//! CC-01.3, CC-10.3, ADR-04, R-8, R-24); en Windows, `speaker_win` (W-09b, ADR-69).

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use dayana_common::config::{LENGTH_SCALE_RANGE, NOISE_SCALE_RANGE, NOISE_W_RANGE};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::daemon::VoiceSample;
use crate::voice::text::normalize;

/// Tope de caracteres de una frase: una más larga se parte.
pub const MAX_SENTENCE_CHARS: usize = 200;
/// Plazo de Piper por frase: carga la voz en ~3,2 s y va a RTF ~0,4 (C13); pasado esto se da por
/// colgado.
const LINE_TIMEOUT: Duration = Duration::from_secs(30);
/// Plazo para escribir las frases en el stdin de Piper (solo se llena si Piper no lee).
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// Plazo de `pw-play` por frase en producción (SF A1): una frase de 200 caracteres dura unos 15 s.
pub const PLAY_TIMEOUT: Duration = Duration::from_secs(60);
/// Tope de `pw-play` en un sonido de escucha (MB-18): por debajo del segundo con el que lo espera
/// el ejecutor, para que lo mate y lo recoja `play` y no lo suelte a medias.
const CUE_PLAY_TIMEOUT: Duration = Duration::from_millis(800);
/// Lo que se registra del stderr de un `pw-play` que falla.
#[cfg(target_os = "linux")]
const PLAY_STDERR_CAP: usize = 1024;
/// Tope de una línea de stdout de Piper (una ruta).
#[cfg(target_os = "linux")]
const MAX_LINE: u64 = 4096;
/// Extremos de los pitidos de escucha. AR-19: Andrés los oyó chillones a 600-900 Hz.
const CUE_LOW_HZ: f32 = 350.0;
const CUE_HIGH_HZ: f32 = 520.0;

/// El WAV (16 kHz) del sonido de escucha (MB-18); `None` si no cabe en un WAV.
fn cue_wav(cue: Cue) -> Option<Vec<u8>> {
    let (from, to, ms) = match cue {
        Cue::Start => (CUE_LOW_HZ, CUE_HIGH_HZ, 140),
        Cue::End => (CUE_HIGH_HZ, CUE_LOW_HZ, 110),
    };
    dayana_voice::wav::wav_bytes(&dayana_voice::wav::tone(from, to, ms), 16_000)
}

/// Lo que el hablante cuenta al demonio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeakEvent {
    /// Empieza a sonar la frase `i` (índice en el `Vec` que se pasó a `speak`). Las frases que se
    /// descartan (ruta mala de Piper) no emiten nada.
    SentenceStarted(usize),
    /// Terminaron todas las frases pedidas a `speak`, todas sonaron enteras.
    Done,
    /// La tanda acabó sin que sonara alguna frase (Piper murió o se colgó, ruta mala, `pw-play`
    /// falló): lo dicho no cuenta como oído (RF-05.4, ADR-25).
    Failed,
}

/// El sonido corto de la escucha (MB-18, CC-11.15): `Start` sube al abrirla y `End` baja al
/// cerrarla. No pasa por Piper ni emite `SpeakEvent`: nunca cuenta como pregunta oída (RF-05.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    Start,
    End,
}

#[derive(Debug, thiserror::Error)]
pub enum TtsError {
    /// La carpeta de trabajo no es segura (modo, dueño, no es una carpeta) o no se puede preparar.
    #[error("carpeta de voz no válida: {0}")]
    Folder(String),
    /// No se pudo lanzar Piper o `pw-play`.
    #[error("no se pudo lanzar la voz: {0}")]
    Helper(String),
}

/// Envía `event` salvo que se haya cortado; `false` si se cortó.
async fn send(
    events: &mpsc::Sender<SpeakEvent>,
    cancel: &CancellationToken,
    event: SpeakEvent,
) -> bool {
    tokio::select! {
        biased;
        () = cancel.cancelled() => false,
        sent = events.send(event) => {
            if sent.is_err() {
                tracing::debug!("voz: nadie escucha los eventos del hablante");
            }
            true
        }
    }
}

type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Quien habla. Los eventos llegan por el canal que da el constructor de cada implementación.
pub trait Speaker: Send {
    /// Encola las frases (una por línea para Piper) y vuelve sin esperar a que suenen.
    fn speak(&mut self, sentences: Vec<String>) -> Fut<'_, Result<(), TtsError>>;
    /// Como `speak`, pero Piper se lanza con la voz y los parámetros de `sample` y solo para esta
    /// tanda (MB-07b): mata el Piper vivo, si lo hay, y lanza otro. `stop` y `release` borran la
    /// muestra, así que el siguiente `speak` vuelve a la voz de la configuración. La voz de `sample`
    /// es un nombre ya validado: la ruta sale de la carpeta de la voz configurada.
    fn speak_sample(
        &mut self,
        sentences: Vec<String>,
        sample: VoiceSample,
    ) -> Fut<'_, Result<(), TtsError>>;
    /// Corta lo que suena (SIGKILL a `pw-play` y a Piper) y vacía la carpeta. Al volver no queda
    /// ningún hijo vivo ni zombi y no se emite ningún evento más, ni `Done` ni `Failed`. Los que ya
    /// estaban en el canal siguen ahí: **el que llama lo vacía con `try_recv` justo después de
    /// `stop().await`** (contrato de U07b).
    fn stop(&mut self) -> Fut<'_, ()>;
    /// Mata Piper y vacía la carpeta (CC-01.3).
    fn release(&mut self) -> Fut<'_, ()>;
    /// Reproduce `cue` con `pw-play` y espera a que acabe o a su plazo, sin Piper ni eventos.
    fn cue(&mut self, cue: Cue) -> Fut<'_, Result<(), TtsError>>;
}

/// Frases de `text`: parte por `.`, `?`, `!`, `…` y saltos de línea; quita `*`, `#`, `` ` `` y lo que
/// marque `is_unsafe_char`; cambia la palabra «dayana» por «la asistente» (AR-03); sin frases vacías
/// ni saltos de línea dentro; parte las de más de [`MAX_SENTENCE_CHARS`].
#[must_use]
pub fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if is_line_break(c) {
            flush(&mut cur, &mut out);
        } else if matches!(c, '*' | '#' | '`') {
            // Markdown: Piper lo leería en voz alta.
        } else if c.is_whitespace() {
            cur.push(' ');
        } else if !dayana_common::is_unsafe_char(c) {
            cur.push(c);
            // Solo si sigue un espacio o el final: «3.5» o «...» no parten.
            if matches!(c, '.' | '?' | '!' | '…') && chars.peek().is_none_or(|n| n.is_whitespace())
            {
                flush(&mut cur, &mut out);
            }
        }
    }
    flush(&mut cur, &mut out);
    out
}

fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// Argumentos `--length_scale`, `--noise_scale` y `--noise_w` de los que estén puestos. Un valor no
/// finito o fuera de rango se omite con un aviso: no llega a Piper.
fn voice_args(
    length_scale: Option<f32>,
    noise_scale: Option<f32>,
    noise_w: Option<f32>,
) -> Vec<std::ffi::OsString> {
    let params = [
        ("--length_scale", length_scale, &LENGTH_SCALE_RANGE),
        ("--noise_scale", noise_scale, &NOISE_SCALE_RANGE),
        ("--noise_w", noise_w, &NOISE_W_RANGE),
    ];
    let mut args = Vec::new();
    for (flag, value, range) in params {
        let Some(v) = value else { continue };
        // `contains` ya rechaza NaN; `is_finite` deja la intención explícita.
        if v.is_finite() && range.contains(&v) {
            args.push(std::ffi::OsString::from(flag));
            args.push(std::ffi::OsString::from(format!("{v}")));
        } else {
            tracing::warn!("voz: {flag} fuera de rango o no finito; no se pasa a Piper");
        }
    }
    args
}

/// Sanea cada frase a una sola línea (un salto dentro descuadraría las rutas con las frases), la
/// recorta a [`MAX_SENTENCE_CHARS`] y descarta las que quedan vacías. Devuelve los índices que
/// sobreviven y el texto ya unido (una frase por línea), porque el trait no obliga a pasar por
/// [`sentences`].
fn sanitized_lines(sentences: &[String]) -> (Vec<usize>, String) {
    let mut wanted = Vec::new();
    let mut text = String::new();
    for (i, s) in sentences.iter().enumerate() {
        let line: String = s
            .chars()
            .filter_map(|c| match c {
                c if c.is_whitespace() => Some(' '),
                c if dayana_common::is_unsafe_char(c) => None,
                c => Some(c),
            })
            .take(MAX_SENTENCE_CHARS)
            .collect();
        if !line.trim().is_empty() {
            wanted.push(i);
            text.push_str(&line);
            text.push('\n');
        }
    }
    (wanted, text)
}

/// Cierra la frase en curso: espacios simples, fuera si no tiene letras ni cifras, y partida en
/// trozos de [`MAX_SENTENCE_CHARS`], por un espacio si lo hay.
fn flush(cur: &mut String, out: &mut Vec<String>) {
    let joined = without_name(&cur.split_whitespace().collect::<Vec<_>>().join(" "));
    cur.clear();
    if !joined.chars().any(char::is_alphanumeric) {
        return;
    }
    let mut rest = joined.as_str();
    while let Some((limit, _)) = rest.char_indices().nth(MAX_SENTENCE_CHARS) {
        let (head, tail) = if rest[limit..].starts_with(' ') {
            (&rest[..limit], &rest[limit + 1..])
        } else if let Some(space) = rest[..limit].rfind(' ') {
            (&rest[..space], &rest[space + 1..])
        } else {
            // Una «palabra» de más del tope: se corta sin perder nada.
            (&rest[..limit], &rest[limit..])
        };
        out.push(head.to_owned());
        rest = tail;
    }
    out.push(rest.to_owned());
}

/// Cambia cada palabra que sea «dayana» (sin tildes ni mayúsculas) por «la asistente»: Dayana nunca
/// dice su nombre, o su propia voz dispararía el detector (AR-03, RF-05.4). «Dayanas» o «adayana»
/// son otras palabras y se quedan.
fn without_name(s: &str) -> String {
    // Lo mismo que `normalize` trata como letra: alfanuméricos y tildes sueltas (NFD).
    let in_word = |c: char| c.is_alphanumeric() || ('\u{300}'..='\u{36F}').contains(&c);
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find(in_word) {
        let end = rest[start..]
            .find(|c| !in_word(c))
            .map_or(rest.len(), |e| start + e);
        out.push_str(&rest[..start]);
        let word = &rest[start..end];
        out.push_str(if normalize(word) == "dayana" {
            "la asistente"
        } else {
            word
        });
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(target_os = "linux")]
mod config;
#[cfg(target_os = "linux")]
mod play;
#[cfg(target_os = "linux")]
mod speaker;
#[cfg(any(windows, test))]
pub mod speaker_win;

#[cfg(target_os = "linux")]
pub use config::{PiperConfig, pw_play};
#[cfg(target_os = "linux")]
pub(crate) use config::{check_owner, check_owner_or_root};
#[cfg(target_os = "linux")]
pub use speaker::PiperSpeaker;
