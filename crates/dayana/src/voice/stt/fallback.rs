//! Remoto con respaldo local y enfriamientos (RF-02.1a, ADR-23).

use std::path::PathBuf;
use std::time::Duration;

use dayana_common::config::{ProviderKind, SttChoice, VoiceConfig};
use dayana_common::secrets::Secrets;
use dayana_voice::stt_wire::MAX_SAMPLES;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::local::LocalTranscriber;
use super::openai::OpenAiTranscriber;
use super::{Heard, SttError, Transcriber, understood};
use crate::providers::ProviderError;
use crate::providers::router::{
    DISABLED_RETRY, MAX_COOLDOWN, QUOTA_COOLDOWN, RATE_LIMIT_DEFAULT, RATE_LIMIT_MIN,
    TRANSIENT_COOLDOWN,
};

/// Plazo del transcriptor remoto; vencido, responde el local.
pub const REMOTE_TIMEOUT: Duration = Duration::from_secs(8);

/// Fallos seguidos del remoto (incluidos los textos vacíos) que dan un único `warn!`.
pub const FAILURES_TO_WARN: u32 = 3;

/// Transcriptor remoto (si lo hay y no se está enfriando) con el local de respaldo.
///
/// Enfriamientos del remoto, con los tiempos de `providers/router.rs`: límite por minuto
/// (`retry_after` entre `RATE_LIMIT_MIN` y `MAX_COOLDOWN`, 60 s si falta), cuota agotada 1 h,
/// `Auth`, `Payment` y `ModelNotFound` 30 min, `Transient` y plazo vencido 30 s. Un texto vacío
/// del remoto responde el local pero no enfría, como `TooLong`. `Cancelled` (o el token cancelado
/// tras el fallo) ni enfría ni pasa al local.
pub struct Fallback {
    remote: Option<Box<dyn Transcriber>>,
    local: Box<dyn Transcriber>,
    /// El remoto no se usa hasta este instante.
    cooled_until: Option<Instant>,
    /// Fallos seguidos del remoto; un éxito lo pone a cero.
    failures: u32,
}

impl Fallback {
    /// `remote` es `None` sin transcriptor remoto (o sin clave); `local` responde siempre detrás.
    #[must_use]
    pub fn new(remote: Option<Box<dyn Transcriber>>, local: Box<dyn Transcriber>) -> Fallback {
        Fallback {
            remote,
            local,
            cooled_until: None,
            failures: 0,
        }
    }

    /// ¿Hay un transcriptor remoto configurado? (No dice si está enfriándose.)
    #[must_use]
    pub fn has_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// Remoto si lo hay y no está enfriado (con `REMOTE_TIMEOUT`); si no, o si falla, el local.
    pub async fn transcribe(
        &mut self,
        audio: &[f32],
        cancel: &CancellationToken,
    ) -> Result<Heard, SttError> {
        // Error de entrada: no es un fallo de nadie, así que ni se llama ni se enfría.
        if audio.len() > MAX_SAMPLES {
            return Err(SttError::TooLong);
        }
        let cooling = self.cooled_until.is_some_and(|t| Instant::now() < t);
        if let Some(remote) = self.remote.as_mut()
            && !cooling
        {
            let heard = tokio::time::timeout(REMOTE_TIMEOUT, remote.transcribe(audio, cancel))
                .await
                .unwrap_or(Err(SttError::Timeout));
            let name = remote.name();
            match understood(heard) {
                Ok(h) => {
                    self.failures = 0;
                    return Ok(h);
                }
                Err(SttError::Cancelled) => return Err(SttError::Cancelled),
                // Ni el silencio ni un tope menor del remoto son fallos suyos: responde el local sin enfriarlo.
                Err(SttError::Empty | SttError::TooLong) => self.failed(name),
                // Falló porque se canceló a la vez: no es culpa del remoto.
                Err(_) if cancel.is_cancelled() => return Err(SttError::Cancelled),
                Err(e) => {
                    let wait = cooldown(&e);
                    let lasting = matches!(
                        e,
                        SttError::Provider(
                            ProviderError::Auth
                                | ProviderError::Payment
                                | ProviderError::ModelNotFound
                                | ProviderError::QuotaExhausted
                        )
                    );
                    // Estas no se curan solas: que se vean sin activar `debug`.
                    if lasting {
                        tracing::warn!(
                            proveedor = name,
                            cooldown_s = wait.as_secs(),
                            "voz: el Whisper de {name} falló ({e}); responde el local"
                        );
                    } else {
                        tracing::debug!(
                            proveedor = name,
                            cooldown_s = wait.as_secs(),
                            "voz: el Whisper de {name} falló ({e}); responde el local"
                        );
                    }
                    self.cooled_until = Some(Instant::now() + wait);
                    self.failed(name);
                }
            }
        }
        self.local_only(audio, cancel).await
    }

