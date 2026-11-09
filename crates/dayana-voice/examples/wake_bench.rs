//! Banco del detector de activación con rustpotter (F0-U02, P-20). No se instala. Uso: `--help`.

use std::fs::{self, File};
use std::hash::{DefaultHasher, Hasher};
use std::io::{BufReader, ErrorKind, Read};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use dayana_voice::wake::{
    FRAME_SAMPLES, REFRACTORY_SAMPLES, Refractory, SAMPLE_RATE, WakeDetector,
};
use rustpotter::{Rustpotter, RustpotterConfig, WakewordRef, WakewordRefBuildFromFiles};

/// Extrae `VmHWM` de /proc/self/status y lo devuelve en MB (kB / 1024). Error si falta o no es numérico.
fn parse_vmhwm_mb(status: &str) -> Result<f64, String> {
    let value = status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .ok_or("falta VmHWM en /proc/self/status")?;
    let kb: u64 = value
        .split_whitespace()
        .next()
        .ok_or("VmHWM sin valor")?
        .parse()
        .map_err(|e| format!("VmHWM no numérico ({value:?}): {e}"))?;
    Ok(kb as f64 / 1024.0)
}

/// Tasa de detección en % = detectadas / total * 100. Error si `total == 0`.
fn detection_rate_pct(detected: u32, total: u32) -> Result<f64, String> {
    if total == 0 {
        return Err("no hay grabaciones para calcular la tasa de detección".into());
    }
    Ok(f64::from(detected) / f64::from(total) * 100.0)
}

/// Falsas activaciones por hora = activaciones / horas. Error si `hours <= 0` o no es finito.
fn false_per_hour(activations: u32, hours: f64) -> Result<f64, String> {
    per_hour(f64::from(activations), hours)
}

/// Segundos de CPU por hora de audio. Error si `audio_hours <= 0` o no es finito.
fn cpu_secs_per_audio_hour(cpu_secs: f64, audio_hours: f64) -> Result<f64, String> {
    per_hour(cpu_secs, audio_hours)
}

fn per_hour(value: f64, hours: f64) -> Result<f64, String> {
    if !(hours.is_finite() && hours > 0.0) {
        return Err(format!("horas de audio no válidas: {hours}"));
    }
    Ok(value / hours)
}

/// Segundos de CPU propios (utime + stime, campos 14 y 15) de una línea de /proc/self/stat.
/// El campo 2 (comm) va entre paréntesis y puede contener espacios y paréntesis.
fn parse_cpu_secs(stat: &str, ticks_per_sec: u64) -> Result<f64, String> {
    if ticks_per_sec == 0 {
        return Err("ticks por segundo = 0".into());
    }
    // Tras el último ')' empieza el campo 3, así que el campo N está en la posición N - 3.
    let (_, rest) = stat
        .rsplit_once(')')
        .ok_or("/proc/self/stat sin el campo comm entre paréntesis")?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let field = |n: usize| -> Result<u64, String> {
        fields
            .get(n - 3)
            .ok_or(format!("/proc/self/stat sin el campo {n}"))?
            .parse()
            .map_err(|e| format!("/proc/self/stat, campo {n}: {e}"))
    };
    Ok((field(14)? + field(15)?) as f64 / ticks_per_sec as f64)
}

/// ≈1 s de silencio tras cada archivo: los detectores confirman con retraso y en vivo el audio sigue.
const TAIL_FRAMES: usize = 32;
/// USER_HZ: en Linux x86_64 /proc/self/stat cuenta en centésimas de segundo (`getconf CLK_TCK` = 100).
const CLK_TCK: u64 = 100;
/// Umbral por defecto de rustpotter (`DETECTOR_DEFAULT_THRESHOLD`).
const DEFAULT_THRESHOLD: f32 = 0.5;
/// Tamaño de los MFCC de la palabra; 16 es el valor por defecto de rustpotter-cli.
const MFCC_SIZE: u16 = 16;
/// rustpotter recomienda crear la palabra con 3 a 8 grabaciones.
const TRAINING_RANGE: RangeInclusive<usize> = 3..=8;
/// Con menos horas de ambiente, las falsas por hora no son representativas.
const MIN_AMBIENT_HOURS: f64 = 0.5;
/// Con menos CPU medida, el resultado es ruido de los ticks de 0,01 s.
const MIN_CPU_SECS: f64 = 0.1;

