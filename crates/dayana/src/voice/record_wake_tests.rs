//! Pruebas de `record_wake` con un doble de la captura: sin micrófono, sin esperas y en una carpeta
//! temporal.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Cursor, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use dayana_voice::wake::{DEFAULT_WAKE_THRESHOLD, DtwDetector, FRAME_SAMPLES, SAMPLE_RATE};

use super::*;
use crate::voice::capture::Source;

struct Bytes(Cursor<Vec<u8>>);

impl Read for Bytes {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Source for Bytes {
    fn wait_readable(&mut self, _: Duration) -> io::Result<bool> {
        Ok(true)
    }
}

/// Un micrófono abierto que nunca manda nada.
struct Mute;

impl Read for Mute {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::WouldBlock.into())
    }
}

impl Source for Mute {
    fn wait_readable(&mut self, _: Duration) -> io::Result<bool> {
        Ok(false)
    }
}

fn silence(secs: f64) -> Vec<f32> {
    vec![0.0; (secs * f64::from(SAMPLE_RATE)) as usize]
}

/// Barrido de tonos: la «palabra» sintética.
fn chirp(secs: f64, amp: f32) -> Vec<f32> {
    let n = (secs * f64::from(SAMPLE_RATE)) as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 / f64::from(SAMPLE_RATE);
            let phase = std::f64::consts::TAU * (300.0 * t + 2700.0 * t * t / (2.0 * secs));
            amp * phase.sin() as f32
        })
        .collect()
}

fn good() -> Vec<f32> {
    [silence(0.4), chirp(0.8, 0.5), silence(0.8)].concat()
}

fn saturated() -> Vec<f32> {
    good().iter().map(|x| (x * 10.0).clamp(-1.0, 1.0)).collect()
}

/// Cada apertura entrega la cuenta atrás (3 s, con ruido que no debe guardarse) y la toma siguiente.
fn mic(takes: Vec<Vec<f32>>) -> (Launcher, Arc<AtomicUsize>) {
    let opened = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&opened);
    let mut takes = VecDeque::from(takes);
    let launcher: Launcher = Box::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        let take = takes
            .pop_front()
            .ok_or_else(|| io::Error::other("sin micrófono"))?;
        let frames_per_second = (SAMPLE_RATE as usize).div_ceil(FRAME_SAMPLES);
        let mut samples = chirp(
            (3 * frames_per_second * FRAME_SAMPLES) as f64 / f64::from(SAMPLE_RATE),
            0.9,
        );
        samples.extend(take);
        samples.extend(silence(0.1));
        let bytes = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        Ok(Box::new(Bytes(Cursor::new(bytes))) as Box<dyn Source>)
    });
    (launcher, opened)
}

fn run(models: &Path, takes: usize, open: &mut Launcher) -> (Result<(), String>, String) {
    let mut out = Vec::new();
    let done = record_wake(models, takes, open, &mut out);
    (done, String::from_utf8(out).expect("utf-8"))
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = match fs::read_dir(dir) {
        Ok(entries) => entries
            .map(|e| {
                e.expect("entrada")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => panic!("{e}"),
    };
    names.sort();
    names
}

fn temp() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tmp");
    let models = dir.path().join("models");
    (dir, models)
}

#[test]
fn una_tanda_buena_queda_cargable_por_el_detector() {
    let (_dir, models) = temp();
    let (mut open, opened) = mic(vec![good(); 5]);
    let (done, out) = run(&models, 5, &mut open);
    done.expect("sale");
    assert_eq!(opened.load(Ordering::SeqCst), 5);
    let wake = models.join("wake");
    assert_eq!(
        names(&wake),
        [
            "dayana_1.wav",
            "dayana_2.wav",
            "dayana_3.wav",
            "dayana_4.wav",
            "dayana_5.wav"
        ]
    );
    let detector = DtwDetector::load(&wake, DEFAULT_WAKE_THRESHOLD).expect("carga");
    assert_eq!(detector.refs_len(), 5);
    // 2 s a 16 kHz mono PCM16, sin la cuenta atrás.
    assert_eq!(
        fs::metadata(wake.join("dayana_1.wav")).expect("meta").len(),
        44 + 64_000
    );
    for needle in [
        "Toma 5 de 5",
        "3\n2\n1\ndi \"Dayana\"",
        "Referencias en total: 5",
        "Reinicia Dayana",
    ] {
        assert!(out.contains(needle), "falta {needle:?} en {out}");
    }
    let shown = models.display().to_string();
    assert!(
        !out.contains(&shown),
        "la ruta no va en los mensajes: {out}"
    );
}

#[cfg(unix)]
#[test]
fn las_carpetas_y_los_archivos_quedan_privados() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, models) = temp();
    run(&models, 1, &mut mic(vec![good()]).0).0.expect("sale");
    let mode = |p: &Path| fs::metadata(p).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode(&models), 0o700);
    assert_eq!(mode(&models.join("wake")), 0o700);
    assert_eq!(mode(&models.join("wake").join("dayana_1.wav")), 0o600);
}

