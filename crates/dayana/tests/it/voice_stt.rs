#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F3-U01d: `Fallback` (remoto → local con enfriamientos), `LocalTranscriber` con un ayudante
//! falso en `sh` y la factoría `from_config` (RF-02.1, RF-02.1a, CC-01.3, ADR-21, ADR-23, R-5, R-31).
//! Sin red y sin modelo: el ayudante real solo entra en la prueba `#[ignore]` del final.
//!
//! F5-U08a, ADR-37 (nunca dos Whisper locales, CC-01.3). FIRMAS NUEVAS que fijan estas pruebas:
//! - `LocalTranscriber::new(helper, model, threads, slot: Arc<tokio::sync::Semaphore>)`.
//! - W-13a: `LocalTranscriber::new(.., slot, ram: fn() -> io::Result<RamInfo>)`, el lector de RAM
//!   que las pruebas inyectan; y `SttError::NoMemory` (ver el final del archivo).
//! - `from_config(voice, secrets, models_dir, helper, local_slot: Arc<Semaphore>) -> Fallback`.
//!
//! La ranura (1 permiso en producción) la comparten todos los `LocalTranscriber` del demonio.
//! `launch` pide el permiso ANTES del `spawn`, en un `select!` con `biased`: cancelación, plazo
//! `READY_TIMEOUT` (da `Helper` con «ocupado») y `acquire_owned`. El permiso vive en `Live` y se
//! suelta cuando el ayudante muere, se recoge (`release`/`fail`) o se suelta el futuro.

use crate::common;

use std::fs;
use std::future::Future;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::fake_voice::{FakeTranscriber, heard};
use common::proc::{cmdline, environ, exists, nice, pids_with_arg, stat_state, wait_until};
use dayana::providers::ProviderError;
use dayana::voice::stt::fallback::{Fallback, REMOTE_TIMEOUT, from_config};
use dayana::voice::stt::local::{
    LocalTranscriber, READY_TIMEOUT, RELEASE_GRACE, REQUEST_TIMEOUT_MAX, REQUEST_TIMEOUT_MIN,
    helper_path, request_timeout,
};
use dayana::voice::stt::{Heard, SttError, Transcriber};
use dayana::voice::voice_loop::TRANSCRIBE_WINDOW;
use dayana_common::config::{DEFAULT_WHISPER_MODEL, SttChoice, VoiceConfig};
use dayana_common::ram::{RamInfo, read_ram};
use dayana_common::secrets::Secrets;
use dayana_voice::stt_wire::{MAX_SAMPLES, Response, Status, write_response};
use tempfile::TempDir;
use tokio::sync::Semaphore;
use tokio::time::{Instant, advance};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::fmt::MakeWriter;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

// ====================================================================================
// Respaldo: `Fallback` con `FakeTranscriber` y tiempo pausado
// ====================================================================================

const AUDIO: [f32; 160] = [0.0; 160];

fn fb(remote: Option<FakeTranscriber>, local: FakeTranscriber) -> Fallback {
    Fallback::new(
        remote.map(|r| Box::new(r) as Box<dyn Transcriber>),
        Box::new(local),
    )
}

async fn go(f: &mut Fallback) -> Result<Heard, SttError> {
    f.transcribe(&AUDIO, &CancellationToken::new()).await
}

async fn said(f: &mut Fallback) -> String {
    go(f).await.expect("debía responder").text
}

fn calls(c: &Arc<std::sync::atomic::AtomicUsize>) -> usize {
    c.load(Ordering::SeqCst)
}

/// El remoto falla con `err`; hasta `expected` responde el local y a los `expected` vuelve el remoto.
async fn cools_for(err: SttError, expected: Duration) {
    let remote = FakeTranscriber::new(vec![Err(err.clone()), Ok(heard("remoto"))]);
    let local = FakeTranscriber::saying("local", 5);
    let (rc, lc) = (remote.counter(), local.counter());
    let mut f = fb(Some(remote), local);
    assert_eq!(said(&mut f).await, "local", "{err:?}: responde el local");
    assert_eq!((calls(&rc), calls(&lc)), (1, 1));
    advance(expected - ms(1)).await;
    assert_eq!(
        said(&mut f).await,
        "local",
        "{err:?}: antes de {expected:?}"
    );
    assert_eq!(calls(&rc), 1, "{err:?}: el remoto enfriado no se llama");
    advance(ms(1)).await;
    assert_eq!(
        said(&mut f).await,
        "remoto",
        "{err:?}: a los {expected:?} vuelve"
    );
    assert_eq!(calls(&rc), 2);
    assert_eq!(calls(&lc), 2);
}

fn provider(e: ProviderError) -> SttError {
    SttError::from(e)
}

