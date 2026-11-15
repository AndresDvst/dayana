//! Enrutador de 3 posiciones con enfriamientos (arquitectura §6.3, RF-01.2 y RF-01.3).
//!
//! Cada petición recorre las posiciones en orden desde la 1 y hace como mucho 2 intentos por
//! posición (1 + 1 reintento transitorio). Los enfriamientos viven en memoria: reiniciar el
//! demonio (un `Router` nuevo) los pone a cero.

use std::fmt;
use std::ops::ControlFlow;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dayana_common::config::{Config, ProviderConfig, ProviderKind};
use dayana_common::secrets::Secrets;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{AssistantTurn, BuildError, Provider, ProviderError, build};
use crate::agent::Part;
use crate::agent::session::Session;

/// Espera antes del único reintento tras un `Transient`.
const TRANSIENT_RETRY: Duration = Duration::from_secs(2);
/// Un `Transient` que tardó esto o más (p. ej. `TOTAL_TIMEOUT`) no se reintenta: otro intento
/// igual agotaría el plazo del turno sin probar las demás posiciones.
const SLOW_FAILURE: Duration = Duration::from_secs(10);
/// Enfriamiento tras el segundo `Transient` seguido, contado desde ese fallo.
pub(crate) const TRANSIENT_COOLDOWN: Duration = Duration::from_secs(30);
/// `RateLimited` sin `retry_after`.
pub(crate) const RATE_LIMIT_DEFAULT: Duration = Duration::from_secs(60);
/// Un `retry_after` de 0 haría reintentar en bucle: se enfría al menos esto.
pub(crate) const RATE_LIMIT_MIN: Duration = Duration::from_secs(1);
/// Tope de cualquier `retry_after`: un valor enorme desbordaría `Instant + Duration`.
pub(crate) const MAX_COOLDOWN: Duration = Duration::from_secs(24 * 3600);
pub(crate) const QUOTA_COOLDOWN: Duration = Duration::from_secs(3600);
/// Una posición desactivada se vuelve a probar pasado este tiempo: en F1 no hay recarga de la
/// configuración, y sin esto una clave corregida no volvería hasta reiniciar.
pub(crate) const DISABLED_RETRY: Duration = Duration::from_secs(30 * 60);

/// Por qué se desactivó una posición (hasta `DISABLED_RETRY` o hasta reiniciar Dayana).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DisableReason {
    #[error("clave inválida o sin permiso")]
    Auth,
    #[error("sin saldo")]
    Payment,
    #[error("modelo no encontrado")]
    ModelNotFound,
}

impl DisableReason {
    /// La clave o el saldo: solo lo arregla el usuario, en Ajustes (avisos de F5-U01).
    #[must_use]
    pub fn needs_user_fix(self) -> bool {
        match self {
            DisableReason::Auth | DisableReason::Payment => true,
            DisableReason::ModelNotFound => false,
        }
    }
}

/// Estado de una posición, para la propiedad D-Bus `Providers`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotState {
    /// Se usará en la próxima petición.
    Ready,
    /// Se salta hasta que pase `remaining`.
    CoolingDown { remaining: Duration },
    /// Se salta hasta que pase `remaining`; después se vuelve a probar.
    Disabled {
        reason: DisableReason,
        remaining: Duration,
    },
    /// No hay clave en `secrets.toml`.
    MissingKey,
    /// No se pudo preparar: cliente HTTP o URL base (`BuildError::Client`).
    Failed,
}

/// El único texto de una posición: para la propiedad `Providers` y para `NoneAvailable`.
impl fmt::Display for SlotState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SlotState::Ready => f.write_str("ok"),
            SlotState::CoolingDown { remaining } => {
                write!(f, "enfriando ({} min)", minutes(*remaining))
            }
            SlotState::Disabled { reason, remaining } => write!(
                f,
                "{reason} (se reintenta en {} min; si cambiaste la clave, guárdala en Ajustes)",
                minutes(*remaining)
            ),
            SlotState::MissingKey => f.write_str("sin clave"),
            SlotState::Failed => f.write_str("fallo interno"),
        }
    }
}