#[test]
fn una_toma_en_silencio_o_saturada_se_dice_y_se_repite() {
    let (_dir, models) = temp();
    let (mut open, opened) = mic(vec![silence(2.0), saturated(), good()]);
    let (done, out) = run(&models, 1, &mut open);
    done.expect("a la tercera");
    assert_eq!(opened.load(Ordering::SeqCst), 3);
    assert!(out.contains("silencio"), "{out}");
    assert!(out.contains("saturada"), "{out}");
    assert_eq!(names(&models.join("wake")), ["dayana_1.wav"]);
}

#[test]
fn una_toma_que_el_detector_no_cargaria_se_repite() {
    let (_dir, models) = temp();
    // Con al menos un 10 % de silencio: si no, el recorte lo toma todo por ruido.
    let long = [silence(0.2), chirp(1.6, 0.5), silence(0.2)].concat();
    let (mut open, opened) = mic(vec![long, good()]);
    let (done, out) = run(&models, 1, &mut open);
    done.expect("a la segunda");
    assert_eq!(opened.load(Ordering::SeqCst), 2);
    assert!(out.contains("ventanas"), "{out}");
}

#[test]
fn tres_intentos_fallidos_paran_sin_dejar_nada_de_la_tanda() {
    let (_dir, models) = temp();
    let (mut open, opened) = mic(vec![
        good(),
        silence(2.0),
        silence(2.0),
        silence(2.0),
        good(),
    ]);
    let (done, _) = run(&models, 2, &mut open);
    let e = done.expect_err("para");
    assert!(e.contains("toma 2") && e.contains("3 intentos"), "{e}");
    assert_eq!(opened.load(Ordering::SeqCst), 4);
    assert!(names(&models.join("wake")).is_empty());
}

#[test]
fn nunca_sobrescribe_lo_que_ya_hay() {
    let (_dir, models) = temp();
    run(&models, 1, &mut mic(vec![good()]).0)
        .0
        .expect("la primera");
    let wake = models.join("wake");
    fs::rename(wake.join("dayana_1.wav"), wake.join("dayana_2.wav")).expect("renombrar");
    let before = fs::read(wake.join("dayana_2.wav")).expect("leer");
    let other = [silence(0.6), chirp(0.7, 0.3), silence(0.7)].concat();
    let (done, out) = run(&models, 2, &mut mic(vec![other.clone(), other]).0);
    done.expect("sale");
    assert_eq!(
        names(&wake),
        ["dayana_1.wav", "dayana_2.wav", "dayana_3.wav"]
    );
    assert_eq!(fs::read(wake.join("dayana_2.wav")).expect("leer"), before);
    assert!(out.contains("Referencias en total: 3"), "{out}");
}

