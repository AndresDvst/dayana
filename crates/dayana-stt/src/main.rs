//! `dayana-stt`: Whisper local en su propio proceso (ADR-21). Lee peticiones de `stt_wire` por
//! stdin y escribe respuestas por stdout; stdout es solo para el protocolo.

mod engine;

use dayana_voice::stt_wire::{self, MAX_TEXT_BYTES, READY, Response, Status, WireError};
use rustix::fs::{FileType, Mode, OFlags};
use std::io::{BufWriter, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Tope del archivo del modelo: `small-q5_1` ocupa 190 MB; más de 1 GiB no es un modelo esperado.
const MAX_MODEL_BYTES: u64 = 1 << 30;
/// Argumentos o modelo inválidos, o carga fallida.
const EXIT_SETUP: u8 = 2;
/// Petición inválida o cortada, o stdout roto: no se puede seguir.
const EXIT_PROTOCOL: u8 = 1;

/// Un segmento transcrito por el motor.
struct Segment {
    text: String,
    no_speech: f32,
}

/// Motor de transcripción. Privado: permite probar el bucle sin modelo.
trait Engine {
    /// El `String` de error no debe contener texto transcrito (se escribe en stderr).
    fn transcribe(&mut self, samples: &[f32]) -> Result<Vec<Segment>, String>;
}

/// `--model <ruta> --threads <1..=4>`, en cualquier orden y sin repetir.
fn parse_args(args: &[String]) -> Result<(PathBuf, usize), String> {
    let (mut model, mut threads) = (None, None);
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        // Un valor que empieza por `--` es otro argumento: `--model --threads 2` no es válido.
        let value = it
            .next()
            .filter(|v| !v.starts_with("--"))
            .ok_or_else(|| format!("falta el valor de {flag}"))?;
        let slot_taken = match flag.as_str() {
            "--model" => model.replace(PathBuf::from(value)).is_some(),
            "--threads" => {
                let n = match value.parse::<usize>() {
                    Ok(n @ 1..=4) => n,
                    _ => return Err("--threads debe ser un número de 1 a 4".into()),
                };
                threads.replace(n).is_some()
            }
            _ => return Err(format!("argumento desconocido: {flag}")),
        };
        if slot_taken {
            return Err(format!("{flag} está repetido"));
        }
    }
    match (model, threads) {
        (Some(m), Some(t)) => Ok((m, t)),
        _ => Err("uso: dayana-stt --model <ruta> --threads <1..=4>".into()),
    }
}

/// Condición 5 de SEC: abre una sola vez sin seguir enlaces y valida el descriptor. Los mensajes
/// llevan solo el nombre del archivo, no la ruta completa.
fn open_model(path: &Path) -> Result<OwnedFd, String> {
    let name = path
        .file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy());
    // NONBLOCK: abrir un FIFO no se queda esperando a un escritor; `fstat` lo rechaza después.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let fd = rustix::fs::open(path, flags, Mode::empty())
        .map_err(|e| format!("no se pudo abrir el modelo «{name}»: {e}"))?;
    let st = rustix::fs::fstat(&fd).map_err(|e| format!("fstat del modelo «{name}»: {e}"))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(format!("el modelo «{name}» no es un archivo regular"));
    }
    if st.st_uid != rustix::process::getuid().as_raw() {
        return Err(format!("el modelo «{name}» no es del usuario"));
    }
    if st.st_mode & 0o022 != 0 {
        return Err(format!(
            "el modelo «{name}» admite escritura de grupo u otros"
        ));
    }
    if u64::try_from(st.st_size).map_or(true, |n| n > MAX_MODEL_BYTES) {
        return Err(format!("el modelo «{name}» pasa de 1 GiB"));
    }
    Ok(fd)
}

fn report(errors: &mut impl Write, msg: &str) {
    if writeln!(errors, "dayana-stt: {msg}")
        .and_then(|()| errors.flush())
        .is_err()
    {
        // stderr es el único canal de diagnóstico: sin él, el código de salida ya informa.
    }
}

