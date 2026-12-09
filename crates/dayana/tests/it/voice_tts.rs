#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F3-U05: `sentences`, `pw_play` y `PiperSpeaker` con un piper y un `pw-play` falsos en `sh`
//! (RF-02.3, RF-08.1, CC-01.3, CC-10.3, ADR-04, R-8, R-24). Sin audio ni red: el piper real y
//! `pw-play` real solo entran en las pruebas `#[ignore]` del final.

use crate::common;

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::fake_voice::{FakeSpeaker, SpeakerCall};
use common::proc::{pids_with_arg, stat_state, wait_until};
use dayana::daemon::VoiceSample;
use dayana::policy::blacklist::SYSTEM_PATH;
use dayana::voice::tts::{
    Cue, MAX_SENTENCE_CHARS, PLAY_TIMEOUT, PiperConfig, PiperSpeaker, SpeakEvent, Speaker,
    TtsError, pw_play, sentences,
};
use tempfile::TempDir;
use tokio::sync::mpsc::Receiver;
use tracing_subscriber::fmt::MakeWriter;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

const SLEEP: &str = "/usr/bin/sleep";
const CAT: &str = "/usr/bin/cat";

// ====================================================================================
// sentences (pura)
// ====================================================================================

#[test]
fn dos_frases_con_pregunta_y_punto() {
    let s = sentences("¿Qué hora es? Son las 3.");
    assert_eq!(s.len(), 2, "{s:?}");
    assert!(s[0].contains("Qué hora es"), "{s:?}");
    assert!(s[1].contains("Son las 3"), "{s:?}");
}

#[test]
fn parte_por_cada_signo_de_fin_y_por_saltos_de_linea() {
    for (text, n) in [
        ("Hola. Adiós.", 2),
        ("¡Hola! ¿Qué tal? Bien.", 3),
        ("Uno… dos… tres", 3),
        ("uno\ndos\r\ntres", 3),
        ("sin signo final", 1),
        ("Una sola frase.", 1),
    ] {
        let s = sentences(text);
        assert_eq!(s.len(), n, "{text:?} -> {s:?}");
    }
}

#[test]
fn el_markdown_desaparece() {
    let s = sentences("# Título\n**Hola** `ls -la` mundo");
    let joined = s.join(" ");
    for c in ['*', '#', '`'] {
        assert!(!joined.contains(c), "queda {c:?}: {s:?}");
    }
    for word in ["Título", "Hola", "ls -la", "mundo"] {
        assert!(joined.contains(word), "falta {word:?}: {s:?}");
    }
}

#[test]
fn lo_inseguro_desaparece() {
    let s = sentences("Ho\u{200B}la \u{202E}mundo\u{0007}.");
    for f in &s {
        assert!(!f.chars().any(dayana_common::is_unsafe_char), "{f:?}");
    }
    assert!(!s.is_empty());
}

#[test]
fn sin_texto_no_hay_frases() {
    for text in [
        "", "   ", "\n\n", " \t\r\n ", "...", "?!…", "***", "# `` #", "\u{200B}",
    ] {
        assert!(
            sentences(text).is_empty(),
            "{text:?} -> {:?}",
            sentences(text)
        );
    }
}

#[test]
fn ninguna_frase_esta_vacia_ni_lleva_salto_de_linea() {
    let text = "uno\ndos\r\n\r\ntres\u{2028}cuatro\u{85}cinco\n\n\n. . .\n¿seis?\n";
    let s = sentences(text);
    assert!(s.len() >= 5, "{s:?}");
    for f in &s {
        assert!(!f.trim().is_empty(), "frase vacía en {s:?}");
        assert!(
            !f.contains(['\n', '\r', '\u{2028}', '\u{2029}', '\u{85}']),
            "salto de línea en {f:?}"
        );
    }
}

#[test]
fn una_frase_de_2000_caracteres_se_parte_sin_cortar_palabras() {
    let text = "palabra ".repeat(250); // 2000 caracteres
    assert_eq!(text.len(), 2000);
    let s = sentences(&text);
    assert!(s.len() >= 2000 / MAX_SENTENCE_CHARS, "{} frases", s.len());
    for f in &s {
        assert!(
            f.chars().count() <= MAX_SENTENCE_CHARS,
            "{} caracteres",
            f.len()
        );
    }
    let words: Vec<&str> = s.iter().flat_map(|f| f.split_whitespace()).collect();
    assert_eq!(words.len(), 250);
    assert!(
        words.iter().all(|w| *w == "palabra"),
        "se cortó una palabra"
    );
}

#[test]
fn una_palabra_enorme_sin_espacios_tambien_se_parte() {
    let text = "ñ".repeat(2000);
    let s = sentences(&text);
    assert!(s.len() >= 2);
    for f in &s {
        assert!(f.chars().count() <= MAX_SENTENCE_CHARS);
    }
    assert_eq!(s.concat(), text, "no se pierde nada");
}

// ====================================================================================
// pw_play (pura)
// ====================================================================================

struct Env {
    dir: TempDir,
}

impl Env {
    fn new() -> Env {
        Env {
            dir: tempfile::tempdir().expect("tmp"),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Escribe `name` como script ejecutable. Va por `rename`, y lo escribe otro proceso (`sh`): así
    /// no hay `ETXTBSY` (ver `tests/voice_stt.rs`).
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let tmp = self.path(&format!("{name}.tmp"));
        // Un `sh` de corta vida que se espera aquí mismo: ningún `sweep` corre en estas pruebas.
        #[allow(clippy::disallowed_methods)]
        let status = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "printf '%s\\n' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
            ])
            .arg(format!("#!/bin/sh\n{body}"))
            .arg(&tmp)
            .status()
            .expect("lanzar sh");
        assert!(status.success(), "escribir script: {status}");
        let dest = self.path(name);
        fs::rename(&tmp, &dest).expect("rename");
        dest
    }
}

#[test]
fn pw_play_se_busca_solo_en_las_carpetas_dadas() {
    let env = Env::new();
    let (a, b) = (env.path("a"), env.path("b"));
    fs::create_dir_all(&a).expect("a");
    fs::create_dir_all(&b).expect("b");
    // en `a`: una carpeta llamada pw-play y un archivo sin permiso de ejecución
    fs::create_dir(a.join("pw-play")).expect("carpeta");
    let wav = env.path("x.wav");
    let rt = OsString::from("/run/user/1000");
    let home = OsString::from("/home/u");
    let e = pw_play(&[a.clone(), b.clone()], &rt, &home, &wav).expect_err("no hay ejecutable");
    assert_eq!(e.kind(), io::ErrorKind::NotFound);
    fs::remove_dir(a.join("pw-play")).expect("quitar");
    fs::write(a.join("pw-play"), "#!/bin/sh\n").expect("sin permiso");
    assert!(pw_play(&[a.clone(), b.clone()], &rt, &home, &wav).is_err());
    let good = env.script("b/pw-play", "exit 0");
    let cmd = pw_play(&[a, b], &rt, &home, &wav).expect("ahora sí");
    assert_eq!(cmd.program, good);
    // sin carpetas no se mira el PATH del proceso, aunque haya un pw-play real
    assert!(pw_play(&[], &rt, &home, &wav).is_err());
}

#[test]
fn pw_play_argv_y_entorno_exactos() {
    let env = Env::new();
    fs::create_dir_all(env.path("bin")).expect("bin");
    env.script("bin/pw-play", "exit 0");
    let wav = env.path("tts/3.wav");
    let cmd = pw_play(
        &[env.path("bin")],
        &OsString::from("/run/user/1000"),
        &OsString::from("/home/u"),
        &wav,
    )
    .expect("orden");
    assert_eq!(cmd.args, vec![wav.into_os_string()]);
    let mut vars = cmd.env.clone();
    vars.sort();
    assert_eq!(
        vars,
        vec![
            (OsString::from("HOME"), OsString::from("/home/u")),
            (
                OsString::from("XDG_RUNTIME_DIR"),
                OsString::from("/run/user/1000")
            ),
        ]
    );
}

// ====================================================================================
// Montaje con piper y pw-play falsos
// ====================================================================================

const RUNTIME: &str = "/run/user/4242";
const HOME: &str = "/home/prueba";

struct Rig {
    env: Env,
    /// Carpeta de trabajo; la crea el hablante si falta.
    dir: PathBuf,
}

impl Rig {
    fn new() -> Rig {
        let env = Env::new();
        // La carpeta del piper falso, como la de uno instalado: sin escritura ajena (SEC M2), aunque
        // el umask de la máquina deje `TempDir` en 0775.
        fs::set_permissions(env.dir.path(), fs::Permissions::from_mode(0o700)).expect("modo");
        fs::create_dir_all(env.path("bin")).expect("bin");
        let dir = env.path("tts");
        Rig { env, dir }
    }

    fn p(&self, name: &str) -> PathBuf {
        self.env.path(name)
    }

    /// Un piper que, por cada línea de stdin, la anota en `said`, crea `<carpeta>/<n>.wav` y escribe
    /// su ruta. `extra` va al principio del script. La carpeta le llega como 4.º argumento (R-8).
    fn piper(&self, extra: &str) -> &Rig {
        let launches = self.p("launches");
        let said = self.p("said");
        self.env.script(
            "piper",
            &format!(
                "echo x >> '{launches}'\n{extra}\ndir=\"$4\"\nn=0\nwhile IFS= read -r line; do\n  n=$((n+1))\n  printf '%s\\n' \"$line\" >> '{said}'\n  f=\"$dir/$n.wav\"\n  printf RIFF > \"$f\"\n  printf '%s\\n' \"$f\"\ndone",
                launches = launches.display(),
                said = said.display()
            ),
        );
        self
    }

