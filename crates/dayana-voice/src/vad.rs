//! Silero VAD con ONNX Runtime cargado en tiempo de ejecución (F3-U03; CC-01.2, RF-02.2, ADR-26,
//! R-25, R-27). Condiciones de SEC sobre `ort`: ver `docs/planes/fase-3.md`, «Revisión SEC previa».
//!
//! Orden obligatorio de `Vad::load`: 1) comprobar la biblioteca, 2) leer y verificar el modelo,
//! 3) `ort::init_from(ruta)`, que es la PRIMERA llamada a `ort` y solo está en `environment`,
//! 4) comprobar la versión, 5) `commit_from_memory` con los bytes ya verificados. Todo fallo es un
//! `VadError`, nunca un pánico.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;
use rustix::fs::{FileType, Mode, OFlags};

use crate::wake::FRAME_SAMPLES;

/// Biblioteca de Debian (`libonnxruntime1.21`); ruta absoluta fija.
pub const ORT_LIB: &str = "/usr/lib/x86_64-linux-gnu/libonnxruntime.so.1.21";
/// Nombre del modelo de Silero dentro de `models_dir` (pieza fija del §0.2.13).
pub const SILERO_MODEL: &str = "silero_vad.onnx";
/// sha256 de `silero_vad.onnx` v6.2.3 (2 327 524 bytes).
const MODEL_SHA256: &str = "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3";
/// Tope del archivo del modelo (~2,4 MB).
const MODEL_MAX_BYTES: u64 = 2_400_000;
/// Muestras de contexto que Silero espera delante de cada trama.
const CONTEXT_SAMPLES: usize = 64;
/// Muestras de la entrada: contexto + trama de 512.
const INPUT_SAMPLES: usize = 576;
/// Valores del estado de Silero, `[2, 1, 128]` aplanado.
const STATE_LEN: usize = 256;
/// Probabilidad desde la que una trama cuenta como voz.
const SPEECH_THRESHOLD: f32 = 0.5;
/// Frecuencia que recibe Silero en su entrada `sr`.
const SAMPLE_RATE: i64 = 16_000;
/// Prefijo del nombre real de la biblioteca; lo que sigue es su versión (`…so.1.21.0`).
const LIB_PREFIX: &str = "libonnxruntime.so.";

/// Fallos del VAD. Los textos van en español y sin audio.
#[derive(Debug, thiserror::Error)]
pub enum VadError {
    /// La biblioteca de ONNX Runtime no es de fiar o no se pudo cargar.
    #[error("biblioteca de ONNX Runtime: {0}")]
    Library(String),
    /// El modelo no es de fiar (tipo, dueño, permisos, tamaño, sha256) o no se pudo cargar.
    #[error("modelo de Silero: {0}")]
    Model(String),
    /// La versión de la biblioteca no es la 1.21 contra la que se compiló `ort` (R-27).
    #[error("versión de ONNX Runtime no admitida: {0}")]
    Version(String),
    /// Fallo al crear tensores, ejecutar el modelo o leer su salida (incluye una trama que no mide 512).
    #[error("inferencia de Silero: {0}")]
    Inference(String),
}

/// Constantes de ronda de SHA-256 (FIPS 180-4, §4.2.2).
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// sha256 en hexadecimal minúscula.
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    sha256(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// sha256 de `data`. A mano (FIPS 180-4): un control de integridad no justifica una dependencia
/// nueva (SEC no aprobó `sha2`); lo cubren los vectores de NIST en las pruebas. También da el
/// `code_challenge` S256 del *login* de Calendar (F5-U05a).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let (blocks, rest) = data.as_chunks::<64>();
    for block in blocks {
        sha256_block(&mut h, block);
    }
    // Relleno solo del final: el resto, 0x80, ceros hasta 56 mod 64 y la longitud en bits (big endian).
    let mut tail = [0u8; 128];
    tail[..rest.len()].copy_from_slice(rest);
    tail[rest.len()] = 0x80;
    let end = if rest.len() < 56 { 64 } else { 128 };
    tail[end - 8..end].copy_from_slice(&(data.len() as u64).wrapping_mul(8).to_be_bytes());
    for block in tail[..end].as_chunks::<64>().0 {
        sha256_block(&mut h, block);
    }
    let mut out = [0u8; 32];
    for (dst, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *dst = word.to_be_bytes();
    }
    out
}

/// Compresión de un bloque de 64 bytes (FIPS 180-4, §6.2.2).
fn sha256_block(h: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (wi, b) in w.iter_mut().zip(block.as_chunks::<4>().0) {
        *wi = u32::from_be_bytes(*b);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for (k, wi) in K.iter().zip(w) {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ (!e & g);
        let t1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(*k)
            .wrapping_add(wi);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        (hh, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
    }
    for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
        *x = x.wrapping_add(y);
    }
}

/// Condición 2 de SEC: ruta ABSOLUTA, archivo regular (se siguen los enlaces: en Debian
/// `.so.1.21` es un enlace), sin escritura de grupo ni de otros y con dueño `owner` (root, 0, en
/// producción). Todo incumplimiento es `VadError::Library` con la causa en el texto.
pub(crate) fn check_library(path: &Path, owner: u32) -> Result<(), VadError> {
    let shown = path.display();
    if !path.is_absolute() {
        return Err(VadError::Library(format!(
            "la ruta «{shown}» no es absoluta"
        )));
    }
    let meta = std::fs::metadata(path)
        .map_err(|e| VadError::Library(format!("no se pudo leer «{shown}»: {e}")))?;
    if !meta.is_file() {
        return Err(VadError::Library(format!(
            "«{shown}» no es un archivo regular"
        )));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(VadError::Library(format!(
            "«{shown}» admite escritura de grupo u otros"
        )));
    }
    if meta.uid() != owner {
        return Err(VadError::Library(format!(
            "el dueño de «{shown}» es el uid {}, no el {owner}",
            meta.uid()
        )));
    }
    Ok(())
}

/// Abre `path` con `O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK` y hace `fstat` sobre el descriptor
/// (archivo regular, uid `owner`, sin escritura de grupo ni de otros, tamaño <= `max_bytes`). El
/// error es ««nombre»: motivo», sin la ruta. Lo usan `read_owned` y `dayana-stt` (modelo Whisper).
pub fn open_owned(path: &Path, owner: u32, max_bytes: u64) -> Result<OwnedFd, String> {
    let name = path
        .file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy());
    let fail = |what: String| format!("«{name}»: {what}");
    // NONBLOCK: abrir un FIFO no se queda esperando a un escritor; `fstat` lo rechaza después.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let fd = rustix::fs::open(path, flags, Mode::empty())
        .map_err(|e| fail(format!("no se pudo abrir: {e}")))?;
    let st = rustix::fs::fstat(&fd).map_err(|e| fail(format!("fstat: {e}")))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(fail("no es un archivo regular".into()));
    }
    if st.st_uid != owner {
        return Err(fail(format!("es del uid {}, no del {owner}", st.st_uid)));
    }
    if st.st_mode & 0o022 != 0 {
        return Err(fail("admite escritura de grupo u otros".into()));
    }
    if u64::try_from(st.st_size).map_or(true, |n| n > max_bytes) {
        return Err(fail(format!("pasa de {max_bytes} bytes")));
    }
    Ok(fd)
}