const HELP: &str = "\
wake_bench: banco del detector de \"Dayana\" con rustpotter (F0-U02, P-20).

Uso:
  cargo run --release -p dayana-voice --features bench --example wake_bench -- <carpeta> [--umbral <0-1>] [--parcial]

Opciones:
  --umbral <0-1>  Puntuación mínima de rustpotter para detectar. Por defecto 0.5 (el de rustpotter).
  --parcial       Permite que falten positivos/ o ambiente/ mientras se graba: termina con 0 y
                  marca la tabla como RESULTADO PARCIAL. Sin esta opción, si faltan, termina con error.
                  Si no se puede medir ninguna carpeta, termina con error también con --parcial.

Carpeta de datos (fuera del repositorio). Solo cuentan los .wav directos; el resto se ignora con aviso:
  entrenamiento/  \"Dayana\" sola; rustpotter crea la palabra con ellas (recomienda de 3 a 8). Obligatoria.
  positivos/      \"Dayana\" y \"Dayana, ¿estás ahí?\": porcentaje de detección. Obligatoria.
                  Un .wav con los mismos bytes que uno de entrenamiento/ se excluye con aviso (inflaría
                  la detección). Una activación cuenta como detección aunque la dispare el ruido de
                  fondo y no \"Dayana\": grábalos con poco ruido.
  parecidas/      \"Diana\", \"Daniela\", \"mañana\"...: no debe activarse. Si no existe, sale \"omitida\";
                  cualquier otro problema (vacía, sin permiso, no es carpeta) cuenta como que falta.
  ambiente/       Audio ambiente largo (~1 h, con vídeo de fondo): falsas por hora. Obligatoria;
                  con menos de 0,5 h de audio real la celda sale marcada POCAS HORAS.

Formato de los WAV: PCM de 16 bits con signo, mono, 16000 Hz. Otro formato da error (no se
convierte). Para convertir: ffmpeg -i entrada -ar 16000 -ac 1 -c:a pcm_s16le salida.wav

Medidas:
  VmHWM  pico de RAM residente del proceso entero (/proc/self/status), en MB.
  CPU    segundos de CPU por hora de audio, solo mientras se alimenta el audio (incluye leer los
         WAV; cota superior, sin VAD delante). Sale de /proc/self/stat con CLK_TCK = 100, que es
         fijo en Linux x86_64. Con menos de 0,1 s medidos sale \"omitida (CPU insignificante)\".
  Horas  cada archivo se alimenta en tramas de 32 ms (la última se rellena con silencio) seguido
         de ~1 s de silencio. Las falsas por hora y POCAS HORAS usan solo el audio real de los WAV;
         el relleno y el silencio solo cuentan en las horas de la CPU, porque también se procesan.
  Dos activaciones a menos de 2 s cuentan como una.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wake_bench: {e}\n(usa --help para ver el uso)");
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug)]
struct Args {
    folder: PathBuf,
    threshold: f32,
    partial: bool,
}

fn parse_args(args: Vec<String>) -> Result<Args, String> {
    let (mut folder, mut threshold, mut partial) = (None, DEFAULT_THRESHOLD, false);
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--umbral" => {
                let v = it.next().ok_or("falta el valor de --umbral")?;
                let t: f32 = v
                    .parse()
                    .map_err(|_| format!("--umbral no es un número: {v}"))?;
                if !(0.0..=1.0).contains(&t) {
                    return Err(format!("--umbral debe estar entre 0 y 1: {v}"));
                }
                threshold = t;
            }
            "--parcial" => partial = true,
            s if s.starts_with('-') => return Err(format!("opción desconocida: {s}")),
            _ if folder.is_none() => folder = Some(PathBuf::from(arg)),
            _ => return Err(format!("sobra el argumento: {arg}")),
        }
    }
    Ok(Args {
        folder: folder.ok_or("falta la carpeta de datos")?,
        threshold,
        partial,
    })
}