    /// Un `pw-play` que anota lo que reproduce, detecta solapes y comprueba que el WAV existe.
    fn pw_play(&self, extra: &str) -> &Rig {
        let (lock, played, overlap, missing) = (
            self.p("lock"),
            self.p("played"),
            self.p("overlap"),
            self.p("missing"),
        );
        self.env.script(
            "bin/pw-play",
            &format!(
                "{extra}\n[ -f \"$1\" ] || echo \"$1\" >> '{missing}'\n/usr/bin/mkdir '{lock}' 2>/dev/null || echo x >> '{overlap}'\necho \"$1\" >> '{played}'\n{SLEEP} 0.1\nrmdir '{lock}' 2>/dev/null\nexit 0",
                lock = lock.display(),
                played = played.display(),
                overlap = overlap.display(),
                missing = missing.display(),
            ),
        );
        self
    }

    fn config(&self) -> PiperConfig {
        PiperConfig {
            piper: self.p("piper"),
            voice: self.p("voz.onnx"),
            dir: self.dir.clone(),
            play_dirs: vec![self.p("bin")],
            runtime_dir: OsString::from(RUNTIME),
            home: OsString::from(HOME),
            play_timeout: PLAY_TIMEOUT,
            length_scale: None,
            noise_scale: None,
            noise_w: None,
        }
    }

    fn speaker(&self) -> (PiperSpeaker, Receiver<SpeakEvent>) {
        PiperSpeaker::new(self.config())
    }

    fn lines(&self, name: &str) -> Vec<String> {
        fs::read_to_string(self.p(name))
            .map(|s| s.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    fn dir_entries(&self) -> Vec<String> {
        fs::read_dir(&self.dir)
            .map(|d| {
                d.map(|e| {
                    e.expect("entrada")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect()
            })
            .unwrap_or_default()
    }
}

/// Siguiente evento, con un plazo holgado (nunca `sleep` fijo).
async fn next(rx: &mut Receiver<SpeakEvent>) -> SpeakEvent {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("plazo esperando un evento")
        .expect("canal cerrado")
}

/// Eventos hasta el primer fin de tanda, `Done` o `Failed` (incluido).
async fn until_done(rx: &mut Receiver<SpeakEvent>) -> Vec<SpeakEvent> {
    let mut all = Vec::new();
    loop {
        let e = next(rx).await;
        all.push(e);
        if matches!(e, SpeakEvent::Done | SpeakEvent::Failed) {
            return all;
        }
    }
}

fn started(n: usize) -> Vec<SpeakEvent> {
    (0..n).map(SpeakEvent::SentenceStarted).collect()
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

async fn read_pid(file: &Path) -> u32 {
    assert!(
        wait_until(|| fs::read_to_string(file).is_ok_and(|s| s.trim().parse::<u32>().is_ok()))
            .await,
        "{} sin pid",
        file.display()
    );
    fs::read_to_string(file)
        .expect("pid")
        .trim()
        .parse()
        .expect("pid")
}

// ---- registro (copia del patrón de voice_stt.rs) ----

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("mutex").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl MakeWriter<'_> for Log {
    type Writer = Log;
    fn make_writer(&self) -> Log {
        self.clone()
    }
}

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("mutex")).into_owned()
    }
}

/// Registro de esta prueba (hilo actual): `#[tokio::test]` corre las tareas en ese mismo hilo.
fn capture() -> (Log, tracing::subscriber::DefaultGuard) {
    // Un segundo despachador fijo evita que el interés de un `warn!` se cachee como «nunca» por otra
    // prueba sin registro (ver voice_stt.rs).
    static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    let log = Log::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    (log, tracing::subscriber::set_default(subscriber))
}

// ====================================================================================
// Frases en serie
// ====================================================================================

#[tokio::test]
async fn las_frases_suenan_en_serie_con_un_evento_por_frase_y_un_done() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno", "dos", "tres"]))
        .await
        .expect("speak");
    let events = until_done(&mut rx).await;
    let mut expected = started(3);
    expected.push(SpeakEvent::Done);
    assert_eq!(events, expected);
    let dir = rig.dir.display();
    assert_eq!(
        rig.lines("played"),
        vec![
            format!("{dir}/1.wav"),
            format!("{dir}/2.wav"),
            format!("{dir}/3.wav")
        ]
    );
    assert!(rig.lines("overlap").is_empty(), "dos pw-play a la vez");
    assert!(
        rig.lines("missing").is_empty(),
        "se reprodujo un WAV que no existía"
    );
    assert_eq!(rig.dir_entries(), Vec::<String>::new(), "cada WAV se borra");
    sp.release().await;
}

#[tokio::test]
async fn piper_se_lanza_una_vez_por_conversacion() {
    let rig = Rig::new();
    rig.piper(&format!("echo $$ > '{}'", rig.p("piperpid").display()))
        .pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno"])).await.expect("speak 1");
    assert_eq!(
        until_done(&mut rx).await,
        [SpeakEvent::SentenceStarted(0), SpeakEvent::Done]
    );
    let pid = read_pid(&rig.p("piperpid")).await;
    sp.speak(strs(&["dos", "tres"])).await.expect("speak 2");
    assert_eq!(
        until_done(&mut rx).await,
        [
            SpeakEvent::SentenceStarted(0),
            SpeakEvent::SentenceStarted(1),
            SpeakEvent::Done
        ],
        "los índices de cada speak empiezan en 0"
    );
    assert_eq!(rig.lines("launches").len(), 1, "un solo piper");
    assert!(
        stat_state(pid).is_some_and(|s| s != 'Z'),
        "piper sigue vivo entre frases"
    );
    sp.release().await;
}

#[tokio::test]
async fn el_stderr_de_piper_no_bloquea_aunque_sea_enorme() {
    let rig = Rig::new();
    // 100 KiB por stderr antes de empezar: si nadie lo lee, piper se bloquea al escribir (64 KiB).
    rig.piper("/usr/bin/head -c 102400 /dev/zero | /usr/bin/tr '\\0' Q >&2")
        .pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno", "dos"])).await.expect("speak");
    assert_eq!(until_done(&mut rx).await.len(), 3);
    sp.release().await;
}

// ====================================================================================
// Rutas que llegan de piper
// ====================================================================================

#[tokio::test]
async fn las_rutas_malas_de_piper_ni_se_reproducen_ni_se_borran() {
    let rig = Rig::new();
    let outside = rig.p("fuera.wav");
    fs::write(&outside, b"RIFF").expect("fuera");
    // Este piper devuelve la propia línea como ruta y, antes, prepara lo que la ruta necesita.
    rig.env.script(
        "piper",
        &format!(
            "dir=\"$4\"\nwhile IFS= read -r line; do\n  case \"$line\" in\n    */link.wav) /usr/bin/ln -s '{outside}' \"$line\";;\n    */sub.wav) /usr/bin/mkdir \"$line\";;\n    */good.wav) printf RIFF > \"$line\";;\n  esac\n  printf '%s\\n' \"$line\"\ndone",
            outside = outside.display()
        ),
    );
    rig.pw_play("");
    let d = rig.dir.display().to_string();
    let bad = [
        outside.display().to_string(), // absoluta y fuera de la carpeta
        format!("{d}/../fuera.wav"),   // con `..`, aunque exista
        format!("{d}/link.wav"),       // un enlace a un archivo de fuera
        format!("{d}/missing.wav"),    // no existe
        format!("{d}/sub.wav"),        // una carpeta, no un archivo
        "relativa.wav".to_owned(),     // sin carpeta
    ];
    let good = format!("{d}/good.wav");
    let mut all: Vec<String> = bad.to_vec();
    all.push(good.clone());
    let (log, _guard) = capture();
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(all).await.expect("speak");
    let events = until_done(&mut rx).await;
    assert_eq!(
        events,
        [SpeakEvent::SentenceStarted(6), SpeakEvent::Failed],
        "solo la buena suena, las malas no emiten nada y la tanda no acaba en `Done`"
    );
    assert_eq!(
        rig.lines("played"),
        vec![good],
        "solo se reprodujo la buena"
    );
    assert!(outside.exists(), "se borró el archivo de fuera");
    assert_eq!(fs::read(&outside).expect("leer"), b"RIFF");
    let link = rig.dir.join("link.wav");
    assert!(
        fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()),
        "se borró el enlace"
    );
    assert!(rig.dir.join("sub.wav").is_dir(), "se borró la carpeta");
    let warns = log.text().lines().filter(|l| l.contains("WARN")).count();
    assert!(
        warns >= bad.len(),
        "{warns} avisos para {} rutas malas:\n{}",
        bad.len(),
        log.text()
    );
    sp.release().await;
}

// ====================================================================================
// parámetros de voz de Piper (MB-07a)
// ====================================================================================