/// Lee los bytes de un archivo validado con [`open_owned`]. Sale de `read_model` (F3-U04a).
pub(crate) fn read_owned(path: &Path, owner: u32, max_bytes: u64) -> Result<Vec<u8>, String> {
    let fd = open_owned(path, owner, max_bytes)?;
    let name = path
        .file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy());
    let mut bytes = Vec::new();
    // `take`: si el archivo crece tras el `fstat`, el tope sigue valiendo.
    File::from(fd)
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("«{name}»: no se pudo leer: {e}"))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("«{name}»: pasa de {max_bytes} bytes"));
    }
    Ok(bytes)
}

/// Condición 3 de SEC: lee con `read_owned` y comprueba que el sha256 es `expected_sha256`. Todo
/// incumplimiento es `VadError::Model`, sin colgarse con un FIFO. Los mensajes llevan el nombre del
/// archivo, no la ruta.
pub(crate) fn read_model(
    path: &Path,
    owner: u32,
    expected_sha256: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, VadError> {
    let bytes = read_owned(path, owner, max_bytes).map_err(VadError::Model)?;
    let name = path
        .file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy());
    // Comparación exacta: un sha vacío, corto o en mayúsculas nunca coincide.
    if sha256_hex(&bytes) != expected_sha256 {
        return Err(VadError::Model(format!(
            "«{name}»: el sha256 no coincide con el fijado"
        )));
    }
    Ok(bytes)
}

/// R-27: `reported` es la cadena de versión de la biblioteca (p. ej. «1.21.0»). Vale «1.21» o
/// «1.21.N» con N solo de dígitos, seguido o no de un sufijo de empaquetado que empiece por `+`
/// («1.21.0+dfsg»); todo lo demás (otra menor, vacía, ilegible, un 4.º componente) es
/// `VadError::Version`.
pub(crate) fn check_version(reported: &str) -> Result<(), VadError> {
    let core = reported.split_once('+').map_or(reported, |(core, _)| core);
    let mut parts = core.split('.');
    let ok = parts.next() == Some("1")
        && parts.next() == Some("21")
        && parts
            .next()
            .is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && parts.next().is_none();
    if ok {
        Ok(())
    } else {
        Err(VadError::Version(format!(
            "«{reported}» (se necesita la 1.21.x)"
        )))
    }
}

/// `prob >= SPEECH_THRESHOLD`. Una probabilidad no finita (NaN, infinito) es `VadError::Inference`:
/// el modelo está roto y no se oculta como silencio.
pub(crate) fn decide(prob: f32) -> Result<bool, VadError> {
    if prob.is_finite() {
        Ok(prob >= SPEECH_THRESHOLD)
    } else {
        Err(VadError::Inference(format!(
            "la probabilidad no es finita ({prob})"
        )))
    }
}

/// Estado de Silero entre tramas: el contexto de 64 muestras y el estado `[2, 1, 128]`. Puro.
pub(crate) struct Stream {
    context: [f32; CONTEXT_SAMPLES],
    state: [f32; STATE_LEN],
}

impl fmt::Debug for Stream {
    /// Sin muestras: el audio no sale ni por un `{:?}` en el registro.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stream").finish_non_exhaustive()
    }
}

impl Stream {
    /// Contexto y estado a ceros.
    pub(crate) fn new() -> Stream {
        Stream {
            context: [0.0; CONTEXT_SAMPLES],
            state: [0.0; STATE_LEN],
        }
    }

    /// Entrada del modelo para `frame`: el contexto seguido de las 512 muestras (576 en total). Es
    /// `VadError::Inference` si `frame` no mide `FRAME_SAMPLES`. No cambia el estado.
    pub(crate) fn input(&self, frame: &[f32]) -> Result<Vec<f32>, VadError> {
        check_len("la trama", frame.len(), FRAME_SAMPLES)?;
        Ok([&self.context[..], frame].concat())
    }

