//! `dayana --record-wake` (#119; RF-02, RF-03): graba las referencias del detector de «Dayana» en
//! `models/wake/`. La captura entra por el mismo `Launcher` que usa la voz; el audio no sale del PC
//! ni va al registro. Las tomas se guardan en memoria y solo se escriben si sale la tanda entera.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use dayana_voice::wake::{
    DEFAULT_WAKE_THRESHOLD, DtwDetector, FRAME_SAMPLES, MAX_REFS, SAMPLE_RATE, check_reference,
    reference_files,
};
use dayana_voice::wav::wav_bytes;

use super::capture::{FrameReader, Launcher, Next, Source};
use super::start::check_user_dir;

/// Tomas si no se pide un número.
pub const DEFAULT_TAKES: usize = 5;
/// Por qué no se graba como administrador (Windows).
pub const ELEVATED: &str = "Las referencias serían de Administradores y la voz no arrancaría: usa \
                            una PowerShell normal, no «como administrador».";

/// Una toma: 2 s.
const TAKE_SAMPLES: usize = 2 * SAMPLE_RATE as usize;
/// Lo que se descarta en cada número de la cuenta atrás: la cuenta la marca el propio audio.
const SECOND_SAMPLES: usize = SAMPLE_RATE as usize;
const ATTEMPTS: u32 = 3;
/// `MAX_EMPTY_WAITS` esperas seguidas sin nada (5 s) dan el micrófono por mudo.
const READ_WAIT: Duration = Duration::from_millis(500);
const MAX_EMPTY_WAITS: u32 = 10;
// shortcut: umbrales fijos de silencio (-40 dBFS de pico) y de saturación (0,5 % de la toma a fondo
// de escala); ajustarlos si en el PC se rechazan tomas buenas.
const MIN_PEAK: f32 = 0.01;
const FULL_SCALE: f32 = 0.99;
const MAX_CLIPPED: usize = TAKE_SAMPLES / 200;

/// Graba `takes` tomas de 2 s con la fuente de `open` y las guarda en `models_dir/wake/`, sin
/// sobrescribir nada y sin pasar de `MAX_REFS`. Lo que hay que decir va a `out`. El error no lleva
/// rutas.
pub fn record_wake(
    models_dir: &Path,
    takes: usize,
    open: &mut Launcher,
    out: &mut dyn Write,
) -> Result<(), String> {
    let wake = models_dir.join("wake");
    for (dir, name) in [(models_dir, "models"), (wake.as_path(), "models/wake")] {
        private_dir(dir)
            .and_then(|()| check_user_dir(dir))
            .map_err(|e| format!("la carpeta {name} no se puede usar: {e}"))?;
    }
    // Antes de abrir el micrófono: que no se grabe una tanda que no cabe.
    free_targets(&wake, takes)?;
    say(
        out,
        &format!("Tomas de 2 s a grabar: {takes}. El audio no sale de este equipo."),
    )?;
    let mut wavs = Vec::with_capacity(takes);
    for take in 1..=takes {
        wavs.push(record_take(take, takes, open, out)?);
    }
    let targets = free_targets(&wake, takes)?;
    publish_all(&wake, &wavs, &targets, out)?;
    let total = DtwDetector::load(&wake, DEFAULT_WAKE_THRESHOLD)
        .map_err(|e| {
            format!(
                "las tomas nuevas se han guardado, pero el detector no carga la carpeta \
                 models/wake: {e}"
            )
        })?
        .refs_len();
    say(
        out,
        &format!(
            "Tomas guardadas: {takes}. Referencias en total: {total}. Reinicia Dayana para que las \
             use."
        ),
    )
}

/// Una línea, ya a la vista: la cuenta atrás no puede quedarse en un búfer.
fn say(out: &mut dyn Write, line: &str) -> Result<(), String> {
    writeln!(out, "{line}")
        .and_then(|()| out.flush())
        .map_err(|e| format!("no se pudo escribir en la consola: {e}"))
}

/// El WAV de una toma válida, con hasta `ATTEMPTS` intentos.
fn record_take(
    take: usize,
    takes: usize,
    open: &mut Launcher,
    out: &mut dyn Write,
) -> Result<Vec<u8>, String> {
    for attempt in 1..=ATTEMPTS {
        say(
            out,
            &format!("Toma {take} de {takes} (intento {attempt} de {ATTEMPTS})."),
        )?;
        match check_take(&capture(open, out)?) {
            Ok(wav) => {
                say(out, "Toma correcta.")?;
                return Ok(wav);
            }
            Err(why) => say(out, &format!("La toma no vale: {why}."))?,
        }
    }
    Err(format!(
        "la toma {take} no salió en {ATTEMPTS} intentos; no se ha guardado nada de esta tanda"
    ))
}

/// Abre el micrófono, cuenta «3, 2, 1» y devuelve los 2 s siguientes.
fn capture(open: &mut Launcher, out: &mut dyn Write) -> Result<Vec<f32>, String> {
    let source = open().map_err(|e| format!("no se pudo abrir el micrófono: {e}"))?;
    let mut reader = FrameReader::new(source);
    for count in ["3", "2", "1"] {
        say(out, count)?;
        read_samples(&mut reader, SECOND_SAMPLES)?;
    }
    say(out, "di \"Dayana\"")?;
    read_samples(&mut reader, TAKE_SAMPLES)
}