/// Lanza Piper con esos tres parámetros y devuelve el argv que recibió.
async fn piper_argv(l: Option<f32>, n: Option<f32>, w: Option<f32>) -> Vec<String> {
    let rig = Rig::new();
    rig.piper(&format!(
        "printf '%s\\n' \"$@\" > '{}'",
        rig.p("p.argv").display()
    ));
    rig.pw_play("");
    let mut cfg = rig.config();
    (cfg.length_scale, cfg.noise_scale, cfg.noise_w) = (l, n, w);
    let (mut sp, mut rx) = PiperSpeaker::new(cfg);
    sp.speak(strs(&["uno"])).await.expect("speak");
    until_done(&mut rx).await;
    rig.lines("p.argv")
}

/// Los argumentos de hoy, sin parámetros de voz.
fn base_len() -> usize {
    4
}

#[tokio::test]
async fn piper_recibe_los_tres_parametros_en_orden_tras_los_de_hoy() {
    let argv = piper_argv(Some(1.25), Some(0.5), Some(0.75)).await;
    assert_eq!(argv.len(), base_len() + 6, "{argv:?}");
    assert_eq!(
        argv[base_len()..],
        [
            "--length_scale",
            "1.25",
            "--noise_scale",
            "0.5",
            "--noise_w",
            "0.75"
        ]
    );
}

#[tokio::test]
async fn piper_sin_parametros_conserva_el_argv_de_hoy() {
    assert_eq!(piper_argv(None, None, None).await.len(), base_len());
}

#[tokio::test]
async fn piper_con_un_solo_parametro_lleva_solo_ese() {
    let argv = piper_argv(None, Some(0.3), None).await;
    assert_eq!(argv[base_len()..], ["--noise_scale", "0.3"]);
    let argv = piper_argv(Some(0.8), None, None).await;
    assert_eq!(argv[base_len()..], ["--length_scale", "0.8"]);
}

#[tokio::test]
async fn piper_no_recibe_valores_no_finitos_ni_fuera_de_rango() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 9.0, -0.1] {
        let argv = piper_argv(Some(bad), Some(bad), Some(bad)).await;
        assert_eq!(argv.len(), base_len(), "{bad}: {argv:?}");
    }
    // Un valor malo no tapa a los buenos.
    let argv = piper_argv(Some(f32::NAN), Some(1.0), None).await;
    assert_eq!(argv[base_len()..], ["--noise_scale", "1"]);
}

// ====================================================================================
// la muestra de voz (MB-07b, RF-06.7, CC-01.3): `speak_sample`
// ====================================================================================

fn sample(voice: &str) -> VoiceSample {
    VoiceSample {
        voice: voice.to_owned(),
        length_scale: 1.25,
        noise_scale: 0.5,
        noise_w: 0.75,
    }
}

/// Un piper que anota su argv en `argv.<n>` (una línea por argumento, `n` = lanzamiento) y su pid,
/// y atiende frases como el de `Rig::piper`.
fn piper_logging_argv(rig: &Rig) {
    let argv = rig.p("argv");
    rig.piper(&format!(
        "n=$(/usr/bin/wc -l < '{l}'); printf '%s\\n' \"$@\" > '{a}'.$n\necho $$ > '{pid}'",
        l = rig.p("launches").display(),
        a = argv.display(),
        pid = rig.p("piperpid").display(),
    ));
}

/// El argv del lanzamiento `n` (desde 1) de `piper_logging_argv`.
fn argv_of(rig: &Rig, n: usize) -> Vec<String> {
    rig.lines(&format!("argv.{n}"))
}

#[tokio::test]
async fn la_muestra_lanza_piper_con_la_voz_y_los_tres_parametros_de_la_muestra() {
    let rig = Rig::new();
    piper_logging_argv(&rig);
    rig.pw_play("");
    // La configuración tiene sus propios valores: la muestra los sustituye enteros, no los mezcla.
    let mut cfg = rig.config();
    (cfg.length_scale, cfg.noise_scale, cfg.noise_w) = (Some(0.9), Some(0.1), None);
    let (mut sp, mut rx) = PiperSpeaker::new(cfg);
    sp.speak_sample(strs(&["Hola."]), sample("otra"))
        .await
        .expect("speak_sample");
    assert_eq!(
        until_done(&mut rx).await,
        [SpeakEvent::SentenceStarted(0), SpeakEvent::Done]
    );
    let argv = argv_of(&rig, 1);
    assert_eq!(argv.len(), base_len() + 6, "{argv:?}");
    assert_eq!(argv[0], "--model");
    assert_eq!(
        argv[1],
        rig.p("otra.onnx").display().to_string(),
        "la voz de la muestra, en la carpeta de la voz configurada"
    );
    assert_eq!(
        argv[base_len()..],
        [
            "--length_scale",
            "1.25",
            "--noise_scale",
            "0.5",
            "--noise_w",
            "0.75"
        ]
    );
    assert_eq!(rig.lines("said"), ["Hola."]);
    sp.release().await;
}

#[tokio::test]
async fn tras_la_muestra_el_siguiente_speak_vuelve_a_la_voz_y_los_parametros_de_la_configuracion() {
    // Con `release`, con `stop` y sin nada entre medias (un Piper vivo no debe arrastrar la muestra).
    for between in ["release", "stop", "nada"] {
        let rig = Rig::new();
        piper_logging_argv(&rig);
        rig.pw_play("");
        let mut cfg = rig.config();
        (cfg.length_scale, cfg.noise_scale, cfg.noise_w) = (Some(0.9), None, Some(0.3));
        let (mut sp, mut rx) = PiperSpeaker::new(cfg);
        sp.speak_sample(strs(&["Hola."]), sample("otra"))
            .await
            .expect("muestra");
        until_done(&mut rx).await;
        match between {
            "release" => sp.release().await,
            "stop" => {
                sp.stop().await;
                while rx.try_recv().is_ok() {}
            }
            _ => {}
        }
        sp.speak(strs(&["Normal."])).await.expect("speak");
        until_done(&mut rx).await;
        assert_eq!(
            rig.lines("launches").len(),
            2,
            "{between}: un Piper por voz"
        );
        let argv = argv_of(&rig, 2);
        assert_eq!(
            argv[1],
            rig.p("voz.onnx").display().to_string(),
            "{between}: {argv:?}"
        );
        assert_eq!(
            argv[base_len()..],
            ["--length_scale", "0.9", "--noise_w", "0.3"],
            "{between}"
        );
        sp.release().await;
    }
}

#[tokio::test]
async fn la_muestra_sustituye_al_piper_que_ya_hablaba() {
    let rig = Rig::new();
    piper_logging_argv(&rig);
    rig.pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["Normal."])).await.expect("speak");
    until_done(&mut rx).await;
    sp.speak_sample(strs(&["Hola."]), sample("otra"))
        .await
        .expect("muestra");
    until_done(&mut rx).await;
    assert_eq!(rig.lines("launches").len(), 2);
    assert_eq!(
        argv_of(&rig, 2)[1],
        rig.p("otra.onnx").display().to_string()
    );
    sp.release().await;
}

#[tokio::test]
async fn tras_la_muestra_release_deja_sin_piper_vivo() {
    let rig = Rig::new();
    piper_logging_argv(&rig);
    rig.pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    sp.speak_sample(strs(&["Hola."]), sample("otra"))
        .await
        .expect("muestra");
    until_done(&mut rx).await;
    let pid = read_pid(&rig.p("piperpid")).await;
    assert!(
        stat_state(pid).is_some_and(|s| s != 'Z'),
        "piper debería seguir vivo"
    );
    sp.release().await;
    assert_eq!(stat_state(pid), None, "piper sigue ahí (CC-01.3)");
    assert!(rig.dir_entries().is_empty(), "WAV sin borrar");
}

#[tokio::test]
async fn cortar_la_muestra_mata_piper_y_no_deja_eventos() {
    let rig = Rig::new();
    piper_logging_argv(&rig);
    // Un `pw-play` lento: la muestra sigue sonando cuando se corta.
    rig.pw_play(&format!("{SLEEP} 30"));
    let (mut sp, mut rx) = rig.speaker();
    sp.speak_sample(strs(&["Hola."]), sample("otra"))
        .await
        .expect("muestra");
    let pid = read_pid(&rig.p("piperpid")).await;
    sp.stop().await;
    assert_eq!(stat_state(pid), None, "piper sigue ahí tras stop");
    while rx.try_recv().is_ok() {}
    assert!(rx.try_recv().is_err());
    sp.release().await;
}

/// Segunda barrera: una voz que es una ruta no lanza Piper, aunque el archivo exista fuera.
#[tokio::test]
async fn una_muestra_con_una_voz_que_es_una_ruta_da_error_sin_lanzar_piper() {
    let rig = Rig::new();
    piper_logging_argv(&rig);
    rig.pw_play("");
    fs::write(rig.p("x.onnx"), b"x").expect("voz de fuera");
    let (mut sp, mut rx) = rig.speaker();
    for voice in ["../x", "a/b", "/x", ".."] {
        let e = sp
            .speak_sample(strs(&["Hola."]), sample(voice))
            .await
            .expect_err(voice);
        assert!(matches!(e, TtsError::Helper(_)), "{voice}: {e:?}");
    }
    assert!(rig.lines("launches").is_empty(), "se lanzó Piper");
    assert!(rx.try_recv().is_err());
}