    /// Tras ejecutar el modelo: el contexto pasa a ser las 64 últimas muestras de `frame` y el estado
    /// `new_state`. Con tamaños distintos de 512 y `STATE_LEN`, o un estado con valores no finitos,
    /// da `VadError::Inference` y NO cambia nada.
    pub(crate) fn advance(&mut self, frame: &[f32], new_state: &[f32]) -> Result<(), VadError> {
        check_len("la trama", frame.len(), FRAME_SAMPLES)?;
        check_len("el estado", new_state.len(), STATE_LEN)?;
        if !new_state.iter().all(|v| v.is_finite()) {
            return Err(VadError::Inference(
                "el estado nuevo tiene valores no finitos".into(),
            ));
        }
        self.context
            .copy_from_slice(&frame[FRAME_SAMPLES - CONTEXT_SAMPLES..]);
        self.state.copy_from_slice(new_state);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn context(&self) -> &[f32] {
        &self.context
    }

    pub(crate) fn state(&self) -> &[f32] {
        &self.state
    }

    /// Vuelve a ceros.
    pub(crate) fn reset(&mut self) {
        *self = Stream::new();
    }
}

fn check_len(what: &str, got: usize, want: usize) -> Result<(), VadError> {
    if got == want {
        Ok(())
    } else {
        Err(VadError::Inference(format!(
            "{what} mide {got} y debía medir {want}"
        )))
    }
}

/// Biblioteca ya cargada en el proceso y el `Environment` compartido, si ya se creó.
type Shared = Option<(PathBuf, Option<Environment>)>;

/// Una vez cargada una biblioteca, `ort::init_from` con otra ruta no la cambia (devuelve `Ok` sin
/// cargar nada): pedir otra es un error, no se ignora.
pub(crate) fn same_library(loaded: Option<&Path>, wanted: &Path) -> Result<(), VadError> {
    match loaded {
        Some(lib) if lib != wanted => Err(VadError::Library(format!(
            "ya está cargada «{}»; no se puede cargar «{}»",
            lib.display(),
            wanted.display()
        ))),
        _ => Ok(()),
    }
}

/// Lo que se comprueba tras `ort::init_from`: que la biblioteca pedida (`wanted`) es la que ya estaba
/// cargada (`loaded`), si la había, y la versión R-27 en el nombre real del archivo
/// (`libonnxruntime.so.1.21.0` → «1.21.0»). Puro: `environment` solo la llama.
pub(crate) fn check_loaded(
    loaded: Option<&Path>,
    wanted: &Path,
    real_file_name: &str,
) -> Result<(), VadError> {
    same_library(loaded, wanted)?;
    let version = version_in_name(real_file_name).ok_or_else(|| {
        VadError::Version(format!(
            "«{real_file_name}» no lleva la versión en el nombre"
        ))
    })?;
    check_version(version)
}

/// `ort::init_from` (la PRIMERA llamada a `ort`) y el `Environment` compartido. `ort` solo admite un
/// `Environment` por proceso, y ni siquiera tras soltarlo; se guarda el primero para que un segundo
/// `Vad::load` (tras soltar el anterior) no falle. La biblioteca tampoco se descarga nunca
/// (condición 5 de SEC).
fn environment(ort_lib: &Path) -> Result<Environment, VadError> {
    static SHARED: Mutex<Shared> = Mutex::new(None);
    let mut slot = SHARED
        .lock()
        .map_err(|_| VadError::Library("el entorno compartido quedó envenenado".into()))?;
    let loaded = slot.as_ref().map(|(lib, _)| lib.clone());
    // Con una biblioteca ya cargada, `init_from` con otra ruta no carga nada (ort rc.15:
    // `G_ORT_LIB.get_or_try_init`); `check_loaded` lo rechaza después.
    let builder =
        ort::init_from(ort_lib).map_err(|e| VadError::Library(format!("no carga: {e}")))?;
    // Cargada ya no se descarga: se apunta aunque falle lo que sigue.
    let (_, env) = slot.get_or_insert_with(|| (ort_lib.to_owned(), None));
    check_loaded(loaded.as_deref(), ort_lib, &real_file_name(ort_lib)?)?;
    if let Some(env) = env.as_ref() {
        return Ok(env.clone());
    }
    let built = builder
        .with_telemetry(false)
        .build()
        .map_err(|e| VadError::Library(format!("no se pudo crear el entorno: {e}")))?;
    *env = Some(built.clone());
    Ok(built)
}

/// La versión en el nombre del archivo real (`libonnxruntime.so.1.21.0` → «1.21.0»); `None` si el
/// nombre no es `libonnxruntime.so.<algo>`.
pub(crate) fn version_in_name(file_name: &str) -> Option<&str> {
    file_name.strip_prefix(LIB_PREFIX).filter(|v| !v.is_empty())
}

/// R-27: la versión sale del nombre real del archivo, tras resolver el enlace. `ort` ya rechaza al
/// cargar una menor < 21 leyendo `GetVersionString`. Un nombre que no es UTF-8 es `VadError::Version`.
// shortcut: `ort` no expone `GetVersionString` sin `unsafe`; leerla de ahí si una versión lo ofrece.
pub(crate) fn real_file_name(ort_lib: &Path) -> Result<String, VadError> {
    let real = std::fs::canonicalize(ort_lib).map_err(|e| {
        VadError::Library(format!("no se pudo resolver «{}»: {e}", ort_lib.display()))
    })?;
    match real.file_name().and_then(|n| n.to_str()) {
        Some(name) => Ok(name.to_owned()),
        None => Err(VadError::Version(format!(
            "«{}» no lleva la versión en el nombre",
            real.display()
        ))),
    }
}

/// Detector de voz que recibe el hilo de audio, trama a trama. En producción, [`Vad`]; en las
/// pruebas, un doble.
pub trait SpeechDetector: Send {
    /// ¿Hay voz en `frame` (`FRAME_SAMPLES` muestras f32 mono a 16 kHz, consecutiva a la anterior)?
    fn is_speech(&mut self, frame: &[f32]) -> Result<bool, VadError>;
    /// Olvida el estado entre tramas: la siguiente empieza un flujo nuevo.
    fn reset(&mut self);
}

/// Silero VAD: una sesión de ONNX Runtime de 1 hilo y el estado entre tramas.
///
/// Varios `Vad` a la vez comparten un único entorno de ONNX Runtime, y la biblioteca, una vez
/// cargada, no se descarga nunca (soltar el `Vad` solo libera su sesión).
pub struct Vad {
    session: Session,
    stream: Stream,
}

impl fmt::Debug for Vad {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vad")
            .field("stream", &self.stream)
            .finish_non_exhaustive()
    }
}

impl Vad {
    /// Carga la biblioteca fija `ORT_LIB` y el modelo `model` (ver el orden en el encabezado del
    /// módulo), con el sha256 `MODEL_SHA256`, el dueño `root` para la biblioteca y el uid propio
    /// para el modelo.
    pub fn load(model: &Path) -> Result<Vad, VadError> {
        Vad::load_with(Path::new(ORT_LIB), model, MODEL_SHA256)
    }

    /// Como `load` con otra biblioteca y otro sha256 esperado (solo para las pruebas). Misma
    /// comprobación de la biblioteca (dueño root).
    pub(crate) fn load_with(
        ort_lib: &Path,
        model: &Path,
        expected_sha256: &str,
    ) -> Result<Vad, VadError> {
        check_library(ort_lib, 0)?;
        let uid = rustix::process::getuid().as_raw();
        let bytes = read_model(model, uid, expected_sha256, MODEL_MAX_BYTES)?;
        let env = environment(ort_lib)?;
        let opts = |e: ort::Error<_>| VadError::Library(format!("opciones de la sesión: {e}"));
        let session = Session::builder(&env)
            .map_err(|e| VadError::Library(format!("opciones de la sesión: {e}")))?
            .with_intra_threads(1)
            .map_err(opts)?
            .with_inter_threads(1)
            .map_err(opts)?
            .with_intra_op_spinning(false)
            .map_err(opts)?
            .with_inter_op_spinning(false)
            .map_err(opts)?
            .with_memory_pattern(false)
            .map_err(opts)?
            // Bytes ya verificados: ni TOCTOU ni `external_data` (condición 3 de SEC).
            .commit_from_memory(&bytes)
            .map_err(|e| VadError::Model(format!("no se pudo cargar: {e}")))?;
        Ok(Vad {
            session,
            stream: Stream::new(),
        })
    }
}