    /// Cuenta un fallo del remoto; al llegar a `FAILURES_TO_WARN` avisa una sola vez, aunque
    /// cada fallo suelto vaya a `debug`.
    fn failed(&mut self, name: &str) {
        self.failures = self.failures.saturating_add(1);
        if self.failures == FAILURES_TO_WARN {
            tracing::warn!(
                proveedor = name,
                "voz: el Whisper de {name} falla seguido; transcribe el local"
            );
        }
    }

    /// Solo el local, sin tocar el remoto ni sus enfriamientos: la vía del «sí / no» de las
    /// aprobaciones (RF-02.1a). Nunca usa el remoto.
    pub async fn local_only(
        &mut self,
        audio: &[f32],
        cancel: &CancellationToken,
    ) -> Result<Heard, SttError> {
        understood(self.local.transcribe(audio, cancel).await)
    }

    /// Libera el local y el remoto (CC-01.3).
    pub async fn release(&mut self) {
        self.local.release().await;
        if let Some(remote) = self.remote.as_mut() {
            remote.release().await;
        }
    }
}

/// Los tiempos de `providers/router.rs` según la clase del fallo; lo que no tiene clase propia
/// (`Transient`, el plazo vencido, el resto) enfría poco.
fn cooldown(e: &SttError) -> Duration {
    match e {
        SttError::Provider(ProviderError::RateLimited { retry_after }) => retry_after
            .map_or(RATE_LIMIT_DEFAULT, |d| {
                d.clamp(RATE_LIMIT_MIN, MAX_COOLDOWN)
            }),
        SttError::Provider(ProviderError::QuotaExhausted) => QUOTA_COOLDOWN,
        SttError::Provider(
            ProviderError::Auth | ProviderError::Payment | ProviderError::ModelNotFound,
        ) => DISABLED_RETRY,
        _ => TRANSIENT_COOLDOWN,
    }
}

/// Monta el transcriptor según `[voice]`: el local con `models_dir/whisper_model` y de 1 a 4 hilos,
/// y detrás de él el Whisper de `groq` u `openrouter` si su clave está en `secrets`. Sin clave, sin
/// remoto y con un `warn!` que nombra el proveedor.
// shortcut: `nvidia` sigue sin remoto (con un `warn!`) hasta F3-U01c (Riva).
#[must_use]
pub fn from_config(
    voice: &VoiceConfig,
    secrets: &Secrets,
    models_dir: &std::path::Path,
    helper: PathBuf,
) -> Fallback {
    let kind = match voice.stt {
        SttChoice::Local => None,
        SttChoice::Groq => Some(ProviderKind::Groq),
        SttChoice::OpenRouter => Some(ProviderKind::OpenRouter),
        SttChoice::Nvidia => Some(ProviderKind::Nvidia),
    };
    let remote: Option<Box<dyn Transcriber>> = match kind.map(|k| (k, secrets.get(k))) {
        None => None,
        Some((kind, None)) => {
            tracing::warn!(
                "voz: falta la clave de {} en secrets.toml; transcribe el Whisper local",
                kind.name()
            );
            None
        }
        Some((ProviderKind::Nvidia, Some(_))) => {
            tracing::warn!(
                "voz: el Whisper de nvidia aún no está disponible; por ahora transcribe el local"
            );
            None
        }
        Some((kind, Some(key))) => match OpenAiTranscriber::for_provider(kind, key.clone()) {
            Ok(t) => Some(Box::new(t)),
            Err(e) => {
                tracing::warn!(
                    "voz: no se pudo preparar el Whisper de {} ({e}); transcribe el local",
                    kind.name()
                );
                None
            }
        },
    };
    // Sin el número de núcleos, 1 hilo: más lento, pero transcribe.
    // shortcut: hilos según los núcleos (tope 4); fijarlo como constante con la medida R-6 del PC (U07b).
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().clamp(1, 4));
    let local = LocalTranscriber::new(helper, models_dir.join(voice.whisper_model()), threads);
    Fallback::new(remote, Box::new(local))
}