/// Minutos que faltan, hacia arriba y como mínimo 1: "0 min" diría que ya está lista.
// Decisión (F4.13): «(N min)» y no «a las HH:MM»; la hora local exigiría una dependencia de zona
// horaria y la interfaz muestra el texto tal cual.
fn minutes(left: Duration) -> u128 {
    left.as_nanos().div_ceil(60_000_000_000).max(1)
}

/// Una posición tal como la ve la interfaz, en el orden de `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotStatus {
    /// El proveedor configurado en esa posición.
    pub kind: ProviderKind,
    /// El modelo configurado.
    pub model: String,
    pub state: SlotState,
}

/// Por qué una petición no obtuvo respuesta de ningún proveedor.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RouterError {
    /// Todas las posiciones se saltaron o fallaron.
    #[error("{}", none_available_text(.next, .last, .down))]
    NoneAvailable {
        /// El proveedor que vuelve antes y cuánto falta (la hora la formatea la interfaz).
        next: Option<(ProviderKind, Duration)>,
        /// El último error de esta petición, si se llegó a llamar a alguien.
        last: Option<ProviderError>,
        /// Las posiciones desactivadas, sin clave o sin preparar, en orden.
        down: Vec<(ProviderKind, SlotState)>,
    },
    /// La sesión tiene una imagen y ninguna posición no desactivada la acepta.
    #[error("ningún proveedor activo acepta imágenes")]
    NoImageProvider,
    /// Quien llama debe compactar la sesión y reintentar (F1-U07).
    #[error("el contexto es demasiado largo")]
    ContextTooLong,
    #[error("cancelado")]
    Cancelled,
}

fn none_available_text(
    next: &Option<(ProviderKind, Duration)>,
    last: &Option<ProviderError>,
    down: &[(ProviderKind, SlotState)],
) -> String {
    match (next, last) {
        (Some((kind, left)), _) => format!(
            "ningún proveedor disponible; vuelve {} en {} min",
            kind.name(),
            minutes(*left)
        ),
        // Los `Display` de `ProviderError` son fijos o van saneados y recortados.
        (None, Some(err)) => format!("ningún proveedor disponible; último error: {err}"),
        (None, None) if down.is_empty() => {
            "ningún proveedor disponible; revisa las claves y la configuración".into()
        }
        (None, None) => {
            let why: Vec<String> = down
                .iter()
                .map(|(kind, state)| format!("{}: {state}", kind.name()))
                .collect();
            format!("ningún proveedor disponible; {}", why.join("; "))
        }
    }
}

/// Una posición: su configuración y el resultado de construir el proveedor.
pub type Slot = (ProviderConfig, Result<Box<dyn Provider>, BuildError>);

/// Lo que cambia con las respuestas del proveedor.
#[derive(Debug, PartialEq)]
enum Health {
    Ready,
    /// Pasado ese instante equivale a `Ready`.
    CoolingUntil(Instant),
    /// También equivale a `Ready` pasado `until`.
    Disabled {
        reason: DisableReason,
        until: Instant,
    },
}

/// Qué hace el enrutador con cada error del proveedor (arquitectura §6.3).
enum Outcome {
    /// Termina la petición con este error.
    Stop(RouterError),
    /// Reintenta la misma posición tras `TRANSIENT_RETRY`.
    Retry,
    Cool(Duration),
    Disable(DisableReason),
    /// Pasa a la siguiente posición sin tocar el estado de esta.
    Skip,
}

/// `last_try`: ya se reintentó, o el fallo fue lento.
fn outcome(err: &ProviderError, last_try: bool) -> Outcome {
    match err {
        ProviderError::Cancelled => Outcome::Stop(RouterError::Cancelled),
        // Compacta y reintenta quien llama (F1-U07); el proveedor no tiene culpa.
        ProviderError::ContextTooLong => Outcome::Stop(RouterError::ContextTooLong),
        ProviderError::Transient(_) if !last_try => Outcome::Retry,
        ProviderError::Transient(_) => Outcome::Cool(TRANSIENT_COOLDOWN),
        ProviderError::RateLimited { retry_after } => {
            Outcome::Cool(retry_after.map_or(RATE_LIMIT_DEFAULT, |d| {
                d.clamp(RATE_LIMIT_MIN, MAX_COOLDOWN)
            }))
        }
        ProviderError::QuotaExhausted => Outcome::Cool(QUOTA_COOLDOWN),
        ProviderError::Auth => Outcome::Disable(DisableReason::Auth),
        ProviderError::Payment => Outcome::Disable(DisableReason::Payment),
        ProviderError::ModelNotFound => Outcome::Disable(DisableReason::ModelNotFound),
        // Puede caber en el siguiente (o era solo esta petición); la próxima vuelve a probarlo.
        ProviderError::RequestTooLarge | ProviderError::Invalid(_) => Outcome::Skip,
    }
}