fn read_samples(
    reader: &mut FrameReader<Box<dyn Source>>,
    wanted: usize,
) -> Result<Vec<f32>, String> {
    let failed = |e: io::Error| format!("falló la captura del micrófono: {e}");
    let mut samples = Vec::with_capacity(wanted + FRAME_SAMPLES);
    let mut empty = 0;
    while samples.len() < wanted {
        match reader.inner.wait_readable(READ_WAIT) {
            Ok(true) => match reader.next_frame().map_err(failed)? {
                Next::Frame(frame) => {
                    samples.extend(frame);
                    empty = 0;
                }
                Next::Pending => {}
                Next::Eof => return Err("la captura del micrófono se cerró".into()),
            },
            Ok(false) => {
                empty += 1;
                if empty >= MAX_EMPTY_WAITS {
                    return Err("el micrófono no da audio".into());
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(failed(e)),
        }
    }
    samples.truncate(wanted);
    Ok(samples)
}

/// Ni silencio ni saturada, y aceptada por el mismo criterio con el que carga el detector.
fn check_take(samples: &[f32]) -> Result<Vec<u8>, String> {
    if samples.iter().all(|x| x.abs() < MIN_PEAK) {
        return Err(
            "solo se oye silencio; acércate al micrófono, sube su volumen o revisa que no esté \
             silenciado"
                .into(),
        );
    }
    if samples.iter().filter(|x| x.abs() >= FULL_SCALE).count() > MAX_CLIPPED {
        return Err("está saturada; aléjate del micrófono o baja su volumen".into());
    }
    let wav = wav_bytes(samples, SAMPLE_RATE).ok_or("no cabe en un WAV")?;
    check_reference(&wav)?;
    Ok(wav)
}

/// `takes` nombres `dayana_<k>.wav` libres en `wake`; error si con ellos se pasaría de `MAX_REFS`.
fn free_targets(wake: &Path, takes: usize) -> Result<Vec<PathBuf>, String> {
    let failed = |e: io::Error| format!("no se pudo mirar la carpeta models/wake: {e}");
    let have = reference_files(wake).map_err(failed)?.len();
    if have + takes > MAX_REFS {
        return Err(format!(
            "referencias que ya hay en models/wake: {have}; se admiten {MAX_REFS}, así que caben \
             {}. Pide menos tomas (--record-wake N) o borra alguna",
            MAX_REFS.saturating_sub(have)
        ));
    }
    let mut targets = Vec::with_capacity(takes);
    let mut k = 0u32;
    while targets.len() < takes {
        k += 1;
        let path = wake.join(format!("dayana_{k}.wav"));
        match path.symlink_metadata() {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => targets.push(path),
            Err(e) => return Err(failed(e)),
        }
    }
    Ok(targets)
}

/// Escribe cada WAV en su destino; si uno falla, borra los ya escritos de la tanda.
// shortcut: un Ctrl+C justo mientras se escribe puede dejar media tanda (cada archivo, entero);
// son milisegundos.
fn publish_all(
    dir: &Path,
    wavs: &[Vec<u8>],
    targets: &[PathBuf],
    out: &mut dyn Write,
) -> Result<(), String> {
    let mut leftover = false;
    for (done, (wav, target)) in wavs.iter().zip(targets).enumerate() {
        if let Err(e) = publish(dir, wav, target, &mut leftover) {
            let stuck = targets[..done]
                .iter()
                .filter(|p| fs::remove_file(p).is_err())
                .count();
            let rest = if stuck == 0 && !leftover {
                "no queda ningún archivo de esta tanda".to_owned()
            } else {
                format!(
                    "quedan archivos de esta tanda en models/wake: bórralos a mano ({stuck} .wav)"
                )
            };
            return Err(format!(
                "no se pudieron guardar las referencias: {e}; {rest}"
            ));
        }
    }
    if leftover {
        say(
            out,
            "Aviso: quedó un archivo .tmp en models/wake; se puede borrar.",
        )?;
    }
    Ok(())
}

/// Temporal privado, volcado a disco y puesto en `target` sin sobrescribir.
fn publish(dir: &Path, wav: &[u8], target: &Path, leftover: &mut bool) -> io::Result<()> {
    let (mut file, tmp) = create_temp(dir)?;
    let written = file.write_all(wav).and_then(|()| file.sync_all());
    drop(file);
    // `hard_link` falla si `target` existe; `rename` lo sustituiría.
    let published = written.and_then(|()| fs::hard_link(&tmp, target));
    if fs::remove_file(&tmp).is_err() {
        *leftover = true;
    }
    published
}

#[cfg(unix)]
fn private_dir(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| e.to_string())
}

/// Crea la carpeta del usuario con DACL privada; una que ya existe no se toca, solo se comprueba.
#[cfg(windows)]
fn private_dir(path: &Path) -> Result<(), String> {
    dayana_win32::create_private_dir(path).map_err(|e| super::verified::d95_reason(&e))
}

#[cfg(unix)]
fn create_temp(dir: &Path) -> io::Result<(File, PathBuf)> {
    use std::os::unix::fs::OpenOptionsExt;
    // Solo hay un temporal a la vez en cada proceso.
    let path = dir.join(format!(".toma-{}.tmp", std::process::id()));
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    Ok((file, path))
}

#[cfg(windows)]
fn create_temp(dir: &Path) -> io::Result<(File, PathBuf)> {
    dayana_win32::create_private_file(&dayana_win32::final_path(dir)?)
}

#[cfg(test)]
#[path = "record_wake_tests.rs"]
mod tests;