#[tokio::test(start_paused = true)]
async fn limite_por_minuto_sin_retry_after_enfria_60_s() {
    cools_for(
        provider(ProviderError::RateLimited { retry_after: None }),
        secs(60),
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn limite_por_minuto_con_retry_after_enfria_ese_tiempo() {
    cools_for(
        provider(ProviderError::RateLimited {
            retry_after: Some(secs(10)),
        }),
        secs(10),
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn retry_after_se_acota_entre_1_s_y_24_h() {
    cools_for(
        provider(ProviderError::RateLimited {
            retry_after: Some(Duration::ZERO),
        }),
        secs(1),
    )
    .await;
    cools_for(
        provider(ProviderError::RateLimited {
            retry_after: Some(secs(10 * 24 * 3600)),
        }),
        secs(24 * 3600),
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn cuota_agotada_enfria_1_hora() {
    cools_for(provider(ProviderError::QuotaExhausted), secs(3600)).await;
}

#[tokio::test(start_paused = true)]
async fn auth_pago_y_modelo_enfrian_30_minutos() {
    for e in [
        ProviderError::Auth,
        ProviderError::Payment,
        ProviderError::ModelNotFound,
    ] {
        cools_for(provider(e), secs(30 * 60)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn fallo_transitorio_enfria_30_s_desde_el_primero() {
    cools_for(provider(ProviderError::Transient("red".into())), secs(30)).await;
}

#[tokio::test(start_paused = true)]
async fn remoto_que_pasa_de_8_s_pierde_y_enfria_30_s() {
    assert_eq!(REMOTE_TIMEOUT, secs(8));
    let remote = FakeTranscriber::new(vec![Ok(heard("remoto"))]).with_delays(vec![secs(8) + ms(1)]);
    let local = FakeTranscriber::saying("local", 5);
    let (rc, lc) = (remote.counter(), local.counter());
    let mut f = fb(Some(remote), local);
    let t0 = Instant::now();
    assert_eq!(said(&mut f).await, "local");
    assert_eq!(t0.elapsed(), secs(8), "el plazo es exactamente 8 s");
    assert_eq!((calls(&rc), calls(&lc)), (1, 1));
    advance(secs(30) - ms(1)).await;
    assert_eq!(said(&mut f).await, "local");
    assert_eq!(calls(&rc), 1, "enfriado 30 s tras el plazo vencido");
    advance(ms(1)).await;
    assert_eq!(said(&mut f).await, "remoto");
    assert_eq!(calls(&rc), 2);
}

#[tokio::test(start_paused = true)]
async fn remoto_que_responde_justo_antes_de_8_s_gana() {
    let remote = FakeTranscriber::new(vec![Ok(heard("remoto"))]).with_delay(secs(8) - ms(1));
    let local = FakeTranscriber::saying("local", 1);
    let lc = local.counter();
    let mut f = fb(Some(remote), local);
    assert_eq!(said(&mut f).await, "remoto");
    assert_eq!(calls(&lc), 0);
}

#[tokio::test(start_paused = true)]
async fn texto_vacio_del_remoto_responde_el_local_y_no_enfria() {
    for vacio in [
        Ok(heard("")),
        Ok(heard("  \n\t")),
        Ok(heard("\u{FFFD}")),
        Err(SttError::Empty),
    ] {
        let remote = FakeTranscriber::new(vec![vacio.clone(), Ok(heard("remoto"))]);
        let local = FakeTranscriber::saying("local", 3);
        let rc = remote.counter();
        let mut f = fb(Some(remote), local);
        assert_eq!(said(&mut f).await, "local", "{vacio:?}");
        // Decisión de U01d: el silencio no es un fallo del remoto, así que no se enfría.
        assert_eq!(said(&mut f).await, "remoto", "{vacio:?}: sin enfriar");
        assert_eq!(calls(&rc), 2);
    }
}

#[tokio::test(start_paused = true)]
async fn tres_fallos_seguidos_del_remoto_dan_un_solo_warn_y_un_exito_reinicia() {
    let (log, _guard) = capture();
    let empty = || Ok(heard(""));
    let remote = FakeTranscriber::new(vec![
        empty(),
        empty(),
        empty(),
        empty(),
        Ok(heard("remoto")),
        empty(),
        empty(),
        empty(),
    ]);
    let mut f = fb(Some(remote), FakeTranscriber::saying("local", 7));
    let warns = |log: &Log| log.text().matches("falla seguido").count();
    for _ in 0..2 {
        assert_eq!(said(&mut f).await, "local");
    }
    assert_eq!(warns(&log), 0, "dos fallos aún no avisan");
    assert_eq!(said(&mut f).await, "local");
    assert_eq!(warns(&log), 1, "el tercero avisa");
    assert!(log.text().contains("WARN"));
    assert_eq!(said(&mut f).await, "local");
    assert_eq!(warns(&log), 1, "un único aviso por racha");
    assert_eq!(said(&mut f).await, "remoto");
    for _ in 0..2 {
        assert_eq!(said(&mut f).await, "local");
    }
    assert_eq!(warns(&log), 1, "el éxito puso el contador a cero");
    assert_eq!(said(&mut f).await, "local");
    assert_eq!(warns(&log), 2, "nueva racha de tres");
}

#[tokio::test(start_paused = true)]
async fn si_el_local_tambien_oye_vacio_el_resultado_es_empty() {
    let remote = FakeTranscriber::new(vec![Ok(heard(""))]);
    let local = FakeTranscriber::new(vec![Ok(heard(" "))]);
    let mut f = fb(Some(remote), local);
    assert_eq!(go(&mut f).await, Err(SttError::Empty));
}

#[tokio::test(start_paused = true)]
async fn si_falla_el_remoto_y_el_local_el_error_es_el_del_local() {
    let remote = FakeTranscriber::new(vec![Err(provider(ProviderError::Auth))]);
    let local = FakeTranscriber::new(vec![Err(SttError::Helper("motivo local".into()))]);
    let mut f = fb(Some(remote), local);
    assert_eq!(
        go(&mut f).await,
        Err(SttError::Helper("motivo local".into()))
    );
}

#[tokio::test(start_paused = true)]
async fn remoto_que_responde_no_toca_el_local() {
    let remote = FakeTranscriber::new(vec![Ok(Heard {
        text: "hola".into(),
        no_speech: Some(0.3),
    })]);
    let local = FakeTranscriber::saying("local", 1);
    let lc = local.counter();
    let mut f = fb(Some(remote), local);
    assert_eq!(
        go(&mut f).await,
        Ok(Heard {
            text: "hola".into(),
            no_speech: Some(0.3)
        })
    );
    assert_eq!(calls(&lc), 0);
}

#[tokio::test(start_paused = true)]
async fn sin_remoto_siempre_responde_el_local() {
    let local = FakeTranscriber::saying("local", 3);
    let lc = local.counter();
    let mut f = fb(None, local);
    assert!(!f.has_remote());
    for _ in 0..3 {
        assert_eq!(said(&mut f).await, "local");
    }
    assert_eq!(calls(&lc), 3);
}

#[tokio::test(start_paused = true)]
async fn local_only_nunca_llama_al_remoto() {
    let remote = FakeTranscriber::saying("remoto", 5);
    let local = FakeTranscriber::saying("local", 5);
    let (rc, lc) = (remote.counter(), local.counter());
    let mut f = fb(Some(remote), local);
    for _ in 0..3 {
        let h = f
            .local_only(&AUDIO, &CancellationToken::new())
            .await
            .expect("local");
        assert_eq!(h.text, "local");
    }
    assert_eq!((calls(&rc), calls(&lc)), (0, 3));
    // y no altera el remoto: después, la vía normal sigue usándolo
    assert_eq!(said(&mut f).await, "remoto");
}

#[tokio::test(start_paused = true)]
async fn cancelled_no_enfria_ni_pasa_al_local() {
    for cancelado in [SttError::Cancelled, provider(ProviderError::Cancelled)] {
        let remote = FakeTranscriber::new(vec![Err(cancelado.clone()), Ok(heard("remoto"))]);
        let local = FakeTranscriber::saying("local", 2);
        let (rc, lc) = (remote.counter(), local.counter());
        let mut f = fb(Some(remote), local);
        assert_eq!(go(&mut f).await, Err(SttError::Cancelled), "{cancelado:?}");
        assert_eq!(calls(&lc), 0, "{cancelado:?}: no pasa al local");
        assert_eq!(said(&mut f).await, "remoto", "{cancelado:?}: no enfrió");
        assert_eq!((calls(&rc), calls(&lc)), (2, 0));
    }
}

#[tokio::test(start_paused = true)]
async fn cancelar_a_mitad_del_remoto_no_enfria_ni_pasa_al_local() {
    let remote = FakeTranscriber::new(vec![Ok(heard("remoto"))]).with_delays(vec![secs(100)]);
    let local = FakeTranscriber::saying("local", 2);
    let (rc, lc) = (remote.counter(), local.counter());
    let mut f = fb(Some(remote), local);
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(secs(1)).await;
        c2.cancel();
    });
    let t0 = Instant::now();
    assert_eq!(
        f.transcribe(&AUDIO, &cancel).await,
        Err(SttError::Cancelled)
    );
    assert_eq!(t0.elapsed(), secs(1));
    assert_eq!(calls(&lc), 0);
    assert_eq!(said(&mut f).await, "remoto");
    assert_eq!(calls(&rc), 2);
}

#[test]
fn el_cancelled_del_proveedor_es_el_cancelled_de_la_voz() {
    assert_eq!(
        SttError::from(ProviderError::Cancelled),
        SttError::Cancelled
    );
    assert_eq!(
        SttError::from(ProviderError::Auth),
        SttError::Provider(ProviderError::Auth)
    );
}

#[tokio::test(start_paused = true)]
async fn si_se_cancela_mientras_falla_el_remoto_no_enfria_ni_pasa_al_local() {
    let remote = FakeTranscriber::new(vec![
        Err(provider(ProviderError::Transient("red".into()))),
        Ok(heard("remoto")),
    ]);
    let local = FakeTranscriber::saying("local", 2);
    let (rc, lc) = (remote.counter(), local.counter());
    let mut f = fb(Some(remote), local);
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(
        f.transcribe(&AUDIO, &cancel).await,
        Err(SttError::Cancelled)
    );
    assert_eq!(calls(&lc), 0, "no pasa al local");
    assert_eq!(said(&mut f).await, "remoto", "no enfrió");
    assert_eq!(calls(&rc), 2);
}

#[tokio::test(start_paused = true)]
async fn audio_demasiado_largo_no_llama_a_nadie_ni_enfria() {
    let remote = FakeTranscriber::saying("remoto", 2);
    let local = FakeTranscriber::saying("local", 2);
    let (rc, lc) = (remote.counter(), local.counter());
    let mut f = fb(Some(remote), local);
    let largo = vec![0.0f32; MAX_SAMPLES + 1];
    assert_eq!(
        f.transcribe(&largo, &CancellationToken::new()).await,
        Err(SttError::TooLong)
    );
    assert_eq!((calls(&rc), calls(&lc)), (0, 0));
    assert_eq!(said(&mut f).await, "remoto");
}

#[tokio::test(start_paused = true)]
async fn too_long_del_remoto_responde_el_local_y_no_enfria() {
    let remote = FakeTranscriber::new(vec![Err(SttError::TooLong), Ok(heard("remoto"))]);
    let local = FakeTranscriber::saying("local", 2);
    let mut f = fb(Some(remote), local);
    assert_eq!(said(&mut f).await, "local");
    assert_eq!(said(&mut f).await, "remoto", "sin enfriar");
}

#[tokio::test(start_paused = true)]
async fn los_fallos_que_no_se_curan_solos_se_avisan_con_warn() {
    for (e, cooldown) in [
        (ProviderError::Auth, "1800"),
        (ProviderError::Payment, "1800"),
        (ProviderError::ModelNotFound, "1800"),
        (ProviderError::QuotaExhausted, "3600"),
        // Rechazada (p. ej. el grpc-status 3 de Riva): se avisa, pero enfría poco, porque puede
        // ser un solo audio malo.
        (ProviderError::Invalid("grpc-status 3: idioma".into()), "30"),
    ] {
        let (log, _guard) = capture();
        let remote = FakeTranscriber::new(vec![Err(provider(e.clone()))]);
        let mut f = fb(Some(remote), FakeTranscriber::saying("local", 1));
        assert_eq!(said(&mut f).await, "local");
        let text = log.text();
        assert!(
            text.contains("WARN") && text.contains(&format!("cooldown_s={cooldown}")),
            "{e:?}: {text}"
        );
    }
    let (log, _guard) = capture();
    let remote = FakeTranscriber::new(vec![Err(provider(ProviderError::Transient("red".into())))]);
    let mut f = fb(Some(remote), FakeTranscriber::saying("local", 1));
    assert_eq!(said(&mut f).await, "local");
    let text = log.text();
    assert!(
        text.contains("DEBUG") && !text.contains("WARN"),
        "un transitorio solo va a debug: {text}"
    );
}

#[tokio::test(start_paused = true)]
async fn cancelled_del_local_se_propaga() {
    let local = FakeTranscriber::new(vec![Err(SttError::Cancelled)]);
    let mut f = fb(None, local);
    assert_eq!(go(&mut f).await, Err(SttError::Cancelled));
}

/// AR-06 / #151: el plazo local crece con el audio y el peor caso cabe en la ventana del bucle de voz.
#[test]
fn request_timeout_es_proporcional_con_suelo_y_tope() {
    // Audio corto: el suelo. 2 s de audio darían 10 + 4 = 14 s; el suelo es de 30 s.
    assert_eq!(request_timeout(0), secs(30));
    assert_eq!(request_timeout(N), secs(30));
    assert_eq!(request_timeout(3 * 16_000), secs(30));
    // 10 + 2 × 12 s = 34 s: ya por encima del suelo.
    assert_eq!(request_timeout(12 * 16_000), secs(34));
    // Audio largo: el tope.
    assert_eq!(request_timeout(MAX_SAMPLES), secs(45));
    assert_eq!(request_timeout(20 * 16_000), secs(45));
    let mut prev = Duration::ZERO;
    for n in (0..=MAX_SAMPLES).step_by(4001) {
        let t = request_timeout(n);
        assert!(t >= prev && t >= secs(30) && t <= secs(45), "{n}: {t:?}");
        prev = t;
    }
}

/// #151, medido en el PC de Andrés (release, con la barrera): la primera transcripción con la caché
/// de disco fría carga `ggml-small-q5_1.bin` (190 MB) y tarda ~15 s. Un audio de 2 s tiene que
/// tener plazo de sobra para eso.
#[test]
fn un_audio_de_2_s_tiene_plazo_para_la_carga_en_frio_del_modelo() {
    assert!(
        request_timeout(2 * 16_000) >= secs(30),
        "{:?}",
        request_timeout(2 * 16_000)
    );
}

#[test]
fn el_peor_caso_del_stt_cabe_en_la_ventana_de_transcripcion() {
    // Ruta de Linux; la de Windows (con `LAUNCH_TIMEOUT`) está en una prueba de `stt/cli.rs`.
    let peor = REMOTE_TIMEOUT + READY_TIMEOUT + request_timeout(MAX_SAMPLES);
    assert!(
        peor <= TRANSCRIBE_WINDOW,
        "{peor:?} > {TRANSCRIBE_WINDOW:?}"
    );
}

#[test]
fn los_plazos_son_los_del_plan() {
    assert_eq!(READY_TIMEOUT, secs(10));
    assert_eq!(REQUEST_TIMEOUT_MIN, secs(30));
    assert_eq!(REQUEST_TIMEOUT_MAX, secs(45));
    assert_eq!(RELEASE_GRACE, secs(1));
    assert_eq!(REMOTE_TIMEOUT, secs(8));
    assert_eq!(TRANSCRIBE_WINDOW, secs(85));
}

// ====================================================================================
// Ciclo de vida de `LocalTranscriber` con un ayudante falso en `sh`
// ====================================================================================

const N: usize = 1600;
/// Bytes de una petición de `N` muestras: cabecera `u32` + `f32` por muestra.
const REQ: usize = 4 + 4 * N;
const HEAD: &str = "/usr/bin/head";
const CAT: &str = "/usr/bin/cat";
const TR: &str = "/usr/bin/tr";
const SLEEP: &str = "/usr/bin/sleep";

fn audio() -> Vec<f32> {
    vec![0.0; N]
}

fn ok_response(text: &str) -> Response {
    Response {
        status: Status::Ok,
        no_speech: 0.25,
        text: text.to_string(),
    }
}

fn bytes_of(r: &Response) -> Vec<u8> {
    let mut v = Vec::new();
    write_response(&mut v, r).expect("respuesta válida");
    v
}

/// Carpeta temporal propia: ayudantes falsos, respuestas, pids y registros.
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

    /// Escribe `name` como script ejecutable. Va por `rename`: sustituir uno ya lanzado no da
    /// `ETXTBSY` mientras su proceso agoniza. Y lo escribe otro proceso: un descriptor de escritura
    /// abierto aquí lo heredaría el `fork` de otra prueba hasta su `exec`, y lanzar el script en
    /// ese intervalo daba `ETXTBSY` (1 de cada ~400 ejecuciones).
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

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.path(name);
        fs::write(&p, bytes).expect("escribir");
        p
    }

    fn model(&self) -> PathBuf {
        self.path("model.bin")
    }

    fn transcriber(&self, script: &Path) -> LocalTranscriber {
        self.transcriber_in(script, Arc::new(Semaphore::new(1)))
    }

    /// Un transcriptor que comparte la ranura `slot` con otros (ADR-37).
    fn transcriber_in(&self, script: &Path, slot: Arc<Semaphore>) -> LocalTranscriber {
        self.transcriber_with_ram(script, slot, plenty)
    }

    /// Como [`Env::transcriber_in`], con el lector de RAM que diga la prueba (W-13a).
    fn transcriber_with_ram(
        &self,
        script: &Path,
        slot: Arc<Semaphore>,
        ram: fn() -> io::Result<RamInfo>,
    ) -> LocalTranscriber {
        LocalTranscriber::new(script.to_path_buf(), self.model(), 2, slot, ram)
    }

    /// Ayudante bueno: escribe «listo» y contesta con `resp` a cada petición; sale con el EOF.
    fn good_body(&self, resp: &Path) -> String {
        let req = self.path("req.bin");
        format!(
            "printf '\\001'\nwhile :; do\n  {HEAD} -c {REQ} > '{req}'\n  [ -s '{req}' ] || exit 0\n  {CAT} '{resp}'\ndone",
            req = req.display(),
            resp = resp.display()
        )
    }

    fn good(&self, name: &str, text: &str) -> PathBuf {
        let resp = self.file(&format!("{name}.resp"), &bytes_of(&ok_response(text)));
        self.script(name, &self.good_body(&resp))
    }

    fn pid_file(&self) -> PathBuf {
        self.path("pid")
    }
}

/// W-13a: lectores de RAM falsos. `plenty` es lo normal; los demás, los bordes de las 500 MB.
fn plenty() -> io::Result<RamInfo> {
    Ok(RamInfo {
        total_mb: 8192,
        avail_mb: 4096,
    })
}

fn avail_499() -> io::Result<RamInfo> {
    Ok(RamInfo {
        total_mb: 8192,
        avail_mb: 499,
    })
}

fn avail_500() -> io::Result<RamInfo> {
    Ok(RamInfo {
        total_mb: 8192,
        avail_mb: 500,
    })
}

fn avail_600() -> io::Result<RamInfo> {
    Ok(RamInfo {
        total_mb: 8192,
        avail_mb: 600,
    })
}

fn ram_unreadable() -> io::Result<RamInfo> {
    Err(io::Error::other("sin /proc/meminfo"))
}

/// Cuelga sin leer stdin: el EOF no lo despierta, solo SIGKILL lo para. `exec` conserva el pid.
fn hang() -> String {
    format!("exec {SLEEP} 1000")
}

/// Corre la prueba en su propio hilo y runtime (con el reloj pausado si `paused`) y falla si no vuelve
/// en 30 s reales: si el ayudante colgado no muriera, la prueba fallaría en vez de colgarse.
fn bounded<F: Future<Output = ()> + 'static>(
    paused: bool,
    test: impl FnOnce() -> F + Send + 'static,
) {
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(paused)
            .build()
            .expect("runtime");
        rt.block_on(test());
        tx.send(()).expect("aviso");
    });
    match rx.recv_timeout(secs(30)) {
        Ok(()) => worker.join().expect("hilo"),
        // El hilo terminó sin avisar: la prueba falló; que salga su pánico.
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            std::panic::resume_unwind(worker.join().expect_err("pánico"))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("la prueba no volvió en 30 s: el ayudante colgado no murió")
        }
    }
}

/// Vivo y sin recoger como zombi, o no.
fn alive(pid: u32) -> bool {
    stat_state(pid).is_some_and(|s| s != 'Z')
}

async fn read_pid(file: &Path) -> u32 {
    assert!(
        wait_until(|| fs::read_to_string(file).is_ok_and(|s| s.trim().parse::<u32>().is_ok()))
            .await,
        "el ayudante no escribió su pid"
    );
    fs::read_to_string(file)
        .expect("pid")
        .trim()
        .parse()
        .expect("pid")
}

async fn go_local(t: &mut LocalTranscriber) -> Result<Heard, SttError> {
    t.transcribe(&audio(), &CancellationToken::new()).await
}

fn echo_pid(env: &Env) -> String {
    format!("echo $$ > '{}'", env.pid_file().display())
}

#[tokio::test]
async fn argv_exacto_y_entorno_vacio() {
    let env = Env::new();
    let script = env.script(
        "stt",
        &format!("{}\nprintf '\\001'\nread x", echo_pid(&env)),
    );
    let mut t = env.transcriber(&script);
    t.start().await.expect("start");
    let pid = read_pid(&env.pid_file()).await;
    let args = cmdline(pid).expect("cmdline");
    assert_eq!(
        args,
        [
            "/bin/sh",
            script.to_str().expect("utf8"),
            "--model",
            env.model().to_str().expect("utf8"),
            "--threads",
            "2"
        ]
    );
    assert_eq!(
        environ(pid).expect("environ"),
        b"",
        "entorno vacío (env_clear)"
    );
    assert_eq!(
        fs::read_link(format!("/proc/{pid}/cwd")).expect("cwd"),
        Path::new("/"),
        "directorio de trabajo /"
    );
    t.release().await;
}

#[tokio::test]
async fn el_ayudante_corre_con_prioridad_10() {
    let env = Env::new();
    let script = env.script(
        "stt",
        &format!("{}\nprintf '\\001'\nread x", echo_pid(&env)),
    );
    let mut t = env.transcriber(&script);
    t.start().await.expect("start");
    let pid = read_pid(&env.pid_file()).await;
    assert_eq!(nice(pid), Some(10), "campo nice de /proc/<pid>/stat");
    t.release().await;
}

#[tokio::test]
async fn una_respuesta_correcta_se_lee_y_el_mismo_ayudante_atiende_varias() {
    let env = Env::new();
    let resp = env.file("r.bin", &bytes_of(&ok_response("¿Qué hora es, ñandú? 🎙")));
    let launches = env.path("launches");
    let body = format!(
        "{}\necho x >> '{}'\n{}",
        echo_pid(&env),
        launches.display(),
        env.good_body(&resp)
    );
    let script = env.script("stt", &body);
    let mut t = env.transcriber(&script);
    for _ in 0..2 {
        assert_eq!(
            go_local(&mut t).await,
            Ok(Heard {
                text: "¿Qué hora es, ñandú? 🎙".into(),
                no_speech: Some(0.25)
            })
        );
    }
    assert_eq!(
        fs::read_to_string(&launches)
            .expect("registro")
            .lines()
            .count(),
        1,
        "un solo lanzamiento para las dos peticiones"
    );
    t.release().await;
}

#[tokio::test]
async fn start_precarga_y_la_primera_peticion_no_relanza() {
    let env = Env::new();
    let launches = env.path("launches");
    let resp = env.file("r.bin", &bytes_of(&ok_response("hola")));
    let script = env.script(
        "stt",
        &format!(
            "echo x >> '{}'\n{}",
            launches.display(),
            env.good_body(&resp)
        ),
    );
    let mut t = env.transcriber(&script);
    t.start().await.expect("start");
    t.start().await.expect("start repetido no relanza");
    assert_eq!(go_local(&mut t).await.expect("hola").text, "hola");
    assert_eq!(
        fs::read_to_string(&launches)
            .expect("registro")
            .lines()
            .count(),
        1
    );
    t.release().await;
}

#[test]
fn sin_listo_en_10_s_muere_y_la_siguiente_lo_relanza() {
    bounded(true, || async {
        let env = Env::new();
        // Nunca escribe «listo» y no lee stdin: solo SIGKILL lo para.
        let script = env.script("stt", &format!("{}\n{}", echo_pid(&env), hang()));
        let mut t = env.transcriber(&script);
        // Una tarea siempre lista impide que el reloj pausado salte a los 10 s antes de que el `sh`
        // escriba su pid.
        let pid_file = env.pid_file();
        let has_pid = move || fs::read_to_string(&pid_file).is_ok_and(|s| s.ends_with('\n'));
        let spin = tokio::spawn(async move {
            while !has_pid() {
                tokio::task::yield_now().await;
            }
        });
        let t0 = Instant::now();
        assert_eq!(go_local(&mut t).await, Err(SttError::Timeout));
        assert_eq!(t0.elapsed(), secs(10), "el plazo hasta «listo» es de 10 s");
        spin.await.expect("sondeo");
        // Con el reloj pausado, las lecturas del `sh` real no avanzan solas: se reanuda.
        tokio::time::resume();
        let pid = read_pid(&env.pid_file()).await;
        // Sin sondeo: `transcribe` vuelve con el ayudante ya muerto y recogido.
        assert!(!exists(pid), "el ayudante colgado debe morir y recogerse");
        env.good("stt", "otra vez");
        assert_eq!(go_local(&mut t).await.expect("relanzado").text, "otra vez");
        t.release().await;
    });
}

#[test]
fn sin_respuesta_en_el_plazo_muere_y_la_siguiente_lo_relanza() {
    bounded(false, || async {
        let env = Env::new();
        // «Listo», lee la petición y se cuelga sin leer más.
        let script = env.script(
            "stt",
            &format!(
                "{}\nprintf '\\001'\n{HEAD} -c {REQ} > /dev/null\n{}",
                echo_pid(&env),
                hang()
            ),
        );
        let mut t = env.transcriber(&script);
        t.start().await.expect("start");
        let pid = read_pid(&env.pid_file()).await;
        // Pausa solo la petición: así «listo» no compite con el reloj virtual.
        tokio::time::pause();
        let t0 = Instant::now();
        assert_eq!(go_local(&mut t).await, Err(SttError::Timeout));
        // GREEN: con el reloj pausado a mitad, el instante no cae en un milisegundo exacto y tokio
        // redondea el plazo al milisegundo siguiente: 15,001 s. Con `start_paused` (prueba de 10 s) es exacto.
        let waited = t0.elapsed();
        assert!(
            (request_timeout(N)..=request_timeout(N) + ms(1)).contains(&waited),
            "el plazo por petición con un audio corto es `request_timeout` (30 s): {waited:?}"
        );
        tokio::time::resume();
        assert!(!exists(pid), "el ayudante colgado debe morir y recogerse");
        env.good("stt", "relanzado");
        assert_eq!(go_local(&mut t).await.expect("relanzado").text, "relanzado");
        t.release().await;
    });
}

/// G2 de AR-06: el plazo proporcional se aplica de punta a punta. 15 s de audio dan 40 s, no los 30
/// del suelo: a los 39,9 s sigue esperando y a los 40 s vence.
#[test]
fn con_15_s_de_audio_el_plazo_es_de_40_s() {
    const N15: usize = 15 * 16_000;
    bounded(false, || async {
        let env = Env::new();
        let script = env.script(
            "stt",
            &format!(
                "{}\nprintf '\\001'\n{HEAD} -c {} > /dev/null\n{}",
                echo_pid(&env),
                4 + 4 * N15,
                hang()
            ),
        );
        let mut t = env.transcriber(&script);
        t.start().await.expect("start");
        let pid = read_pid(&env.pid_file()).await;
        assert_eq!(request_timeout(N15), secs(40));
        tokio::time::pause();
        let t0 = Instant::now();
        let audio5 = vec![0.0; N15];
        let cancel = CancellationToken::new();
        {
            let mut fut = t.transcribe(&audio5, &cancel);
            tokio::select! {
                biased;
                r = &mut fut => panic!("venció antes de los 40 s ({:?}): {r:?}", t0.elapsed()),
                () = tokio::time::sleep(ms(39_900)) => {}
            }
            // Si venciera antes, el reloj pausado puede saltar a los 19,9 s mientras se recoge al
            // ayudante muerto: lo que lo delata es el instante final, no esta rama.
            assert_eq!(fut.await, Err(SttError::Timeout));
        }
        let waited = t0.elapsed();
        assert!(
            (secs(40)..=secs(40) + ms(1)).contains(&waited),
            "con 15 s de audio el plazo es de 40 s: {waited:?}"
        );
        tokio::time::resume();
        assert!(!exists(pid), "el ayudante colgado debe morir y recogerse");
        t.release().await;
    });
}

/// «Listo», lee la petición y se cuelga sin leer stdin.
fn hung_after_request(env: &Env) -> PathBuf {
    env.script(
        "stt",
        &format!(
            "{}\nprintf '\\001'\n{HEAD} -c {REQ} > /dev/null\n{}",
            echo_pid(env),
            hang()
        ),
    )
}

#[tokio::test]
async fn cancelar_a_mitad_mata_el_ayudante_y_la_siguiente_lo_relanza() {
    let env = Env::new();
    let script = hung_after_request(&env);
    let mut t = env.transcriber(&script);
    t.start().await.expect("start");
    let pid = read_pid(&env.pid_file()).await;
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(ms(100)).await;
        c2.cancel();
    });
    let r = tokio::time::timeout(secs(5), t.transcribe(&audio(), &cancel))
        .await
        .expect("cancelar no volvió: el ayudante colgado no murió");
    assert_eq!(r, Err(SttError::Cancelled));
    assert!(!exists(pid), "cancelar mata y recoge al ayudante");
    env.good("stt", "tras cancelar");
    assert_eq!(
        go_local(&mut t).await.expect("relanzado").text,
        "tras cancelar"
    );
    t.release().await;
}