fn run(args: Vec<String>) -> Result<(), String> {
    let args = parse_args(args)?;
    if !args.folder.is_dir() {
        return Err(format!("{} no es una carpeta", args.folder.display()));
    }
    // Todo se lista antes de crear el detector para fallar pronto.
    let training = list_wavs(&args.folder, "entrenamiento")
        .map_err(|r| format!("rustpotter necesita muestras de \"Dayana\": {r}"))?;
    let mut excluded = 0;
    let positives = match list_wavs(&args.folder, "positivos") {
        Ok(files) => {
            let (kept, n) = drop_training_copies(&training, files)?;
            excluded = n;
            if kept.is_empty() {
                Err("todos los .wav de positivos/ están también en entrenamiento/".to_string())
            } else {
                Ok(kept)
            }
        }
        Err(reason) => Err(reason),
    };
    let similar = list_wavs(&args.folder, "parecidas");
    let ambient = list_wavs(&args.folder, "ambiente");
    // parecidas/ es opcional solo si no existe; cualquier otro problema cuenta como que falta.
    let similar_absent = matches!(
        fs::metadata(args.folder.join("parecidas")),
        Err(e) if e.kind() == ErrorKind::NotFound
    );
    let missing: Vec<String> = [&positives, &ambient]
        .into_iter()
        .chain((!similar_absent).then_some(&similar))
        .filter_map(|l| l.as_ref().err().cloned())
        .collect();
    if !missing.is_empty() && !args.partial {
        return Err(format!(
            "faltan métricas: {}. Graba lo que falta o usa --parcial \
             para ver un resultado parcial",
            missing.join("; ")
        ));
    }
    if positives.is_err() && similar.is_err() && ambient.is_err() {
        return Err(
            "no se puede medir ninguna carpeta de prueba (positivos, parecidas, ambiente)".into(),
        );
    }
    eprintln!("rustpotter: umbral {}", args.threshold);
    let mut detector = RustpotterDetector::new(&training, args.threshold)?;

    let cpu_start = process_cpu_secs()?;
    let positives = measure(&mut detector, "positivos", positives)?;
    let similar = measure(&mut detector, "parecidas", similar)?;
    let ambient = measure(&mut detector, "ambiente", ambient)?;
    let cpu = process_cpu_secs()? - cpu_start;
    let status = fs::read_to_string("/proc/self/status")
        .map_err(|e| format!("no se pudo leer /proc/self/status: {e}"))?;
    let vmhwm = parse_vmhwm_mb(&status)?;

    let fed_hours = [&positives, &similar, &ambient]
        .into_iter()
        .filter_map(|m| m.as_ref().ok())
        .map(Totals::fed_hours)
        .sum();
    let partial_mark = if missing.is_empty() {
        ""
    } else {
        " (RESULTADO PARCIAL)"
    };
    let training_note = if TRAINING_RANGE.contains(&training.len()) {
        ""
    } else {
        " (rustpotter recomienda 3-8)"
    };
    let excluded_note = if excluded > 0 {
        format!(" ({excluded} excluidas por estar en entrenamiento)")
    } else {
        String::new()
    };
    let row = [
        format!("rustpotter{partial_mark}"),
        format!(
            "umbral {}, {} muestras{training_note}",
            args.threshold,
            training.len()
        ),
        format!("{vmhwm:.1}"),
        cell_text(cpu_text(cpu, fed_hours)),
        cell(&positives, |t| {
            let pct = detection_rate_pct(t.files_hit, t.files)?;
            Ok(format!(
                "{pct:.1} % ({}/{}){excluded_note}",
                t.files_hit, t.files
            ))
        }),
        cell(&similar, |t| {
            Ok(format!("{} (en {} archivos)", t.activations, t.files))
        }),
        cell(&ambient, |t| false_per_hour_text(t.activations, t.hours())),
    ];

    if !missing.is_empty() {
        println!("\nRESULTADO PARCIAL: {}", missing.join("; "));
    }
    println!(
        "\n| candidato | configuración | VmHWM (MB) | CPU (s por h de audio) \
         | detección en positivos | activaciones en parecidas | falsas por hora en ambiente |"
    );
    println!("|---|---|---|---|---|---|---|");
    println!("| {} |", row.join(" | "));
    Ok(())
}

/// Recuento de un archivo o de una carpeta de prueba.
#[derive(Debug, Default)]
struct Totals {
    files: u32,
    /// Archivos con al menos una activación.
    files_hit: u32,
    activations: u32,
    /// Muestras reales leídas de los WAV: las horas de las falsas por hora y de POCAS HORAS.
    real_samples: u64,
    /// Muestras alimentadas, con el relleno de la última trama y la cola de silencio: solo para la CPU.
    fed_samples: u64,
}

impl Totals {
    /// Horas de audio real.
    fn hours(&self) -> f64 {
        samples_to_hours(self.real_samples)
    }

    /// Horas alimentadas al detector, silencio sintético incluido.
    fn fed_hours(&self) -> f64 {
        samples_to_hours(self.fed_samples)
    }