/// Una muestra que no pudo lanzar Piper no deja su voz para el `speak` siguiente.
#[tokio::test]
async fn una_muestra_fallida_sin_piper_no_deja_su_voz_puesta() {
    let rig = Rig::new();
    rig.pw_play("");
    let (mut sp, mut rx) = rig.speaker(); // aún no hay script `piper`
    let e = sp
        .speak_sample(strs(&["Hola."]), sample("otra"))
        .await
        .expect_err("sin piper");
    assert!(matches!(e, TtsError::Helper(_)), "{e:?}");
    piper_logging_argv(&rig);
    sp.speak(strs(&["Normal."])).await.expect("speak");
    until_done(&mut rx).await;
    assert_eq!(
        argv_of(&rig, 1)[1],
        rig.p("voz.onnx").display().to_string(),
        "la voz de la configuración"
    );
    sp.release().await;
}

#[tokio::test]
async fn el_hablante_falso_anota_la_muestra() {
    let (fake, _rx, calls) = FakeSpeaker::new();
    let mut sp: Box<dyn Speaker> = Box::new(fake);
    sp.speak_sample(strs(&["Hola."]), sample("otra"))
        .await
        .expect("muestra");
    assert_eq!(
        *calls.lock().expect("mutex"),
        vec![SpeakerCall::Sample(strs(&["Hola."]), sample("otra"))]
    );
}

// ====================================================================================
// argv y entorno exactos
// ====================================================================================

#[tokio::test]
async fn argv_entorno_y_carpeta_actual_exactos_de_piper_y_pw_play() {
    let rig = Rig::new();
    let (pargv, penv, pcwd) = (rig.p("p.argv"), rig.p("p.env"), rig.p("p.cwd"));
    rig.piper(&format!(
        "printf '%s\\n' \"$@\" > '{}'\n{CAT} /proc/$$/environ > '{}'\npwd -P > '{}'",
        pargv.display(),
        penv.display(),
        pcwd.display()
    ));
    let (wargv, wenv, wcwd) = (rig.p("w.argv"), rig.p("w.env"), rig.p("w.cwd"));
    rig.pw_play(&format!(
        "printf '%s\\n' \"$@\" > '{}'\n{CAT} /proc/$$/environ > '{}'\npwd -P > '{}'",
        wargv.display(),
        wenv.display(),
        wcwd.display()
    ));
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno"])).await.expect("speak");
    until_done(&mut rx).await;
    let read = |p: &Path| fs::read(p).expect("leer");

    let cfg = rig.config();
    let expected: Vec<String> = vec![
        "--model".into(),
        cfg.voice.display().to_string(),
        "--output_dir".into(),
        rig.dir.display().to_string(),
    ];
    assert_eq!(rig.lines("p.argv"), expected, "argv de piper");
    assert_eq!(read(&penv), b"", "piper se lanza con el entorno vacío");
    assert_eq!(rig.lines("p.cwd"), vec!["/"]);

    assert_eq!(
        rig.lines("w.argv"),
        vec![format!("{}/1.wav", rig.dir.display())]
    );
    let raw = read(&wenv);
    let mut vars: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|v| !v.is_empty())
        .map(|v| String::from_utf8_lossy(v).into_owned())
        .collect();
    vars.sort();
    assert_eq!(
        vars,
        vec![format!("HOME={HOME}"), format!("XDG_RUNTIME_DIR={RUNTIME}")]
    );
    assert_eq!(rig.lines("w.cwd"), vec!["/"]);
    sp.release().await;
}

// ====================================================================================
// stop y release
// ====================================================================================

#[tokio::test]
async fn stop_a_mitad_de_una_frase_mata_a_los_dos_sin_zombis_en_menos_de_300_ms() {
    let rig = Rig::new();
    // `exec` conserva el pid: el que se anota es el del proceso que cuelga.
    rig.piper(&format!("echo $$ > '{}'", rig.p("piperpid").display()));
    rig.env.script(
        "bin/pw-play",
        &format!(
            "echo $$ > '{}'\nexec {SLEEP} 1000",
            rig.p("pwpid").display()
        ),
    );
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno", "dos"])).await.expect("speak");
    assert_eq!(next(&mut rx).await, SpeakEvent::SentenceStarted(0));
    let piper = read_pid(&rig.p("piperpid")).await;
    let play = read_pid(&rig.p("pwpid")).await;
    assert!(
        stat_state(piper).is_some_and(|s| s != 'Z') && stat_state(play).is_some_and(|s| s != 'Z')
    );

    let t = Instant::now();
    sp.stop().await;
    assert!(t.elapsed() < ms(300), "stop tardó {:?}", t.elapsed());
    assert_eq!(stat_state(play), None, "pw-play sigue ahí (¿zombi?)");
    assert_eq!(stat_state(piper), None, "piper sigue ahí (¿zombi?)");
    sp.release().await;
}

/// Contrato de U06b (decisiones del RED de U05): tras `stop` no llega nada, ni siquiera `Done`.
#[tokio::test]
async fn stop_no_emite_mas_eventos_ni_siquiera_done() {
    let rig = Rig::new();
    rig.piper("");
    rig.env.script(
        "bin/pw-play",
        &format!(
            "echo $$ > '{}'\nexec {SLEEP} 1000",
            rig.p("pwpid").display()
        ),
    );
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno", "dos", "tres"]))
        .await
        .expect("speak");
    assert_eq!(next(&mut rx).await, SpeakEvent::SentenceStarted(0));
    read_pid(&rig.p("pwpid")).await;
    sp.stop().await;
    // El hablante sigue vivo (su emisor también): un evento llegaría; el plazo vence si no llega.
    let late = tokio::time::timeout(ms(500), rx.recv()).await;
    assert!(late.is_err(), "llegó un evento tras stop: {late:?}");
    sp.release().await;
}

/// G2 del cierre de F3 (ALTO, antes `Done`): si piper muere a mitad, `error!` y `Failed`, nunca
/// `Done`; la siguiente respuesta lanza un piper nuevo.
#[tokio::test]
async fn si_piper_muere_a_mitad_hay_error_y_failed_y_luego_se_relanza() {
    let rig = Rig::new();
    let launches = rig.p("launches");
    // Atiende una línea y sale.
    rig.env.script(
        "piper",
        &format!(
            "echo x >> '{}'\ndir=\"$4\"\nIFS= read -r line\nprintf RIFF > \"$dir/1.wav\"\nprintf '%s\\n' \"$dir/1.wav\"\nexit 3",
            launches.display()
        ),
    );
    rig.pw_play("");
    let (log, _guard) = capture();
    let (mut sp, mut rx) = rig.speaker();
    let said = ["FRASEuno", "FRASEdos", "FRASEtres"];
    sp.speak(strs(&said)).await.expect("speak");
    assert_eq!(
        until_done(&mut rx).await,
        [SpeakEvent::SentenceStarted(0), SpeakEvent::Failed]
    );
    assert!(
        log.text().lines().any(|l| l.contains("ERROR")),
        "sin error!:\n{}",
        log.text()
    );
    for word in said {
        assert!(!log.text().contains(word), "el texto llegó al registro");
    }
    sp.speak(strs(&["cuatro"])).await.expect("speak 2");
    assert_eq!(
        until_done(&mut rx).await,
        [SpeakEvent::SentenceStarted(0), SpeakEvent::Done]
    );
    assert_eq!(rig.lines("launches").len(), 2, "no se relanzó piper");
    sp.release().await;
}

/// G2 del cierre de F3 (BAJO): `speak` no corta el texto vacío y lanza la tanda igual; sin
/// frases que suenen, la tanda acaba en `Failed`, nunca en `Done` (una pregunta no se da por oída).
#[tokio::test]
async fn un_texto_vacio_tras_sanear_da_failed_y_no_done() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["   ", "\u{202e}\u{200b}", ""]))
        .await
        .expect("speak");
    assert_eq!(until_done(&mut rx).await, [SpeakEvent::Failed]);
    assert!(rig.lines("played").is_empty(), "sonó algo");
    sp.release().await;
}

#[tokio::test]
async fn release_mata_a_piper_y_vacia_la_carpeta() {
    let rig = Rig::new();
    rig.piper(&format!("echo $$ > '{}'", rig.p("piperpid").display()))
        .pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno"])).await.expect("speak");
    until_done(&mut rx).await;
    let piper = read_pid(&rig.p("piperpid")).await;
    assert!(stat_state(piper).is_some_and(|s| s != 'Z'));
    fs::write(rig.dir.join("resto.wav"), b"RIFF").expect("resto");
    fs::create_dir(rig.dir.join("subcarpeta")).expect("subcarpeta");

    sp.release().await;
    assert_eq!(stat_state(piper), None, "piper sigue ahí (¿zombi?)");
    assert!(rig.dir.is_dir(), "la carpeta se vacía, no se quita");
    assert_eq!(rig.dir_entries(), Vec::<String>::new());
    sp.release().await; // soltar dos veces no hace daño
}

#[tokio::test]
async fn release_sin_haber_hablado_no_hace_nada() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    let (mut sp, _rx) = rig.speaker();
    sp.release().await;
    assert!(rig.lines("launches").is_empty(), "release no lanza piper");
}

// ====================================================================================
// Carpeta de trabajo
// ====================================================================================