#[tokio::test]
async fn soltar_el_futuro_a_medias_mata_el_ayudante_y_la_siguiente_lo_relanza() {
    let env = Env::new();
    let script = hung_after_request(&env);
    let mut t = env.transcriber(&script);
    t.start().await.expect("start");
    let pid = read_pid(&env.pid_file()).await;
    // Un plazo externo suelta el futuro con la petición a medias.
    let r = tokio::time::timeout(ms(300), go_local(&mut t)).await;
    assert!(r.is_err(), "debía vencer el plazo externo: {r:?}");
    assert!(
        wait_until(|| !alive(pid)).await,
        "soltado a medias, el ayudante muere (kill_on_drop)"
    );
    env.good("stt", "tras soltar");
    assert_eq!(
        go_local(&mut t).await.expect("relanzado").text,
        "tras soltar"
    );
    t.release().await;
}

#[tokio::test]
async fn con_el_token_ya_cancelado_no_hay_texto_ni_se_lanza_el_ayudante() {
    let env = Env::new();
    // Un ayudante que no existe: intentar lanzarlo daría `Helper`, no `Cancelled`. (Un archivo de
    // lanzamientos no basta: el SIGKILL de la cancelación llegaría antes que su `echo`.)
    let mut t = env.transcriber(&env.path("no-existe"));
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(
        t.transcribe(&audio(), &cancel).await,
        Err(SttError::Cancelled)
    );
}