    fn add(&mut self, other: &Totals) {
        self.files += other.files;
        self.files_hit += other.files_hit;
        self.activations += other.activations;
        self.real_samples += other.real_samples;
        self.fed_samples += other.fed_samples;
    }
}

fn samples_to_hours(samples: u64) -> f64 {
    samples as f64 / f64::from(SAMPLE_RATE) / 3600.0
}

/// Recuento de una carpeta, o el motivo por el que se omite su métrica.
type Measured = Result<Totals, String>;

/// Celda de una métrica: el texto de `f`, u "omitida (motivo)" si falta la carpeta o falla el cálculo.
fn cell(measured: &Measured, f: impl Fn(&Totals) -> Result<String, String>) -> String {
    cell_text(measured.as_ref().map_err(String::clone).and_then(f))
}

fn cell_text(text: Result<String, String>) -> String {
    text.unwrap_or_else(|reason| format!("omitida ({reason})"))
}

/// CPU por hora de audio; se omite si la CPU medida es demasiado pequeña para ser fiable.
fn cpu_text(cpu_secs: f64, audio_hours: f64) -> Result<String, String> {
    // También cubre -0.0, que es la suma de un iterador vacío de f64.
    if audio_hours == 0.0 {
        return Err("sin audio alimentado".into());
    }
    let rate = cpu_secs_per_audio_hour(cpu_secs, audio_hours)?;
    if cpu_secs < MIN_CPU_SECS {
        return Err("CPU insignificante".into());
    }
    Ok(format!("{rate:.1} ({cpu_secs:.1} s en {audio_hours:.3} h)"))
}

/// Falsas por hora; con menos de `MIN_AMBIENT_HOURS` se marca POCAS HORAS.
fn false_per_hour_text(activations: u32, hours: f64) -> Result<String, String> {
    let rate = false_per_hour(activations, hours)?;
    let text = format!("{rate:.2} ({activations} en {hours:.3} h)");
    if hours < MIN_AMBIENT_HOURS {
        return Ok(format!("POCAS HORAS ({hours:.3} h): {text}"));
    }
    Ok(text)
}

/// Huella para detectar copias: tamaño y hash de los bytes, leídos por bloques para no
/// cargar el archivo entero (inflaría la VmHWM antes de medir).
type Fingerprint = (u64, u64);

fn fingerprint(mut reader: impl Read) -> std::io::Result<Fingerprint> {
    let mut hasher = DefaultHasher::new();
    let (mut buf, mut len) = ([0u8; 8192], 0u64);
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok((len, hasher.finish()));
        }
        hasher.write(&buf[..n]);
        len += n as u64;
    }
}

/// Para cada positivo, si su huella coincide con la de algún WAV de entrenamiento.
fn training_copies(training: &[Fingerprint], positives: &[Fingerprint]) -> Vec<bool> {
    positives.iter().map(|p| training.contains(p)).collect()
}

/// Quita de `positives` los WAV idénticos a uno de entrenamiento, con aviso. Devuelve los que
/// quedan y cuántos se excluyeron.
fn drop_training_copies(
    training: &[PathBuf],
    positives: Vec<PathBuf>,
) -> Result<(Vec<PathBuf>, usize), String> {
    let prints = |paths: &[PathBuf]| -> Result<Vec<Fingerprint>, String> {
        paths
            .iter()
            .map(|p| {
                File::open(p)
                    .and_then(fingerprint)
                    .map_err(|e| format!("{}: {e}", p.display()))
            })
            .collect()
    };
    let copies = training_copies(&prints(training)?, &prints(&positives)?);
    let (mut kept, mut excluded) = (Vec::new(), 0);
    for (path, is_copy) in positives.into_iter().zip(copies) {
        if is_copy {
            eprintln!(
                "aviso: se excluye {}: es idéntico a un WAV de entrenamiento/",
                path.display()
            );
            excluded += 1;
        } else {
            kept.push(path);
        }
    }
    Ok((kept, excluded))
}

/// Alimenta la carpeta si se pudo listar; si no, avisa y devuelve el motivo de la omisión.
fn measure(
    detector: &mut dyn WakeDetector,
    name: &str,
    listing: Result<Vec<PathBuf>, String>,
) -> Result<Measured, String> {
    let files = match listing {
        Ok(files) => files,
        Err(reason) => {
            eprintln!("aviso: {reason}; se omite su métrica");
            return Ok(Err(reason));
        }
    };
    let mut totals = Totals::default();
    for path in &files {
        totals.add(&run_file(detector, path)?);
    }
    eprintln!(
        "{name}: {} archivos, {:.3} h de audio real, {} activaciones",
        totals.files,
        totals.hours(),
        totals.activations
    );
    Ok(Ok(totals))
}