#[tokio::test]
async fn la_carpeta_se_crea_con_modo_0700_y_los_restos_se_vacian_al_empezar() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    // La carpeta está dentro de otra que tampoco existe: `$XDG_RUNTIME_DIR/dayana/tts`.
    let mut cfg = rig.config();
    cfg.dir = rig.p("rt/dayana/tts");
    let (mut sp, mut rx) = PiperSpeaker::new(cfg.clone());
    sp.speak(strs(&["uno"])).await.expect("speak");
    until_done(&mut rx).await;
    let m = fs::metadata(&cfg.dir).expect("carpeta creada");
    assert_eq!(m.permissions().mode() & 0o7777, 0o700);
    assert_eq!(m.uid(), rustix::process::getuid().as_raw());
    sp.release().await;

    // Con restos de otra ejecución, ya con el modo bueno: se vacía antes de la primera frase.
    fs::write(cfg.dir.join("viejo.wav"), b"RIFF").expect("viejo");
    let (mut sp, mut rx) = PiperSpeaker::new(cfg.clone());
    sp.speak(strs(&["dos"])).await.expect("speak");
    until_done(&mut rx).await;
    assert!(
        !cfg.dir.join("viejo.wav").exists(),
        "quedó un resto de antes"
    );
    sp.release().await;
}

#[tokio::test]
async fn una_carpeta_con_otro_modo_es_error_y_no_se_usa_ni_se_toca() {
    for mode in [0o755, 0o750, 0o770, 0o777, 0o600, 0o500] {
        let rig = Rig::new();
        rig.piper("").pw_play("");
        fs::create_dir(&rig.dir).expect("carpeta");
        fs::set_permissions(&rig.dir, fs::Permissions::from_mode(mode)).expect("modo");
        let (mut sp, mut rx) = rig.speaker();
        let e = sp
            .speak(strs(&["uno"]))
            .await
            .expect_err(&format!("modo {mode:o}"));
        assert!(matches!(e, TtsError::Folder(_)), "modo {mode:o}: {e:?}");
        assert!(
            rig.lines("launches").is_empty(),
            "modo {mode:o}: se lanzó piper"
        );
        assert!(
            rig.lines("played").is_empty(),
            "modo {mode:o}: se reprodujo algo"
        );
        assert!(rx.try_recv().is_err(), "modo {mode:o}: salió un evento");
        // restaura el modo para que `TempDir` pueda limpiar
        fs::set_permissions(&rig.dir, fs::Permissions::from_mode(0o700)).expect("restaurar");
    }
}

#[tokio::test]
async fn una_carpeta_con_otro_modo_no_pierde_su_contenido() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    fs::create_dir(&rig.dir).expect("carpeta");
    fs::write(rig.dir.join("importante.txt"), b"no me borres").expect("archivo");
    fs::set_permissions(&rig.dir, fs::Permissions::from_mode(0o755)).expect("modo");
    let (mut sp, _rx) = rig.speaker();
    sp.speak(strs(&["uno"])).await.expect_err("modo 755");
    sp.release().await;
    assert_eq!(
        fs::read(rig.dir.join("importante.txt")).expect("sigue"),
        b"no me borres"
    );
}

#[tokio::test]
async fn una_carpeta_que_es_un_enlace_es_error() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    let real = rig.p("real");
    fs::create_dir(&real).expect("real");
    fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).expect("modo");
    symlink(&real, &rig.dir).expect("enlace");
    let (mut sp, _rx) = rig.speaker();
    let e = sp.speak(strs(&["uno"])).await.expect_err("enlace");
    assert!(matches!(e, TtsError::Folder(_)), "{e:?}");
    assert!(rig.lines("launches").is_empty());
}

#[tokio::test]
async fn una_carpeta_de_otro_dueno_es_error() {
    // /root es de root con modo 0700: el modo está bien, el dueño no.
    let root = Path::new("/root");
    let Ok(m) = fs::metadata(root) else {
        eprintln!("/root no se puede mirar; se omite");
        return;
    };
    if m.uid() == rustix::process::getuid().as_raw() || m.permissions().mode() & 0o7777 != 0o700 {
        eprintln!("/root no sirve para esta prueba; se omite");
        return;
    }
    let rig = Rig::new();
    rig.piper("").pw_play("");
    let mut cfg = rig.config();
    cfg.dir = root.to_path_buf();
    let (mut sp, _rx) = PiperSpeaker::new(cfg);
    let e = sp.speak(strs(&["uno"])).await.expect_err("otro dueño");
    assert!(matches!(e, TtsError::Folder(_)), "{e:?}");
    assert!(rig.lines("launches").is_empty());
}

// ====================================================================================
// Lanzamiento
// ====================================================================================

#[tokio::test]
async fn sin_piper_speak_da_error_y_no_emite_eventos() {
    let rig = Rig::new();
    rig.pw_play("");
    let (mut sp, mut rx) = rig.speaker(); // no hay script `piper`
    let e = sp.speak(strs(&["uno"])).await.expect_err("sin piper");
    assert!(matches!(e, TtsError::Helper(_)), "{e:?}");
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn sin_pw_play_en_las_carpetas_dadas_speak_da_error_antes_de_lanzar_piper() {
    let rig = Rig::new();
    rig.piper("");
    let mut cfg = rig.config();
    cfg.play_dirs = vec![rig.p("vacia")]; // aunque /usr/bin/pw-play exista, no se busca ahí
    let (mut sp, _rx) = PiperSpeaker::new(cfg);
    let e = sp.speak(strs(&["uno"])).await.expect_err("sin pw-play");
    assert!(matches!(e, TtsError::Helper(_)), "{e:?}");
    assert!(rig.lines("launches").is_empty(), "se lanzó piper para nada");
}

// ====================================================================================
// El doble `FakeSpeaker`
// ====================================================================================

#[tokio::test]
async fn fake_speaker_cumple_el_trait_como_objeto() {
    let (fake, mut rx, calls) = FakeSpeaker::new();
    let mut sp: Box<dyn Speaker> = Box::new(fake);
    sp.speak(strs(&["a", "b"])).await.expect("speak");
    sp.stop().await;
    sp.release().await;
    assert_eq!(
        until_done(&mut rx).await,
        [
            SpeakEvent::SentenceStarted(0),
            SpeakEvent::SentenceStarted(1),
            SpeakEvent::Done
        ]
    );
    assert_eq!(
        *calls.lock().expect("mutex"),
        vec![
            SpeakerCall::Speak(strs(&["a", "b"])),
            SpeakerCall::Stop,
            SpeakerCall::Release
        ]
    );
}

// ====================================================================================
// G2 de U05, ronda 1
// ====================================================================================

/// `sentences`, tabla exacta (PT BAJO 11 y 12).
#[test]
fn sentences_da_exactamente_estas_frases() {
    for (text, expected) in [
        (
            "¿Qué hora es? Son las 3.",
            vec!["¿Qué hora es?", "Son las 3."],
        ),
        (
            "# Título\n**Hola** `ls -la` mundo",
            vec!["Título", "Hola ls -la mundo"],
        ),
        ("Uno… dos… tres", vec!["Uno…", "dos…", "tres"]),
        ("  hola \t  mundo  ", vec!["hola mundo"]),
        ("¡Hola!¿Qué?", vec!["¡Hola!¿Qué?"]),
        (
            "Cuesta 3.5 euros. Vale.",
            vec!["Cuesta 3.5 euros.", "Vale."],
        ),
        // El punto dentro de la palabra no parte; «dayana» suelta se cambia (AR-03).
        (
            "La web es dayana.dev, ¿vale?",
            vec!["La web es la asistente.dev, ¿vale?"],
        ),
        (
            "La web es ejemplo.dev, ¿vale?",
            vec!["La web es ejemplo.dev, ¿vale?"],
        ),
        ("uno\n\n. . .\ndos", vec!["uno", "dos"]),
    ] {
        assert_eq!(sentences(text), expected, "{text:?}");
    }
}

#[test]
fn el_tope_de_frase_esta_fijado_en_200() {
    assert_eq!(MAX_SENTENCE_CHARS, 200);
    let exact = "a".repeat(200);
    assert_eq!(sentences(&exact), vec![exact.clone()]);
    assert_eq!(sentences(&format!("{exact}b")).len(), 2);
}

/// PT ALTO 1: tras `stop`, `speak` vuelve a sonar con un piper nuevo.
#[tokio::test]
async fn speak_despues_de_stop_vuelve_a_sonar() {
    let rig = Rig::new();
    rig.piper("").pw_play(&hang_first(&rig));
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno", "dos"])).await.expect("speak 1");
    assert_eq!(next(&mut rx).await, SpeakEvent::SentenceStarted(0));
    assert!(
        wait_until(|| rig.p("once").exists()).await,
        "pw-play no empezó"
    );
    sp.stop().await;
    while rx.try_recv().is_ok() {}
    sp.speak(strs(&["tres", "cuatro"])).await.expect("speak 2");
    let mut expected = started(2);
    expected.push(SpeakEvent::Done);
    assert_eq!(until_done(&mut rx).await, expected);
    assert_eq!(
        rig.lines("launches").len(),
        2,
        "stop mata piper: hace falta otro"
    );
    sp.release().await;
}

/// `pw-play` que se cuelga solo la primera vez.
fn hang_first(rig: &Rig) -> String {
    let once = rig.p("once");
    format!(
        "if [ ! -e '{o}' ]; then : > '{o}'; exec {SLEEP} 1000; fi",
        o = once.display()
    )
}

/// R 2: un `stop` que se suelta a medias no deja al hablante con el corte ya hecho.
#[tokio::test]
async fn un_stop_soltado_a_medias_no_deja_callado_al_hablante() {
    let rig = Rig::new();
    rig.piper("").pw_play(&hang_first(&rig));
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno"])).await.expect("speak 1");
    assert_eq!(next(&mut rx).await, SpeakEvent::SentenceStarted(0));
    assert!(
        wait_until(|| rig.p("once").exists()).await,
        "pw-play no empezó"
    );
    // Un solo sondeo: corta y se suelta esperando a la tanda.
    let _finished = tokio::time::timeout(Duration::ZERO, sp.stop())
        .await
        .is_ok();
    while rx.try_recv().is_ok() {}
    sp.speak(strs(&["dos"])).await.expect("speak 2");
    assert_eq!(
        until_done(&mut rx).await,
        [SpeakEvent::SentenceStarted(0), SpeakEvent::Done]
    );
    sp.release().await;
}

/// SF MEDIO 1: un `speak` soltado a medias no le quita a `stop` la tanda que sonaba; al volver no
/// queda ni `pw-play` ni piper.
#[tokio::test]
async fn un_speak_soltado_a_medias_no_impide_que_stop_lo_recoja_todo() {
    let rig = Rig::new();
    piper_one_line(&rig, &format!("{SLEEP} 0.5"));
    rig.env.script(
        "bin/pw-play",
        &format!(
            "echo $$ > '{}'\nexec {SLEEP} 1000",
            rig.p("pwpid").display()
        ),
    );
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno"])).await.expect("speak 1");
    assert_eq!(next(&mut rx).await, SpeakEvent::SentenceStarted(0));
    let play = read_pid(&rig.p("pwpid")).await;
    let piper = read_pid(&rig.p("piperpid")).await;
    // Más de lo que cabe en la tubería (64 KiB) de un piper que ya no lee: la escritura espera.
    let many = vec!["x".repeat(MAX_SENTENCE_CHARS); 400];
    let dropped = tokio::time::timeout(Duration::ZERO, sp.speak(many))
        .await
        .is_err();
    assert!(dropped, "speak no se quedó a medias");
    // Piper sale solo: `stop` no tiene que esperarle, y solo cede si espera a la tanda.
    assert!(wait_until(|| stat_state(piper) == Some('Z')).await);
    sp.stop().await;
    assert_eq!(stat_state(play), None, "pw-play sigue ahí");
    assert_eq!(stat_state(piper), None, "piper sigue ahí");
    sp.release().await;
}

/// PT ALTO 3: dos `speak` seguidos, sin esperar al primero, suenan en serie.
#[tokio::test]
async fn dos_speak_seguidos_suenan_en_serie_cada_uno_con_sus_indices_y_su_done() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno", "dos"])).await.expect("speak 1");
    sp.speak(strs(&["tres"])).await.expect("speak 2");
    assert_eq!(
        until_done(&mut rx).await,
        [
            SpeakEvent::SentenceStarted(0),
            SpeakEvent::SentenceStarted(1),
            SpeakEvent::Done
        ]
    );
    assert_eq!(
        until_done(&mut rx).await,
        [SpeakEvent::SentenceStarted(0), SpeakEvent::Done]
    );
    let dir = rig.dir.display();
    assert_eq!(
        rig.lines("played"),
        (1..=3)
            .map(|n| format!("{dir}/{n}.wav"))
            .collect::<Vec<_>>()
    );
    assert!(rig.lines("overlap").is_empty(), "dos pw-play a la vez");
    assert_eq!(rig.lines("launches").len(), 1);
    assert_eq!(rig.lines("said"), ["uno", "dos", "tres"]);
    sp.release().await;
}