struct Entry {
    config: ProviderConfig,
    provider: Result<Box<dyn Provider>, BuildError>,
    /// Varios turnos pueden llegar a la vez; el lock nunca se retiene a través de un `.await`.
    health: Mutex<Health>,
}

impl Entry {
    fn health(&self) -> MutexGuard<'_, Health> {
        // Son datos simples: con un lock envenenado lo peor es un enfriamiento desfasado.
        self.health.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn state(&self, now: Instant) -> SlotState {
        match &self.provider {
            Err(BuildError::MissingKey(_)) => SlotState::MissingKey,
            Err(BuildError::Client) => SlotState::Failed,
            Ok(_) => match *self.health() {
                Health::Disabled { reason, until } if now < until => SlotState::Disabled {
                    reason,
                    remaining: until.saturating_duration_since(now),
                },
                Health::CoolingUntil(until) if now < until => SlotState::CoolingDown {
                    remaining: until.saturating_duration_since(now),
                },
                Health::Disabled { .. } | Health::CoolingUntil(_) | Health::Ready => {
                    SlotState::Ready
                }
            },
        }
    }

    /// Enfría hasta `until`; devuelve si cambió algo.
    fn cool(&self, until: Instant) -> bool {
        let mut health = self.health();
        // Con turnos simultáneos, no acortar una desactivación ni un enfriamiento mayores. Una
        // desactivación vencida sí se enfría: si no, se probaría en cada petición.
        let apply = match *health {
            Health::Ready => true,
            Health::CoolingUntil(current) | Health::Disabled { until: current, .. } => {
                current < until
            }
        };
        if apply {
            *health = Health::CoolingUntil(until);
        }
        apply
    }
}

/// Con imagen en la sesión solo valen los proveedores que la aceptan.
fn fits(provider: &dyn Provider, has_image: bool) -> bool {
    !has_image || provider.supports_images()
}

/// Reparte cada petición entre las posiciones configuradas, con respaldo y enfriamientos.
pub struct Router {
    entries: Vec<Entry>,
}

impl Router {
    /// Una entrada por posición, en orden; las que llegan con `Err` se registran y se saltan.
    pub fn new(slots: Vec<Slot>) -> Router {
        let entries = slots
            .into_iter()
            .enumerate()
            .map(|(i, (config, provider))| {
                if let Err(e) = &provider {
                    tracing::warn!(
                        posicion = i + 1,
                        proveedor = config.kind.name(),
                        error = %e,
                        "posición sin proveedor"
                    );
                }
                Entry {
                    config,
                    provider,
                    health: Mutex::new(Health::Ready),
                }
            })
            .collect();
        Router { entries }
    }

    /// El enrutador de producción: `build` emparejado por posición con `config.providers()`.
    pub fn from_config(config: &Config, secrets: &Secrets) -> Router {
        let built = build(config, secrets);
        // `build` promete una entrada por proveedor; si no, `zip` perdería posiciones en silencio.
        let (want, got) = (config.providers().len(), built.len());
        if want != got {
            tracing::error!(
                proveedores = want,
                construidos = got,
                "build no devolvió una entrada por proveedor"
            );
        }
        debug_assert_eq!(want, got, "build no devolvió una entrada por proveedor");
        Router::new(config.providers().iter().cloned().zip(built).collect())
    }

    /// ¿Hay alguna posición que acepte imágenes y no esté desactivada? Una enfriada sí cuenta: con
    /// ella, `complete` da `NoneAvailable` y no `NoImageProvider`.
    pub fn vision_available(&self) -> bool {
        let now = Instant::now();
        self.entries.iter().any(|e| {
            e.provider.as_ref().is_ok_and(|p| p.supports_images())
                && !matches!(e.state(now), SlotState::Disabled { .. })
        })
    }