impl SpeechDetector for Vad {
    /// Guarda contexto y estado para la trama siguiente; si falla, no los cambia.
    fn is_speech(&mut self, frame: &[f32]) -> Result<bool, VadError> {
        let err = |e: ort::Error| VadError::Inference(e.to_string());
        let input = Tensor::from_array(([1usize, INPUT_SAMPLES], self.stream.input(frame)?))
            .map_err(err)?;
        let state =
            Tensor::from_array(([2usize, 1, 128], self.stream.state().to_vec())).map_err(err)?;
        let sr = Tensor::from_array(((), vec![SAMPLE_RATE])).map_err(err)?;
        let outputs = self
            .session
            .run(ort::inputs!["input" => input, "state" => state, "sr" => sr])
            .map_err(err)?;
        // Por nombre: son los del modelo de Silero (C12 los daba por posición, en ese mismo orden).
        let (Some(prob), Some(new_state)) = (outputs.get("output"), outputs.get("stateN")) else {
            return Err(VadError::Inference(
                "el modelo no dio «output» y «stateN»".into(),
            ));
        };
        let voice = match prob.try_extract_tensor::<f32>().map_err(err)?.1 {
            [p] => decide(*p)?,
            other => {
                return Err(VadError::Inference(format!(
                    "la probabilidad tiene {} valores",
                    other.len()
                )));
            }
        };
        self.stream
            .advance(frame, new_state.try_extract_tensor::<f32>().map_err(err)?.1)?;
        Ok(voice)
    }