/// Piper que atiende una línea, la reproduce y sale (`after` va antes de salir).
fn piper_one_line(rig: &Rig, after: &str) {
    rig.env.script(
        "piper",
        &format!(
            "echo x >> '{}'\necho $$ > '{}'\ndir=\"$4\"\nIFS= read -r line\nprintf RIFF > \"$dir/1.wav\"\nprintf '%s\\n' \"$dir/1.wav\"\n{after}\nexit 3",
            rig.p("launches").display(),
            rig.p("piperpid").display()
        ),
    );
}

/// PT MEDIO 4: piper muere entre respuestas; la siguiente lanza otro.
#[tokio::test]
async fn piper_muerto_entre_respuestas_se_relanza() {
    let rig = Rig::new();
    piper_one_line(&rig, "");
    rig.pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno"])).await.expect("speak 1");
    assert_eq!(
        until_done(&mut rx).await,
        [SpeakEvent::SentenceStarted(0), SpeakEvent::Done]
    );
    let pid = read_pid(&rig.p("piperpid")).await;
    assert!(wait_until(|| matches!(stat_state(pid), Some('Z') | None)).await);
    sp.speak(strs(&["dos"])).await.expect("speak 2");
    assert_eq!(
        until_done(&mut rx).await,
        [SpeakEvent::SentenceStarted(0), SpeakEvent::Done]
    );
    assert_eq!(rig.lines("launches").len(), 2);
    sp.release().await;
}

/// PT MEDIO 5: si piper ya no lee su stdin, `speak` da error y lo mata.
#[tokio::test]
async fn un_fallo_al_escribir_en_piper_es_error_de_speak_y_lo_mata() {
    let rig = Rig::new();
    let closed = rig.p("closed");
    piper_one_line(
        &rig,
        &format!("exec 0<&-\n: > '{}'\nexec {SLEEP} 1000", closed.display()),
    );
    rig.pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno"])).await.expect("speak 1");
    until_done(&mut rx).await;
    assert!(wait_until(|| closed.exists()).await);
    let pid = read_pid(&rig.p("piperpid")).await;
    let e = sp.speak(strs(&["dos"])).await.expect_err("stdin cerrado");
    assert!(matches!(e, TtsError::Helper(_)), "{e:?}");
    assert_eq!(stat_state(pid), None, "piper sigue ahí");
    assert!(rx.try_recv().is_err(), "salió un evento");
    sp.release().await;
}

/// Piper que devuelve tal cual las rutas de `paths`, una por línea leída.
fn piper_echoing(rig: &Rig, paths: &[String]) {
    let body: String = paths
        .iter()
        .map(|p| format!("IFS= read -r line\nprintf '%s\\n' '{p}'\n"))
        .collect();
    rig.env.script("piper", &format!("{body}{CAT} > /dev/null"));
}

/// PT MEDIO 8: una ruta de fuera con el mismo nombre que un WAV de la carpeta no suena ni se borra.
#[tokio::test]
async fn una_ruta_de_fuera_con_el_mismo_nombre_no_suena_ni_borra_nada() {
    let rig = Rig::new();
    let other = rig.p("otra");
    fs::create_dir(&other).expect("otra");
    fs::write(other.join("1.wav"), b"RIFF").expect("de fuera");
    piper_echoing(&rig, &[other.join("1.wav").display().to_string()]);
    rig.pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    // `speak` prepara la carpeta antes de lanzar piper; el WAV de dentro se pone después.
    sp.speak(strs(&["uno"])).await.expect("speak");
    let ours = rig.dir.join("1.wav");
    fs::write(&ours, b"RIFF").expect("de dentro");
    assert_eq!(until_done(&mut rx).await, [SpeakEvent::Failed]);
    assert!(rig.lines("played").is_empty(), "sonó la de fuera");
    assert!(
        other.join("1.wav").exists() && ours.exists(),
        "se borró algo"
    );
    sp.release().await;
}

/// PT MEDIO 10 y SEC B3: cada frase va a piper en una sola línea, saneada y con el tope de 200.
#[tokio::test]
async fn speak_manda_una_linea_saneada_y_recortada_por_frase() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    let long = "x".repeat(300);
    sp.speak(vec![
        "uno\ndos\r\ntres".to_owned(),
        "a\u{200B}b\u{202E}c\u{0007}".to_owned(),
        long,
    ])
    .await
    .expect("speak");
    let mut expected = started(3);
    expected.push(SpeakEvent::Done);
    assert_eq!(until_done(&mut rx).await, expected);
    assert_eq!(
        rig.lines("said"),
        vec![
            "uno dos  tres".to_owned(),
            "abc".to_owned(),
            "x".repeat(200)
        ]
    );
    sp.release().await;
}

/// SF A1: un `pw-play` colgado pasa su plazo, deja un `error!`, muere y la respuesta sigue; la
/// tanda acaba en `Failed` (una frase no sonó).
#[tokio::test]
async fn un_pw_play_colgado_pasa_su_plazo_con_error_y_sigue_con_la_siguiente() {
    let rig = Rig::new();
    let hung = rig.p("hungpid");
    rig.piper("").pw_play(&format!(
        "case \"$1\" in */1.wav) echo $$ > '{}'; exec {SLEEP} 1000;; esac",
        hung.display()
    ));
    let mut cfg = rig.config();
    cfg.play_timeout = ms(1000);
    let (log, _guard) = capture();
    let (mut sp, mut rx) = PiperSpeaker::new(cfg);
    sp.speak(strs(&["uno", "dos"])).await.expect("speak");
    let mut expected = started(2);
    expected.push(SpeakEvent::Failed);
    assert_eq!(until_done(&mut rx).await, expected);
    let pid = read_pid(&hung).await;
    assert_eq!(stat_state(pid), None, "el pw-play colgado sigue ahí");
    assert_eq!(
        rig.lines("played"),
        [format!("{}/2.wav", rig.dir.display())]
    );
    assert!(
        log.text().lines().any(|l| l.contains("ERROR")),
        "sin error!:\n{}",
        log.text()
    );
    sp.release().await;
}