#[test]
fn no_pasa_de_ocho_y_lo_dice_antes_de_abrir_el_micro() {
    let (_dir, models) = temp();
    run(&models, 7, &mut mic(vec![good(); 7]).0)
        .0
        .expect("siete");
    let (mut open, opened) = mic(vec![good(); 2]);
    let e = run(&models, 2, &mut open).0.expect_err("serían nueve");
    assert!(e.contains('7') && e.contains('8'), "{e}");
    assert_eq!(opened.load(Ordering::SeqCst), 0);
    assert_eq!(names(&models.join("wake")).len(), 7);
}

#[test]
fn si_el_micro_falla_a_media_tanda_no_queda_nada() {
    let (_dir, models) = temp();
    // El doble solo tiene una toma: la segunda apertura falla.
    let e = run(&models, 2, &mut mic(vec![good()]).0)
        .0
        .expect_err("sin micro");
    assert!(e.contains("micrófono"), "{e}");
    assert!(names(&models.join("wake")).is_empty());
}

#[test]
fn un_micro_mudo_o_que_se_corta_da_error_y_no_se_cuelga() {
    let (_dir, models) = temp();
    let mut mute: Launcher = Box::new(|| Ok(Box::new(Mute) as Box<dyn Source>));
    let e = run(&models, 1, &mut mute).0.expect_err("mudo");
    assert!(e.contains("no da audio"), "{e}");
    let mut cut: Launcher =
        Box::new(|| Ok(Box::new(Bytes(Cursor::new(vec![0; 100]))) as Box<dyn Source>));
    let e = run(&models, 1, &mut cut).0.expect_err("cortado");
    assert!(e.contains("se cerró"), "{e}");
}

#[test]
fn si_una_no_se_puede_guardar_se_borran_las_de_la_tanda() {
    let (_dir, models) = temp();
    private_dir(&models).expect("carpeta");
    let wake = models.join("wake");
    private_dir(&wake).expect("wake");
    let targets = [
        wake.join("dayana_1.wav"),
        wake.join("no-hay").join("dayana_2.wav"),
    ];
    publish_all(
        &wake,
        &[b"a".to_vec(), b"b".to_vec()],
        &targets,
        &mut Vec::new(),
    )
    .expect_err("la segunda no se puede");
    assert!(names(&wake).is_empty(), "{:?}", names(&wake));
    // Sobre un archivo que ya existe tampoco escribe.
    fs::write(&targets[0], b"mio").expect("previo");
    publish_all(&wake, &[b"a".to_vec()], &targets[..1], &mut Vec::new()).expect_err("existe");
    assert_eq!(fs::read(&targets[0]).expect("leer"), b"mio");
    assert_eq!(names(&wake), ["dayana_1.wav"]);
}

#[cfg(unix)]
#[test]
fn una_carpeta_que_otros_pueden_escribir_se_rechaza_sin_abrir_el_micro() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, models) = temp();
    private_dir(&models.join("wake")).expect("carpetas");
    fs::set_permissions(models.join("wake"), fs::Permissions::from_mode(0o777)).expect("chmod");
    let (mut open, opened) = mic(vec![good()]);
    let e = run(&models, 1, &mut open).0.expect_err("insegura");
    assert!(e.contains("wake"), "{e}");
    assert_eq!(opened.load(Ordering::SeqCst), 0);
}

#[test]
fn una_referencia_vieja_mala_se_avisa_sin_borrar_las_nuevas() {
    let (_dir, models) = temp();
    private_dir(&models).expect("carpeta");
    let wake = models.join("wake");
    private_dir(&wake).expect("wake");
    fs::write(wake.join("vieja.wav"), b"rota").expect("vieja");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(wake.join("vieja.wav"), fs::Permissions::from_mode(0o600))
            .expect("chmod");
    }
    let e = run(&models, 1, &mut mic(vec![good()]).0)
        .0
        .expect_err("no carga");
    assert!(e.contains("vieja.wav") && e.contains("guardad"), "{e}");
    assert_eq!(names(&wake), ["dayana_1.wav", "vieja.wav"]);
}