    /// Pide el siguiente turno del asistente a la primera posición utilizable, pasando a la
    /// siguiente según el error. Un `Ok` se devuelve tal cual, también con `Stop::Refusal`.
    pub async fn complete(
        &self,
        session: &Session,
        cancel: &CancellationToken,
    ) -> Result<AssistantTurn, RouterError> {
        let has_image = session
            .turns()
            .iter()
            .flat_map(|t| &t.parts)
            .any(|p| matches!(p, Part::Image { .. }));
        // Un token ya cancelado manda sobre cualquier otro resultado.
        if cancel.is_cancelled() {
            return Err(RouterError::Cancelled);
        }
        if has_image && !self.vision_available() {
            return Err(RouterError::NoImageProvider);
        }
        let mut last = None;
        for (i, entry) in self.entries.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(RouterError::Cancelled);
            }
            let Ok(provider) = &entry.provider else {
                continue;
            };
            if !fits(provider.as_ref(), has_image)
                || entry.state(Instant::now()) != SlotState::Ready
            {
                continue;
            }
            match Self::try_slot(i + 1, entry, provider.as_ref(), session, cancel).await {
                ControlFlow::Break(result) => return result,
                ControlFlow::Continue(err) => last = Some(err),
            }
        }
        Err(RouterError::NoneAvailable {
            next: self.next_back(has_image),
            last,
            down: self.down(),
        })
    }

    /// `Break` termina la petición; `Continue` pasa a la siguiente posición con el error.
    async fn try_slot(
        pos: usize,
        entry: &Entry,
        provider: &dyn Provider,
        session: &Session,
        cancel: &CancellationToken,
    ) -> ControlFlow<Result<AssistantTurn, RouterError>, ProviderError> {
        let name = provider.kind().name();
        let mut retried = false;
        loop {
            let started = Instant::now();
            let err = match provider.complete(session, cancel).await {
                Ok(turn) => return ControlFlow::Break(Ok(turn)),
                Err(e) => e,
            };
            let last_try = retried || started.elapsed() >= SLOW_FAILURE;
            // Los `Display` de `ProviderError` son fijos o van saneados: sin texto de la sesión.
            match outcome(&err, last_try) {
                Outcome::Stop(e) => return ControlFlow::Break(Err(e)),
                Outcome::Retry => {
                    tracing::info!(posicion = pos, proveedor = name, motivo = %err,
                        "fallo transitorio; se reintenta en 2 s");
                    retried = true;
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => {
                            return ControlFlow::Break(Err(RouterError::Cancelled));
                        }
                        () = tokio::time::sleep(TRANSIENT_RETRY) => {}
                    }
                    continue;
                }
                Outcome::Cool(cooldown) => {
                    if entry.cool(Instant::now() + cooldown) {
                        tracing::info!(posicion = pos, proveedor = name, motivo = %err,
                            segundos = cooldown.as_secs(), "posición enfriada");
                    }
                }
                Outcome::Disable(reason) => {
                    tracing::warn!(posicion = pos, proveedor = name, motivo = %reason,
                        "posición desactivada; se reintenta en {} min; si cambiaste la clave, \
                         guárdala en Ajustes", minutes(DISABLED_RETRY));
                    *entry.health() = Health::Disabled {
                        reason,
                        until: Instant::now() + DISABLED_RETRY,
                    };
                }
                // Siempre visible: un fallo que se repite en cada petición no debe pasar
                // inadvertido.
                Outcome::Skip => tracing::warn!(posicion = pos, proveedor = name, motivo = %err,
                    "se pasa a la siguiente posición"),
            }
            return ControlFlow::Continue(err);
        }
    }

    /// La posición que encaja con la sesión y vuelve antes, y cuánto le falta.
    fn next_back(&self, has_image: bool) -> Option<(ProviderKind, Duration)> {
        let now = Instant::now();
        self.entries
            .iter()
            .filter(|e| {
                e.provider
                    .as_ref()
                    .is_ok_and(|p| fits(p.as_ref(), has_image))
            })
            .filter_map(|e| match e.state(now) {
                SlotState::CoolingDown { remaining } => Some((e.config.kind, remaining)),
                _ => None,
            })
            .min_by_key(|&(_, remaining)| remaining)
    }

    /// Las posiciones que no se enfrían sino que están fuera: desactivadas, sin clave o rotas.
    fn down(&self) -> Vec<(ProviderKind, SlotState)> {
        let now = Instant::now();
        self.entries
            .iter()
            .map(|e| (e.config.kind, e.state(now)))
            .filter(|(_, state)| {
                matches!(
                    state,
                    SlotState::Disabled { .. } | SlotState::MissingKey | SlotState::Failed
                )
            })
            .collect()
    }

    /// El estado de cada posición, en el orden de `config.toml`.
    pub fn status(&self) -> Vec<SlotStatus> {
        let now = Instant::now();
        self.entries
            .iter()
            .map(|e| SlotStatus {
                kind: e.config.kind,
                model: e.config.model.clone(),
                state: e.state(now),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;

    use super::*;

    /// Si un `MutexGuard` cruzara un `.await`, el futuro dejaría de ser `Send` y esto no
    /// compilaría (varios turnos a la vez pueden ir en tareas distintas).
    #[test]
    fn el_futuro_de_complete_es_send() {
        fn send<'a>(
            r: &'a Router,
            s: &'a Session,
            c: &'a CancellationToken,
        ) -> impl Future<Output = Result<AssistantTurn, RouterError>> + Send + 'a {
            r.complete(s, c)
        }
        let _check = send;
    }

    #[test]
    fn none_available_redondea_los_minutos_hacia_arriba_y_como_minimo_1() {
        let text = |d| none_available_text(&Some((ProviderKind::Groq, d)), &None, &[]);
        assert_eq!(
            text(Duration::ZERO),
            "ningún proveedor disponible; vuelve groq en 1 min"
        );
        assert_eq!(
            text(Duration::from_millis(60_001)),
            "ningún proveedor disponible; vuelve groq en 2 min"
        );
        assert_eq!(
            text(Duration::from_secs(120)),
            "ningún proveedor disponible; vuelve groq en 2 min"
        );
    }

    fn entry(health: Health) -> Entry {
        Entry {
            config: ProviderConfig {
                kind: ProviderKind::Groq,
                model: "m".into(),
                images: false,
                project: None,
                location: None,
            },
            provider: Err(BuildError::Client),
            health: Mutex::new(health),
        }
    }

    #[test]
    fn cool_no_acorta_una_desactivacion_pero_enfria_una_vencida() {
        let now = Instant::now();
        let disabled = Health::Disabled {
            reason: DisableReason::Auth,
            until: now + DISABLED_RETRY,
        };
        let e = entry(disabled);
        assert!(!e.cool(now + Duration::from_secs(1)));
        assert!(matches!(*e.health(), Health::Disabled { .. }));
        // Vencida: un 429 al volver a probarla debe enfriarla, no dejarla lista.
        let e = entry(Health::Disabled {
            reason: DisableReason::Auth,
            until: now,
        });
        assert!(e.cool(now + Duration::from_secs(1)));
        assert_eq!(
            *e.health(),
            Health::CoolingUntil(now + Duration::from_secs(1))
        );
    }

    #[test]
    fn cool_no_acorta_un_enfriamiento_mayor_ni_repite_el_mismo() {
        let hour = Instant::now() + QUOTA_COOLDOWN;
        let e = entry(Health::CoolingUntil(hour));
        assert!(!e.cool(Instant::now() + Duration::from_secs(20)));
        assert!(!e.cool(hour), "el mismo instante no cambia nada");
        assert_eq!(*e.health(), Health::CoolingUntil(hour));
    }

    #[test]
    fn cool_enfria_una_lista_y_alarga_un_enfriamiento_menor() {
        let soon = Instant::now() + Duration::from_secs(20);
        let e = entry(Health::Ready);
        assert!(e.cool(soon));
        assert_eq!(*e.health(), Health::CoolingUntil(soon));
        let later = soon + Duration::from_secs(1);
        assert!(e.cool(later));
        assert_eq!(*e.health(), Health::CoolingUntil(later));
    }
}
