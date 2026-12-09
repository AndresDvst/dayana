//! Enrutador de 3 posiciones con enfriamientos (arquitectura §6.3, RF-01.2 y RF-01.3).
//!
//! Cada petición recorre las posiciones en orden desde la 1 y hace como mucho 2 intentos por
//! posición (1 + 1 reintento transitorio, solo si cabe en `TURN_BUDGET`). Los enfriamientos viven
//! en memoria: reiniciar el demonio (un `Router` nuevo) los pone a cero.

use std::fmt;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dayana_common::config::{Config, ProviderConfig, ProviderKind};
use dayana_common::secrets::Secrets;
use dayana_common::ui_text::provider_label;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::http::{TOTAL_TIMEOUT, TURN_BUDGET, is_timeout};
use super::{AssistantTurn, BuildError, Provider, ProviderError, build};
use crate::agent::Part;
use crate::agent::session::Session;

/// Espera antes del único reintento tras un `Transient`.
const TRANSIENT_RETRY: Duration = Duration::from_secs(2);
/// Un `Transient` que tardó esto o más (p. ej. `TOTAL_TIMEOUT`) no se reintenta: otro intento
/// igual agotaría el plazo del turno sin probar las demás posiciones.
const SLOW_FAILURE: Duration = Duration::from_secs(10);
/// Enfriamiento tras el primer fallo transitorio de una posición (sin reintento posible o con el
/// reintento fallido), contado desde ese fallo.
pub(crate) const TRANSIENT_COOLDOWN: Duration = Duration::from_secs(30);
/// El segundo fallo transitorio seguido de la misma posición, sin un éxito entre medias.
const TRANSIENT_COOLDOWN_2: Duration = Duration::from_secs(2 * 60);
/// Del tercero en adelante: el tope de la escala.
const TRANSIENT_COOLDOWN_MAX: Duration = Duration::from_secs(10 * 60);
/// Una posición que dio `ContextTooLong` mientras otra posterior sí respondió: así no se le
/// reenvía el historial completo en cada turno. Si ninguna lo acepta no se enfría (se compacta).
const CONTEXT_COOLDOWN: Duration = Duration::from_secs(10 * 60);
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

    /// Qué debe hacer el usuario, según el motivo: una clave nueva no arregla un saldo agotado.
    fn hint(self) -> &'static str {
        match self {
            DisableReason::Auth => "si cambiaste la clave, guárdala en Ajustes",
            DisableReason::Payment => "revisa el saldo del proveedor",
            DisableReason::ModelNotFound => "revisa el modelo en Ajustes",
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
            // Con un modelo inexistente el problema no es la clave: se manda a revisar el modelo.
            SlotState::Disabled { reason, remaining } => write!(
                f,
                "{reason} (se reintenta en {} min; {})",
                minutes(*remaining),
                reason.hint()
            ),
            SlotState::MissingKey => f.write_str("sin clave"),
            SlotState::Failed => f.write_str("fallo interno; revisa el registro"),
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
        // Un error que no enfría explica mejor el fallo que otra posición que vuelve más tarde.
        // El detalle de `Invalid` puede venir del proveedor: va solo al registro (`Skip`).
        (_, Some(ProviderError::Invalid(_))) => {
            "ningún proveedor disponible; último error: el proveedor rechazó la petición".into()
        }
        // Tras un plazo agotado, «vuelve en 1 min» escondería que el proveedor no contesta a
        // tiempo. Con Anthropic el plazo es 60 s: «más de 25 s» sigue siendo cierto.
        (_, Some(err)) if is_timeout(err) => format!(
            "ningún proveedor disponible; el último tardó demasiado en contestar (más de {} s)",
            TOTAL_TIMEOUT.as_secs()
        ),
        // Los `Display` de `ProviderError` son fijos o van saneados y recortados.
        (_, Some(err @ ProviderError::RequestTooLarge)) | (None, Some(err)) => {
            format!("ningún proveedor disponible; último error: {err}")
        }
        (Some((kind, left)), _) => format!(
            "ningún proveedor disponible; vuelve {} en {} min",
            provider_label(kind.name()),
            minutes(*left)
        ),
        (None, None) if down.is_empty() => {
            "ningún proveedor disponible; revisa las claves y la configuración".into()
        }
        (None, None) => {
            let why: Vec<String> = down
                .iter()
                .map(|(kind, state)| format!("{}: {state}", provider_label(kind.name())))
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
    /// Enfría según la escala de fallos transitorios de la posición.
    CoolTransient,
    Disable(DisableReason),
    /// Pasa a la siguiente posición sin tocar el estado de esta.
    Skip,
}

/// `last_try`: ya se reintentó, el fallo fue lento o el reintento no cabe en el turno.
fn outcome(err: &ProviderError, last_try: bool) -> Outcome {
    match err {
        ProviderError::Cancelled => Outcome::Stop(RouterError::Cancelled),
        // Lento, no caído: el enfriamiento corto, sin subir la escala ni reintentar.
        err if is_timeout(err) => Outcome::Cool(TRANSIENT_COOLDOWN),
        ProviderError::Transient(_) if !last_try => Outcome::Retry,
        ProviderError::Transient(_) => Outcome::CoolTransient,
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
        // `ContextTooLong` también: si nadie lo acepta, quien llama compacta (F1-U07).
        ProviderError::RequestTooLarge
        | ProviderError::Invalid(_)
        | ProviderError::ContextTooLong => Outcome::Skip,
    }
}

struct Entry {
    config: ProviderConfig,
    provider: Result<Box<dyn Provider>, BuildError>,
    /// Varios turnos pueden llegar a la vez; el lock nunca se retiene a través de un `.await`.
    health: Mutex<Health>,
    /// Fallos transitorios seguidos que enfriaron esta posición; un éxito lo pone a cero.
    transient_streak: AtomicUsize,
}

impl Entry {
    fn health(&self) -> MutexGuard<'_, Health> {
        // Son datos simples: con un lock envenenado lo peor es un enfriamiento desfasado.
        self.health.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// El proveedor, si esta petición puede usarlo ahora.
    fn usable(&self, has_image: bool) -> Option<&dyn Provider> {
        // El `BuildError` ya se registró en `Router::new`.
        let Ok(provider) = &self.provider else {
            return None;
        };
        let provider = provider.as_ref();
        (fits(provider, has_image) && self.state(Instant::now()) == SlotState::Ready)
            .then_some(provider)
    }

    /// Enfría 30 s, 2 min o 10 min según los fallos transitorios seguidos. La cuenta solo sube si
    /// el enfriamiento se aplica (otro turno pudo dejar uno mayor); devuelve la duración aplicada.
    fn cool_transient(&self, now: Instant) -> Option<Duration> {
        let cooldown = match self.transient_streak.load(Ordering::Relaxed) {
            0 => TRANSIENT_COOLDOWN,
            1 => TRANSIENT_COOLDOWN_2,
            _ => TRANSIENT_COOLDOWN_MAX,
        };
        self.cool(now + cooldown).then(|| {
            self.transient_streak.fetch_add(1, Ordering::Relaxed);
            cooldown
        })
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

/// ¿Cabe el reintento (espera + un intento colgado hasta `TOTAL_TIMEOUT`) y aún un intento completo
/// de cada una de las `later` posiciones que faltan, sin pasar de `TURN_BUDGET`? Si no, el turno
/// vencería antes de probar la última. Con 3 posiciones (2 + 2 + 3 × 25 ≤ 80), un fallo rápido
/// solo se reintenta si llega en los primeros ~3 s de la petición.
fn retry_fits(elapsed: Duration, later: usize) -> bool {
    // `later` ≤ 2 (`config.toml` admite 1 a 3 posiciones): el `u32::MAX` nunca se da.
    let attempts = u32::try_from(later).unwrap_or(u32::MAX).saturating_add(1);
    elapsed
        .saturating_add(TRANSIENT_RETRY)
        .saturating_add(TOTAL_TIMEOUT.saturating_mul(attempts))
        <= TURN_BUDGET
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
                    transient_streak: AtomicUsize::new(0),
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
        let begun = Instant::now();
        // El último error que no es `ContextTooLong`, y las posiciones que dieron este.
        let mut last = None;
        let mut too_long: Vec<(usize, &Entry)> = Vec::new();
        for (i, entry) in self.entries.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(RouterError::Cancelled);
            }
            let Some(provider) = entry.usable(has_image) else {
                continue;
            };
            let later = self.entries[i + 1..]
                .iter()
                .filter(|e| e.usable(has_image).is_some())
                .count();
            match Self::try_slot(i + 1, begun, later, entry, provider, session, cancel).await {
                ControlFlow::Break(Ok(turn)) => {
                    let until = Instant::now() + CONTEXT_COOLDOWN;
                    for (pos, e) in too_long {
                        if e.cool(until) {
                            tracing::info!(
                                posicion = pos,
                                proveedor = e.config.kind.name(),
                                segundos = CONTEXT_COOLDOWN.as_secs(),
                                "contexto demasiado largo y otra respondió; posición enfriada"
                            );
                        }
                    }
                    return Ok(turn);
                }
                ControlFlow::Break(result) => return result,
                ControlFlow::Continue(ProviderError::ContextTooLong) => {
                    too_long.push((i + 1, entry))
                }
                ControlFlow::Continue(err) => last = Some(err),
            }
        }
        // Compactar hace sitio en la posición que lo pidió; un `NoneAvailable` no lo diría.
        if !too_long.is_empty() {
            if let Some(err) = &last {
                tracing::warn!(ultimo_error = %err, fuera = ?self.down(),
                    "contexto demasiado largo y además otros fallos; se compacta");
            }
            return Err(RouterError::ContextTooLong);
        }
        Err(RouterError::NoneAvailable {
            next: self.next_back(has_image),
            last,
            down: self.down(),
        })
    }

    /// `Break` termina la petición; `Continue` pasa a la siguiente posición con el error. `begun`
    /// es el inicio de la petición y `later`, las posiciones utilizables que quedan detrás.
    async fn try_slot(
        pos: usize,
        begun: Instant,
        later: usize,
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
                Ok(turn) => {
                    entry.transient_streak.store(0, Ordering::Relaxed);
                    return ControlFlow::Break(Ok(turn));
                }
                Err(e) => e,
            };
            let slow = started.elapsed() >= SLOW_FAILURE;
            let elapsed = begun.elapsed();
            let fits = retry_fits(elapsed, later);
            if !retried && !slow && !fits && matches!(err, ProviderError::Transient(_)) {
                tracing::info!(
                    posicion = pos,
                    proveedor = name,
                    ms = elapsed.as_millis(),
                    posteriores = later,
                    "el reintento no cabe en el plazo del turno; se omite"
                );
            }
            // Los `Display` de `ProviderError` son fijos o van saneados: sin texto de la sesión.
            match outcome(&err, retried || slow || !fits) {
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
                Outcome::CoolTransient => {
                    if let Some(cooldown) = entry.cool_transient(Instant::now()) {
                        tracing::info!(posicion = pos, proveedor = name, motivo = %err,
                            segundos = cooldown.as_secs(), "posición enfriada");
                    }
                }
                Outcome::Disable(reason) => {
                    tracing::warn!(posicion = pos, proveedor = name, motivo = %reason,
                        "posición desactivada; se reintenta en {} min; {}",
                        minutes(DISABLED_RETRY), reason.hint());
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
            "ningún proveedor disponible; vuelve Groq en 1 min"
        );
        assert_eq!(
            text(Duration::from_millis(60_001)),
            "ningún proveedor disponible; vuelve Groq en 2 min"
        );
        assert_eq!(
            text(Duration::from_secs(120)),
            "ningún proveedor disponible; vuelve Groq en 2 min"
        );
    }

    // #149.1: al usuario le sale el nombre visible del proveedor, no el id interno.
    #[test]
    fn none_available_usa_el_nombre_visible_del_proveedor() {
        let next = Some((ProviderKind::AiStudio, Duration::from_secs(30)));
        assert_eq!(
            none_available_text(&next, &None, &[]),
            "ningún proveedor disponible; vuelve Google AI Studio en 1 min"
        );
        let down = [(ProviderKind::AiStudio, SlotState::MissingKey)];
        assert_eq!(
            none_available_text(&None, &None, &down),
            "ningún proveedor disponible; Google AI Studio: sin clave"
        );
    }

    // #149.1: con un modelo inexistente el problema no es la clave, y no se manda a guardarla.
    #[test]
    fn un_modelo_no_encontrado_no_manda_a_guardar_la_clave() {
        let state = |reason| SlotState::Disabled {
            reason,
            remaining: Duration::from_secs(30 * 60),
        };
        assert_eq!(
            state(DisableReason::ModelNotFound).to_string(),
            "modelo no encontrado (se reintenta en 30 min; revisa el modelo en Ajustes)"
        );
        assert!(
            state(DisableReason::Auth)
                .to_string()
                .contains("si cambiaste la clave, guárdala en Ajustes")
        );
    }

    // M12: tras un plazo agotado se dice que tardó, no cuándo vuelve.
    #[test]
    fn none_available_tras_un_plazo_agotado_dice_que_tardo() {
        let timeout = Some(ProviderError::Transient(
            super::super::http::MSG_TIMEOUT.into(),
        ));
        let next = Some((ProviderKind::Groq, Duration::from_secs(30)));
        let want =
            "ningún proveedor disponible; el último tardó demasiado en contestar (más de 25 s)";
        assert_eq!(none_available_text(&next, &timeout, &[]), want);
        assert_eq!(none_available_text(&None, &timeout, &[]), want);
        // Otro transitorio sigue diciendo cuándo vuelve.
        let other = Some(ProviderError::Transient("x".into()));
        assert!(none_available_text(&next, &other, &[]).contains("vuelve Groq en 1 min"));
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
            transient_streak: AtomicUsize::new(0),
        }
    }

    #[test]
    fn retry_fits_admite_el_limite_exacto() {
        let one = Duration::from_nanos(1);
        // Sin posiciones detrás: espera + un intento colgado.
        let edge = TURN_BUDGET - TRANSIENT_RETRY - TOTAL_TIMEOUT;
        assert!(retry_fits(edge, 0));
        assert!(!retry_fits(edge + one, 0));
        // Con 2 detrás: además un intento completo de cada una.
        let edge = TURN_BUDGET - TRANSIENT_RETRY - 3 * TOTAL_TIMEOUT;
        assert!(retry_fits(edge, 2));
        assert!(!retry_fits(edge + one, 2));
    }

    #[test]
    fn la_escala_transitoria_solo_sube_si_el_enfriamiento_se_aplica() {
        let now = Instant::now();
        // Otro turno ya dejó un enfriamiento mayor: `cool` no aplica y la cuenta no sube.
        let e = entry(Health::CoolingUntil(now + QUOTA_COOLDOWN));
        assert_eq!(e.cool_transient(now), None);
        assert_eq!(e.transient_streak.load(Ordering::Relaxed), 0);
        let e = entry(Health::Ready);
        assert_eq!(e.cool_transient(now), Some(TRANSIENT_COOLDOWN));
        assert_eq!(e.cool_transient(now), Some(TRANSIENT_COOLDOWN_2));
        assert_eq!(e.transient_streak.load(Ordering::Relaxed), 2);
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

    // Una clave nueva no arregla un saldo agotado ni un modelo mal escrito: cada motivo dice qué hacer.
    #[test]
    fn cada_motivo_de_desactivacion_dice_que_hacer_y_fallo_interno_dice_donde_mirar() {
        let state = |reason| SlotState::Disabled {
            reason,
            remaining: Duration::from_secs(60),
        };
        let auth = state(DisableReason::Auth).to_string();
        assert!(
            auth.ends_with("si cambiaste la clave, guárdala en Ajustes)"),
            "{auth}"
        );
        let pay = state(DisableReason::Payment).to_string();
        assert!(pay.ends_with("revisa el saldo del proveedor)"), "{pay}");
        assert!(!pay.contains("clave"), "{pay}");
        let model = state(DisableReason::ModelNotFound).to_string();
        assert!(model.ends_with("revisa el modelo en Ajustes)"), "{model}");
        assert_eq!(
            SlotState::Failed.to_string(),
            "fallo interno; revisa el registro"
        );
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