fn run_file(detector: &mut dyn WakeDetector, path: &Path) -> Result<Totals, String> {
    let mut reader = open_wav(path)?;
    let samples = reader
        .samples::<i16>()
        .map(|s| s.map_err(|e| format!("{}: error al leer el WAV: {e}", path.display())));
    feed_samples(detector, samples)
}

/// Alimenta un archivo en tramas de `FRAME_SAMPLES` (la última rellenada con silencio) más la
/// cola de silencio, y cuenta las activaciones. Separada de la E/S para poder probarla.
fn feed_samples(
    detector: &mut dyn WakeDetector,
    mut samples: impl Iterator<Item = Result<i16, String>>,
) -> Result<Totals, String> {
    detector.reset();
    let mut refractory = Refractory::new(REFRACTORY_SAMPLES);
    let (mut activations, mut fed, mut real) = (0u32, 0u64, 0u64);
    // La marca de cada detección es el total de muestras alimentadas al final de su trama.
    let mut feed = |frame: &[f32]| {
        fed += frame.len() as u64;
        if detector.feed(frame) && refractory.accept(fed) {
            activations += 1;
        }
    };
    let mut frame = Vec::with_capacity(FRAME_SAMPLES);
    loop {
        frame.clear();
        for s in samples.by_ref().take(FRAME_SAMPLES) {
            frame.push(f32::from(s?) / 32768.0);
        }
        if frame.is_empty() {
            break;
        }
        real += frame.len() as u64;
        // `feed` exige tramas enteras: la última se completa con silencio.
        frame.resize(FRAME_SAMPLES, 0.0);
        feed(&frame);
    }
    let silence = [0.0f32; FRAME_SAMPLES];
    for _ in 0..TAIL_FRAMES {
        feed(&silence);
    }
    Ok(Totals {
        files: 1,
        files_hit: u32::from(activations > 0),
        activations,
        real_samples: real,
        fed_samples: fed,
    })
}

/// Los .wav directos de `<base>/<name>/`, ordenados; avisa de cada entrada que ignora.
/// `Err` lleva el motivo por el que no se puede usar: no existe, no es carpeta, sin permiso o sin .wav.
fn list_wavs(base: &Path, name: &str) -> Result<Vec<PathBuf>, String> {
    let dir = base.join(name);
    let io_reason = |e: std::io::Error| match e.kind() {
        ErrorKind::NotFound => format!("no existe {name}/"),
        ErrorKind::PermissionDenied => format!("sin permiso para leer {name}/"),
        _ => format!("no se pudo leer {name}/: {e}"),
    };
    if !fs::metadata(&dir).map_err(io_reason)?.is_dir() {
        return Err(format!("{name} no es una carpeta"));
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(&dir).map_err(io_reason)? {
        let path = entry.map_err(io_reason)?.path();
        if path.is_dir() {
            eprintln!("aviso: se ignora la subcarpeta {}", path.display());
        } else if path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("wav"))
        {
            files.push(path);
        } else {
            eprintln!("aviso: se ignora {} (no es .wav)", path.display());
        }
    }
    if files.is_empty() {
        return Err(format!("no hay .wav directos en {name}/"));
    }
    files.sort();
    Ok(files)
}

/// Exige PCM entero de 16 bits, mono, 16 kHz y al menos una muestra. No convierte nada.
fn check_spec(spec: hound::WavSpec, duration: u32) -> Result<(), String> {
    if spec.sample_rate != SAMPLE_RATE
        || spec.channels != 1
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
    {
        return Err(format!(
            "formato no admitido ({} Hz, {} canales, {} bits, {:?}); \
             hace falta WAV PCM de 16 bits, mono, 16000 Hz",
            spec.sample_rate, spec.channels, spec.bits_per_sample, spec.sample_format
        ));
    }
    if duration == 0 {
        return Err("el WAV está vacío".into());
    }
    Ok(())
}

fn open_wav(path: &Path) -> Result<hound::WavReader<BufReader<File>>, String> {
    let reader = hound::WavReader::open(path)
        .map_err(|e| format!("{}: no es un WAV legible: {e}", path.display()))?;
    check_spec(reader.spec(), reader.duration()).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(reader)
}