    fn reset(&mut self) {
        self.stream.reset();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod tests {
    use super::*;
    use crate::wake::FRAME_SAMPLES;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::PathBuf;

    // sha256 de «abc» (vector de FIPS 180-2).
    const ABC_SHA: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    /// Directorio temporal propio, borrado al terminar.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let dir = std::env::temp_dir().join(format!("dayana-vad-{tag}-{}", std::process::id()));
            fs::remove_dir_all(&dir).ok();
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        /// Archivo `name` con `content` y el modo dado (el `umask` no lo recorta: se fija a mano).
        fn file(&self, name: &str, content: &[u8], mode: u32) -> PathBuf {
            let p = self.0.join(name);
            fs::write(&p, content).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(mode)).unwrap();
            p
        }

        fn uid(&self) -> u32 {
            fs::metadata(&self.0).unwrap().uid()
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn is_model_err<T: std::fmt::Debug>(r: Result<T, VadError>) -> bool {
        matches!(r, Err(VadError::Model(_)))
    }

    fn is_lib_err<T: std::fmt::Debug>(r: Result<T, VadError>) -> bool {
        matches!(r, Err(VadError::Library(_)))
    }

    // ---- sha256 ----

    #[test]
    fn sha256_de_los_vectores_conocidos() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(sha256_hex(b"abc"), ABC_SHA);
        // Dos bloques: el relleno cae en el segundo.
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            sha256_hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn sha256_en_los_bordes_del_relleno() {
        // 55 cabe en un bloque con la longitud; 56 y 63 piden un 2.º bloque; 64 es un bloque exacto.
        for (n, want) in [
            (
                55,
                "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318",
            ),
            (
                56,
                "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a",
            ),
            (
                63,
                "7d3e74a05d7db15bce4ad9ec0658ea98e3f06eeecf16b4c6fff2da457ddc2f34",
            ),
            (
                64,
                "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb",
            ),
        ] {
            assert_eq!(sha256_hex(&vec![b'a'; n]), want, "{n} bytes");
        }
    }

    #[test]
    fn el_sha_fijado_es_hex_minuscula_de_64_caracteres() {
        assert_eq!(MODEL_SHA256.len(), 64);
        assert!(
            MODEL_SHA256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }

    // ---- biblioteca (condición 2 de SEC) ----

    #[test]
    fn la_ruta_fija_de_la_biblioteca_es_la_de_debian() {
        assert_eq!(ORT_LIB, "/usr/lib/x86_64-linux-gnu/libonnxruntime.so.1.21");
    }

    #[test]
    fn una_biblioteca_correcta_pasa() {
        let d = TempDir::new("lib-ok");
        let lib = d.file("libx.so", b"x", 0o755);
        assert!(check_library(&lib, d.uid()).is_ok());
    }

    #[test]
    fn biblioteca_inexistente_relativa_o_directorio_dan_error_claro() {
        let d = TempDir::new("lib-mal");
        assert!(is_lib_err(check_library(
            &d.0.join("no-existe.so"),
            d.uid()
        )));
        assert!(is_lib_err(check_library(
            Path::new("libonnxruntime.so.1.21"),
            d.uid()
        )));
        assert!(is_lib_err(check_library(Path::new("./libx.so"), d.uid())));
        assert!(
            is_lib_err(check_library(&d.0, d.uid())),
            "una carpeta no vale"
        );
    }

    #[test]
    fn biblioteca_de_otro_dueno_da_error() {
        let d = TempDir::new("lib-dueno");
        let lib = d.file("libx.so", b"x", 0o755);
        assert!(is_lib_err(check_library(&lib, d.uid() + 1)));
    }

    #[test]
    fn una_carpeta_con_permisos_correctos_no_es_una_biblioteca() {
        let d = TempDir::new("lib-carpeta");
        let dir = d.0.join("lib.so");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let msg = check_library(&dir, d.uid()).unwrap_err().to_string();
        assert!(msg.contains("no es un archivo regular"), "{msg}");
    }

    #[test]
    fn una_ruta_relativa_que_existe_y_es_propia_no_vale() {
        // `cargo test` corre en la carpeta del crate: `Cargo.toml` existe y es nuestro.
        let rel = Path::new("Cargo.toml");
        let uid = fs::metadata(rel).expect("Cargo.toml del crate").uid();
        let msg = check_library(rel, uid).unwrap_err().to_string();
        assert!(msg.contains("no es absoluta"), "{msg}");
    }

    #[test]
    fn biblioteca_escribible_por_grupo_o_por_otros_da_error() {
        let d = TempDir::new("lib-modo");
        for mode in [0o775, 0o757, 0o777, 0o770 | 0o002] {
            let lib = d.file(&format!("lib{mode:o}.so"), b"x", mode);
            assert!(is_lib_err(check_library(&lib, d.uid())), "modo {mode:o}");
        }
    }

    #[test]
    fn un_enlace_a_una_biblioteca_correcta_se_sigue() {
        // En Debian `libonnxruntime.so.1.21` es un enlace al archivo real.
        let d = TempDir::new("lib-enlace");
        let real = d.file("libx.so.1.21.0", b"x", 0o755);
        let link = d.0.join("libx.so.1.21");
        symlink(&real, &link).unwrap();
        assert!(check_library(&link, d.uid()).is_ok());
    }

    #[test]
    fn el_mensaje_de_la_biblioteca_no_es_un_panico_ni_esta_vacio() {
        let e = check_library(Path::new("relativa.so"), 0).unwrap_err();
        assert!(!e.to_string().is_empty());
    }

    // ---- read_owned (F3-U04a): la apertura de read_model sin el sha256 ----

    #[test]
    fn read_owned_lee_un_archivo_correcto() {
        let d = TempDir::new("own-ok");
        let m = d.file("a.wav", b"abc", 0o600);
        assert_eq!(read_owned(&m, d.uid(), 1000).unwrap(), b"abc");
    }

    #[test]
    fn read_owned_rechaza_symlink_modo_dueno_y_tamano_sin_la_ruta() {
        let d = TempDir::new("own-bad");
        let real = d.file("real.wav", b"abc", 0o600);
        let link = d.0.join("link.wav");
        symlink(&real, &link).unwrap();
        let loose = d.file("loose.wav", b"abc", 0o664);
        let casos = [
            (link, d.uid(), 1000),
            (loose, d.uid(), 1000),
            (real.clone(), d.uid() + 1, 1000),
            (real, d.uid(), 2),
        ];
        for (path, uid, max) in casos {
            let msg = read_owned(&path, uid, max).unwrap_err();
            assert!(!msg.is_empty(), "{path:?}");
            assert!(
                !msg.contains(d.0.to_str().unwrap()),
                "la ruta no va en el mensaje: {msg}"
            );
        }
    }

    #[test]
    fn read_owned_rechaza_un_fifo_propio_que_se_leeria_vacio() {
        // FIFO del usuario con modo 0600: con O_NONBLOCK y sin escritor, leerlo da 0 bytes sin
        // error; solo la comprobación de archivo regular lo rechaza.
        let d = TempDir::new("own-fifo");
        let fifo = d.0.join("tubo.wav");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        let msg = read_owned(&fifo, d.uid(), 1000).unwrap_err();
        assert!(msg.contains("regular"), "{msg}");
    }

    #[test]
    fn read_owned_no_se_cuelga_con_un_directorio() {
        let d = TempDir::new("own-dir");
        assert!(read_owned(&d.0, d.uid(), 1000).is_err());
    }

    // ---- modelo (condición 3 de SEC) ----

    #[test]
    fn un_modelo_correcto_se_lee_con_sus_bytes() {
        let d = TempDir::new("mod-ok");
        let m = d.file("m.onnx", b"abc", 0o600);
        assert_eq!(read_model(&m, d.uid(), ABC_SHA, 1000).unwrap(), b"abc");
    }

    #[test]
    fn un_modelo_con_otro_sha256_da_error() {
        let d = TempDir::new("mod-sha");
        let m = d.file("m.onnx", b"abd", 0o600);
        assert!(is_model_err(read_model(&m, d.uid(), ABC_SHA, 1000)));
        // Un sha con mayúsculas o de otra longitud no se da por bueno.
        let bad = d.file("n.onnx", b"abc", 0o600);
        assert!(is_model_err(read_model(&bad, d.uid(), "", 1000)));
        assert!(is_model_err(read_model(
            &bad,
            d.uid(),
            &ABC_SHA.to_uppercase(),
            1000
        )));
        assert!(is_model_err(read_model(
            &bad,
            d.uid(),
            &ABC_SHA[..63],
            1000
        )));
    }

    #[test]
    fn un_modelo_que_es_enlace_simbolico_da_error() {
        let d = TempDir::new("mod-enlace");
        let real = d.file("real.onnx", b"abc", 0o600);
        let link = d.0.join("enlace.onnx");
        symlink(&real, &link).unwrap();
        assert!(is_model_err(read_model(&link, d.uid(), ABC_SHA, 1000)));
    }

    #[test]
    fn un_modelo_escribible_por_grupo_o_por_otros_da_error() {
        let d = TempDir::new("mod-modo");
        for mode in [0o660, 0o620, 0o602, 0o666] {
            let m = d.file(&format!("m{mode:o}.onnx"), b"abc", mode);
            assert!(
                is_model_err(read_model(&m, d.uid(), ABC_SHA, 1000)),
                "modo {mode:o}"
            );
        }
        // Que otros lo lean no importa.
        let m = d.file("lee.onnx", b"abc", 0o644);
        assert!(read_model(&m, d.uid(), ABC_SHA, 1000).is_ok());
    }

    #[test]
    fn un_modelo_de_otro_dueno_da_error() {
        let d = TempDir::new("mod-dueno");
        let m = d.file("m.onnx", b"abc", 0o600);
        assert!(is_model_err(read_model(&m, d.uid() + 1, ABC_SHA, 1000)));
    }

    #[test]
    fn un_modelo_mas_grande_que_el_tope_da_error_y_justo_en_el_tope_pasa() {
        let d = TempDir::new("mod-tope");
        let m = d.file("m.onnx", b"abc", 0o600);
        assert!(is_model_err(read_model(&m, d.uid(), ABC_SHA, 2)));
        assert!(read_model(&m, d.uid(), ABC_SHA, 3).is_ok());
    }

    #[test]
    fn el_tope_de_produccion_cubre_el_modelo_y_no_mucho_mas() {
        const { assert!(MODEL_MAX_BYTES >= 2_327_524) };
        const { assert!(MODEL_MAX_BYTES <= 2_500_000) };
    }

    #[test]
    fn inexistente_carpeta_y_fifo_dan_error_sin_colgarse() {
        let d = TempDir::new("mod-tipos");
        assert!(is_model_err(read_model(
            &d.0.join("no.onnx"),
            d.uid(),
            ABC_SHA,
            1000
        )));
        assert!(is_model_err(read_model(&d.0, d.uid(), ABC_SHA, 1000)));
        let fifo = d.0.join("fifo.onnx");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        // En otro hilo y con plazo: sin NONBLOCK, `open` se colgaría esperando a un escritor.
        let uid = d.uid();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            tx.send(is_model_err(read_model(&fifo, uid, ABC_SHA, 1000)))
                .unwrap();
        });
        let rejected = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("read_model se colgó con un FIFO sin escritor");
        assert!(rejected, "un FIFO no es el modelo");
    }

    #[test]
    fn un_fifo_con_datos_y_un_escritor_abierto_da_error_sin_colgarse() {
        let d = TempDir::new("mod-fifo-datos");
        let fifo = d.0.join("fifo.onnx");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        // O_RDWR no espera a un lector; el escritor sigue abierto mientras `read_model` mira.
        let writer =
            rustix::fs::open(&fifo, OFlags::RDWR | OFlags::CLOEXEC, Mode::empty()).unwrap();
        rustix::io::write(&writer, b"abc").unwrap();
        let uid = d.uid();
        let path = fifo.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            tx.send(is_model_err(read_model(&path, uid, ABC_SHA, 1000)))
                .unwrap();
        });
        let rejected = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("read_model se colgó con un FIFO");
        assert!(rejected, "un FIFO con «abc» no es el modelo");
        drop(writer);
    }

    #[test]
    fn el_mensaje_del_modelo_lleva_el_nombre_y_no_la_ruta() {
        let d = TempDir::new("mod-msg");
        let m = d.file("secreto.onnx", b"abd", 0o600);
        let msg = read_model(&m, d.uid(), ABC_SHA, 1000)
            .unwrap_err()
            .to_string();
        assert!(msg.contains("secreto.onnx"), "{msg}");
        assert!(!msg.contains(d.0.to_str().unwrap()), "{msg}");
    }

    // ---- orden de `load` (sin la biblioteca real) ----

    #[test]
    fn load_con_biblioteca_inexistente_o_relativa_da_error_de_biblioteca_sin_panico() {
        let d = TempDir::new("load-lib");
        let m = d.file("m.onnx", b"abc", 0o600);
        assert!(is_lib_err(Vad::load_with(&d.0.join("no.so"), &m, ABC_SHA)));
        assert!(is_lib_err(Vad::load_with(Path::new("lib.so"), &m, ABC_SHA)));
        // La biblioteca de verdad no está en la VPS: la ruta fija tampoco debe dar pánico.
        if !Path::new(ORT_LIB).exists() {
            assert!(is_lib_err(Vad::load(&m)));
        }
    }

    fn lib_msg(r: Result<Vad, VadError>) -> String {
        match r {
            Err(VadError::Library(msg)) => msg,
            other => panic!("debía ser Library: {other:?}"),
        }
    }

    #[test]
    fn la_biblioteca_se_comprueba_antes_de_init_from_y_la_causa_se_ve() {
        // Un archivo cualquiera: si llegara a `init_from`, el error sería «no carga», no la causa.
        let d = TempDir::new("load-dueno");
        assert_ne!(d.uid(), 0, "la prueba no tiene sentido como root");
        let m = d.file("m.onnx", b"abc", 0o600);
        let open = d.file("abierta.so", b"x", 0o777);
        let msg = lib_msg(Vad::load_with(&open, &m, ABC_SHA));
        assert!(
            msg.contains("escritura") && !msg.contains("no carga"),
            "{msg}"
        );
        let ours = d.file("propia.so", b"x", 0o755);
        let msg = lib_msg(Vad::load_with(&ours, &m, ABC_SHA));
        assert!(msg.contains("dueño") && !msg.contains("no carga"), "{msg}");
    }

    #[test]
    fn biblioteca_mala_y_modelo_malo_da_error_de_biblioteca() {
        // La biblioteca va primero: con las dos mal, el error es de la biblioteca, no del modelo.
        let d = TempDir::new("load-ambas");
        let bad_model = d.file("m.onnx", b"abd", 0o666);
        let open = d.file("abierta.so", b"x", 0o777);
        let msg = lib_msg(Vad::load_with(&open, &bad_model, ABC_SHA));
        assert!(msg.contains("escritura"), "{msg}");
        let msg = lib_msg(Vad::load_with(&d.0.join("no.so"), &bad_model, ABC_SHA));
        assert!(msg.contains("no se pudo leer"), "{msg}");
    }

    #[test]
    fn otra_ruta_de_biblioteca_tras_cargar_una_es_un_error() {
        let a = Path::new("/usr/lib/a.so");
        let b = Path::new("/usr/lib/b.so");
        assert!(same_library(None, a).is_ok(), "sin nada cargado vale");
        assert!(same_library(Some(a), a).is_ok(), "la misma vale");
        let msg = match same_library(Some(a), b) {
            Err(VadError::Library(msg)) => msg,
            other => panic!("debía ser Library: {other:?}"),
        };
        assert!(msg.contains("ya está cargada"), "{msg}");
    }

    #[test]
    fn tras_init_from_se_comprueban_la_ruta_cargada_y_la_version() {
        let a = Path::new("/usr/lib/libonnxruntime.so.1.21");
        let b = Path::new("/opt/libonnxruntime.so.1.21");
        let good = "libonnxruntime.so.1.21.0";
        assert!(check_loaded(None, a, good).is_ok(), "la primera vez vale");
        assert!(check_loaded(Some(a), a, good).is_ok(), "la misma ruta vale");
        assert!(
            is_lib_err(check_loaded(Some(a), b, good)),
            "otra ruta, aunque la versión valga"
        );
        for bad in ["libonnxruntime.so.1.22.0", "libonnxruntime.so", "true"] {
            assert!(
                matches!(check_loaded(None, a, bad), Err(VadError::Version(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn el_modelo_malo_se_rechaza_antes_de_llamar_a_ort() {
        // `/usr/bin/true` pasa la comprobación de la biblioteca (root, sin escritura de otros). Si el
        // código llamase a `init_from` antes de mirar el modelo, el error sería `Library`.
        let lib = Path::new("/usr/bin/true");
        assert!(
            fs::metadata(lib).is_ok(),
            "la prueba necesita /usr/bin/true"
        );
        let d = TempDir::new("load-orden");
        let bad_sha = d.file("a.onnx", b"abd", 0o600);
        assert!(is_model_err(Vad::load_with(lib, &bad_sha, ABC_SHA)));
        let open = d.file("b.onnx", b"abc", 0o666);
        assert!(is_model_err(Vad::load_with(lib, &open, ABC_SHA)));
        let missing = d.0.join("no.onnx");
        assert!(is_model_err(Vad::load_with(lib, &missing, ABC_SHA)));
    }

    #[test]
    fn una_biblioteca_que_no_carga_da_error_de_biblioteca_y_no_panico() {
        // R-27: `init_from` falla con un ejecutable que no es una biblioteca; debe salir `VadError`.
        let d = TempDir::new("load-falla");
        let m = d.file("m.onnx", b"abc", 0o600);
        let msg = lib_msg(Vad::load_with(Path::new("/usr/bin/true"), &m, ABC_SHA));
        assert!(msg.contains("no carga"), "{msg}");
    }

    // ---- versión (R-27) ----

    #[test]
    fn solo_vale_la_version_1_21() {
        for ok in [
            "1.21.0",
            "1.21.1",
            "1.21.10",
            "1.21",
            "1.21.0+dfsg",
            "1.21.0+dfsg.1",
        ] {
            assert!(check_version(ok).is_ok(), "{ok}");
        }
        for bad in [
            "1.20.1",
            "1.22.0",
            "1.31.0",
            "2.21.0",
            "0.21.0",
            "1.2",
            "1.210.0",
            "",
            "abc",
            " 1.21.0",
            "1.21.0.1",
            "1.21.",
            "1.21.x",
            "1.21.-1",
            "1.21.0dfsg",
            "1.22.0+dfsg",
            "+1.21.0",
        ] {
            assert!(
                matches!(check_version(bad), Err(VadError::Version(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn la_version_sale_del_nombre_del_archivo() {
        assert_eq!(version_in_name("libonnxruntime.so.1.21.0"), Some("1.21.0"));
        assert_eq!(version_in_name("libonnxruntime.so."), None);
        assert_eq!(version_in_name("libonnxruntime.so"), None);
        assert_eq!(version_in_name("libotra.so.1.21.0"), None);
    }

    #[test]
    fn la_version_se_lee_del_archivo_real_tras_el_enlace() {
        let d = TempDir::new("lib-version");
        let cases = [
            ("libonnxruntime.so.1.21.0", true),
            ("libonnxruntime.so.1.21.0+dfsg", true),
            ("libonnxruntime.so.1.22.0", false),
            ("libonnxruntime.so", false),
        ];
        for (i, (real, ok)) in cases.into_iter().enumerate() {
            let sub = d.0.join(i.to_string());
            fs::create_dir(&sub).unwrap();
            let target = sub.join(real);
            fs::write(&target, b"x").unwrap();
            let link = sub.join("libonnxruntime.so.1.21");
            symlink(&target, &link).unwrap();
            let r = real_file_name(&link).and_then(|n| check_loaded(None, &link, &n));
            assert_eq!(r.is_ok(), ok, "{real}: {r:?}");
            if !ok {
                assert!(matches!(r, Err(VadError::Version(_))), "{real}: {r:?}");
            }
        }
        assert!(is_lib_err(real_file_name(&d.0.join("no-existe"))));
    }

    // ---- umbral ----

    #[test]
    fn el_umbral_es_0_5_incluido() {
        assert!(decide(0.5).unwrap());
        assert!(decide(0.99).unwrap());
        assert!(!decide(0.499_999).unwrap());
        assert!(!decide(0.0).unwrap());
        assert!((SPEECH_THRESHOLD - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn una_probabilidad_no_finita_es_un_error_de_inferencia() {
        for p in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(matches!(decide(p), Err(VadError::Inference(_))), "{p}");
        }
    }

    // ---- entrada y estado de Silero (puro) ----

    #[test]
    fn las_medidas_de_silero() {
        assert_eq!(CONTEXT_SAMPLES + FRAME_SAMPLES, INPUT_SAMPLES);
        assert_eq!(INPUT_SAMPLES, 576);
        assert_eq!(STATE_LEN, 2 * 128);
    }

    fn ramp(from: usize) -> Vec<f32> {
        (0..FRAME_SAMPLES).map(|i| (from + i) as f32).collect()
    }

    #[test]
    fn al_empezar_contexto_y_estado_son_ceros() {
        let s = Stream::new();
        assert_eq!(s.context(), &[0.0; CONTEXT_SAMPLES][..]);
        assert_eq!(s.state(), &[0.0; STATE_LEN][..]);
    }

    #[test]
    fn la_primera_entrada_es_64_ceros_mas_la_trama() {
        let s = Stream::new();
        let f = ramp(1);
        let input = s.input(&f).unwrap();
        assert_eq!(input.len(), INPUT_SAMPLES);
        assert_eq!(&input[..CONTEXT_SAMPLES], &[0.0; CONTEXT_SAMPLES][..]);
        assert_eq!(&input[CONTEXT_SAMPLES..], &f[..]);
    }

    #[test]
    fn input_no_cambia_el_estado() {
        let s = Stream::new();
        s.input(&ramp(1)).unwrap();
        assert_eq!(s.context(), &[0.0; CONTEXT_SAMPLES][..]);
    }

    #[test]
    fn advance_guarda_las_64_ultimas_y_el_estado_nuevo_y_la_siguiente_entrada_las_usa() {
        let mut s = Stream::new();
        let f1 = ramp(0);
        let st: Vec<f32> = (0..STATE_LEN).map(|i| i as f32 + 0.5).collect();
        s.advance(&f1, &st).unwrap();
        assert_eq!(s.context(), &f1[FRAME_SAMPLES - CONTEXT_SAMPLES..]);
        assert_eq!(s.state(), &st[..]);
        let f2 = ramp(1000);
        let input = s.input(&f2).unwrap();
        assert_eq!(
            &input[..CONTEXT_SAMPLES],
            &f1[FRAME_SAMPLES - CONTEXT_SAMPLES..]
        );
        assert_eq!(&input[CONTEXT_SAMPLES..], &f2[..]);
        assert_eq!(input[CONTEXT_SAMPLES - 1], 511.0);
    }

    #[test]
    fn tramas_o_estados_de_tamano_incorrecto_dan_error_y_no_cambian_nada() {
        let mut s = Stream::new();
        let st = vec![1.0; STATE_LEN];
        s.advance(&ramp(0), &st).unwrap();
        let (ctx, state) = (s.context().to_vec(), s.state().to_vec());
        for n in [0, 1, 511, 513, 1024] {
            assert!(
                matches!(s.input(&vec![0.0; n]), Err(VadError::Inference(_))),
                "input {n}"
            );
            assert!(
                matches!(s.advance(&vec![9.0; n], &st), Err(VadError::Inference(_))),
                "advance trama {n}"
            );
        }
        for n in [0, 255, 257] {
            assert!(
                matches!(
                    s.advance(&ramp(7), &vec![9.0; n]),
                    Err(VadError::Inference(_))
                ),
                "advance estado {n}"
            );
        }
        assert_eq!(s.context(), &ctx[..]);
        assert_eq!(s.state(), &state[..]);
    }

    #[test]
    fn un_estado_no_finito_da_error_y_no_cambia_nada() {
        let mut s = Stream::new();
        s.advance(&ramp(0), &[1.0; STATE_LEN]).unwrap();
        let (ctx, state) = (s.context().to_vec(), s.state().to_vec());
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut st = vec![0.5; STATE_LEN];
            st[STATE_LEN - 1] = bad;
            assert!(
                matches!(s.advance(&ramp(9), &st), Err(VadError::Inference(_))),
                "{bad}"
            );
        }
        assert_eq!(s.context(), &ctx[..]);
        assert_eq!(s.state(), &state[..]);
    }

    #[test]
    fn reset_vuelve_a_ceros() {
        let mut s = Stream::new();
        s.advance(&ramp(3), &vec![1.0; STATE_LEN]).unwrap();
        s.reset();
        assert_eq!(s.context(), &[0.0; CONTEXT_SAMPLES][..]);
        assert_eq!(s.state(), &[0.0; STATE_LEN][..]);
    }

    #[test]
    fn debug_no_muestra_muestras() {
        let mut s = Stream::new();
        s.advance(&vec![0.123_456; FRAME_SAMPLES], &[0.0; STATE_LEN])
            .unwrap();
        assert!(
            !format!("{s:?}").contains("0.123"),
            "el audio no sale por Debug"
        );
    }

    // ---- prueba real (#[ignore]): biblioteca y modelo de verdad ----

    /// `(RssAnon, RssFile)` en kB, de `/proc/self/status`.
    fn rss_kb() -> (u64, u64) {
        let status = fs::read_to_string("/proc/self/status").unwrap();
        let get = |key: &str| {
            status
                .lines()
                .find_map(|l| l.strip_prefix(key))
                .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
                .unwrap_or_else(|| panic!("falta {key} en /proc/self/status"))
        };
        (get("RssAnon:"), get("RssFile:"))
    }

    /// WAV PCM16 mono a 16 kHz mínimo: busca el bloque `data`. Sin crate (hound es del banco).
    fn read_wav_pcm16(path: &Path) -> Vec<f32> {
        let b = fs::read(path).unwrap();
        assert!(
            b.len() > 44 && &b[..4] == b"RIFF" && &b[8..12] == b"WAVE",
            "no es un WAV"
        );
        let mut i = 12;
        while i + 8 <= b.len() {
            let size = u32::from_le_bytes(b[i + 4..i + 8].try_into().unwrap()) as usize;
            if &b[i..i + 4] == b"data" {
                let end = (i + 8 + size).min(b.len());
                return b[i + 8..end]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.0)
                    .collect();
            }
            i += 8 + size + (size & 1);
        }
        panic!("el WAV no tiene bloque data");
    }

    #[test]
    #[ignore = "necesita libonnxruntime1.21 y el modelo en ~/.local/share/dayana/models"]
    fn real_silencio_no_es_voz_voz_si_y_rss_de_cargar() {
        let home = std::env::var("HOME").expect("HOME");
        let model = PathBuf::from(home).join(".local/share/dayana/models/silero_vad.onnx");
        let lib = Path::new(ORT_LIB);
        assert!(
            lib.exists(),
            "falta {ORT_LIB} (sudo apt-get install libonnxruntime1.21)"
        );

        assert_eq!(
            sha256_hex(&fs::read(&model).expect("leer el modelo")),
            MODEL_SHA256,
            "MODEL_SHA256 debe ser el del archivo descargado"
        );
        let before = rss_kb();
        let mut vad = Vad::load(&model).expect("cargar Silero");
        let loaded = rss_kb();

        // Silencio: 100 tramas (3,2 s) sin una sola con voz.
        let silence = vec![0.0f32; FRAME_SAMPLES];
        for i in 0..100 {
            assert!(!vad.is_speech(&silence).unwrap(), "trama {i} de silencio");
        }

        // Voz real, si hay: DAYANA_TEST_WAV (WAV PCM16 mono 16 kHz con alguien hablando).
        match std::env::var("DAYANA_TEST_WAV") {
            Ok(wav) => {
                vad.reset();
                let samples = read_wav_pcm16(Path::new(&wav));
                let voiced = samples
                    .as_chunks::<FRAME_SAMPLES>()
                    .0
                    .iter()
                    .filter(|f| vad.is_speech(&f[..]).unwrap())
                    .count();
                println!(
                    "tramas con voz: {voiced} de {}",
                    samples.len() / FRAME_SAMPLES
                );
                assert!(
                    voiced >= 10,
                    "el WAV de voz debía dar al menos 10 tramas con voz"
                );
            }
            Err(_) => println!(
                "AVISO: sin DAYANA_TEST_WAV no se ha probado que la voz dé voz (solo el silencio)"
            ),
        }

        // El estado no se pega entre flujos: tras `reset`, el silencio vuelve a no ser voz.
        vad.reset();
        assert!(!vad.is_speech(&silence).unwrap());

        let used = rss_kb();
        drop(vad);
        let freed = rss_kb();
        println!("RSS (RssAnon, RssFile) en kB:");
        println!("  antes de cargar : {before:?}");
        println!("  tras cargar     : {loaded:?}");
        println!("  tras inferir    : {used:?}");
        println!("  tras soltar     : {freed:?}");
        // Condición 5 de SEC: si ONNX Runtime + Silero pasan de 50 MB, se escala antes del commit.
        let grown_mb = (used.0 + used.1).saturating_sub(before.0 + before.1) / 1024;
        println!("  crecimiento     : {grown_mb} MB");
        assert!(
            grown_mb <= 50,
            "ONNX Runtime + Silero ocupan {grown_mb} MB (> 50): escalar"
        );
    }
}