// ====================================================================================
// F5-U08a, ADR-37: la ranura del Whisper local (nunca dos ayudantes a la vez)
// ====================================================================================

/// Ayudante bueno que anota su pid en `pid_name`.
fn good_with_pid(env: &Env, name: &str, pid_name: &str) -> PathBuf {
    let resp = env.file(&format!("{name}.resp"), &bytes_of(&ok_response("hola")));
    env.script(
        name,
        &format!(
            "echo $$ > '{}'\n{}",
            env.path(pid_name).display(),
            env.good_body(&resp)
        ),
    )
}

#[tokio::test]
async fn ranura_el_segundo_no_lanza_nada_mientras_el_primero_tenga_el_ayudante() {
    let env = Env::new();
    let slot = Arc::new(Semaphore::new(1));
    let mut a = env.transcriber_in(&good_with_pid(&env, "stt-a", "pid-a"), slot.clone());
    let mut b = env.transcriber_in(&good_with_pid(&env, "stt-b", "pid-b"), slot.clone());
    a.start().await.expect("A arranca");
    let pid_a = read_pid(&env.path("pid-a")).await;
    assert_eq!(slot.available_permits(), 0);

    // B espera el permiso: el plazo externo lo suelta y B no llegó a lanzar nada.
    let r = tokio::time::timeout(ms(400), b.start()).await;
    assert!(
        r.is_err(),
        "B no debía arrancar con la ranura tomada: {r:?}"
    );
    assert!(!env.path("pid-b").exists(), "B no lanzó su ayudante");
    assert!(alive(pid_a), "A sigue con el suyo");

    a.release().await;
    assert!(!exists(pid_a));
    b.start().await.expect("B arranca al quedar libre");
    read_pid(&env.path("pid-b")).await;
    b.release().await;
    assert_eq!(slot.available_permits(), 1);
}

// Requiere ≥ 500 MB disponibles en el equipo de pruebas (`read_ram` real, W-13a).
#[tokio::test]
async fn ranura_dos_fallback_de_from_config_con_el_mismo_semaforo_la_comparten() {
    let env = Env::new();
    let slot = Arc::new(Semaphore::new(1));
    let (_d, s) = secrets("");
    let make = |script| {
        from_config(
            &voice(SttChoice::Local),
            &s,
            &env.path("models"),
            script,
            slot.clone(),
        )
    };
    let mut a = make(good_with_pid(&env, "stt-a", "pid-a"));
    let mut b = make(good_with_pid(&env, "stt-b", "pid-b"));
    let h = a
        .transcribe(&audio(), &CancellationToken::new())
        .await
        .expect("A responde");
    assert_eq!(h.text, "hola");
    assert_eq!(slot.available_permits(), 0, "A tiene la ranura");
    let r = tokio::time::timeout(ms(400), b.transcribe(&audio(), &CancellationToken::new())).await;
    assert!(r.is_err(), "B espera la ranura de A: {r:?}");
    assert!(!env.path("pid-b").exists(), "B no lanzó su ayudante");
    a.release().await;
    let h = b
        .transcribe(&audio(), &CancellationToken::new())
        .await
        .expect("B responde con la ranura libre");
    assert_eq!(h.text, "hola");
    b.release().await;
    assert_eq!(slot.available_permits(), 1);
}

#[tokio::test]
async fn ranura_cancelar_al_que_espera_lo_saca_de_la_cola() {
    let env = Env::new();
    let slot = Arc::new(Semaphore::new(1));
    let mut a = env.transcriber_in(&good_with_pid(&env, "stt-a", "pid-a"), slot.clone());
    let mut b = env.transcriber_in(&good_with_pid(&env, "stt-b", "pid-b"), slot.clone());
    let mut c = env.transcriber_in(&good_with_pid(&env, "stt-c", "pid-c"), slot.clone());
    a.start().await.expect("A arranca");

    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    let canceller = async move {
        tokio::time::sleep(ms(100)).await;
        c2.cancel();
    };
    let samples = audio();
    let (r, ()) = tokio::join!(b.transcribe(&samples, &cancel), canceller);
    assert_eq!(r, Err(SttError::Cancelled));
    assert!(!env.path("pid-b").exists(), "B cancelado no lanzó nada");

    // Sin un B fantasma delante de él, C coge el permiso en cuanto A lo suelta.
    a.release().await;
    assert_eq!(slot.available_permits(), 1, "B no dejó el permiso tomado");
    let r = tokio::time::timeout(secs(5), c.start()).await;
    assert!(matches!(r, Ok(Ok(()))), "C arranca: {r:?}");
    c.release().await;
}

#[tokio::test]
async fn ranura_si_el_ayudante_muere_queda_libre() {
    let env = Env::new();
    let slot = Arc::new(Semaphore::new(1));
    // «Listo» y a morir: la petición no recibe respuesta.
    let script = env.script("stt", "printf '\\001'\nexit 3");
    let mut a = env.transcriber_in(&script, slot.clone());
    a.start().await.expect("dijo listo");
    assert_eq!(slot.available_permits(), 0, "vivo, tiene la ranura");
    let r = go_local(&mut a).await;
    assert!(matches!(r, Err(SttError::Helper(_))), "{r:?}");
    assert_eq!(slot.available_permits(), 1, "muerto, la ranura queda libre");
}

#[tokio::test]
async fn ranura_soltar_el_futuro_a_medias_la_libera() {
    let env = Env::new();
    let slot = Arc::new(Semaphore::new(1));
    let script = hung_after_request(&env);
    let mut a = env.transcriber_in(&script, slot.clone());
    a.start().await.expect("start");
    let pid = read_pid(&env.pid_file()).await;
    assert_eq!(slot.available_permits(), 0);
    let r = tokio::time::timeout(ms(300), go_local(&mut a)).await;
    assert!(r.is_err(), "debía vencer el plazo externo: {r:?}");
    assert!(wait_until(|| !alive(pid)).await, "el ayudante muere");
    assert!(
        wait_until(|| slot.available_permits() == 1).await,
        "soltar el futuro libera la ranura"
    );
}

#[test]
fn ranura_con_el_permiso_tomado_el_plazo_da_ocupado() {
    bounded(true, || async {
        let env = Env::new();
        let slot = Arc::new(Semaphore::new(1));
        let _held = slot.clone().acquire_owned().await.expect("permiso");
        // Un ayudante que no existe: si se intentara lanzar saldría otro error, no «ocupado».
        let mut t = env.transcriber_in(&env.path("no-existe"), slot.clone());
        let t0 = Instant::now();
        let r = go_local(&mut t).await;
        assert_eq!(r, Err(SttError::Busy), "con la ranura tomada: ocupado");
        assert!(SttError::Busy.to_string().contains("ocupado"));
        assert!(t0.elapsed() >= READY_TIMEOUT, "esperó el plazo de «listo»");
    });
}

#[tokio::test]
async fn release_deja_ni_proceso_ni_zombi() {
    let env = Env::new();
    let resp = env.file("r.bin", &bytes_of(&ok_response("hola")));
    let script = env.script(
        "stt",
        &format!("{}\n{}", echo_pid(&env), env.good_body(&resp)),
    );
    let mut t = env.transcriber(&script);
    assert_eq!(go_local(&mut t).await.expect("hola").text, "hola");
    let pid = read_pid(&env.pid_file()).await;
    assert!(exists(pid));
    let t0 = std::time::Instant::now();
    t.release().await;
    let waited = t0.elapsed();
    // Sale con el EOF de stdin: no espera a `RELEASE_GRACE` ni al SIGKILL.
    assert!(
        waited < RELEASE_GRACE / 2,
        "release con un ayudante que sale con el EOF: {waited:?}"
    );
    // Sin sondeo: al volver `release`, el ayudante ya está recogido (ni vivo ni `Z`).
    assert!(!exists(pid), "/proc/{pid} debe haber desaparecido");
    t.release().await; // repetir no hace nada
}

#[tokio::test]
async fn release_sin_ayudante_no_hace_nada() {
    let env = Env::new();
    let script = env.good("stt", "hola");
    let mut t = env.transcriber(&script);
    t.release().await;
    assert!(
        pids_with_arg(script.to_str().expect("utf8")).is_empty(),
        "release no lanza nada"
    );
}

#[tokio::test]
async fn release_mata_con_sigkill_al_que_ignora_el_cierre_de_stdin() {
    let env = Env::new();
    let script = env.script(
        "stt",
        &format!("{}\nprintf '\\001'\nexec {SLEEP} 1000", echo_pid(&env)),
    );
    let mut t = env.transcriber(&script);
    t.start().await.expect("start");
    let pid = read_pid(&env.pid_file()).await;
    let t0 = std::time::Instant::now();
    t.release().await;
    let waited = t0.elapsed();
    assert!(
        waited >= ms(900),
        "espera cerca de 1 s antes del SIGKILL: {waited:?}"
    );
    assert!(waited < secs(4), "no se queda esperando: {waited:?}");
    assert!(!exists(pid), "tras SIGKILL, recogido");
}

#[tokio::test]
async fn si_el_ayudante_muere_solo_es_helper_y_se_relanza() {
    let env = Env::new();
    let script = env.script(
        "stt",
        &format!("{}\nprintf '\\001'\nexit 0", echo_pid(&env)),
    );
    let mut t = env.transcriber(&script);
    let r = go_local(&mut t).await;
    assert!(
        matches!(&r, Err(SttError::Helper(m)) if m.contains("código 0") && m.contains("E/S")),
        "EOF = murió, no cierre limpio, con el código y el error de E/S: {r:?}"
    );
    let pid = read_pid(&env.pid_file()).await;
    assert!(wait_until(|| !exists(pid)).await, "el muerto se recoge");
    env.good("stt", "de nuevo");
    assert_eq!(go_local(&mut t).await.expect("relanzado").text, "de nuevo");
    t.release().await;
}

#[tokio::test]
async fn codigos_de_salida_del_ayudante_se_traducen_con_su_motivo() {
    // (cuerpo, texto que debe llevar el motivo)
    let casos = [
        ("echo fallo >&2\nexit 2".to_string(), "arranque"),
        (
            format!("printf '\\001'\n{HEAD} -c {REQ} > /dev/null\nexit 1"),
            "protocolo",
        ),
        ("exit 7".to_string(), "código 7"),
        ("kill -9 $$".to_string(), "señal 9"),
    ];
    for (body, motivo) in casos {
        let env = Env::new();
        let script = env.script("stt", &body);
        let mut t = env.transcriber(&script);
        match go_local(&mut t).await {
            Err(SttError::Helper(m)) => {
                assert!(
                    m.contains(motivo),
                    "{body:?}: el motivo «{m}» debe mencionar «{motivo}»"
                );
            }
            otro => panic!("{body:?}: se esperaba Helper, salió {otro:?}"),
        }
        t.release().await;
    }
}