fn process_cpu_secs() -> Result<f64, String> {
    let stat = fs::read_to_string("/proc/self/stat")
        .map_err(|e| format!("no se pudo leer /proc/self/stat: {e}"))?;
    parse_cpu_secs(&stat, CLK_TCK)
}

/// Candidato rustpotter: palabra de referencia (MFCC + DTW) creada con los WAV de entrenamiento.
struct RustpotterDetector {
    inner: Rustpotter,
    /// rustpotter pide tramas de 30 ms (480 muestras); se acumula lo que sobra de las de 32 ms.
    pending: Vec<f32>,
    frame_len: usize,
}

impl RustpotterDetector {
    fn new(training: &[PathBuf], threshold: f32) -> Result<Self, String> {
        if !TRAINING_RANGE.contains(&training.len()) {
            eprintln!(
                "aviso: {} muestras de entrenamiento; rustpotter recomienda de 3 a 8",
                training.len()
            );
        }
        let mut paths = Vec::with_capacity(training.len());
        for path in training {
            open_wav(path)?;
            let utf8 = path
                .to_str()
                .ok_or(format!("ruta no UTF-8: {}", path.display()))?;
            paths.push(utf8.to_owned());
        }
        eprintln!("rustpotter: palabra creada con {} muestras", paths.len());
        let wakeword =
            WakewordRef::new_from_sample_files("dayana".into(), None, None, paths, MFCC_SIZE)?;
        let mut config = RustpotterConfig::default();
        config.detector.threshold = threshold;
        let mut inner = Rustpotter::new(&config)?;
        inner.add_wakeword_ref("dayana", wakeword)?;
        let frame_len = inner.get_samples_per_frame();
        Ok(Self {
            inner,
            pending: Vec::with_capacity(frame_len + FRAME_SAMPLES),
            frame_len,
        })
    }
}

impl WakeDetector for RustpotterDetector {
    fn feed(&mut self, frame: &[f32]) -> bool {
        debug_assert_eq!(frame.len(), FRAME_SAMPLES, "contrato de WakeDetector::feed");
        self.pending.extend_from_slice(frame);
        let mut detected = false;
        while self.pending.len() >= self.frame_len {
            let chunk: Vec<f32> = self.pending.drain(..self.frame_len).collect();
            detected |= self.inner.process_samples(chunk).is_some();
        }
        detected
    }