/// SF M1: un `pw-play` que falla va a `error!` con hasta 1 KiB de su stderr y sin rutas.
#[tokio::test]
async fn un_pw_play_que_falla_va_a_error_con_su_stderr_recortado_y_sin_rutas() {
    let rig = Rig::new();
    rig.piper("");
    rig.env.script(
        "bin/pw-play",
        "echo \"no abre $1\" >&2\n/usr/bin/head -c 5000 /dev/zero | /usr/bin/tr '\\0' E >&2\nexit 1",
    );
    let (log, _guard) = capture();
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno"])).await.expect("speak");
    assert_eq!(
        until_done(&mut rx).await,
        [SpeakEvent::SentenceStarted(0), SpeakEvent::Failed]
    );
    let text = log.text();
    let line = text
        .lines()
        .find(|l| l.contains("ERROR") && l.contains("no abre"))
        .unwrap_or_else(|| panic!("sin error! con el stderr:\n{text}"));
    assert!(line.contains("<carpeta>"), "{line}");
    assert!(
        !text.contains(&rig.dir.display().to_string()),
        "una ruta en el registro"
    );
    let es = line.chars().filter(|c| *c == 'E').count();
    assert!(es > 900 && es <= 1024, "{es} bytes de stderr");
    sp.release().await;
}

/// SF M2: la tanda encadenada que empieza con piper ya muerto también deja su `error!` y su `Failed`.
#[tokio::test]
async fn una_tanda_encadenada_con_piper_muerto_deja_su_error() {
    let rig = Rig::new();
    piper_one_line(&rig, &format!("{SLEEP} 0.3"));
    rig.pw_play("");
    let (log, _guard) = capture();
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno", "dos"])).await.expect("speak 1");
    sp.speak(strs(&["tres"])).await.expect("speak 2");
    assert_eq!(
        until_done(&mut rx).await,
        [SpeakEvent::SentenceStarted(0), SpeakEvent::Failed]
    );
    assert_eq!(until_done(&mut rx).await, [SpeakEvent::Failed]);
    let errors = log.text().lines().filter(|l| l.contains("ERROR")).count();
    assert!(errors >= 2, "{errors} error!:\n{}", log.text());
    sp.release().await;
}

/// SF M4 y R 6: soltar el hablante vacía la carpeta.
#[tokio::test]
async fn soltar_el_hablante_vacia_la_carpeta() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno"])).await.expect("speak");
    until_done(&mut rx).await;
    fs::write(rig.dir.join("resto.wav"), b"RIFF").expect("resto");
    drop(sp);
    assert_eq!(rig.dir_entries(), Vec::<String>::new());
}

/// SF MEDIO-BAJO 2: soltar el hablante también avisa con `error!` si algo no se puede borrar.
#[tokio::test]
async fn soltar_el_hablante_deja_un_error_si_queda_algo_en_la_carpeta() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    let (log, _guard) = capture();
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno"])).await.expect("speak");
    until_done(&mut rx).await;
    fs::create_dir(rig.dir.join("llena")).expect("subcarpeta");
    fs::write(rig.dir.join("llena/x"), b"x").expect("dentro");
    drop(sp);
    assert!(
        log.text()
            .lines()
            .any(|l| l.contains("ERROR") && l.contains("sin borrar en la carpeta de voz: 1")),
        "sin error!:\n{}",
        log.text()
    );
}

/// SF M5: si algo no se puede borrar, `release` deja un `error!`.
#[tokio::test]
async fn release_deja_un_error_si_queda_algo_en_la_carpeta() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    let (log, _guard) = capture();
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno"])).await.expect("speak");
    until_done(&mut rx).await;
    fs::create_dir(rig.dir.join("llena")).expect("subcarpeta");
    fs::write(rig.dir.join("llena/x"), b"x").expect("dentro");
    sp.release().await;
    assert!(
        log.text()
            .lines()
            .any(|l| l.contains("ERROR") && l.contains("sin borrar en la carpeta de voz: 1")),
        "sin error!:\n{}",
        log.text()
    );
}

/// SF M6 y R 3: con eventos en cola, `stop` y un vaciado con `try_recv` dejan el canal en silencio.
#[tokio::test]
async fn stop_con_eventos_en_cola_y_un_vaciado_deja_el_canal_vacio() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno", "dos", "tres", "cuatro"]))
        .await
        .expect("speak");
    assert!(wait_until(|| rig.lines("played").len() >= 2).await);
    sp.stop().await;
    let mut queued = 0;
    while rx.try_recv().is_ok() {
        queued += 1;
    }
    assert!(queued >= 2, "solo {queued} en cola");
    let late = tokio::time::timeout(ms(500), rx.recv()).await;
    assert!(late.is_err(), "llegó un evento tras stop: {late:?}");
    sp.release().await;
}

/// R 4 y SEC B2: `stop` no deja en la carpeta los WAV de la respuesta cortada.
#[tokio::test]
async fn stop_vacia_la_carpeta() {
    let rig = Rig::new();
    rig.piper("");
    rig.env.script("bin/pw-play", &format!("exec {SLEEP} 1000"));
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno", "dos", "tres"]))
        .await
        .expect("speak");
    assert_eq!(next(&mut rx).await, SpeakEvent::SentenceStarted(0));
    assert!(wait_until(|| rig.dir_entries().len() == 3).await);
    sp.stop().await;
    assert_eq!(rig.dir_entries(), Vec::<String>::new());
    sp.release().await;
}

/// SEC M2: ni piper ni su carpeta pueden ser escribibles por el grupo u otros.
#[tokio::test]
async fn un_piper_que_otros_pueden_cambiar_no_se_lanza() {
    let rig = Rig::new();
    rig.piper("").pw_play("");
    let piper = rig.p("piper");
    let folder = rig.env.dir.path().to_path_buf();
    let original = fs::metadata(&folder).expect("carpeta").permissions().mode() & 0o7777;
    for (path, mode) in [
        (&piper, 0o775),
        (&piper, 0o757),
        (&folder, 0o770),
        (&folder, 0o707),
    ] {
        let before = fs::metadata(path).expect("modo").permissions();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("cambiar");
        let (mut sp, _rx) = rig.speaker();
        let r = sp.speak(strs(&["uno"])).await;
        fs::set_permissions(path, before).expect("restaurar");
        assert!(
            matches!(r, Err(TtsError::Helper(_))),
            "modo {mode:o}: {r:?}"
        );
        assert!(rig.lines("launches").is_empty(), "modo {mode:o}: se lanzó");
        sp.release().await;
    }
    assert_eq!(
        fs::metadata(&folder).expect("carpeta").permissions().mode() & 0o7777,
        original
    );
    let (mut sp, mut rx) = rig.speaker();
    sp.speak(strs(&["uno"]))
        .await
        .expect("con los modos buenos");
    until_done(&mut rx).await;
    sp.release().await;
}

// ====================================================================================
// Reales (#[ignore])
// ====================================================================================

/// `DAYANA_PIPER_BIN=~/.local/share/dayana/piper/piper DAYANA_PIPER_VOICE=…/es_MX-claude-high.onnx
/// cargo test -p dayana --test it -- --ignored voice_tts::real_piper`. `pw-play` es falso: copia los WAV
/// a una carpeta para mirarlos.
#[tokio::test]
#[ignore = "necesita DAYANA_PIPER_BIN y DAYANA_PIPER_VOICE (piper y voz reales)"]
async fn real_piper_con_3_frases_da_3_wav_y_se_mide_su_pico_de_memoria() {
    let (Some(bin), Some(voice)) = (
        std::env::var_os("DAYANA_PIPER_BIN"),
        std::env::var_os("DAYANA_PIPER_VOICE"),
    ) else {
        panic!("faltan DAYANA_PIPER_BIN y DAYANA_PIPER_VOICE");
    };
    let rig = Rig::new();
    let keep = rig.p("keep");
    fs::create_dir(&keep).expect("keep");
    rig.env.script(
        "bin/pw-play",
        &format!(
            "/usr/bin/cp \"$1\" '{}'/\"$(/usr/bin/basename \"$1\")\"",
            keep.display()
        ),
    );
    let mut cfg = rig.config();
    cfg.piper = PathBuf::from(bin);
    cfg.voice = PathBuf::from(&voice);
    let (mut sp, mut rx) = PiperSpeaker::new(cfg);
    sp.speak(strs(&[
        "Hola, soy Dayana.",
        "¿Qué hora es?",
        "Son las tres.",
    ]))
    .await
    .expect("speak");
    let events = until_done(&mut rx).await;
    assert_eq!(events.len(), 4, "{events:?}");
    let mut wavs: Vec<_> = fs::read_dir(&keep)
        .expect("keep")
        .map(|e| e.expect("e").path())
        .collect();
    wavs.sort();
    assert_eq!(wavs.len(), 3);
    for w in &wavs {
        let b = fs::read(w).expect("wav");
        assert!(b.len() > 44 && &b[0..4] == b"RIFF", "{}", w.display());
    }
    // VmHWM del piper vivo (R-24): se muestra, no se aserta (depende de la máquina).
    let voice_arg = PathBuf::from(&voice).display().to_string();
    for pid in pids_with_arg(&voice_arg) {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        let hwm = status
            .lines()
            .find(|l| l.starts_with("VmHWM"))
            .unwrap_or("VmHWM: ?");
        eprintln!("piper {pid}: {hwm}");
    }
    sp.release().await;
    assert_eq!(rig.dir_entries(), Vec::<String>::new());
    assert!(wait_until(|| pids_with_arg(&voice_arg).is_empty()).await);
}