#[tokio::test]
async fn respuestas_invalidas_son_helper_y_matan_al_ayudante() {
    let mut nan = vec![0u8];
    nan.extend_from_slice(&f32::NAN.to_le_bytes());
    nan.extend_from_slice(&4u32.to_le_bytes());
    nan.extend_from_slice(b"hola");
    let mut utf8 = vec![0u8];
    utf8.extend_from_slice(&0.5f32.to_le_bytes());
    utf8.extend_from_slice(&2u32.to_le_bytes());
    utf8.extend_from_slice(&[0xff, 0xfe]);
    let mut grande = vec![0u8];
    grande.extend_from_slice(&0.5f32.to_le_bytes());
    grande.extend_from_slice(&4097u32.to_le_bytes());
    let mut estado = vec![2u8];
    estado.extend_from_slice(&0.5f32.to_le_bytes());
    estado.extend_from_slice(&0u32.to_le_bytes());
    // (nombre, bytes, el ayudante termina solo después de escribirlos)
    let casos: Vec<(&str, Vec<u8>, bool)> = vec![
        (
            "cortada",
            bytes_of(&ok_response("hola"))[..5].to_vec(),
            true,
        ),
        ("estado desconocido", estado, false),
        ("longitud pasada de 4096", grande, false),
        ("no_speech NaN", nan, false),
        ("UTF-8 inválido", utf8, false),
    ];
    for (nombre, bytes, sale) in casos {
        let env = Env::new();
        let raw = env.file("raw.bin", &bytes);
        let fin = if sale { "exit 0".to_string() } else { hang() };
        let script = env.script(
            "stt",
            &format!(
                "{}\nprintf '\\001'\n{HEAD} -c {REQ} > /dev/null\n{CAT} '{}'\n{fin}",
                echo_pid(&env),
                raw.display()
            ),
        );
        let mut t = env.transcriber(&script);
        let r = tokio::time::timeout(secs(5), go_local(&mut t))
            .await
            .unwrap_or_else(|_| panic!("{nombre}: no volvió, el ayudante colgado no murió"));
        assert!(matches!(r, Err(SttError::Helper(_))), "{nombre}: {r:?}");
        let pid = read_pid(&env.pid_file()).await;
        assert!(!exists(pid), "{nombre}: el ayudante debe morir y recogerse");
        t.release().await;
    }
}

#[tokio::test]
async fn un_listo_distinto_de_0x01_es_helper() {
    let env = Env::new();
    let resp = env.file("r.bin", &bytes_of(&ok_response("hola")));
    // Tras el «listo» malo contesta bien: si se aceptara, saldría «hola».
    let script = env.script(
        "stt",
        &format!(
            "{}\nprintf '\\002'\n{HEAD} -c {REQ} > /dev/null\n{CAT} '{}'\n{}",
            echo_pid(&env),
            resp.display(),
            hang()
        ),
    );
    let mut t = env.transcriber(&script);
    let r = tokio::time::timeout(secs(5), go_local(&mut t))
        .await
        .expect("no volvió");
    assert!(
        matches!(&r, Err(SttError::Helper(m)) if m.contains("listo")),
        "{r:?}"
    );
    assert!(
        !exists(read_pid(&env.pid_file()).await),
        "muerto y recogido"
    );
}

#[tokio::test]
async fn respuesta_con_estado_error_es_helper_mata_registra_y_relanza() {
    let (log, _guard) = capture();
    let env = Env::new();
    // `no_speech` = 0 diría «hay voz»; con estado Error no debe leerse como texto ni como silencio.
    let resp = Response {
        status: Status::Error,
        no_speech: 0.0,
        text: String::new(),
    };
    let raw = env.file("r.bin", &bytes_of(&resp));
    let script = env.script(
        "stt",
        &format!(
            "{}\necho DETALLE-DEL-AYUDANTE >&2\n{}",
            echo_pid(&env),
            env.good_body(&raw)
        ),
    );
    let mut t = env.transcriber(&script);
    let r = go_local(&mut t).await;
    assert!(matches!(r, Err(SttError::Helper(_))), "{r:?}");
    let pid = read_pid(&env.pid_file()).await;
    assert!(!exists(pid), "como los demás fallos: muerto y recogido");
    assert!(
        wait_until(|| log.text().contains("DETALLE-DEL-AYUDANTE")).await,
        "registra el stderr: {}",
        log.text()
    );
    assert!(log.text().contains("WARN"), "{}", log.text());
    env.good("stt", "relanzado");
    assert_eq!(go_local(&mut t).await.expect("relanzado").text, "relanzado");
    t.release().await;
}

#[tokio::test]
async fn texto_vacio_en_blanco_o_con_u_fffd_es_no_se_entendio() {
    for text in ["", "   \n\t", "\u{FFFD}", " \u{FFFD}\u{FFFD} "] {
        let env = Env::new();
        let script = env.good("stt", text);
        let mut t = env.transcriber(&script);
        assert_eq!(go_local(&mut t).await, Err(SttError::Empty), "{text:?}");
        t.release().await;
    }
}

#[tokio::test]
async fn audio_de_mas_de_max_samples_es_error_de_entrada_sin_lanzar_nada() {
    let env = Env::new();
    let launches = env.path("launches");
    let resp = env.file("r.bin", &bytes_of(&ok_response("hola")));
    let script = env.script(
        "stt",
        &format!(
            "echo x >> '{}'\n{}",
            launches.display(),
            env.good_body(&resp)
        ),
    );
    let mut t = env.transcriber(&script);
    let largo = vec![0.0f32; MAX_SAMPLES + 1];
    assert_eq!(
        t.transcribe(&largo, &CancellationToken::new()).await,
        Err(SttError::TooLong)
    );
    assert!(!launches.exists(), "no se lanzó el ayudante");
    t.release().await;
}

#[tokio::test]
async fn exactamente_max_samples_llega_al_ayudante() {
    let env = Env::new();
    let resp = env.file("r.bin", &bytes_of(&ok_response("justo")));
    let req = env.path("req.bin");
    let bytes = 4 + 4 * MAX_SAMPLES;
    let script = env.script(
        "stt",
        &format!(
            "printf '\\001'\n{HEAD} -c {bytes} > '{}'\n{CAT} '{}'\nread x",
            req.display(),
            resp.display()
        ),
    );
    let mut t = env.transcriber(&script);
    let justo = vec![0.0f32; MAX_SAMPLES];
    assert_eq!(
        t.transcribe(&justo, &CancellationToken::new())
            .await
            .expect("el límite es inclusivo")
            .text,
        "justo"
    );
    assert_eq!(
        fs::metadata(&req).expect("petición").len(),
        u64::try_from(bytes).expect("cabe")
    );
    t.release().await;
}

// ---- stderr del ayudante ----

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

/// Registro de esta prueba (hilo actual): vale mientras viva la guarda.
fn capture() -> (Log, tracing::subscriber::DefaultGuard) {
    // GREEN: con un solo despachador vivo, tracing-core calcula el interés de un `warn!` nuevo con el
    // del hilo que lo toca primero; si es otra prueba sin registro, queda en caché como «nunca» y
    // esta no lo ve (fallaba 2 de cada 3 veces en paralelo). Un segundo despachador fijo lo evita.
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

/// 100 KiB de `Q` por stderr.
fn garbage() -> String {
    format!("{HEAD} -c 102400 /dev/zero | {TR} '\\0' Q >&2")
}

#[tokio::test]
async fn un_stderr_enorme_no_bloquea_al_ayudante_y_no_se_registra_si_todo_va_bien() {
    let (log, _guard) = capture();
    let env = Env::new();
    let resp = env.file("r.bin", &bytes_of(&ok_response("hola")));
    let script = env.script("stt", &format!("{}\n{}", garbage(), env.good_body(&resp)));
    let mut t = env.transcriber(&script);
    let r = tokio::time::timeout(secs(8), go_local(&mut t))
        .await
        .expect("el stderr lleno bloqueó al ayudante");
    assert_eq!(r.expect("hola").text, "hola");
    t.release().await;
    assert_eq!(
        log.text().matches('Q').count(),
        0,
        "sin fallo no se registra stderr"
    );
}

#[tokio::test]
async fn ante_un_fallo_el_stderr_se_registra_recortado_y_saneado() {
    let (log, _guard) = capture();
    let env = Env::new();
    let script = env.script(
        "stt",
        &format!(
            "printf 'MOTIVO-UNICO \\033]0;pwn\\007fin\\n' >&2\n{}\nexit 2",
            garbage()
        ),
    );
    let mut t = env.transcriber(&script);
    let r = go_local(&mut t).await;
    assert!(matches!(r, Err(SttError::Helper(_))), "{r:?}");
    assert!(
        wait_until(|| log.text().contains("MOTIVO-UNICO")).await,
        "falta el motivo en el registro: {}",
        log.text()
    );
    let text = log.text();
    assert!(text.contains("WARN"), "{text}");
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{7}'),
        "sin caracteres de control: {text:?}"
    );
    assert!(text.matches('Q').count() <= 4096, "tope de 4 KiB");
    assert!(
        text.len() < 8192,
        "registro recortado: {} bytes",
        text.len()
    );
    t.release().await;
}

// ---- factoría y ruta del ayudante ----

/// `whisper_model` es privado: el de por defecto.
fn voice(stt: SttChoice) -> VoiceConfig {
    let mut v = VoiceConfig::default();
    v.stt = stt;
    v
}

fn secrets(content: &str) -> (TempDir, Secrets) {
    let dir = tempfile::tempdir().expect("tmp");
    let file = dir.path().join("secrets.toml");
    fs::write(&file, content).expect("escribir");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).expect("chmod");
    let s = Secrets::load(&file).expect("secretos");
    (dir, s)
}

#[test]
fn from_config_local_no_tiene_remoto_ni_avisa() {
    let (log, _guard) = capture();
    let (_d, s) = secrets("");
    let f = from_config(
        &voice(SttChoice::Local),
        &s,
        Path::new("/m"),
        PathBuf::from("/usr/bin/dayana-stt"),
        Arc::new(Semaphore::new(1)),
    );
    assert!(!f.has_remote());
    assert_eq!(log.text(), "", "con `local` no hay nada que avisar");
}

#[test]
fn from_config_remoto_sin_clave_no_tiene_remoto_y_avisa_con_el_nombre() {
    for (stt, nombre) in [
        (SttChoice::Groq, "groq"),
        (SttChoice::OpenRouter, "openrouter"),
        (SttChoice::Nvidia, "nvidia"),
    ] {
        let (log, _guard) = capture();
        let (_d, s) = secrets("");
        let f = from_config(
            &voice(stt),
            &s,
            Path::new("/m"),
            PathBuf::from("/usr/bin/dayana-stt"),
            Arc::new(Semaphore::new(1)),
        );
        assert!(!f.has_remote(), "{nombre}");
        let text = log.text();
        assert!(
            text.contains("WARN") && text.contains(nombre),
            "{nombre}: {text:?}"
        );
    }
}