fn respond(result: Result<Vec<Segment>, String>, errors: &mut impl Write) -> Response {
    let failed = |errors: &mut _, msg: &str| {
        report(errors, msg);
        Response {
            status: Status::Error,
            no_speech: 1.0,
            text: String::new(),
        }
    };
    match result {
        Ok(segments) => {
            // Con `f32::max`, un NaN se escondería tras otro segmento: se rechaza antes.
            if segments.iter().any(|s| !(0.0..=1.0).contains(&s.no_speech)) {
                return failed(errors, "el motor dio un no_speech fuera de [0, 1]");
            }
            let text: String = segments.iter().map(|s| s.text.as_str()).collect();
            if text.len() > MAX_TEXT_BYTES {
                return failed(
                    errors,
                    &format!("texto demasiado largo ({} bytes)", text.len()),
                );
            }
            Response {
                status: Status::Ok,
                // Sin segmentos no hay voz: 1.0 (decisión fijada por las pruebas).
                no_speech: segments
                    .iter()
                    .map(|s| s.no_speech)
                    .reduce(f32::max)
                    .unwrap_or(1.0),
                text,
            }
        }
        Err(e) => failed(errors, &e),
    }
}

/// Punto de entrada testeable. `args` no incluye el nombre del programa:
/// `--model <ruta> --threads <1..=4>`. Devuelve el código de salida (0 solo con EOF limpio).
///
/// Antes de `load`, abre el modelo con `O_NOFOLLOW | O_CLOEXEC`, comprueba con `fstat` (archivo
/// regular, del uid propio, sin escritura de grupo/otros, <= 1 GiB) y llama a `load` con
/// `/proc/self/fd/<n>`. Escribe `READY` tras cargar y nunca escribe texto transcrito en `errors`.
fn run<E: Engine>(
    args: &[String],
    mut input: impl Read,
    mut output: impl Write,
    mut errors: impl Write,
    load: impl FnOnce(&Path, usize) -> Result<E, String>,
) -> u8 {
    let (model, threads) = match parse_args(args) {
        Ok(v) => v,
        Err(e) => {
            report(&mut errors, &e);
            return EXIT_SETUP;
        }
    };
    let fd = match open_model(&model) {
        Ok(fd) => fd,
        Err(e) => {
            report(&mut errors, &e);
            return EXIT_SETUP;
        }
    };
    // `fd` sigue abierto hasta después de `load`: la ruta apunta siempre al archivo validado.
    let loaded = load(
        Path::new(&format!("/proc/self/fd/{}", fd.as_raw_fd())),
        threads,
    );
    drop(fd);
    let mut engine = match loaded {
        Ok(e) => e,
        Err(e) => {
            report(&mut errors, &e);
            return EXIT_SETUP;
        }
    };
    if let Err(e) = output.write_all(&[READY]).and_then(|()| output.flush()) {
        report(&mut errors, &format!("no se pudo escribir en stdout: {e}"));
        return EXIT_PROTOCOL;
    }
    loop {
        let samples = match stt_wire::read_request(&mut input) {
            Ok(s) => s,
            Err(WireError::Eof) => return 0,
            Err(e) => {
                report(&mut errors, &format!("petición inválida: {e}"));
                return EXIT_PROTOCOL;
            }
        };
        let resp = respond(engine.transcribe(&samples), &mut errors);
        let sent = stt_wire::write_response(&mut output, &resp)
            .and_then(|()| output.flush().map_err(WireError::Io));
        if let Err(e) = sent {
            report(&mut errors, &format!("no se pudo enviar la respuesta: {e}"));
            return EXIT_PROTOCOL;
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `StdinLock` ya lleva búfer; `BufWriter` junta cada respuesta en un solo `write` (con `flush`).
    let code = run(
        &args,
        std::io::stdin().lock(),
        BufWriter::new(std::io::stdout().lock()),
        std::io::stderr().lock(),
        engine::load_whisper,
    );
    ExitCode::from(code)
}

#[cfg(test)]
mod tests;
