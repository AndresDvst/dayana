//! Remoto con respaldo local y enfriamientos (RF-02.1a, ADR-23).

use std::time::Duration;

#[cfg(target_os = "linux")]
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::Arc;

use dayana_common::config::{ProviderKind, SttChoice, VoiceConfig};
use dayana_common::secrets::{ApiKey, Secrets};
use dayana_voice::stt_wire::MAX_SAMPLES;
#[cfg(target_os = "linux")]
use tokio::sync::Semaphore;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
use super::local::LocalTranscriber;
use super::openai::OpenAiTranscriber;
use super::riva::RivaTranscriber;
use super::{Heard, SttError, Transcriber, understood};
use crate::providers::ProviderError;
use crate::providers::router::{
    DISABLED_RETRY, MAX_COOLDOWN, QUOTA_COOLDOWN, RATE_LIMIT_DEFAULT, RATE_LIMIT_MIN,
    TRANSIENT_COOLDOWN,
};

/// Plazo del transcriptor remoto; vencido, responde el local.
pub const REMOTE_TIMEOUT: Duration = Duration::from_secs(8);

/// Fallos seguidos del remoto (incluidos los textos vacíos) que dan un único `warn!`.
const FAILURES_TO_WARN: u32 = 3;

/// Transcriptor remoto (si lo hay y no se está enfriando) con el local de respaldo.
///
/// Enfriamientos del remoto, con los tiempos de `providers/router.rs`: límite por minuto
/// (`retry_after` entre `RATE_LIMIT_MIN` y `MAX_COOLDOWN`, 60 s si falta), cuota agotada 1 h,
/// `Auth`, `Payment` y `ModelNotFound` 30 min, `Transient`, `Invalid` y plazo vencido 30 s. Un texto vacío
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

    /// ¿El Whisper local, que oye el «sí / no» de las aprobaciones, da `no_speech`?
    #[must_use]
    pub fn local_gives_no_speech(&self) -> bool {
        self.local.gives_no_speech()
    }

    /// Nombre del remoto, para comprobar qué monta `from_config`.
    #[cfg(all(test, target_os = "linux"))]
    fn remote_name(&self) -> Option<&'static str> {
        self.remote.as_ref().map(|r| r.name())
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
                                | ProviderError::Invalid(_)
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

    /// Precarga el ayudante local (`Command::StartHelper`); el remoto no tiene nada que arrancar.
    pub async fn start(&mut self) -> Result<(), SttError> {
        self.local.start().await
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
        // `Invalid` (un 400 o el grpc-status 3) puede venir de un solo audio corto o corrupto:
        // enfría poco, aunque se avise con `warn!` por si es la configuración.
        _ => TRANSIENT_COOLDOWN,
    }
}

/// Monta el transcriptor de Linux: el local (`dayana-stt`) con `models_dir/whisper_model` y de 1 a 4
/// hilos, y delante el remoto de [`with_local`]. `local_slot` es la ranura del Whisper local que
/// comparten todos los `Fallback` del demonio (ADR-37).
#[cfg(target_os = "linux")]
#[must_use]
pub fn from_config(
    voice: &VoiceConfig,
    secrets: &Secrets,
    models_dir: &std::path::Path,
    helper: PathBuf,
    local_slot: Arc<Semaphore>,
) -> Fallback {
    let local = LocalTranscriber::new(
        helper,
        models_dir.join(voice.whisper_model()),
        super::local_threads(),
        local_slot,
        dayana_common::ram::read_ram,
    );
    with_local(voice, secrets, Box::new(local))
}

/// El respaldo de `[voice]` sobre el Whisper local de cada sistema: delante, el Whisper de `groq`,
/// `openrouter` o `nvidia` (Riva) si su clave está en `secrets`. Sin clave, sin remoto y con un
/// `warn!` que nombra el proveedor.
#[must_use]
pub fn with_local(voice: &VoiceConfig, secrets: &Secrets, local: Box<dyn Transcriber>) -> Fallback {
    let kind = match voice.stt {
        SttChoice::Local => None,
        SttChoice::Groq => Some(ProviderKind::Groq),
        SttChoice::OpenRouter => Some(ProviderKind::OpenRouter),
        SttChoice::Nvidia => Some(ProviderKind::Nvidia),
    };
    let remote: Option<Box<dyn Transcriber>> = match kind.map(|k| (k, secrets.get(k))) {
        None => None,
        Some((kind, None)) => {
            let file = if cfg!(windows) {
                "secrets.bin"
            } else {
                "secrets.toml"
            };
            tracing::warn!(
                "voz: falta la clave de {} en {file}; transcribe el Whisper local",
                kind.name()
            );
            None
        }
        Some((kind, Some(key))) => match remote_for(kind, key.clone()) {
            Ok(t) => Some(t),
            Err(e) => {
                tracing::warn!(
                    "voz: no se pudo preparar el Whisper de {} ({e}); transcribe el local",
                    kind.name()
                );
                None
            }
        },
    };
    Fallback::new(remote, local)
}

/// NVIDIA va por gRPC (Riva); Groq y OpenRouter, por el formato de OpenAI.
fn remote_for(kind: ProviderKind, key: ApiKey) -> Result<Box<dyn Transcriber>, SttError> {
    Ok(match kind {
        ProviderKind::Nvidia => Box::new(RivaTranscriber::for_production(key)?),
        _ => Box::new(OpenAiTranscriber::for_provider(kind, key)?),
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    // En pruebas, un fallo de preparación debe abortar con mensaje.
    #![allow(clippy::expect_used)]

    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use super::*;

    #[test]
    fn from_config_monta_el_remoto_de_cada_proveedor() {
        for (stt, name) in [
            (SttChoice::Groq, "groq"),
            (SttChoice::OpenRouter, "openrouter"),
            (SttChoice::Nvidia, "nvidia"),
        ] {
            let dir = tempfile::tempdir().expect("tmp");
            let file = dir.path().join("secrets.toml");
            std::fs::write(&file, format!("{name} = \"clave-de-prueba-1\"\n")).expect("escribir");
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).expect("chmod");
            let secrets = Secrets::load(&file).expect("secretos");
            let mut voice = VoiceConfig::default();
            voice.stt = stt;
            let f = from_config(
                &voice,
                &secrets,
                Path::new("/m"),
                PathBuf::from("/x"),
                Arc::new(Semaphore::new(1)),
            );
            assert_eq!(f.remote_name(), Some(name), "{stt:?}");
        }
    }
}