#[test]
fn from_config_con_clave_tiene_remoto_sin_filtrar_la_clave() {
    // `nvidia` (Riva, F3-U01c) ya no es un `shortcut:`: con clave hay remoto y ningún aviso.
    for (stt, nombre) in [
        (SttChoice::Groq, "groq"),
        (SttChoice::OpenRouter, "openrouter"),
        (SttChoice::Nvidia, "nvidia"),
    ] {
        let (log, _guard) = capture();
        let (_d, s) = secrets(&format!("{nombre} = \"gsk-CLAVE-SECRETA-1\"\n"));
        let f = from_config(
            &voice(stt),
            &s,
            Path::new("/m"),
            PathBuf::from("/usr/bin/dayana-stt"),
            Arc::new(Semaphore::new(1)),
        );
        assert!(f.has_remote(), "{nombre}: con clave hay Whisper remoto");
        let text = log.text();
        assert!(!text.contains("CLAVE-SECRETA"), "{nombre}: {text:?}");
        assert!(!text.contains("WARN"), "{nombre}: sin avisos: {text:?}");
    }
}

// Requiere ≥ 500 MB disponibles en el equipo de pruebas (`read_ram` real, W-13a).
#[tokio::test]
async fn from_config_lanza_el_ayudante_con_models_dir_whisper_model_y_de_1_a_4_hilos() {
    let env = Env::new();
    let args = env.path("args");
    let resp = env.file("r.bin", &bytes_of(&ok_response("hola")));
    let script = env.script(
        "stt",
        &format!(
            "printf '%s\\n' \"$@\" > '{}'\n{}",
            args.display(),
            env.good_body(&resp)
        ),
    );
    let (_d, s) = secrets("");
    let models = env.path("models");
    let mut f = from_config(
        &voice(SttChoice::Local),
        &s,
        &models,
        script,
        Arc::new(Semaphore::new(1)),
    );
    // GREEN: `said` manda `AUDIO` (160 muestras) y el ayudante falso espera `N` (1600): se colgaba
    // hasta el plazo de 30 s. Va con `audio()`, como las demás pruebas del ciclo de vida.
    let h = f
        .transcribe(&audio(), &CancellationToken::new())
        .await
        .expect("debía responder");
    assert_eq!(h.text, "hola");
    let got = fs::read_to_string(&args).expect("argumentos");
    let lines: Vec<&str> = got.lines().collect();
    assert_eq!(lines.len(), 4, "{got:?}");
    assert_eq!(lines[0], "--model");
    assert_eq!(
        lines[1],
        models.join(DEFAULT_WHISPER_MODEL).to_str().expect("utf8")
    );
    assert_eq!(lines[2], "--threads");
    let threads: usize = lines[3].parse().expect("número de hilos");
    assert!((1..=4).contains(&threads), "hilos = {threads}");
}

// Requiere ≥ 500 MB disponibles en el equipo de pruebas (`read_ram` real, W-13a).
#[tokio::test]
async fn fallback_release_libera_el_ayudante_local() {
    let env = Env::new();
    let resp = env.file("r.bin", &bytes_of(&ok_response("hola")));
    let script = env.script(
        "stt",
        &format!("{}\n{}", echo_pid(&env), env.good_body(&resp)),
    );
    let (_d, s) = secrets("");
    let slot = Arc::new(Semaphore::new(1));
    let mut f = from_config(
        &voice(SttChoice::Local),
        &s,
        &env.path("models"),
        script,
        slot.clone(),
    );
    let h = f
        .transcribe(&audio(), &CancellationToken::new())
        .await
        .expect("debía responder");
    assert_eq!(h.text, "hola");
    let pid = read_pid(&env.pid_file()).await;
    assert!(alive(pid));
    assert_eq!(slot.available_permits(), 0, "el local usa la ranura dada");
    f.release().await;
    assert!(!exists(pid), "tras Fallback::release el ayudante no existe");
    assert_eq!(slot.available_permits(), 1, "release suelta la ranura");
}

#[test]
fn helper_path_es_el_hermano_del_ejecutable_y_nunca_el_path() {
    assert_eq!(
        helper_path(Path::new("/usr/lib/dayana/dayana")),
        Some(PathBuf::from("/usr/lib/dayana/dayana-stt"))
    );
    assert_eq!(
        helper_path(Path::new("/dayana")),
        Some(PathBuf::from("/dayana-stt"))
    );
    for exe in ["dayana", "bin/dayana", "./dayana", "", "/"] {
        assert_eq!(helper_path(Path::new(exe)), None, "{exe:?}");
    }
}

// ---- real, a mano ----

/// `DAYANA_STT_BIN=<ruta a dayana-stt> cargo test -p dayana --test it -- voice_stt:: --ignored`, con el
/// modelo en `~/.local/share/dayana/models/ggml-small-q5_1.bin`. G3 de F3-U01d (VPS).
#[tokio::test]
#[ignore = "necesita DAYANA_STT_BIN y el modelo de Whisper"]
async fn real_diez_ciclos_devuelven_la_memoria_y_no_dejan_ayudantes() {
    let bin = PathBuf::from(std::env::var_os("DAYANA_STT_BIN").expect("DAYANA_STT_BIN"));
    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
    let model = home.join(".local/share/dayana/models/ggml-small-q5_1.bin");
    let vm_rss_kb = || -> u64 {
        fs::read_to_string("/proc/self/status")
            .expect("status")
            .lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
            .expect("VmRSS")
    };
    let before = vm_rss_kb();
    for ciclo in 0..10 {
        let mut t = LocalTranscriber::new(
            bin.clone(),
            model.clone(),
            4,
            Arc::new(Semaphore::new(1)),
            read_ram,
        );
        t.start().await.expect("start");
        // 1 s de ceros: lo que diga Whisper da igual, importa que responda (o dé `Empty`).
        let r = t
            .transcribe(&vec![0.0f32; 16_000], &CancellationToken::new())
            .await;
        assert!(
            matches!(r, Ok(_) | Err(SttError::Empty)),
            "ciclo {ciclo}: {r:?}"
        );
        t.release().await;
    }
    let after = vm_rss_kb();
    assert!(
        after.abs_diff(before) <= 2048,
        "VmRSS pasó de {before} kB a {after} kB (más de ±2 MB)"
    );
    let bin_s = bin.to_str().expect("utf8");
    assert!(pids_with_arg(bin_s).is_empty(), "quedan ayudantes vivos");
}

// ====================================================================================
// W-13a (ADR-73, CC-01.4, RF-02.1): Whisper local sin memoria
// ====================================================================================
//
// CONTRATO que fijan estas pruebas:
// - `SttError::NoMemory` (variante nueva, sin datos).
// - `launch` lee la RAM ANTES de pedir la ranura y de lanzar el ayudante: con menos de
//   `WHISPER_NEED_MB` (500) disponibles da `Err(NoMemory)` sin lanzar nada. Si el lector falla, sigue
//   (y lo apunta con `warn!`): no saber la RAM no impide transcribir.
// - El respaldo solo va del remoto al local: con el local sin memoria no hay nadie más a quien
//   mandar el audio, y el error que sale es `NoMemory`.

/// Un ayudante que deja una marca al arrancar: si la marca existe, se lanzó.
fn marking(env: &Env) -> PathBuf {
    env.script(
        "stt-mark",
        &format!("echo $$ > '{}'\n{}", env.path("lanzado").display(), {
            let resp = env.file("mark.resp", &bytes_of(&ok_response("hola")));
            env.good_body(&resp)
        }),
    )
}

#[tokio::test]
async fn sin_memoria_el_local_da_no_memory_y_no_lanza_el_ayudante() {
    let env = Env::new();
    let slot = Arc::new(Semaphore::new(1));
    let mut t = env.transcriber_with_ram(&marking(&env), slot.clone(), avail_499);
    assert_eq!(go_local(&mut t).await, Err(SttError::NoMemory));
    assert!(
        !env.path("lanzado").exists(),
        "no debía lanzar el ayudante sin memoria"
    );
    assert_eq!(slot.available_permits(), 1, "ni tomar la ranura");
    // `start` (la precarga) también lo respeta.
    assert_eq!(t.start().await, Err(SttError::NoMemory));
    assert!(!env.path("lanzado").exists());
}

/// La RAM se mira antes de pedir la ranura: con otra transcripción dentro, el error es `NoMemory` al
/// instante y no «ocupado» tras `READY_TIMEOUT`.
#[tokio::test(start_paused = true)]
async fn la_memoria_se_mira_antes_de_pedir_la_ranura() {
    let env = Env::new();
    let slot = Arc::new(Semaphore::new(0));
    let mut t = env.transcriber_with_ram(&marking(&env), slot, avail_499);
    let before = Instant::now();
    assert_eq!(go_local(&mut t).await, Err(SttError::NoMemory));
    assert!(Instant::now() - before < READY_TIMEOUT);
}

#[tokio::test]
async fn con_500_mb_disponibles_el_ayudante_si_se_lanza_y_con_499_no() {
    let env = Env::new();
    let mut t = env.transcriber_with_ram(&marking(&env), Arc::new(Semaphore::new(1)), avail_500);
    assert_eq!(go_local(&mut t).await.expect("transcribe").text, "hola");
    assert!(env.path("lanzado").exists(), "con 500 MB sí se lanza");
    t.release().await;
}

#[tokio::test]
async fn con_memoria_de_sobra_600_mb_se_lanza_y_se_transcribe() {
    let env = Env::new();
    let mut t = env.transcriber_with_ram(&marking(&env), Arc::new(Semaphore::new(1)), avail_600);
    assert_eq!(go_local(&mut t).await.expect("transcribe").text, "hola");
    assert!(env.path("lanzado").exists());
    t.release().await;
}

#[tokio::test]
async fn si_no_se_puede_leer_la_ram_se_lanza_igual_y_se_avisa_en_el_registro() {
    let (log, _guard) = capture();
    let env = Env::new();
    let mut t =
        env.transcriber_with_ram(&marking(&env), Arc::new(Semaphore::new(1)), ram_unreadable);
    assert_eq!(go_local(&mut t).await.expect("transcribe").text, "hola");
    assert!(env.path("lanzado").exists());
    assert!(
        log.text().contains("no se pudo leer la RAM"),
        "{}",
        log.text()
    );
    t.release().await;
}

/// Seguridad y privacidad (ADR-73, CC-03.3): con Whisper local elegido (sin remoto) y sin memoria,
/// el audio no sale a ninguna parte y el error es `NoMemory`. Con `local` elegido `from_config` no
/// monta remoto aunque haya claves de todos.
#[tokio::test]
async fn con_el_local_elegido_y_sin_memoria_no_hay_remoto_ni_ayudante() {
    let (_d, s) = secrets(
        "groq = \"clave-de-prueba-1\"\nopenrouter = \"clave-de-prueba-2\"\nnvidia = \"clave-de-prueba-3\"\n",
    );
    let chosen = from_config(
        &voice(SttChoice::Local),
        &s,
        Path::new("/m"),
        PathBuf::from("/usr/bin/dayana-stt"),
        Arc::new(Semaphore::new(1)),
    );
    assert!(
        !chosen.has_remote(),
        "con `local` no se monta ningún remoto"
    );

    let env = Env::new();
    let local = env.transcriber_with_ram(&marking(&env), Arc::new(Semaphore::new(1)), avail_499);
    let mut f = Fallback::new(None, Box::new(local));
    assert!(!f.has_remote());
    assert_eq!(
        f.transcribe(&AUDIO, &CancellationToken::new()).await,
        Err(SttError::NoMemory)
    );
    assert_eq!(
        f.local_only(&AUDIO, &CancellationToken::new()).await,
        Err(SttError::NoMemory)
    );
    assert!(!env.path("lanzado").exists());
}