/// Una frase real con la voz de P-18: además de `DAYANA_PIPER_BIN` y `DAYANA_PIPER_VOICE`, PipeWire.
#[tokio::test]
#[ignore = "necesita piper, la voz y PipeWire (PC)"]
async fn real_pw_play_reproduce_una_frase() {
    let (Some(bin), Some(voice)) = (
        std::env::var_os("DAYANA_PIPER_BIN"),
        std::env::var_os("DAYANA_PIPER_VOICE"),
    ) else {
        panic!("faltan DAYANA_PIPER_BIN y DAYANA_PIPER_VOICE");
    };
    let rig = Rig::new();
    let mut cfg = rig.config();
    cfg.piper = PathBuf::from(bin);
    cfg.voice = PathBuf::from(voice);
    cfg.play_dirs = SYSTEM_PATH.iter().map(PathBuf::from).collect();
    cfg.runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR");
    cfg.home = std::env::var_os("HOME").expect("HOME");
    let (mut sp, mut rx) = PiperSpeaker::new(cfg);
    sp.speak(strs(&["Hola, soy Dayana."])).await.expect("speak");
    assert_eq!(until_done(&mut rx).await.len(), 2);
    sp.release().await;
}

// ====================================================================================
// MB-18: el sonido de empezar y de dejar de escuchar (`Speaker::cue`)
// ====================================================================================
// Contrato supuesto: `cue` genera el WAV con `tone`, lo escribe en la carpeta tmpfs 0700, lo
// reproduce con `pw-play` esperando a que acabe (o a su plazo) y lo borra. No lanza Piper, no emite
// `SpeakEvent` y, si falla, devuelve `Err` sin dejar procesos ni archivos.

/// Un `pw-play` que guarda una copia de lo que se le pide reproducir (`copy.0`, `copy.1`...).
fn pw_play_copying(rig: &Rig) {
    let dir = rig.env.dir.path().display().to_string();
    rig.env.script(
        "bin/pw-play",
        &format!(
            "n=$(/usr/bin/ls '{dir}' | /usr/bin/grep -c '^copy\\.')\n/usr/bin/cp \"$1\" '{dir}'/copy.$n"
        ),
    );
}

/// Cruces por cero de cada mitad de los datos de un WAV de 16 bits: una medida barata de la
/// frecuencia, como `crossings()` en las pruebas de `wav.rs`.
fn halves(wav: &[u8]) -> (usize, usize) {
    let x: Vec<i16> = wav[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect();
    let crossings = |x: &[i16]| {
        x.windows(2)
            .filter(|w| (w[0] < 0) != (w[1] < 0) && w[0] != 0)
            .count()
    };
    let (a, b) = x.split_at(x.len() / 2);
    (crossings(a), crossings(b))
}

#[tokio::test]
async fn cue_reproduce_un_wav_distinto_para_empezar_y_para_dejar_sin_piper_ni_eventos() {
    let rig = Rig::new();
    rig.piper(""); // solo para delatar un lanzamiento de más
    pw_play_copying(&rig);
    let (mut sp, mut rx) = rig.speaker();
    sp.cue(Cue::Start).await.expect("empezar");
    sp.cue(Cue::End).await.expect("dejar");
    let (a, b) = (
        fs::read(rig.p("copy.0")).expect("copia 0"),
        fs::read(rig.p("copy.1")).expect("copia 1"),
    );
    for w in [&a, &b] {
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(&w[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes([w[24], w[25], w[26], w[27]]), 16_000);
        let data = w.len() - 44;
        assert!(
            data > 0 && data <= 400 * 32,
            "{data} bytes: un sonido corto"
        );
    }
    assert_ne!(a, b, "uno sube y el otro baja");
    // PT A1: `Start` sube (más cruces por cero al final) y `End` baja (más al principio).
    let (first, second) = halves(&a);
    assert!(second > first, "Start debe subir: {first} -> {second}");
    let (first, second) = halves(&b);
    assert!(first > second, "End debe bajar: {first} -> {second}");
    // AR-19: Andrés los oyó chillones a 600-900 Hz; cada mitad debe quedar entre 300 y 550 Hz.
    for w in [&a, &b] {
        let secs_per_half = ((w.len() - 44) / 2) as f64 / 16_000.0 / 2.0;
        let (x, y) = halves(w);
        for c in [x, y] {
            let hz = c as f64 / 2.0 / secs_per_half;
            assert!((300.0..=550.0).contains(&hz), "{hz:.0} Hz fuera de 300-550");
        }
    }
    assert!(rig.lines("launches").is_empty(), "un sonido no lanza Piper");
    assert!(rx.try_recv().is_err(), "un sonido no emite SpeakEvent");
    assert!(
        rig.dir_entries().is_empty(),
        "queda algo en la carpeta: {:?}",
        rig.dir_entries()
    );
}

/// Un `pw-play` colgado pasa su plazo con `Err`, muere sin zombi y `stop` no se cuelga después.
#[tokio::test]
async fn un_cue_con_pw_play_colgado_da_error_en_su_plazo_y_no_deja_proceso_ni_archivo() {
    let rig = Rig::new();
    rig.piper("");
    rig.env.script(
        "bin/pw-play",
        &format!(
            "echo $$ > '{}'\nexec {SLEEP} 1000",
            rig.p("pwpid").display()
        ),
    );
    let mut cfg = rig.config();
    cfg.play_timeout = ms(300);
    let (mut sp, _rx) = PiperSpeaker::new(cfg);
    let t = Instant::now();
    let res = tokio::time::timeout(Duration::from_secs(3), sp.cue(Cue::End))
        .await
        .expect("el sonido respeta un plazo");
    assert!(res.is_err(), "un pw-play colgado es un error");
    assert!(t.elapsed() < Duration::from_secs(3));
    let pid = read_pid(&rig.p("pwpid")).await;
    assert_eq!(stat_state(pid), None, "pw-play sigue ahí (¿zombi?)");
    let t = Instant::now();
    sp.stop().await;
    assert!(t.elapsed() < ms(300), "stop tardó {:?}", t.elapsed());
    assert!(rig.dir_entries().is_empty(), "{:?}", rig.dir_entries());
}

#[tokio::test]
async fn un_cue_sin_pw_play_da_error_y_no_lanza_piper() {
    let rig = Rig::new();
    rig.piper("");
    let (mut sp, _rx) = rig.speaker();
    assert!(sp.cue(Cue::Start).await.is_err());
    assert!(rig.lines("launches").is_empty());
}

/// PT M3: el tope del sonido (800 ms) manda aunque `play_timeout` sea el de una frase (60 s).
#[tokio::test]
async fn un_cue_colgado_acaba_en_menos_de_un_segundo_aunque_el_plazo_de_frase_sea_60_s() {
    let rig = Rig::new();
    rig.piper("");
    rig.env.script(
        "bin/pw-play",
        &format!(
            "echo $$ > '{}'\nexec {SLEEP} 1000",
            rig.p("pwpid").display()
        ),
    );
    let mut cfg = rig.config();
    cfg.play_timeout = Duration::from_secs(60);
    let (mut sp, _rx) = PiperSpeaker::new(cfg);
    let t = Instant::now();
    let res = tokio::time::timeout(Duration::from_secs(3), sp.cue(Cue::Start))
        .await
        .expect("el sonido respeta su propio tope");
    assert!(res.is_err(), "un pw-play colgado es un error");
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    let pid = read_pid(&rig.p("pwpid")).await;
    assert_eq!(stat_state(pid), None, "pw-play sigue ahí (¿zombi?)");
    assert!(rig.dir_entries().is_empty(), "{:?}", rig.dir_entries());
}

/// SF M2: si se suelta el futuro de `cue` a mitad de `pw-play`, el WAV no se queda en la carpeta.
#[tokio::test]
async fn un_cue_soltado_a_mitad_de_pw_play_no_deja_el_wav() {
    let rig = Rig::new();
    rig.piper("");
    rig.env.script(
        "bin/pw-play",
        &format!(
            "echo $$ > '{}'\nexec {SLEEP} 1000",
            rig.p("pwpid").display()
        ),
    );
    let (mut sp, _rx) = rig.speaker();
    let pwpid = rig.p("pwpid");
    {
        let mut cue = sp.cue(Cue::End);
        tokio::select! {
            _ = &mut cue => panic!("el sonido acabó con pw-play colgado"),
            _ = read_pid(&pwpid) => {}
        }
    } // aquí se suelta el futuro, con pw-play sonando
    assert!(rig.dir_entries().is_empty(), "{:?}", rig.dir_entries());
}