    fn reset(&mut self) {
        self.inner.reset();
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str =
        "Name:\twake_bench\nVmPeak:\t  120000 kB\nVmHWM:    51200 kB\nVmRSS:\t   40000 kB\n";
    // utime=250, stime=50 (campos 14 y 15); comm con espacios y paréntesis.
    const STAT: &str =
        "1234 (wake (bench) x) S 1 2 3 0 -1 4194304 100 0 0 0 250 50 0 0 20 0 1 0 5000 1000 200";

    fn casi(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn vmhwm_51200_kb_son_50_mb() {
        assert!(casi(parse_vmhwm_mb(STATUS).unwrap(), 50.0));
    }

    #[test]
    fn vmhwm_ausente_es_error_no_cero() {
        assert!(parse_vmhwm_mb("Name:\tx\nVmRSS:\t 100 kB\n").is_err());
    }

    #[test]
    fn vmhwm_no_numerico_es_error() {
        assert!(parse_vmhwm_mb("VmHWM:\t abc kB\n").is_err());
    }

    #[test]
    fn vmhwm_no_se_confunde_con_vmrss() {
        // Solo VmRSS con valor: no debe usarse como sustituto.
        assert!(parse_vmhwm_mb("VmRSS:\t 51200 kB\n").is_err());
    }

    #[test]
    fn deteccion_27_de_30_es_90_por_ciento() {
        assert!(casi(detection_rate_pct(27, 30).unwrap(), 90.0));
    }

    #[test]
    fn deteccion_sin_grabaciones_es_error() {
        assert!(detection_rate_pct(0, 0).is_err());
    }

    #[test]
    fn falsas_3_en_media_hora_son_6_por_hora() {
        assert!(casi(false_per_hour(3, 0.5).unwrap(), 6.0));
    }

    #[test]
    fn falsas_con_cero_horas_o_invalidas_son_error() {
        assert!(false_per_hour(3, 0.0).is_err());
        assert!(false_per_hour(3, -1.0).is_err());
        assert!(false_per_hour(3, f64::NAN).is_err());
    }

    #[test]
    fn cpu_por_hora_de_audio() {
        // 30 s de CPU en 0,5 h de audio -> 60 s/h.
        assert!(casi(cpu_secs_per_audio_hour(30.0, 0.5).unwrap(), 60.0));
        assert!(cpu_secs_per_audio_hour(30.0, 0.0).is_err());
    }

    #[test]
    fn stat_suma_utime_y_stime_con_comm_con_espacios() {
        // (250 + 50) ticks / 100 = 3,0 s
        assert!(casi(parse_cpu_secs(STAT, 100).unwrap(), 3.0));
    }

    #[test]
    fn stat_mal_formada_es_error() {
        assert!(parse_cpu_secs("1234 (x) S 1 2", 100).is_err());
        assert!(parse_cpu_secs("basura sin parentesis", 100).is_err());
        assert!(parse_cpu_secs("", 100).is_err());
    }

    #[test]
    fn stat_con_ticks_cero_es_error() {
        assert!(parse_cpu_secs(STAT, 0).is_err());
    }

    fn spec(
        sample_rate: u32,
        channels: u16,
        bits: u16,
        format: hound::SampleFormat,
    ) -> hound::WavSpec {
        hound::WavSpec {
            channels,
            sample_rate,
            bits_per_sample: bits,
            sample_format: format,
        }
    }

    #[test]
    fn wav_16_khz_mono_pcm_16_vale() {
        assert!(check_spec(spec(16_000, 1, 16, hound::SampleFormat::Int), 1).is_ok());
    }

    #[test]
    fn wav_con_otro_formato_o_vacio_es_error() {
        use hound::SampleFormat::{Float, Int};
        for (bad, duration) in [
            (spec(44_100, 1, 16, Int), 1),
            (spec(16_000, 2, 16, Int), 1),
            (spec(16_000, 1, 8, Int), 1),
            (spec(16_000, 1, 24, Int), 1),
            (spec(16_000, 1, 32, Float), 1),
            (spec(16_000, 1, 16, Int), 0),
        ] {
            assert!(
                check_spec(bad, duration).is_err(),
                "{bad:?}, duración {duration}"
            );
        }
    }

    fn totals() -> Totals {
        Totals {
            files: 2,
            files_hit: 1,
            activations: 3,
            real_samples: u64::from(SAMPLE_RATE) * 3600,
            fed_samples: u64::from(SAMPLE_RATE) * 3602,
        }
    }

    #[test]
    fn celda_de_carpeta_omitida_lleva_el_motivo() {
        let omitted: Measured = Err("no hay .wav directos en ambiente/".into());
        let text = cell(&omitted, |_| Ok("no debe usarse".into()));
        assert_eq!(text, "omitida (no hay .wav directos en ambiente/)");
    }

    #[test]
    fn celda_con_calculo_fallido_lleva_el_motivo() {
        let text = cell(
            &Ok(totals()),
            |_| Err("horas de audio no válidas: 0".into()),
        );
        assert_eq!(text, "omitida (horas de audio no válidas: 0)");
    }

    #[test]
    fn celda_medida_lleva_el_texto() {
        let text = cell(&Ok(totals()), |t| {
            Ok(format!("{} activaciones", t.activations))
        });
        assert_eq!(text, "3 activaciones");
    }

    #[test]
    fn cpu_insignificante_se_omite() {
        assert_eq!(
            cell_text(cpu_text(0.05, 1.0)),
            "omitida (CPU insignificante)"
        );
        assert_eq!(cpu_text(30.0, 0.5).unwrap(), "60.0 (30.0 s en 0.500 h)");
        assert_eq!(cpu_text(0.0, -0.0).unwrap_err(), "sin audio alimentado");
    }

    #[test]
    fn ambiente_corto_se_marca_pocas_horas() {
        assert!(
            false_per_hour_text(0, 0.2)
                .unwrap()
                .starts_with("POCAS HORAS (0.200 h)")
        );
        assert_eq!(false_per_hour_text(3, 0.5).unwrap(), "6.00 (3 en 0.500 h)");
    }

    fn args(list: &[&str]) -> Result<Args, String> {
        parse_args(list.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn argumentos_carpeta_umbral_y_parcial() {
        let a = args(&["datos", "--umbral", "0.4", "--parcial"]).unwrap();
        assert_eq!(a.folder, PathBuf::from("datos"));
        assert!(casi(f64::from(a.threshold), f64::from(0.4f32)));
        assert!(a.partial);
        let d = args(&["datos"]).unwrap();
        assert!(!d.partial && casi(f64::from(d.threshold), f64::from(DEFAULT_THRESHOLD)));
    }

    #[test]
    fn argumentos_invalidos_son_error() {
        assert!(args(&[]).is_err());
        assert!(args(&["datos", "--umbral", "2"]).is_err());
        assert!(args(&["datos", "--umbral"]).is_err());
        assert!(args(&["datos", "--candidate", "sherpa"]).is_err());
        assert!(args(&["datos", "otra"]).is_err());
    }

    /// Detector de prueba: anota el tamaño de cada trama y detecta en las tramas indicadas.
    struct Recorder {
        frame_lens: Vec<usize>,
        detect_at: Vec<usize>,
        resets: u32,
    }

    impl WakeDetector for Recorder {
        fn feed(&mut self, frame: &[f32]) -> bool {
            self.frame_lens.push(frame.len());
            self.detect_at.contains(&(self.frame_lens.len() - 1))
        }

        fn reset(&mut self) {
            self.resets += 1;
        }
    }

    fn recorder(detect_at: &[usize]) -> Recorder {
        Recorder {
            frame_lens: Vec::new(),
            detect_at: detect_at.to_vec(),
            resets: 0,
        }
    }

    fn silence(n: usize) -> impl Iterator<Item = Result<i16, String>> {
        std::iter::repeat_n(Ok(0i16), n)
    }

    #[test]
    fn run_file_pasa_siempre_tramas_enteras_incluida_la_ultima_rellenada() {
        let mut det = recorder(&[]);
        let t = feed_samples(&mut det, silence(1000)).unwrap();
        // 1000 muestras = 1 trama entera + 1 rellenada, y después la cola de silencio.
        assert_eq!(det.frame_lens.len(), 2 + TAIL_FRAMES);
        assert!(det.frame_lens.iter().all(|&n| n == FRAME_SAMPLES));
        assert_eq!(det.resets, 1);
        assert_eq!(t.fed_samples, ((2 + TAIL_FRAMES) * FRAME_SAMPLES) as u64);
    }

    #[test]
    fn las_horas_de_audio_no_incluyen_relleno_ni_cola() {
        let mut det = recorder(&[]);
        let t = feed_samples(&mut det, silence(1000)).unwrap();
        assert_eq!(t.real_samples, 1000);
        assert!(casi(t.hours(), 1000.0 / 16_000.0 / 3600.0));
        assert!(t.fed_hours() > t.hours());
        let mut total = Totals::default();
        total.add(&t);
        total.add(&t);
        assert_eq!(total.real_samples, 2000);
    }

    #[test]
    fn detecciones_seguidas_de_un_archivo_son_una_activacion() {
        // Tramas 0, 1 y 2 detectan (< 2 s): una activación y el archivo cuenta como acertado.
        let mut det = recorder(&[0, 1, 2]);
        let t = feed_samples(&mut det, silence(3 * FRAME_SAMPLES)).unwrap();
        assert_eq!((t.activations, t.files_hit), (1, 1));
    }

    #[test]
    fn error_de_lectura_del_wav_se_propaga() {
        let mut det = recorder(&[]);
        let samples = silence(10).chain(std::iter::once(Err("roto".to_string())));
        assert_eq!(feed_samples(&mut det, samples).unwrap_err(), "roto");
    }

    #[test]
    fn copia_de_entrenamiento_en_positivos_se_detecta_por_contenido() {
        let a: &[u8] = b"RIFF-dayana-1";
        let b: &[u8] = b"RIFF-dayana-2"; // mismo tamaño, otro contenido
        let c: &[u8] = b"RIFF-otra";
        let training = [fingerprint(a).unwrap()];
        let positives = [
            fingerprint(b).unwrap(),
            fingerprint(a).unwrap(),
            fingerprint(c).unwrap(),
        ];
        assert_eq!(training_copies(&training, &positives), [false, true, false]);
    }

    #[test]
    fn la_huella_no_depende_de_como_se_lea_por_bloques() {
        let bytes: &[u8] = b"0123456789abcdef";
        let troceado = bytes[..3].chain(&bytes[3..]);
        assert_eq!(fingerprint(bytes).unwrap(), fingerprint(troceado).unwrap());
    }
}