/// Con un remoto elegido que falla y el local sin memoria, sale `NoMemory` y el remoto no recibe el
/// audio una segunda vez; la vía del «sí / no» (`local_only`) no lo llama nunca.
#[tokio::test(start_paused = true)]
async fn con_el_local_sin_memoria_el_audio_no_vuelve_al_remoto_ni_lo_toca_local_only() {
    let env = Env::new();
    let remote = FakeTranscriber::new(vec![Err(provider(ProviderError::Auth))]);
    let spy = remote.spy();
    let local = env.transcriber_with_ram(&marking(&env), Arc::new(Semaphore::new(1)), avail_499);
    let mut f = Fallback::new(Some(Box::new(remote)), Box::new(local));
    assert_eq!(go(&mut f).await, Err(SttError::NoMemory));
    assert_eq!(spy.calls(), 1, "el remoto lo intentó una vez y se enfrió");
    // Segunda petición: el remoto está enfriado y el audio no vuelve a salir.
    assert_eq!(go(&mut f).await, Err(SttError::NoMemory));
    assert_eq!(spy.calls(), 1, "enfriado: el remoto no recibe la segunda");
    for _ in 0..3 {
        assert_eq!(
            f.local_only(&AUDIO, &CancellationToken::new()).await,
            Err(SttError::NoMemory)
        );
    }
    assert_eq!(spy.calls(), 1, "local_only nunca llama al remoto");
    assert!(!env.path("lanzado").exists());
}

/// Respaldo del remoto al local (CC-03.3), con el `LocalTranscriber` de verdad y memoria de sobra.
/// (Las pruebas de arriba cubren los enfriamientos con un local falso.)
// Sin `start_paused`: con un ayudante real, el reloj parado se adelantaría al `READY_TIMEOUT` mientras
// el proceso arranca.
#[tokio::test]
async fn si_el_remoto_falla_responde_el_local_real_con_memoria() {
    let env = Env::new();
    let remote = FakeTranscriber::new(vec![Err(provider(ProviderError::Auth))]);
    let spy = remote.spy();
    let local = env.transcriber_with_ram(&marking(&env), Arc::new(Semaphore::new(1)), avail_600);
    let mut f = Fallback::new(Some(Box::new(remote)), Box::new(local));
    // `audio()` y no `AUDIO`: el ayudante falso lee la petición completa (`REQ` bytes).
    let heard = f
        .transcribe(&audio(), &CancellationToken::new())
        .await
        .expect("debía responder");
    assert_eq!(heard.text, "hola");
    assert_eq!(spy.calls(), 1);
    assert!(env.path("lanzado").exists(), "el local lanzó su ayudante");
    f.release().await;
}

// ====================================================================================
// F3-U01b: Whisper de Groq / OpenRouter (`OpenAiTranscriber`) detrás del `Fallback`
// ====================================================================================

mod openai_remote {
    #![allow(clippy::unwrap_used, clippy::let_underscore_must_use)]

    use dayana::voice::stt::openai::OpenAiTranscriber;
    use dayana_common::config::ProviderKind;
    use dayana_common::paths::Paths;
    use dayana_common::secrets::ApiKey;
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    const KEY: &str = "sk-test-clave-123";

    /// Servidor en 127.0.0.1 que responde `status` a cada conexión y cuenta las que llegan.
    /// Con `hang`, lee la petición y no contesta nunca. Devuelve la URL base y el contador.
    async fn serve_counting(
        status: u16,
        headers: &str,
        body: &str,
        hang: bool,
    ) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let reply = Arc::new(format!(
            "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n{body}",
            body.len()
        ));
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                seen.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(answer(sock, reply.clone(), hang));
            }
        });
        (base, count)
    }

    async fn answer(mut sock: tokio::net::TcpStream, reply: Arc<String>, hang: bool) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let (head_end, len) = loop {
            let Ok(n) = sock.read(&mut chunk).await else {
                return;
            };
            if n == 0 {
                return;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..p]).to_ascii_lowercase();
                let len = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                break (p + 4, len);
            }
        };
        while buf.len() < head_end + len {
            let Ok(n) = sock.read(&mut chunk).await else {
                return;
            };
            if n == 0 {
                return;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        if !hang {
            let _ = sock.write_all(reply.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
        // Espera a que el cliente cierre, para no mandarle un RST.
        let _ = tokio::time::timeout(Duration::from_secs(30), async {
            while matches!(sock.read(&mut chunk).await, Ok(n) if n > 0) {}
        })
        .await;
    }

    fn remote(base: &str) -> OpenAiTranscriber {
        OpenAiTranscriber::new(
            ProviderKind::Groq,
            ApiKey::new(KEY.into()),
            base,
            reqwest::Client::new(),
        )
        .expect("Groq tiene Whisper")
    }

    /// El remoto de verdad falla con esta respuesta y el local (doble) responde. Con `cools`, la
    /// segunda vez el remoto ni se intenta; sin él, se intenta otra vez.
    async fn falls_to_local(status: u16, headers: &str, body: &str, hang: bool, cools: bool) {
        let (base, requests) = serve_counting(status, headers, body, hang).await;
        let local = FakeTranscriber::saying("local", 2);
        let lc = local.counter();
        let mut f = Fallback::new(Some(Box::new(remote(&base))), Box::new(local));
        assert_eq!(said(&mut f).await, "local", "estado {status} hang={hang}");
        assert_eq!(calls(&lc), 1);
        assert_eq!(requests.load(Ordering::SeqCst), 1, "estado {status}");
        assert_eq!(said(&mut f).await, "local");
        assert_eq!(calls(&lc), 2);
        let want = if cools { 1 } else { 2 };
        assert_eq!(
            requests.load(Ordering::SeqCst),
            want,
            "estado {status}: enfriado={cools}"
        );
    }

    #[tokio::test]
    async fn cada_error_del_whisper_remoto_pasa_al_local() {
        let json = "content-type: application/json\r\n";
        let per_min = r#"{"error":{"message":"Rate limit reached on requests per minute (RPM)"}}"#;
        let per_day = r#"{"error":{"message":"Rate limit reached on requests per day (RPD)"}}"#;
        let msg = r#"{"error":{"message":"denegado"}}"#;
        let retry = format!("{json}retry-after: 7\r\n");
        for (status, headers, body) in [
            (429, retry.as_str(), per_min),
            (429, json, per_day),
            (401, json, msg),
            (403, json, msg),
            (402, json, msg),
            (500, json, msg),
            (503, json, msg),
        ] {
            falls_to_local(status, headers, body, false, true).await;
        }
        // Un 200 vacío no es un fallo del remoto, pero tampoco una orden: responde el local y no
        // se enfría.
        falls_to_local(200, json, r#"{"text":"  "}"#, false, false).await;
    }

    #[tokio::test]
    async fn el_warn_del_respaldo_nombra_al_proveedor() {
        let (log, _guard) = capture();
        let json = "content-type: application/json\r\n";
        let (base, _) = serve_counting(401, json, r#"{"error":{"message":"x"}}"#, false).await;
        let mut f = Fallback::new(
            Some(Box::new(remote(&base))),
            Box::new(FakeTranscriber::saying("local", 1)),
        );
        assert_eq!(said(&mut f).await, "local");
        let warn = log
            .text()
            .lines()
            .find(|l| l.contains("WARN") && l.contains("responde el local"))
            .map(str::to_owned)
            .expect("warn del respaldo");
        assert!(warn.contains("groq"), "{warn:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn un_whisper_remoto_que_no_contesta_pasa_al_local() {
        falls_to_local(200, "", "", true, true).await;
    }

    #[tokio::test]
    async fn un_200_con_texto_responde_el_remoto_y_no_toca_el_local() {
        let (base, _) = serve_counting(
            200,
            "content-type: application/json\r\n",
            r#"{"text":"hola"}"#,
            false,
        )
        .await;
        let local = FakeTranscriber::saying("local", 1);
        let lc = local.counter();
        let mut f = Fallback::new(Some(Box::new(remote(&base))), Box::new(local));
        assert_eq!(said(&mut f).await, "hola");
        assert_eq!(calls(&lc), 0);
    }

    // ---- Real (a mano) ----

    /// Voz de piper → 16 kHz mono f32. Piper habla a 22 050 Hz; aquí se remuestrea en lineal.
    // Prueba manual `#[ignore]`: piper termina solo y no hay demonio que lo recoja.
    #[allow(clippy::disallowed_methods)]
    pub(super) fn piper_phrase(dir: &Path, text: &str) -> Vec<f32> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
        let data = home.join(".local/share/dayana");
        let wav = dir.join("frase.wav");
        let mut child = Command::new(data.join("piper/piper"))
            .args(["--model"])
            .arg(data.join("models/es_MX-claude-high.onnx"))
            .arg("--output_file")
            .arg(&wav)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("lanzar piper");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(format!("{text}\n").as_bytes())
            .expect("escribir");
        assert!(child.wait().expect("piper").success());
        let b = fs::read(&wav).expect("leer wav");
        let rate = u32::from_le_bytes(b[24..28].try_into().unwrap());
        let pcm: Vec<f32> = b[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.0)
            .collect();
        let n = (pcm.len() as u64 * 16_000 / u64::from(rate)) as usize;
        (0..n)
            .map(|i| {
                let pos = i as f64 * f64::from(rate) / 16_000.0;
                let (i0, frac) = (pos as usize, pos.fract() as f32);
                let next = pcm.get(i0 + 1).copied().unwrap_or(pcm[i0]);
                pcm[i0] * (1.0 - frac) + next * frac
            })
            .collect()
    }

    #[tokio::test]
    #[ignore = "red real: necesita la clave de Groq en secrets.toml y piper con su voz"]
    async fn real_groq_transcribe_una_frase() {
        let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
        let paths = Paths::resolve(&home, None, None);
        let secrets = Secrets::load(&paths.secrets_file).expect("secrets.toml");
        // La clave se mueve al transcriptor: nunca se imprime.
        let key = ApiKey::new(
            secrets
                .get(ProviderKind::Groq)
                .expect("clave de Groq")
                .expose()
                .to_owned(),
        );
        let mut t = OpenAiTranscriber::for_provider(ProviderKind::Groq, key).expect("Groq");
        let dir = TempDir::new().expect("tmp");
        let audio = piper_phrase(dir.path(), "Hola Dayana, ¿qué hora es?");
        let heard = t
            .transcribe(&audio, &CancellationToken::new())
            .await
            .expect("transcribir");
        println!("texto={:?}", heard.text);
        assert!(
            !heard.text.trim().is_empty(),
            "el texto no debe salir vacío"
        );
    }
}

// ====================================================================================
// F3-U01c: Whisper de NVIDIA por gRPC (Riva) detrás del `Fallback`
// ====================================================================================

mod riva_remote {
    use std::sync::atomic::AtomicUsize;

    use dayana::voice::stt::riva::{
        FUNCTION_ID, GrpcReply, PATH, REQUEST_TIMEOUT, RivaTranscriber, Unary, frame,
    };
    use dayana_common::config::ProviderKind;
    use dayana_common::paths::Paths;
    use dayana_common::secrets::ApiKey;
    use dayana_voice::wav::wav_bytes;

    use super::*;

    const KEY: &str = "nvapi-test-clave-123";

    /// Lo que vio el transporte falso: ruta, metadatos y cuerpo.
    type Seen = (String, Vec<(&'static str, String)>, Vec<u8>);

    /// Transporte sin red: devuelve siempre `reply` (o no contesta nunca con `hang`).
    struct FakeUnary {
        reply: Result<GrpcReply, SttError>,
        hang: bool,
        seen: Arc<Mutex<Vec<Seen>>>,
        calls: Arc<AtomicUsize>,
    }

    impl Unary for FakeUnary {
        fn unary<'a>(
            &'a self,
            path: &'a str,
            metadata: &'a [(&'static str, String)],
            body: Vec<u8>,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<GrpcReply, SttError>> + Send + 'a>>
        {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.seen
                    .lock()
                    .expect("seen")
                    .push((path.to_owned(), metadata.to_vec(), body));
                if self.hang {
                    std::future::pending::<()>().await;
                }
                self.reply.clone()
            })
        }
    }

    struct Rig {
        t: RivaTranscriber,
        seen: Arc<Mutex<Vec<Seen>>>,
        calls: Arc<AtomicUsize>,
    }

    fn rig(reply: Result<GrpcReply, SttError>, hang: bool) -> Rig {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let calls = Arc::new(AtomicUsize::new(0));
        let fake = FakeUnary {
            reply,
            hang,
            seen: seen.clone(),
            calls: calls.clone(),
        };
        Rig {
            t: RivaTranscriber::new(ApiKey::new(KEY.into()), Box::new(fake)),
            seen,
            calls,
        }
    }

    /// `RecognizeResponse` con un resultado y una alternativa (texto de menos de 128 bytes).
    fn response(text: &str) -> Vec<u8> {
        let wrap = |inner: &[u8]| {
            let mut v = vec![0x0A, u8::try_from(inner.len()).expect("corto")];
            v.extend_from_slice(inner);
            v
        };
        wrap(&wrap(&wrap(text.as_bytes())))
    }

    fn grpc_ok(text: &str) -> Result<GrpcReply, SttError> {
        Ok(GrpcReply {
            body: frame(&response(text)),
            status: 0,
            message: String::new(),
        })
    }

    fn grpc_status(status: u32, message: &str) -> Result<GrpcReply, SttError> {
        Ok(GrpcReply {
            body: Vec::new(),
            status,
            message: message.into(),
        })
    }

    fn samples() -> Vec<f32> {
        // Valores sin redondeo ambiguo: 0.0 y 1.0 (32767).
        vec![0.0, 1.0, 0.0, 0.0]
    }

    async fn hear(t: &mut RivaTranscriber) -> Result<Heard, SttError> {
        t.transcribe(&samples(), &CancellationToken::new()).await
    }

    #[tokio::test]
    async fn la_peticion_lleva_la_ruta_las_cabeceras_y_el_marco_exactos() {
        let mut r = rig(grpc_ok("hola"), false);
        hear(&mut r.t).await.expect("texto");
        let seen = r.seen.lock().expect("seen");
        assert_eq!(seen.len(), 1);
        let (path, meta, body) = &seen[0];
        assert_eq!(path, "/nvidia.riva.asr.RivaSpeechRecognition/Recognize");
        assert_eq!(path, PATH);
        let mut got: Vec<(&str, &str)> = meta.iter().map(|(k, v)| (*k, v.as_str())).collect();
        got.sort_unstable();
        let bearer = format!("Bearer {KEY}");
        let mut want = vec![
            ("authorization", bearer.as_str()),
            ("content-type", "application/grpc"),
            ("function-id", FUNCTION_ID),
            ("te", "trailers"),
        ];
        want.sort_unstable();
        assert_eq!(got, want, "exactamente estas cuatro cabeceras");
        // PCM de 16 bits little endian: lo mismo que el WAV sin su cabecera de 44 bytes.
        let wav = wav_bytes(&samples(), 16_000).expect("wav");
        let msg = dayana::voice::stt::riva::encode_request(&wav[44..]);
        assert_eq!(body, &frame(&msg), "un solo marco con la petición");
    }

    #[tokio::test]
    async fn un_exito_con_texto_da_el_texto_sin_no_speech() {
        let mut r = rig(grpc_ok("hola Dayana"), false);
        assert_eq!(
            hear(&mut r.t).await,
            Ok(Heard {
                text: "hola Dayana".into(),
                no_speech: None
            })
        );
        assert_eq!(r.t.name(), "nvidia");
    }

    #[tokio::test]
    async fn un_texto_vacio_es_empty() {
        for body in [
            frame(&response("")),
            frame(&response("   ")),
            frame(&[]),
            frame(&response("\u{200B}\n")),
        ] {
            let mut r = rig(
                Ok(GrpcReply {
                    body,
                    status: 0,
                    message: String::new(),
                }),
                false,
            );
            assert_eq!(hear(&mut r.t).await, Err(SttError::Empty));
        }
    }

    #[tokio::test]
    async fn un_texto_con_controles_se_sanea() {
        let mut r = rig(grpc_ok("a\u{1b}[31mb\u{202E}c"), false);
        let h = hear(&mut r.t).await.expect("texto");
        assert_eq!(h.text, "a [31mb c");
    }

    #[tokio::test]
    async fn cada_grpc_status_va_a_su_clase() {
        for (status, want) in [
            (16, "auth"),
            (7, "auth"),
            (8, "rate"),
            (4, "transient"),
            (14, "transient"),
            (3, "invalid"),
            (13, "transient"),
            (2, "transient"),
            (99, "transient"),
        ] {
            let mut r = rig(grpc_status(status, "x"), false);
            let got = hear(&mut r.t).await;
            let ok = matches!(
                (&got, want),
                (Err(SttError::Provider(ProviderError::Auth)), "auth")
                    | (
                        Err(SttError::Provider(ProviderError::RateLimited { .. })),
                        "rate"
                    )
                    | (
                        Err(SttError::Provider(ProviderError::Transient(_))),
                        "transient"
                    )
                    | (
                        Err(SttError::Provider(ProviderError::Invalid(_))),
                        "invalid"
                    )
            );
            assert!(ok, "grpc-status {status}: {got:?}, quería {want}");
        }
    }

    #[tokio::test]
    async fn un_estado_0_sin_marco_o_con_marco_roto_es_error_no_panico() {
        for body in [
            Vec::new(),
            vec![0, 0, 0],
            vec![1, 0, 0, 0, 0],
            frame(&[0x0B]),
        ] {
            let mut r = rig(
                Ok(GrpcReply {
                    body,
                    status: 0,
                    message: String::new(),
                }),
                false,
            );
            assert!(hear(&mut r.t).await.is_err());
        }
    }

    #[tokio::test]
    async fn un_error_del_transporte_pasa_tal_cual() {
        let e = SttError::Helper("sin conexión".into());
        let mut r = rig(Err(e.clone()), false);
        assert_eq!(hear(&mut r.t).await, Err(e));
    }

    #[tokio::test(start_paused = true)]
    async fn sin_respuesta_en_8_s_es_un_fallo_transitorio() {
        assert_eq!(REQUEST_TIMEOUT, Duration::from_secs(8));
        let mut r = rig(grpc_ok("nunca"), true);
        let t0 = Instant::now();
        let got = hear(&mut r.t).await;
        assert!(
            matches!(got, Err(SttError::Provider(ProviderError::Transient(_)))),
            "{got:?}"
        );
        let waited = t0.elapsed();
        assert!(
            waited >= REQUEST_TIMEOUT && waited < REQUEST_TIMEOUT + Duration::from_secs(1),
            "{waited:?}"
        );
    }

    #[tokio::test]
    async fn exactamente_el_tope_de_audio_si_se_envia() {
        let mut r = rig(grpc_ok("x"), false);
        let audio = vec![0.0f32; MAX_SAMPLES];
        let got = r.t.transcribe(&audio, &CancellationToken::new()).await;
        assert_eq!(got.expect("texto").text, "x");
        assert_eq!(r.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelar_mientras_riva_no_contesta_da_cancelled_sin_esperar_el_plazo() {
        let mut r = rig(grpc_ok("nunca"), true);
        let cancel = CancellationToken::new();
        let c = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            c.cancel();
        });
        let t0 = Instant::now();
        assert_eq!(
            r.t.transcribe(&samples(), &cancel).await,
            Err(SttError::Cancelled)
        );
        assert_eq!(t0.elapsed(), Duration::from_secs(1), "no espera los 8 s");
        assert_eq!(
            r.calls.load(Ordering::SeqCst),
            1,
            "la llamada estaba en curso"
        );
    }

    #[tokio::test]
    async fn mas_audio_que_el_tope_es_too_long_y_no_llama() {
        let mut r = rig(grpc_ok("x"), false);
        let audio = vec![0.0f32; MAX_SAMPLES + 1];
        let got = r.t.transcribe(&audio, &CancellationToken::new()).await;
        assert_eq!(got, Err(SttError::TooLong));
        assert_eq!(r.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn la_clave_no_sale_en_errores_ni_en_el_registro() {
        let (log, _guard) = capture();
        let dbg = format!("{:?}", rig(grpc_ok("x"), false).t);
        assert!(!dbg.contains(KEY), "Debug: {dbg}");
        // El servidor devuelve la clave dentro de `grpc-message`.
        let echo = format!("token {KEY} inválido");
        for status in [16, 8, 14, 3, 13] {
            let mut r = rig(grpc_status(status, &echo), false);
            let e = hear(&mut r.t).await.expect_err("fallo");
            let text = format!("{e} {e:?}");
            assert!(!text.contains(KEY), "grpc-status {status}: {text}");
        }
        let mut r = rig(grpc_ok("hola secreto"), false);
        hear(&mut r.t).await.expect("texto");
        let text = log.text();
        assert!(!text.contains(KEY), "{text:?}");
        assert!(!text.contains("hola secreto"), "el texto no se registra");
        for field in ["ms=", "bytes=", "class="] {
            assert!(text.contains(field), "falta {field} en {text:?}");
        }
    }

    /// El remoto de Riva falla con `reply` (o no contesta) y responde el local; con `cools`, la
    /// segunda vez el remoto ni se intenta.
    async fn falls_to_local(reply: Result<GrpcReply, SttError>, hang: bool, cools: bool) {
        let r = rig(reply, hang);
        let remote_calls = r.calls.clone();
        let local = FakeTranscriber::saying("local", 2);
        let lc = local.counter();
        let mut f = Fallback::new(Some(Box::new(r.t)), Box::new(local));
        assert_eq!(said(&mut f).await, "local");
        assert_eq!((calls(&remote_calls), calls(&lc)), (1, 1));
        assert_eq!(said(&mut f).await, "local");
        assert_eq!(calls(&lc), 2);
        assert_eq!(calls(&remote_calls), if cools { 1 } else { 2 });
    }

    #[tokio::test]
    async fn cada_clase_de_error_de_riva_pasa_al_local() {
        for status in [16, 7, 8, 4, 14, 3, 13] {
            falls_to_local(grpc_status(status, "x"), false, true).await;
        }
        // Un éxito vacío no es un fallo de Riva, pero tampoco una orden: no se enfría.
        falls_to_local(grpc_ok(""), false, false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn un_riva_que_no_contesta_pasa_al_local() {
        falls_to_local(grpc_ok("nunca"), true, true).await;
    }

    #[tokio::test]
    async fn un_exito_responde_riva_y_no_toca_el_local() {
        let r = rig(grpc_ok("hola"), false);
        let local = FakeTranscriber::saying("local", 1);
        let lc = local.counter();
        let mut f = Fallback::new(Some(Box::new(r.t)), Box::new(local));
        assert_eq!(said(&mut f).await, "hola");
        assert_eq!(calls(&lc), 0);
    }

    // ---- Real (a mano) ----

    #[tokio::test]
    #[ignore = "red real: necesita la clave de NVIDIA en secrets.toml y piper con su voz"]
    async fn real_nvidia_riva_transcribe_una_frase() {
        let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
        let paths = Paths::resolve(&home, None, None);
        let secrets = Secrets::load(&paths.secrets_file).expect("secrets.toml");
        // La clave se mueve al transcriptor: nunca se imprime.
        let key = ApiKey::new(
            secrets
                .get(ProviderKind::Nvidia)
                .expect("clave de NVIDIA")
                .expose()
                .to_owned(),
        );
        let mut t = RivaTranscriber::for_production(key).expect("Riva");
        let dir = TempDir::new().expect("tmp");
        let audio = super::openai_remote::piper_phrase(dir.path(), "Hola Dayana, ¿qué hora es?");
        let heard = t
            .transcribe(&audio, &CancellationToken::new())
            .await
            .expect("transcribir");
        println!("texto={:?}", heard.text);
        assert!(
            !heard.text.trim().is_empty(),
            "el texto no debe salir vacío"
        );
    }
}
