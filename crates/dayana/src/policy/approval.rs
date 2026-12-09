//! Identificador de aprobación, decisión del usuario y máquina de aprobaciones (ADR-12, ADR-16, §5.5).

use super::recipients::UnverifiedRecipients;
use super::risk::{ClaudeSig, Reason, Risk};
use super::windows::command::program_name;
use crate::tools::command::SudoRequest;
use crate::tools::{
    Action, CalendarAction, ClaudeAction, DesktopAction, DriveAction, DriveFolder, DriveId,
    DrivePlan, FolderRef, FsAction, GmailAction, Mail, NoteAction, Reply, SystemAction,
};
use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO};
use dayana_common::{is_unsafe_char, truncate_chars};
use std::cell::Cell;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const NORMAL_TTL: Duration = Duration::from_secs(120);
const SUDO_TTL: Duration = Duration::from_secs(300);
const MAX_WHY_CHARS: usize = 300;
/// Tope de la parte del demonio, que nunca se corta: si no cabe, no se pide aprobación.
pub(crate) const MAX_ACTION_BYTES: usize = 8 * 1024;
/// Desde cuántos espacios o tabuladores seguidos se muestra la cuenta en vez de la racha.
const MIN_BLANK_RUN: usize = 3;
/// Línea fija de la aprobación de una nota `about_user` (F2-U18, SEC M2).
const ABOUT_USER_NOTICE: &str = "Se leerá en todas tus sesiones futuras";

/// Contador en memoria desde 1; vive en `dayana-common` para compartirlo con la tubería de Windows.
pub use dayana_common::callers::ApprovalId;

/// Quién contestó la aprobación (la misma que se guarda en `actions.approved_by`).
pub use dayana_common::db::ApprovedBy;

/// Prueba de que alguien contestó «sí» a la aprobación `id` en un [`Approvals`] (ADR-12, G2 de F2:
/// TD A1).
///
/// Campos privados y sin `Clone`, `Copy` ni `Default`: no se fabrica ni se reutiliza. Fuera de las
/// pruebas solo la crea [`Approvals::answer`], solo llega a quien llamó a [`Approvals::request`] para
/// esa id y se gasta al autorizar. Los `compile_fail` están en `policy`.
///
/// Límite (corrección TD N1): no prueba que contestara el *usuario*. `Approvals::new`, `request_with`
/// y `answer` son públicos, así que un código con su propio `Approvals` puede contestarse a sí mismo
/// (lo hace `tests/common/approve.rs`). El límite real está fuera del tipo: el demonio usa una sola
/// instancia y solo deja contestarla al llamador D-Bus verificado (`policy::caller`). ADR-12 protege
/// de errores de programación, no de código malicioso dentro del proceso.
#[derive(Debug, PartialEq, Eq)]
pub struct Granted {
    id: ApprovalId,
    by: ApprovedBy,
}

impl Granted {
    /// Privado: el único llamador fuera de las pruebas es [`Approvals::answer`].
    fn new(id: ApprovalId, by: ApprovedBy) -> Self {
        Granted { id, by }
    }

    /// Una aprobación sin pasar por [`Approvals`], solo en las pruebas de unidad de esta crate. Las
    /// de integración aprueban de verdad, con `request_with` y `answer`.
    #[cfg(test)]
    pub(crate) fn for_tests(id: ApprovalId, by: ApprovedBy) -> Self {
        Self::new(id, by)
    }

    pub fn id(&self) -> ApprovalId {
        self.id
    }

    pub fn by(&self) -> ApprovedBy {
        self.by
    }
}

/// Respuesta a una petición de aprobación. Sin `Clone` ni `Copy`: `Approved` lleva un [`Granted`].
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Approved(Granted),
    Rejected,
    Expired,
    Cancelled,
}

/// Tipo de aprobación: `Sudo` solo la contesta `SudoWindow` y dura más.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalKind {
    Normal,
    Sudo,
}

impl ApprovalKind {
    /// El `kind` de la propiedad `Approval` de D-Bus: el único sitio donde viven los literales.
    #[must_use]
    pub fn as_wire(self) -> &'static str {
        match self {
            ApprovalKind::Normal => KIND_NORMAL,
            ApprovalKind::Sudo => KIND_SUDO,
        }
    }

    /// Lo inverso de [`as_wire`](Self::as_wire); `None` si no es un `kind` conocido.
    #[must_use]
    pub fn from_wire(kind: &str) -> Option<Self> {
        match kind {
            KIND_NORMAL => Some(ApprovalKind::Normal),
            KIND_SUDO => Some(ApprovalKind::Sudo),
            _ => None,
        }
    }
}

/// Lo que ve D-Bus de la petición pendiente. `expires_at` es tiempo Unix en segundos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalView {
    pub id: ApprovalId,
    pub kind: ApprovalKind,
    pub title: String,
    pub detail: String,
    /// Solo la parte del demonio del detalle (F3-U07a): la voz lee esto y no el `detail` entero.
    /// Lleva los parámetros que eligió el modelo (el comando, las rutas, el texto), ya escapados y
    /// acotados, porque es justo lo que se va a ejecutar (ADR-25); nunca el `why` («Dayana dice»).
    /// No va por D-Bus.
    pub action: String,
    pub expires_at: u64,
    /// `false` si la voz no puede contestarla (un correo, CC-11.10): la sesión de voz no la lee y
    /// manda a la isla o a la ventana. Va por D-Bus solo para la pista de voz de la UI (MB-15v).
    pub voice_ok: bool,
}

/// La vista en el cable; el detalle va entero (nadie lo recorta, G2 de F2-U04) y `expires_at` satura
/// en `i64::MAX`. Sin aprobación pendiente, el cable lleva `ApprovalWire::default()`.
impl From<&ApprovalView> for ApprovalWire {
    fn from(v: &ApprovalView) -> Self {
        ApprovalWire {
            id: v.id.get(),
            kind: v.kind.as_wire().to_owned(),
            title: v.title.clone(),
            detail: v.detail.clone(),
            // Solo falla pasado `i64::MAX` segundos Unix (y `request` ya satura al sumar el plazo):
            // saturar dice «aún no caduca», que es verdad, y el plazo real lo aplica `Approvals`, no
            // la isla.
            expires_at: i64::try_from(v.expires_at).unwrap_or(i64::MAX),
            voice_ok: v.voice_ok,
        }
    }
}

/// Texto y tipo de una aprobación. Campos privados: solo lo construye [`describe`], así que lo que
/// se muestra y quién puede contestar salen siempre de la `Action` y de su `Risk`.
#[derive(Debug)]
pub struct ApprovalText {
    kind: ApprovalKind,
    title: &'static str,
    detail: String,
    action: String,
    /// `false` si la voz no puede contestarla (un correo, CC-11.10).
    voice_ok: bool,
}

impl ApprovalText {
    pub fn kind(&self) -> ApprovalKind {
        self.kind
    }

    pub fn title(&self) -> &str {
        self.title
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// ¿Puede contestarla la voz? `false` en un envío de correo (MC-02, CC-11.10): solo la isla o
    /// la ventana.
    pub fn voice_ok(&self) -> bool {
        self.voice_ok
    }

    /// W-08a (RF-05.5, ADR-66): un `sudo` de Windows dice además qué `.exe` se elevará, la cadena exacta
    /// de `lpParameters` y qué hace, en la parte del demonio. Va sin escapar: `sudo_windows` rechaza lo
    /// que la tarjeta no mostraría tal cual. Sin `lpParameters` (Linux enseña el argv aparte) no cambia.
    pub(crate) fn with_sudo(mut self, request: &SudoRequest) -> Result<Self, DescribeError> {
        let (Some(params), Some(exe)) = (request.lp_parameters(), request.argv().first()) else {
            return Ok(self);
        };
        let mut lines = format!("\nPrograma: {exe}\n");
        if params.is_empty() {
            lines.push_str("Sin parámetros.");
        } else {
            lines.push_str("Parámetros exactos: ");
            lines.push_str(params);
        }
        if program_name(exe) == "winget" {
            lines.push_str("\nSoftware que cambia winget: ");
            lines.push_str(params);
        }
        lines.push_str(
            "\nSe ejecutará como administrador; después Windows pedirá confirmación (UAC).",
        );
        // La parte del demonio es el principio de `detail`: va antes de «Dayana dice:».
        self.detail.insert_str(self.action.len(), &lines);
        self.action.push_str(&lines);
        if self.action.len() > MAX_ACTION_BYTES {
            return Err(DescribeError::TooLong);
        }
        Ok(self)
    }
}

/// Por qué no se puede pedir aprobación; el llamador rechaza la acción.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DescribeError {
    /// La parte del demonio no cabe entera: el usuario no vería todo lo que aprueba.
    TooLong,
    /// `Allow` o `Deny`: esas acciones no se aprueban.
    NotConfirm,
    /// Una escritura sin preparar (`plan: None`), o con el plan de otra: no hay diff que enseñar.
    NotPrepared,
}

/// Milisegundos de `now` (una lectura de `CLOCK_BOOTTIME`): de donde parten las ids de
/// [`Approvals::from_clock`].
#[must_use]
#[cfg(target_os = "linux")]
pub fn boot_ms(now: rustix::time::Timespec) -> u64 {
    let ms = now
        .tv_sec
        .saturating_mul(1000)
        .saturating_add(now.tv_nsec / 1_000_000);
    // `CLOCK_BOOTTIME` nunca es negativo; si lo fuera, desde 0 las ids siguen sin repetirse en
    // esta ejecución.
    u64::try_from(ms).unwrap_or(0)
}

/// Máquina de aprobaciones: una sola pendiente a la vez (§5.5). Se comparte con `Arc`.
///
/// Toda transición de la pendiente ocurre con el candado tomado y publica la vista en el mismo
/// tramo: gana quien la retira primero, sea `answer`, el plazo, la cancelación o soltar `request`.
#[derive(Debug)]
pub struct Approvals {
    inner: Mutex<Inner>,
    view: watch::Sender<Option<ApprovalView>>,
    mode: Mode,
}

/// W-04c: con `Rejecting` no hay canal de aprobación y todo lo que la pide se rechaza al instante.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Asking,
    Rejecting,
}

#[derive(Debug, Default)]
struct Inner {
    /// Última id dada; nunca baja, así que una id no se reutiliza.
    last: u64,
    pending: Option<Pending>,
}

#[derive(Debug)]
struct Pending {
    id: ApprovalId,
    kind: ApprovalKind,
    voice_ok: bool,
    reply: oneshot::Sender<Decision>,
}

impl Approvals {
    /// SOLO PRUEBAS: cuenta desde 1, y tras un re-exec repetiría ids. El demonio usa
    /// [`Approvals::from_clock`] (la G1 comprueba que `main.rs` no llama a `new`).
    #[doc(hidden)]
    pub fn new() -> Arc<Self> {
        Self::starting_after(0)
    }

    /// La primera id es mayor que los milisegundos desde el arranque del sistema (`CLOCK_BOOTTIME`,
    /// R-42, R-38): tras un re-exec de `ReloadConfig`, una ventana vieja no puede contestar con su
    /// id una aprobación nueva. Ese reloj no salta hacia atrás con NTP ni con la hora, y entre
    /// reinicios del sistema no importa: ninguna ventana vieja sobrevive.
    #[cfg(target_os = "linux")]
    pub fn from_clock() -> Arc<Self> {
        let ms = boot_ms(rustix::time::clock_gettime(rustix::time::ClockId::Boottime));
        // Las ids viajan a GJS como `Number`: por encima de 2^53 perderían precisión.
        debug_assert!(ms < 1 << 53, "ms desde el arranque {ms} >= 2^53");
        Self::starting_after(ms)
    }

    /// En Windows, los milisegundos de `SystemTime` desde 1970 (W-05, D5): el reloj de pared puede
    /// saltar atrás con la hora, pero reiniciar el demonio lleva más que cualquier salto normal, y
    /// la ventana vieja no sobrevive a él (ADR-65: su tubería y su *nonce* mueren con el demonio).
    #[cfg(windows)]
    pub fn from_clock() -> Arc<Self> {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|since| u64::try_from(since.as_millis()).ok())
            // Un reloj antes de 1970 o fuera de rango: desde 0 las ids siguen sin repetirse en esta
            // ejecución (mismo criterio que `boot_ms`).
            .unwrap_or(0);
        debug_assert!(ms < 1 << 53, "ms desde 1970 {ms} >= 2^53");
        Self::starting_after(ms)
    }

    fn starting_after(last: u64) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                last,
                pending: None,
            }),
            view: watch::Sender::new(None),
            mode: Mode::Asking,
        })
    }

    /// Una máquina que rechaza toda aprobación al momento y sin publicar nada: lo crítico se deniega
    /// siempre, sin canal para preguntar. `gate` lo reconoce con [`Approvals::has_approver`] y le dice
    /// al modelo que no hay forma de aprobar, no que el usuario rechazó.
    // shortcut: solo el modo `--text` de Windows (sin nadie a quien preguntar); el modo `--pipe` usa
    // `from_clock`. Quitarlo si `--text` se retira.
    pub fn rejecting() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner::default()),
            view: watch::Sender::new(None),
            mode: Mode::Rejecting,
        })
    }

    /// `false` si es [`Approvals::rejecting`]: nadie puede contestar y un «no» no lo dio el usuario.
    pub(crate) fn has_approver(&self) -> bool {
        self.mode == Mode::Asking
    }

    /// Vista de la pendiente; `None` si no hay ninguna.
    pub fn watch(&self) -> watch::Receiver<Option<ApprovalView>> {
        self.view.subscribe()
    }

    /// Espera la decisión. Con otra pendiente devuelve `Cancelled` al momento. Con el token
    /// cancelado da `Cancelled` aunque llegue a la vez una aprobación.
    pub async fn request(&self, text: ApprovalText, cancel: &CancellationToken) -> Decision {
        self.request_with(text, cancel, |_| {}).await
    }

    /// Como [`Approvals::request`], y avisa con `on_published(id)` cuando la pendiente ya está
    /// publicada y el candado suelto, antes de esperar la decisión (F2-U11): quien recibe el id
    /// puede lanzar la ventana de `sudo` o contestar sin bloquearse. Sin pendiente propia (otra
    /// pendiente, token cancelado, candado envenenado) no avisa.
    pub async fn request_with<F>(
        &self,
        text: ApprovalText,
        cancel: &CancellationToken,
        on_published: F,
    ) -> Decision
    where
        F: FnOnce(ApprovalId),
    {
        if cancel.is_cancelled() {
            return Decision::Cancelled;
        }
        if self.mode == Mode::Rejecting {
            return Decision::Rejected;
        }
        let ApprovalText {
            kind,
            title,
            detail,
            action,
            voice_ok,
        } = text;
        let ttl = match kind {
            ApprovalKind::Normal => NORMAL_TTL,
            ApprovalKind::Sudo => SUDO_TTL,
        };
        let deadline = Instant::now() + ttl;
        // Solo para la vista: el plazo real lo cuenta tokio, así que un reloj anterior a 1970 no
        // alarga ni acorta la espera.
        let now = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs(),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "reloj anterior a 1970: la vista cuenta el plazo desde 1970"
                );
                0
            }
        };
        // `reply_rx` antes que la guarda: la guarda se suelta primero y retira la pendiente antes
        // de que su canal se cierre, así que `answer` nunca envía a un canal muerto.
        let (reply, mut reply_rx) = oneshot::channel();
        let id = {
            // Envenenado: falla cerrado, sin publicar nada.
            let Ok(mut inner) = self.inner.lock() else {
                tracing::error!("candado de aprobaciones envenenado: no se pide la aprobación");
                return Decision::Cancelled;
            };
            // Las dos no deberían pasar con un solo turno a la vez: van al registro (G2 de F2, SF B6).
            if inner.pending.is_some() {
                tracing::error!("ya hay otra aprobación pendiente: esta se cancela sin preguntar");
                return Decision::Cancelled;
            }
            let Some(id) = inner.last.checked_add(1).and_then(ApprovalId::new) else {
                tracing::error!("se agotaron los ids de aprobación: se cancela sin preguntar");
                return Decision::Cancelled;
            };
            inner.last = id.get();
            inner.pending = Some(Pending {
                id,
                kind,
                voice_ok,
                reply,
            });
            self.view.send_replace(Some(ApprovalView {
                id,
                kind,
                title: title.to_owned(),
                detail,
                action,
                expires_at: now.saturating_add(ttl.as_secs()),
                voice_ok,
            }));
            id
        };
        // También retira la pendiente si se suelta este futuro antes de terminar.
        let guard = Release {
            approvals: self,
            id,
        };
        // Tras la guarda: si el aviso entra en pánico, la pendiente se retira igualmente.
        on_published(id);
        let ending = tokio::select! {
            biased;
            // Sin valor solo si se cerró el canal sin responder: nadie aprobó, falla cerrado.
            answered = &mut reply_rx => {
                return cancel_wins(answered.unwrap_or(Decision::Cancelled), cancel);
            }
            () = cancel.cancelled() => Decision::Cancelled,
            () = tokio::time::sleep_until(deadline) => Decision::Expired,
        };
        if guard.release() {
            ending
        } else {
            // shortcut: rama solo alcanzable con multi_thread; sin prueba determinista, revisar si el demonio pasa a multi_thread
            // `answer` la retiró justo antes y envía con el candado tomado: su decisión ya está aquí.
            cancel_wins(reply_rx.try_recv().unwrap_or(ending), cancel)
        }
    }

    /// `true` solo si esta respuesta resolvió la pendiente.
    ///
    /// `true` no asegura que se ejecute: si el token ya está cancelado, `request` da `Cancelled`, y
    /// si se suelta el futuro de `request` justo después del envío, la aprobación se pierde. En los
    /// dos casos no se ejecuta nada: falla cerrado.
    pub fn answer(&self, id: ApprovalId, by: ApprovedBy, approve: bool) -> bool {
        // Envenenado: falla cerrado, nadie aprueba.
        let Ok(mut inner) = self.inner.lock() else {
            tracing::error!("candado de aprobaciones envenenado: se ignora la respuesta");
            return false;
        };
        let Some(pending) = inner
            .pending
            .take_if(|p| p.id == id && may_answer(p.kind, p.voice_ok, by))
        else {
            // Quien no puede contestar no la toca: sigue pendiente, pero queda constancia.
            if let Some(p) = inner.pending.as_ref().filter(|p| p.id == id) {
                tracing::warn!(
                    id = id.get(),
                    por = ?by,
                    tipo = ?p.kind,
                    "respuesta sin permiso para esta aprobación: se ignora"
                );
            }
            return false;
        };
        self.view.send_replace(None);
        // Único sitio fuera de las pruebas que construye `Granted` (G2 de F2-U01 y de F2, TD A1).
        let decision = if approve {
            Decision::Approved(Granted::new(id, by))
        } else {
            Decision::Rejected
        };
        // Falla solo si se soltó `request` sin retirar la pendiente: entonces no resolvió nada.
        pending.reply.send(decision).is_ok()
    }

    /// Anula la pendiente `id` (`Cancelled`): no se ejecuta lo que pedía. `true` solo si era ella.
    ///
    /// Como `answer`, pero sin `may_answer`: lo usa el demonio, no un cliente (#84, la tubería corta
    /// al cliente que no lee y la tarjeta que había visto no puede quedar abierta para otro).
    pub fn void(&self, id: ApprovalId) -> bool {
        // Envenenado: falla cerrado; la pendiente caduca sola.
        let Ok(mut inner) = self.inner.lock() else {
            tracing::error!("candado de aprobaciones envenenado: no se anula la pendiente");
            return false;
        };
        let Some(pending) = inner.pending.take_if(|p| p.id == id) else {
            return false;
        };
        self.view.send_replace(None);
        // Falla solo si se soltó `request` sin retirar la pendiente: entonces no anuló nada.
        pending.reply.send(Decision::Cancelled).is_ok()
    }
}

/// Un turno cancelado no ejecuta nada, aunque su aprobación llegue a la vez.
fn cancel_wins(decision: Decision, cancel: &CancellationToken) -> Decision {
    if let Decision::Approved(_) = decision
        && cancel.is_cancelled()
    {
        Decision::Cancelled
    } else {
        decision
    }
}

/// Sin comodín: un `ApprovedBy` o un `ApprovalKind` nuevo no compila hasta decidir quién contesta.
/// Con `voice_ok` falso (un correo, CC-11.10), la voz ni aprueba ni rechaza.
fn may_answer(kind: ApprovalKind, voice_ok: bool, by: ApprovedBy) -> bool {
    match (kind, by) {
        (ApprovalKind::Normal, ApprovedBy::Voice) => voice_ok,
        (ApprovalKind::Sudo, ApprovedBy::SudoWindow)
        | (ApprovalKind::Normal, ApprovedBy::Island | ApprovedBy::Window) => true,
        (ApprovalKind::Sudo, ApprovedBy::Voice | ApprovedBy::Island | ApprovedBy::Window)
        | (ApprovalKind::Normal, ApprovedBy::SudoWindow) => false,
    }
}

/// Retira la pendiente `id` y limpia la vista, si sigue siendo la suya.
struct Release<'a> {
    approvals: &'a Approvals,
    id: ApprovalId,
}

impl Release<'_> {
    /// `true` si la retiró esta llamada; `false` si ya la resolvió otro.
    fn release(&self) -> bool {
        // Retirar nunca aprueba nada, así que se puede hacer con un candado envenenado.
        let mut inner = self.approvals.inner.lock().unwrap_or_else(|poisoned| {
            tracing::error!(
                "candado de aprobaciones envenenado: se retira la pendiente igualmente"
            );
            poisoned.into_inner()
        });
        if inner.pending.take_if(|p| p.id == self.id).is_none() {
            return false;
        }
        self.approvals.view.send_replace(None);
        true
    }
}

impl Drop for Release<'_> {
    fn drop(&mut self) {
        // Si ya estaba resuelta no queda nada que retirar; da igual quién lo hizo.
        self.release();
    }
}

/// Texto de la aprobación que `risk` pide para `action`.
///
/// La parte del demonio sale de la `Action` y nunca se corta: si no cabe en el tope, error y no se
/// pide nada. El `why` del modelo va aparte, tras «Dayana dice:», saneado y recortado con «…».
///
/// Sin A12: en producción, `gate` usa [`describe_for`]; esta queda pública para las pruebas de
/// integración de `tests/`, que no ven `#[cfg(test)]`.
pub fn describe(action: &Action, risk: &Risk, why: &str) -> Result<ApprovalText, DescribeError> {
    describe_for(action, risk, why, &UnverifiedRecipients::none())
}

/// Como [`describe`], con los destinatarios que el usuario no escribió (`recipients::unverified`,
/// RF-05.12): cada uno lleva su línea [`UNTYPED_RECIPIENT_NOTICE`] y la voz no puede aprobar.
pub fn describe_for(
    action: &Action,
    risk: &Risk,
    why: &str,
    untyped: &UnverifiedRecipients,
) -> Result<ApprovalText, DescribeError> {
    let kind = match risk {
        Risk::Confirm(Reason::Sudo) => ApprovalKind::Sudo,
        Risk::Confirm(
            Reason::Install
            | Reason::Execute
            | Reason::Delete
            | Reason::WriteFile
            | Reason::GitForge
            | Reason::Power
            | Reason::ProtectedPath
            | Reason::External
            | Reason::UnverifiedCommand
            | Reason::ClaudeSignature(_),
        ) => ApprovalKind::Normal,
        Risk::Allow | Risk::Deny(_) => return Err(DescribeError::NotConfirm),
    };
    let said = Said::new();
    let (title, mut detail) = action_text(action, &said)?;
    // Va en la parte del demonio: el `why` del modelo no puede quitarlo ni hacer que se corte.
    if matches!(action, Action::Desktop(DesktopAction::OpenPath { .. }))
        && matches!(risk, Risk::Confirm(Reason::Execute | Reason::Install))
    {
        detail.push_str("\nAtención: esto puede ejecutar o instalar algo.");
    }
    // #124: por qué se pregunta; en la parte del demonio, fuera del `why`.
    if let Risk::Confirm(Reason::ClaudeSignature(sig)) = risk {
        detail.push_str(&format!(
            "\nclaude.exe no lleva la firma esperada de Anthropic: {}. ¿Lo abro igualmente?",
            signature_reason(*sig)
        ));
    }
    // RF-05.12: delante, para que se vea primero en la isla; en la parte del demonio, fuera del `why`.
    if !untyped.is_empty() {
        let notice: Vec<String> = untyped
            .iter()
            .map(|a| format!("{UNTYPED_RECIPIENT_NOTICE} {}", Said::unchecked(a)))
            .collect();
        detail = format!("{}\n{detail}", notice.join("\n"));
    }
    if detail.len() > MAX_ACTION_BYTES {
        return Err(DescribeError::TooLong);
    }
    let daemon_part = detail.clone();
    let why = model_text(why);
    if !why.trim().is_empty() {
        if !detail.is_empty() {
            detail.push_str("\n\n");
        }
        detail.push_str("Dayana dice: ");
        detail.push_str(&why);
    }
    Ok(ApprovalText {
        kind,
        title,
        detail,
        action: daemon_part,
        voice_ok: untyped.is_empty() && voice_approvable(action, said.all_pronounceable()),
    })
}

/// El motivo de la tarjeta de `claude.exe` (#124). `Trusted` no llega (no pregunta); si llegara, se dice
/// lo más prudente.
fn signature_reason(sig: ClaudeSig) -> &'static str {
    match sig {
        ClaudeSig::Unsigned => "no está firmado",
        ClaudeSig::Invalid => "su firma no es válida o está dañada",
        ClaudeSig::OtherSigner => "lo firmó otra persona u organización",
        ClaudeSig::Unknown | ClaudeSig::Trusted => "no se pudo comprobar su firma",
    }
}

/// ¿Puede la voz contestar la aprobación de `action`? `values_ok` dice si cada valor que lee la voz
/// es pronunciable (CC-13.8, [`Said`]): una ruta con `/`, un `.` o un `_` no suenan, y se aprobaría
/// otra cosa que la que se oye. Un correo nunca (CC-11.10), solo la isla o la ventana. Un
/// `run_command` tiene su lista, más estrecha (CC-13.6): letras o cifras ASCII, espacio, `=` o `+`.
/// Sin comodín: una acción nueva no compila hasta decidirlo.
fn voice_approvable(action: &Action, values_ok: bool) -> bool {
    match action {
        Action::Gmail(_) => false,
        // CC-13.8: su ruta siempre es absoluta (y la protegida de REQUERIMIENTOS v0.34, incluida).
        Action::Drive(DriveAction::Upload { .. }) => false,
        Action::Command(c) => {
            !c.command.trim().is_empty()
                && c.command
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || " =+".contains(ch))
        }
        Action::Drive(
            DriveAction::List { .. }
            | DriveAction::Download { .. }
            | DriveAction::Rename { .. }
            | DriveAction::Move { .. }
            | DriveAction::Trash { .. }
            | DriveAction::Share { .. },
        )
        | Action::Fs(_)
        | Action::Desktop(_)
        | Action::System(_)
        | Action::ClaudeCode(_)
        | Action::Notes(_)
        | Action::Calendar(_) => values_ok,
    }
}

/// El `why` del modelo tal como se enseña: sin los caracteres de `is_unsafe_char` y con
/// `MAX_WHY_CHARS` como mucho, más «…» si se cortó. Lo usan `describe` y la ventana `sudo` (F2-U11).
pub(crate) fn model_text(why: &str) -> String {
    truncate_chars(why.chars().filter(|c| !is_unsafe_char(*c)), MAX_WHY_CHARS)
}

/// «2 líneas, 13 bytes»: lo largo de un texto que la ventana enseña escapado (SEC B2 de U13).
fn size(text: &str) -> String {
    let plural = |n: usize, one: &str, many: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    let lines = plural(text.lines().count().max(1), "línea", "líneas");
    format!("{lines}, {}", plural(text.len(), "byte", "bytes"))
}

/// Pasa a la ventana cada valor que `action_text` interpola (no las etiquetas fijas) y anota si todos
/// son pronunciables (CC-13.8): así un campo nuevo no puede saltarse la comprobación de la voz.
struct Said(Cell<bool>);

impl Said {
    fn new() -> Self {
        Self(Cell::new(true))
    }

    /// Deja a la vista, escapados (`\n`, `\u{202e}`…), los caracteres de `is_unsafe_char` y la barra
    /// invertida, y cuenta las rachas de espacios: lo que viene del modelo sigue siendo literal, pero no
    /// puede esconder líneas, invertir el orden visible ni empujar lo peligroso fuera de la vista.
    /// Sin comprobar si se pronuncia: solo lo usan `Command`, que tiene su propia lista (CC-13.6),
    /// y `Gmail`, que nunca se aprueba por voz. Todo lo demás pasa por [`Said::val`].
    fn unchecked(text: &str) -> String {
        Self::escape(text, true)
    }

    /// `unchecked`, con la barra invertida doblada solo si `double_backslash`: una ruta de Windows se
    /// enseña tal cual (`C:\Users\x`), y el doble solo hace falta cuando hay escapes que confundir con ella.
    fn escape(text: &str, double_backslash: bool) -> String {
        let is_blank = |c: &char| *c == ' ' || *c == '\t';
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if is_blank(&c) {
                let mut run = String::from(c);
                while let Some(b) = chars.next_if(is_blank) {
                    run.push(b);
                }
                // Un byte por carácter: `len` es la cuenta.
                if run.len() >= MIN_BLANK_RUN {
                    out.push_str(&format!("[{} espacios]", run.len()));
                } else {
                    out.push_str(&run.replace('\t', "\\t"));
                }
            } else if c == '\\' && double_backslash {
                out.push_str("\\\\");
            } else if is_unsafe_char(c) {
                out.extend(c.escape_default());
            } else {
                out.push(c);
            }
        }
        out
    }

    /// `text` escapado por `unchecked`; se comprueba sin escapar, que es lo que Piper leería.
    fn val(&self, text: &str) -> String {
        if !pronounceable(text) {
            self.0.set(false);
        }
        Self::unchecked(text)
    }

    /// La ruta tal cual (RF-05: lo que se aprueba se ve fielmente). La `\` queda simple solo si la ruta
    /// tiene forma de Windows (`C:\…` o `\\servidor\…`), no lleva control, bidi ni tabulador y ninguna
    /// `\` va pegada a `n`, `t`, `r`, `u`, `0`, `'` o `"` (`C:\new` se confundiría con `C:<LF>ew`). En
    /// cualquier otro caso se dobla, para que un escape literal no se confunda con el de un carácter real.
    /// Nunca es pronunciable con `\`: `pronounceable` la rechaza.
    fn path(&self, p: &Path) -> String {
        let text = p.to_string_lossy();
        if !pronounceable(&text) {
            self.0.set(false);
        }
        Self::escape(&text, !is_plain_windows_path(&text))
    }

    fn all_pronounceable(&self) -> bool {
        self.0.get()
    }
}

/// ¿Se puede enseñar `text` con la `\` simple sin que se lea como la salida doblada de otro texto?
/// La salida doblada solo tiene rachas de `\` de longitud par (o impar seguidas de `n`, `t`, `r` o `u`,
/// el inicio de un escape). Por eso va simple solo lo que tiene forma de Windows, no lleva control, bidi
/// ni tabulador, ninguna `\` va pegada a `n`, `t`, `r`, `u`, `0`, `'` o `"`, y tiene alguna racha impar:
/// así ninguna ruta simple puede ser la salida doblada de otra.
fn is_plain_windows_path(text: &str) -> bool {
    let unc = text.starts_with(r"\\");
    let drive = text.as_bytes().get(1..3) == Some(br":\".as_slice());
    // Las dos `\` del prefijo UNC no son escapes aunque sigan `n`, `t`…: se saltan.
    let rest = if unc { &text[2..] } else { text };
    (unc || drive)
        && !text.chars().any(|c| is_unsafe_char(c) || c == '\t')
        && !rest
            .as_bytes()
            .windows(2)
            .any(|w| w[0] == b'\\' && b"ntru0'\"".contains(&w[1]))
        && text.split(|c| c != '\\').any(|run| run.len() % 2 == 1)
}

/// No vacío y solo letras ASCII o del español, cifras ASCII, espacio, `=` y `+` (CC-13.8): lo demás
/// Piper lo calla o lo dice como un espacio (CC-13.6). Lista de permitidos: falla cerrado. Las letras
/// del español se midieron con `piper_phonemize`: la tilde y la diéresis cambian lo que se oye.
// shortcut: la voz no distingue mayúsculas ni homófonos (`Rm`/`rm`, `hola`/`ola`, b/v); exigir minúsculas si la G3 muestra confusiones
fn pronounceable(text: &str) -> bool {
    !text.trim().is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " =+áéíóúüñÁÉÍÓÚÜÑ".contains(c))
}

/// Texto fijo del demonio para cada acción, sin nada del `why`; los valores pasan por `s`.
fn action_text(action: &Action, s: &Said) -> Result<(&'static str, String), DescribeError> {
    Ok(match action {
        // No pasa por `s.val`: `voice_approvable` le aplica su propia lista, más estrecha (CC-13.6).
        Action::Command(c) => (
            "Ejecutar un comando",
            format!("Comando: {}", Said::unchecked(&c.command)),
        ),
        Action::Fs(a) => fs_text(a, s)?,
        Action::Desktop(a) => desktop_text(a, s),
        Action::System(a) => system_text(a, s),
        Action::ClaudeCode(a) => claude_text(a, s),
        Action::Notes(a) => notes_text(a, s),
        Action::Calendar(a) => calendar_text(a, s),
        // Un correo nunca se aprueba por voz: no hace falta comprobar sus valores.
        Action::Gmail(a) => gmail_text(a)?,
        Action::Drive(a) => drive_text(a, s)?,
    })
}

/// Todos los destinatarios y el cuerpo entero, línea a línea con 2 espacios delante (como el diff
/// de `Write`): lo que se aprueba es lo que sale (RF-05.11).
fn gmail_text(a: &GmailAction) -> Result<(&'static str, String), DescribeError> {
    Ok(match a {
        GmailAction::Send(mail) => ("Enviar un correo", mail_text(mail)),
        GmailAction::Reply(reply) => ("Responder un correo", reply_text(reply)?),
        // Son `Allow` y no se enseñan nunca; si algún día piden aprobación, un texto fijo.
        GmailAction::List { .. } | GmailAction::Read { .. } => {
            ("Leer correo", "leer correo de Gmail".to_owned())
        }
        GmailAction::Draft(mail) => ("Crear un borrador", mail_text(mail)),
    })
}

/// Principio del aviso de una respuesta cuyo `Reply-To` no es el remitente (MC-06); detrás van el
/// `From` y «)».
pub(crate) const OTHER_ADDRESS_NOTICE: &str =
    "Aviso: responde a otra dirección que la del remitente (De: ";
/// El aviso de una respuesta que no se puede enlazar con el hilo por `In-Reply-To` (MC-06, M2).
pub(crate) const NO_THREAD_NOTICE: &str =
    "Aviso: no se pudo enlazar con el hilo (el original no trae un Message-ID válido)";

/// La respuesta tal como la preparó `Gmail::prepare` (MC-06): a quién va, los avisos (antes del
/// cuerpo, para que quepan en la isla), el asunto y el cuerpo. Lo del original es de un tercero: sale
/// por `Said::unchecked`. `tools::mail` reserva el sitio de todo esto al analizar (`REPLY_MARGIN`).
fn reply_text(reply: &Reply) -> Result<String, DescribeError> {
    let plan = reply.plan().ok_or(DescribeError::NotPrepared)?;
    let mut lines = vec![format!("Para: {}", Said::unchecked(plan.to()))];
    if let Some(from) = plan.differs_from() {
        lines.push(format!("{OTHER_ADDRESS_NOTICE}{})", Said::unchecked(from)));
    }
    if !plan.threaded() {
        lines.push(NO_THREAD_NOTICE.to_owned());
    }
    lines.push(format!("Asunto: {}", Said::unchecked(plan.subject())));
    lines.push("Mensaje:".to_owned());
    lines.extend(
        reply
            .body()
            .split('\n')
            .map(|l| format!("  {}", Said::unchecked(l))),
    );
    Ok(lines.join("\n"))
}

fn mail_text(mail: &Mail) -> String {
    // Las direcciones ya son ASCII sin espacios ni control (`tools::mail`).
    let mut lines = vec![format!("Para: {}", mail.to().join(", "))];
    if !mail.cc().is_empty() {
        lines.push(format!("Cc: {}", mail.cc().join(", ")));
    }
    lines.push(format!("Asunto: {}", Said::unchecked(mail.subject())));
    lines.push("Mensaje:".to_owned());
    lines.extend(
        mail.body()
            .split('\n')
            .map(|l| format!("  {}", Said::unchecked(l))),
    );
    lines.join("\n")
}

/// Lo que ocupa el texto de aprobación de este correo. `tools::mail` lo compara con
/// [`MAX_ACTION_BYTES`] al analizar, para que el modelo lo acorte en vez de que `describe` dé
/// `TooLong` sin pedir nada.
pub(crate) fn approval_len(mail: &Mail) -> usize {
    mail_text(mail).len()
}

/// La subida enseña la ruta pedida, el tamaño del plan, si es otra la ruta real y la carpeta de
/// destino; lo que lleva `id`, el archivo que leyó la preparación con red (MC-04) y lo suyo.
fn drive_text(a: &DriveAction, s: &Said) -> Result<(&'static str, String), DescribeError> {
    Ok(match a {
        DriveAction::List { query, folder_id } => {
            let mut detail = match query {
                Some(q) => format!("Buscar: {}", s.val(q)),
                None => "Buscar: todo".to_owned(),
            };
            if let Some(folder) = folder_id {
                detail.push_str(&format!("\nCarpeta: {}", s.val(folder.as_str())));
            }
            ("Buscar en Drive", detail)
        }
        DriveAction::Upload {
            path: p,
            folder,
            plan,
        } => {
            let plan = plan.as_ref().ok_or(DescribeError::NotPrepared)?;
            let size = match plan.size() {
                1 => "1 byte".to_owned(),
                n => format!("{n} bytes"),
            };
            let mut detail = format!("Archivo: {}\nTamaño: {size}", s.path(p));
            if plan.real() != p.as_path() {
                detail.push_str(&format!("\nOrigen real: {}", s.path(plan.real())));
            }
            if let Some(folder) = folder {
                let shown = drive_folder(folder, plan.dest(), s)?;
                detail.push_str(&format!("\nCarpeta de Drive: {shown}"));
            }
            ("Subir un archivo a Drive", detail)
        }
        DriveAction::Download { id, path: p, plan } => {
            let file = drive_file(id, plan, s)?;
            // MC-07: un documento de Google no se baja tal cual: se guarda su PDF.
            let title = if plan.as_ref().is_some_and(DrivePlan::exports_to_pdf) {
                "Exportar un documento de Google a PDF"
            } else {
                "Bajar un archivo de Drive"
            };
            (title, format!("{file}\nGuardar en: {}", s.path(p)))
        }
        DriveAction::Rename { id, name, plan } => (
            "Renombrar en Drive",
            format!(
                "{}\nNuevo nombre: \"{}\"",
                drive_file(id, plan, s)?,
                s.val(name)
            ),
        ),
        DriveAction::Move { id, to, plan } => {
            let file = drive_file(id, plan, s)?;
            let plan = plan.as_ref().ok_or(DescribeError::NotPrepared)?;
            // shortcut: las carpetas de origen salen por id (su nombre costaría una consulta por carpeta); nombrarlas si el usuario no las reconoce
            let mut from: Vec<String> = plan.parents().iter().map(|p| s.val(p.as_str())).collect();
            // Sin origen, la voz leería «Desde la carpeta:» en blanco: no pronunciable.
            if from.is_empty() {
                from.push(s.val(""));
            }
            (
                "Mover en Drive",
                format!(
                    "{file}\nDesde la carpeta: {}\nA la carpeta: {}",
                    from.join(", "),
                    drive_folder(to, plan.dest(), s)?
                ),
            )
        }
        DriveAction::Trash { id, plan } => {
            ("Mandar a la papelera de Drive", drive_file(id, plan, s)?)
        }
        DriveAction::Share {
            id,
            email,
            role,
            plan,
        } => (
            "Compartir en Drive",
            format!(
                "{}\nCon: {}\nPermiso: {}\n{SHARE_NOTICE}",
                drive_file(id, plan, s)?,
                s.val(email),
                role.word()
            ),
        ),
    })
}

/// Principio del aviso de un destinatario que no aparece en lo que escribió el usuario (RF-05.12,
/// A12); detrás va la dirección. Va en `ApprovalText::action` (la parte del demonio, no solo en
/// `detail`): la ventana y la isla lo destacan por este prefijo leyendo ese campo (A12b). Cuenta
/// para `MAX_ACTION_BYTES`. Vive en `dayana-common`, compartido con la ventana.
pub use dayana_common::UNTYPED_RECIPIENT_NOTICE;

/// Lo que el usuario debe saber al compartir: Dayana no apaga el aviso de Google (MC-04, decisión 5).
pub const SHARE_NOTICE: &str = "Google le enviará un aviso por correo.";

/// El archivo de Drive tal como lo leyó `Drive::prepare` (MC-04): nombre, tipo, tamaño y dueño. Un
/// plan de otro archivo cuenta como sin preparar.
fn drive_file(id: &DriveId, plan: &Option<DrivePlan>, s: &Said) -> Result<String, DescribeError> {
    let plan = plan
        .as_ref()
        .filter(|p| p.id() == id)
        .ok_or(DescribeError::NotPrepared)?;
    let size = match plan.size() {
        Some(1) => "1 byte".to_owned(),
        Some(n) => format!("{n} bytes"),
        None => "tamaño desconocido".to_owned(),
    };
    Ok(format!(
        "Archivo: \"{}\" ({}, {size}, de {})\nId: {}",
        s.val(plan.name()),
        s.val(plan.mime().unwrap_or("tipo desconocido")),
        s.val(plan.owner().unwrap_or("dueño desconocido")),
        s.val(id.as_str()),
    ))
}

/// La carpeta destino de `move` o `upload` (MC-07): «Mi unidad» para `root`; si no, el nombre y el
/// dueño que leyó la preparación. Sin ellos (o de otra carpeta) cuenta como sin preparar.
fn drive_folder(
    to: &DriveId,
    dest: Option<&DriveFolder>,
    s: &Said,
) -> Result<String, DescribeError> {
    if to.is_root() {
        return Ok("Mi unidad · id root".to_owned());
    }
    let dest = dest
        .filter(|d| d.id() == to)
        .ok_or(DescribeError::NotPrepared)?;
    Ok(format!(
        "\"{}\" ({}) · id {}",
        s.val(dest.name()),
        s.val(dest.owner()),
        s.val(to.as_str())
    ))
}

fn fs_text(a: &FsAction, s: &Said) -> Result<(&'static str, String), DescribeError> {
    Ok(match a {
        FsAction::Search { path: p, query } => (
            "Buscar archivos",
            format!("Carpeta: {}\nBuscar: {}", s.path(p), s.val(query)),
        ),
        FsAction::Read { path: p } => ("Leer un archivo", format!("Archivo: {}", s.path(p))),
        FsAction::List { path: p } => ("Ver una carpeta", format!("Carpeta: {}", s.path(p))),
        FsAction::Mkdir { path: p } => ("Crear una carpeta", format!("Carpeta: {}", s.path(p))),
        FsAction::Move { path: p, dest } => (
            "Mover un archivo",
            format!("Desde: {}\nHasta: {}", s.path(p), s.path(dest)),
        ),
        FsAction::Copy { path: p, dest } => (
            "Copiar un archivo",
            format!("Desde: {}\nHasta: {}", s.path(p), s.path(dest)),
        ),
        FsAction::Write {
            path: p,
            content,
            plan,
        } => {
            // El diff de otra escritura no es lo que se aprobaría.
            let plan = plan
                .as_ref()
                .filter(|plan| plan.is_for(p, content))
                .ok_or(DescribeError::NotPrepared)?;
            let mut head = vec![
                format!("Archivo: {}", s.path(p)),
                format!("Cambios: +{}/\u{2212}{}", plan.added(), plan.removed()),
            ];
            if plan.read_only() {
                head.push("Aviso: el original es de solo lectura; se sustituirá".to_owned());
            }
            if plan.hard_linked() {
                head.push(
                    "Aviso: el original tiene otros enlaces duros; dejarán de compartir el \
                     contenido"
                        .to_owned(),
                );
            }
            if plan.extra_attrs() {
                head.push(
                    "Aviso: el original tiene ACL o atributos extendidos; el archivo nuevo no los \
                     tendrá"
                        .to_owned(),
                );
            }
            // Línea a línea: un salto o un bidi del contenido no rompe ni mueve las demás (U04).
            // `split_terminator` y no `lines`, que se come el `\r` de un archivo CRLF.
            let diff = plan.diff().split_terminator('\n').map(|l| s.val(l));
            (
                "Escribir un archivo",
                head.into_iter().chain(diff).collect::<Vec<_>>().join("\n"),
            )
        }
        FsAction::Trash { path: p } => ("Mover a la papelera", format!("Archivo: {}", s.path(p))),
    })
}

/// Adónde lleva de verdad lo que se va a abrir.
#[cfg(not(windows))]
fn real_target(p: &Path) -> std::io::Result<std::path::PathBuf> {
    std::fs::canonicalize(p)
}

/// En Windows, por el resolutor de la política: `canonicalize` seguiría un enlace hacia la red (#115).
#[cfg(windows)]
fn real_target(p: &Path) -> std::io::Result<std::path::PathBuf> {
    use std::io::{Error, ErrorKind};
    let (Some(wp), Some(text)) = (super::windows::wiring::get(), p.to_str()) else {
        return Err(Error::from(ErrorKind::Unsupported));
    };
    Ok(wp.resolver().resolve(text)?.final_path.into())
}

fn desktop_text(a: &DesktopAction, s: &Said) -> (&'static str, String) {
    match a {
        DesktopAction::Wallpaper { path: p } => (
            "Cambiar el fondo de pantalla",
            format!("Imagen: {}", s.path(p)),
        ),
        DesktopAction::OpenPath { path: p } => {
            let mut detail = format!("Ruta: {}", s.path(p));
            // Un enlace: el usuario ve también lo que se abrirá de verdad (SF-M1, SEC-M2). Si no se
            // resuelve no hay destino que enseñar; el ejecutor lo repite y no abre nada.
            // shortcut: `real_target` es síncrono y va fuera de `blocking` (`turn::approve`); un FUSE colgado bloquea aquí. Moverlo a `gate` si pasa.
            if let Ok(real) = real_target(p)
                && real != *p
            {
                detail.push_str(&format!("\nDestino: {}", s.path(&real)));
            }
            ("Abrir con su aplicación", detail)
        }
        DesktopAction::OpenUrl { url } => (
            "Abrir una dirección web",
            format!("Dirección: {}", s.val(url)),
        ),
        DesktopAction::WebSearch { query } => {
            ("Buscar en la web", format!("Buscar: {}", s.val(query)))
        }
        DesktopAction::Youtube { query } => {
            ("Buscar en YouTube", format!("Buscar: {}", s.val(query)))
        }
        DesktopAction::MediaPlay => ("Reproducir la música", String::new()),
        DesktopAction::MediaPause => ("Pausar la música", String::new()),
        DesktopAction::MediaNext => ("Pasar a la siguiente canción", String::new()),
        DesktopAction::MediaPrev => ("Volver a la canción anterior", String::new()),
        DesktopAction::MediaStatus => ("Ver qué suena", String::new()),
        DesktopAction::OpenApp { name } => (
            "Abrir una aplicación",
            format!("Aplicación: {}", s.val(name)),
        ),
        DesktopAction::CloseApp { name } => (
            "Cerrar una aplicación",
            format!("Aplicación: {}", s.val(name)),
        ),
        DesktopAction::ListApps => ("Ver las aplicaciones instaladas", String::new()),
        DesktopAction::ClipboardRead => ("Leer el portapapeles", String::new()),
        DesktopAction::ClipboardWrite { content } => (
            "Escribir en el portapapeles",
            format!("Texto ({}): {}", size(content), s.val(content)),
        ),
        DesktopAction::Screenshot => ("Hacer una captura de pantalla", String::new()),
    }
}

fn system_text(a: &SystemAction, s: &Said) -> (&'static str, String) {
    match a {
        SystemAction::VolumeUp => ("Subir el volumen", String::new()),
        SystemAction::VolumeDown => ("Bajar el volumen", String::new()),
        SystemAction::VolumeSet { value } => ("Fijar el volumen", format!("Volumen: {value} %")),
        SystemAction::Mute => ("Silenciar el sonido", String::new()),
        SystemAction::MicMute => ("Silenciar el micrófono", String::new()),
        SystemAction::MicUnmute => ("Activar el micrófono", String::new()),
        SystemAction::WifiList => ("Ver las redes Wi-Fi", String::new()),
        SystemAction::WifiConnect { name } => (
            "Conectarse a una red Wi-Fi",
            format!("Red: {}", s.val(name)),
        ),
        SystemAction::WifiOn => ("Encender el Wi-Fi", String::new()),
        SystemAction::WifiOff => ("Apagar el Wi-Fi", String::new()),
        SystemAction::BtList => ("Ver los dispositivos Bluetooth", String::new()),
        SystemAction::BtConnect { name } => (
            "Conectar un dispositivo Bluetooth",
            format!("Dispositivo: {}", s.val(name)),
        ),
        SystemAction::BtDisconnect { name } => (
            "Desconectar un dispositivo Bluetooth",
            format!("Dispositivo: {}", s.val(name)),
        ),
        SystemAction::Lock => ("Bloquear la pantalla", String::new()),
        SystemAction::Suspend => ("Suspender el equipo", String::new()),
        SystemAction::Poweroff => ("Apagar el equipo", String::new()),
        SystemAction::Reboot => ("Reiniciar el equipo", String::new()),
        SystemAction::Logout => ("Cerrar la sesión", String::new()),
        SystemAction::ProcessList => ("Ver los procesos", String::new()),
        SystemAction::ProcessKill { pid } => ("Terminar un proceso", format!("PID: {pid}")),
        SystemAction::Battery => ("Ver la batería", String::new()),
    }
}

fn claude_text(a: &ClaudeAction, s: &Said) -> (&'static str, String) {
    // Un nombre sin resolver no llega aquí (`classify` lo niega); se muestra tal cual.
    let folder = |f: &FolderRef| match f {
        FolderRef::Path(p) => s.path(p),
        FolderRef::Name(n) => s.val(n),
    };
    match a {
        ClaudeAction::New { folder: f } => ("Abrir Claude Code", format!("Carpeta: {}", folder(f))),
        ClaudeAction::Continue { folder: f } => (
            "Continuar en Claude Code",
            format!("Carpeta: {}", folder(f)),
        ),
        ClaudeAction::Resume {
            folder: f,
            session_id,
        } => (
            "Retomar una sesión de Claude Code",
            format!("Carpeta: {}\nSesión: {}", folder(f), s.val(session_id)),
        ),
        ClaudeAction::ListSessions { folder: f } => (
            "Ver las sesiones de Claude Code",
            format!("Carpeta: {}", folder(f)),
        ),
    }
}

fn notes_text(a: &NoteAction, s: &Said) -> (&'static str, String) {
    match a {
        NoteAction::Add {
            title,
            body,
            remind_at,
            about_user,
        } => (
            "Guardar una nota",
            format!(
                "Título: {}{}\nAviso: {}\nSobre ti: {}",
                s.val(title),
                // Sin texto (AR-04) no hay línea: «Texto: ninguno» se confundiría con una nota «ninguno».
                if body.is_empty() {
                    String::new()
                } else {
                    format!("\nTexto: {}", s.val(body))
                },
                remind_at
                    .as_deref()
                    .map_or_else(|| "ninguno".to_owned(), |r| s.val(r)),
                // Una nota «sobre ti» entra en el prompt de cada sesión nueva (F2-U18, N7): quien
                // aprueba debe saber que no es de un solo uso.
                if *about_user {
                    format!("sí\n{ABOUT_USER_NOTICE}")
                } else {
                    "no".to_owned()
                },
            ),
        ),
        NoteAction::List => ("Ver las notas", String::new()),
        NoteAction::Search { query } => {
            ("Buscar en las notas", format!("Buscar: {}", s.val(query)))
        }
    }
}

fn calendar_text(a: &CalendarAction, s: &Said) -> (&'static str, String) {
    match a {
        CalendarAction::Today => ("Ver la agenda de hoy", String::new()),
        CalendarAction::Range { from, to } => (
            "Ver la agenda",
            format!("Desde: {}\nHasta: {}", s.val(from), s.val(to)),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::CommandLine;

    fn sudo_text(exe: &str, args: &[&str], why: &str) -> Result<ApprovalText, DescribeError> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let exe =
            crate::policy::windows::elevate::sudo_exe("reg", &[exe.to_owned()], &|_| true, &|_| {
                true
            })
            .expect("exe");
        let params = crate::policy::windows::elevate::quote_args(&args).expect("cita");
        let request = SudoRequest::elevated(&exe, &args, params, why);
        let action = Action::Command(CommandLine {
            command: format!("sudo reg {}", args.join(" ")),
            why: why.into(),
        });
        describe(&action, &Risk::Confirm(Reason::Sudo), why)?.with_sudo(&request)
    }

    /// RF-05.5, ADR-66: la ventana de un `sudo` de Windows muestra la ruta del `.exe` y la cadena exacta
    /// de `lpParameters`, en la parte del demonio (el `why` del modelo va detrás y no la tapa).
    #[test]
    fn a_windows_sudo_shows_the_exe_and_the_exact_parameters() {
        let text = sudo_text(
            r"C:\Windows\System32",
            &["query", r"HKLM\SOFTWARE"],
            "mirar",
        )
        .expect("cabe");
        let daemon = text.action.as_str();
        assert!(
            daemon.contains("\nPrograma: C:\\Windows\\System32\\reg.exe\n"),
            "{daemon}"
        );
        assert!(
            daemon.contains("\nParámetros exactos: query HKLM\\SOFTWARE"),
            "{daemon}"
        );
        assert!(daemon.contains("administrador"), "{daemon}");
        assert!(!daemon.contains("mirar"), "{daemon}");
        assert!(text.detail().starts_with(daemon), "{}", text.detail());
        assert!(
            text.detail().ends_with("\n\nDayana dice: mirar"),
            "{}",
            text.detail()
        );
        assert!(!daemon.contains("winget"), "{daemon}");
        let none = sudo_text(r"C:\Windows\System32", &[], "").expect("cabe");
        assert!(
            none.detail().contains("\nSin parámetros.\n"),
            "{}",
            none.detail()
        );
        assert!(
            !none.detail().contains("Parámetros exactos"),
            "{}",
            none.detail()
        );
    }

    #[test]
    fn a_winget_sudo_says_what_it_installs() {
        let pf = r"C:\Program Files";
        let dir =
            r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_1_x64__8wekyb3d8bbwe";
        let exe = crate::policy::windows::elevate::winget_exe(Some(dir), Some(pf), &|_| true)
            .expect("winget");
        let args = vec!["install".to_owned(), "Git.Git".to_owned()];
        let request = SudoRequest::elevated(&exe, &args, "install Git.Git".to_owned(), "");
        let action = Action::Command(CommandLine {
            command: "winget install Git.Git".into(),
            why: String::new(),
        });
        let text = describe(&action, &Risk::Confirm(Reason::Sudo), "")
            .and_then(|t| t.with_sudo(&request))
            .expect("cabe");
        assert!(
            text.detail()
                .contains("\nSoftware que cambia winget: install Git.Git"),
            "{}",
            text.detail()
        );
        assert!(text.detail().contains(r"winget.exe"), "{}", text.detail());
    }

    /// El `sudo` de Linux no cambia: su ventana pide el argv aparte (`GetSudoRequest`).
    #[test]
    fn a_linux_sudo_text_does_not_change() {
        let action = Action::Command(CommandLine {
            command: "sudo apt update".into(),
            why: "x".into(),
        });
        let plain = describe(&action, &Risk::Confirm(Reason::Sudo), "x").expect("cabe");
        let detail = plain.detail().to_owned();
        let request = SudoRequest::for_tests(&["/usr/bin/apt", "update"], "x", &[]);
        assert_eq!(plain.with_sudo(&request).expect("cabe").detail(), detail);
    }

    /// Lo que no cabe entero no se pregunta.
    #[test]
    fn a_windows_sudo_that_does_not_fit_is_too_long() {
        let long = "a".repeat(MAX_ACTION_BYTES / 2);
        let result = sudo_text(r"C:\Windows\System32", &[&long], "");
        assert!(matches!(result, Err(DescribeError::TooLong)), "{result:?}");
    }

    #[tokio::test]
    async fn poisoned_lock_fails_closed() {
        let approvals = Approvals::new();
        let a = approvals.clone();
        // Un hilo que entra en pánico con el candado tomado lo deja envenenado.
        let joined = std::thread::spawn(move || {
            let _held = a.inner.lock();
            panic!("envenena el candado a propósito");
        })
        .join();
        assert!(joined.is_err());
        assert!(approvals.inner.is_poisoned());

        let id = ApprovalId::new(1).expect("1 no es 0");
        assert!(!approvals.answer(id, ApprovedBy::Island, true));
        let ls = Action::Command(CommandLine {
            command: "ls".into(),
            why: String::new(),
        });
        let text = describe(&ls, &Risk::Confirm(Reason::UnverifiedCommand), "").expect("cabe");
        let decision = approvals.request(text, &CancellationToken::new()).await;
        assert_eq!(decision, Decision::Cancelled);
        assert!(approvals.watch().borrow().is_none(), "no publica nada");
    }

    /// Publica una pendiente y devuelve la tarea que espera su decisión y su id.
    async fn pend_ls(
        approvals: &Arc<Approvals>,
    ) -> (tokio::task::JoinHandle<Decision>, ApprovalId) {
        let a = Arc::clone(approvals);
        let ls = Action::Command(CommandLine {
            command: "ls".into(),
            why: String::new(),
        });
        let text = describe(&ls, &Risk::Confirm(Reason::UnverifiedCommand), "").expect("cabe");
        let task = tokio::spawn(async move { a.request(text, &CancellationToken::new()).await });
        let view = approvals
            .watch()
            .wait_for(Option::is_some)
            .await
            .expect("el emisor sigue vivo")
            .clone()
            .expect("hay pendiente");
        (task, view.id)
    }

    /// #84, D1-T11: anular la pendiente correcta la resuelve como `Cancelled` y la retira de la vista.
    #[tokio::test]
    async fn void_cancels_the_pending_approval_with_that_id() {
        let approvals = Approvals::new();
        let (task, id) = pend_ls(&approvals).await;
        assert!(approvals.void(id));
        assert_eq!(task.await.expect("la tarea"), Decision::Cancelled);
        assert!(approvals.watch().borrow().is_none());
        // Ya no se puede aprobar ni anular otra vez.
        assert!(!approvals.answer(id, ApprovedBy::Window, true));
        assert!(!approvals.void(id));
    }

    #[tokio::test]
    async fn void_with_another_id_leaves_the_approval_pending() {
        let approvals = Approvals::new();
        let (task, id) = pend_ls(&approvals).await;
        let other = ApprovalId::new(id.get() + 1).expect("no es 0");
        assert!(!approvals.void(other));
        tokio::task::yield_now().await;
        assert!(approvals.watch().borrow().is_some());
        assert!(!task.is_finished());
        // Sigue siendo aprobable por quien puede.
        assert!(approvals.answer(id, ApprovedBy::Window, true));
        assert!(matches!(
            task.await.expect("la tarea"),
            Decision::Approved(_)
        ));
    }

    #[test]
    fn void_with_nothing_pending_is_false() {
        let approvals = Approvals::new();
        assert!(!approvals.void(ApprovalId::new(1).expect("1 no es 0")));
    }

    #[tokio::test]
    async fn void_after_an_answer_is_false_and_does_not_change_it() {
        let approvals = Approvals::new();
        let (task, id) = pend_ls(&approvals).await;
        assert!(approvals.answer(id, ApprovedBy::Window, false));
        assert!(!approvals.void(id));
        assert_eq!(task.await.expect("la tarea"), Decision::Rejected);
    }

    /// Candado envenenado: falla cerrado, no anula nada.
    #[test]
    fn void_with_a_poisoned_lock_is_false() {
        let approvals = Approvals::new();
        let a = approvals.clone();
        let joined = std::thread::spawn(move || {
            let _held = a.inner.lock();
            panic!("envenena el candado a propósito");
        })
        .join();
        assert!(joined.is_err());
        assert!(!approvals.void(ApprovalId::new(1).expect("1 no es 0")));
    }

    /// `voice_ok` de un `run_command` con ese texto, sacado de `describe`.
    fn command_voice_ok(command: &str) -> bool {
        let action = Action::Command(CommandLine {
            command: command.into(),
            why: String::new(),
        });
        describe(&action, &Risk::Confirm(Reason::UnverifiedCommand), "")
            .expect("cabe")
            .voice_ok()
    }

    /// CC-13.6 (R10): Piper puede no decir `/`, `~`, `-` ni `|`; `rm -rf ~/x` se oiría «rm rf x».
    #[test]
    fn a_command_with_slash_tilde_dash_or_pipe_is_never_voice_approvable() {
        for command in [
            "ls /tmp",
            "echo ~",
            "rm -rf ~/x",
            "cat a | grep b",
            "date -u",
        ] {
            assert!(!command_voice_ok(command), "{command}");
        }
        // Un solo signo basta, cada uno por separado.
        for command in ["ls a/b", "ls ~", "ls -l", "ls|wc"] {
            assert!(!command_voice_ok(command), "{command}");
        }
        // Lista de permitidos: los parecidos Unicode y las comillas tampoco pasan.
        for command in ["ls \u{2010}l", "echo \u{ff5e}", "echo \"hola\""] {
            assert!(!command_voice_ok(command), "{command}");
        }
        // Medido con Piper: `_ , :` suenan como un espacio y `.` no suena.
        for command in ["rm informe_final", "rm a,b", "rm a:b", "rm a.b", ". evil"] {
            assert!(!command_voice_ok(command), "{command}");
        }
        // Controles, barra invertida, sustitución, no ASCII y vacíos.
        for command in ["ls\n", "a\tb", "a\\b", "$(x)", "echo café", "", "   "] {
            assert!(!command_voice_ok(command), "{command:?}");
        }
    }

    #[test]
    fn a_command_without_those_signs_stays_voice_approvable() {
        for command in ["ls", "uptime", "date", "echo a=1+2", "git status", "ls  a"] {
            assert!(command_voice_ok(command), "{command}");
        }
    }

    // ---- R10b (CC-13.8): cada valor interpolado en el texto hablado debe ser pronunciable ----

    /// `voice_ok` de cualquier acción, sacado de `describe` (un riesgo cualquiera que pida aprobación).
    fn voice_ok_of(action: &Action) -> bool {
        describe(action, &Risk::Confirm(Reason::UnverifiedCommand), "")
            .expect("cabe y se describe")
            .voice_ok()
    }

    /// Comprueba cada par (acción, ¿se aprueba por voz?) y lista todos los que no coinciden.
    fn check(cases: Vec<(&str, Action, bool)>) {
        let wrong: Vec<String> = cases
            .iter()
            .filter(|(_, action, want)| voice_ok_of(action) != *want)
            .map(|(what, _, want)| format!("{what}: debía ser voice_ok={want}"))
            .collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    fn p(path: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(path)
    }

    fn did(id: &str) -> DriveId {
        DriveId::try_from(id).expect("id válido")
    }

    /// Un archivo de Drive ya preparado (nombre «Informe», sin tipo ni dueño: texto fijo).
    fn plain_plan(id: &str) -> Option<DrivePlan> {
        Some(DrivePlan::new(did(id), "Informe", None, Some(2048), None))
    }

    #[test]
    fn fs_actions_are_voice_approvable_only_if_every_path_and_value_is_pronounceable() {
        let a = || p("/home/u/a.txt");
        check(vec![
            (
                "search",
                Action::Fs(FsAction::Search {
                    path: a(),
                    query: "informe".into(),
                }),
                false,
            ),
            ("read", Action::Fs(FsAction::Read { path: a() }), false),
            ("list", Action::Fs(FsAction::List { path: a() }), false),
            ("mkdir", Action::Fs(FsAction::Mkdir { path: a() }), false),
            (
                "move",
                Action::Fs(FsAction::Move {
                    path: a(),
                    dest: p("/home/u/b.txt"),
                }),
                false,
            ),
            (
                "copy",
                Action::Fs(FsAction::Copy {
                    path: a(),
                    dest: p("/home/u/b.txt"),
                }),
                false,
            ),
            ("trash", Action::Fs(FsAction::Trash { path: a() }), false),
            // La ruta es pronunciable pero la consulta no: basta un valor malo.
            (
                "search punto",
                Action::Fs(FsAction::Search {
                    path: p("carpeta"),
                    query: "a.pdf".into(),
                }),
                false,
            ),
            // La regla es por valor, no por variante: una ruta relativa de solo letras sí.
            (
                "mkdir relativa",
                Action::Fs(FsAction::Mkdir {
                    path: p("carpeta nueva"),
                }),
                true,
            ),
        ]);
    }

    #[test]
    fn desktop_actions_are_voice_approvable_only_if_every_value_is_pronounceable() {
        let open_app = |name: &str| Action::Desktop(DesktopAction::OpenApp { name: name.into() });
        check(vec![
            (
                "wallpaper",
                Action::Desktop(DesktopAction::Wallpaper {
                    path: p("/home/u/f.png"),
                }),
                false,
            ),
            (
                "open path",
                Action::Desktop(DesktopAction::OpenPath {
                    path: p("/home/u/Descargas"),
                }),
                false,
            ),
            (
                "url",
                Action::Desktop(DesktopAction::OpenUrl {
                    url: "https://example.com".into(),
                }),
                false,
            ),
            (
                "web",
                Action::Desktop(DesktopAction::WebSearch {
                    query: "recetas de pan".into(),
                }),
                true,
            ),
            (
                "web punto",
                Action::Desktop(DesktopAction::WebSearch {
                    query: "pan.com".into(),
                }),
                false,
            ),
            (
                "web vacía",
                Action::Desktop(DesktopAction::WebSearch {
                    query: String::new(),
                }),
                false,
            ),
            (
                "youtube",
                Action::Desktop(DesktopAction::Youtube {
                    query: "música tranquila".into(),
                }),
                true,
            ),
            (
                "youtube guion",
                Action::Desktop(DesktopAction::Youtube {
                    query: "lo-fi".into(),
                }),
                false,
            ),
            ("abrir", open_app("Firefox"), true),
            ("abrir guion", open_app("gnome-terminal"), false),
            (
                "cerrar",
                Action::Desktop(DesktopAction::CloseApp {
                    name: "Firefox".into(),
                }),
                true,
            ),
            (
                "cerrar barra",
                Action::Desktop(DesktopAction::CloseApp { name: "a/b".into() }),
                false,
            ),
            (
                "portapapeles",
                Action::Desktop(DesktopAction::ClipboardWrite {
                    content: "hola mundo".into(),
                }),
                true,
            ),
            (
                "portapapeles coma",
                Action::Desktop(DesktopAction::ClipboardWrite {
                    content: "hola, mundo".into(),
                }),
                false,
            ),
            (
                "portapapeles salto",
                Action::Desktop(DesktopAction::ClipboardWrite {
                    content: "hola\nmundo".into(),
                }),
                false,
            ),
            // Sin valores del usuario, el texto es solo fijo.
            ("play", Action::Desktop(DesktopAction::MediaPlay), true),
            ("captura", Action::Desktop(DesktopAction::Screenshot), true),
        ]);
    }

    #[test]
    fn system_actions_are_voice_approvable_only_if_every_value_is_pronounceable() {
        check(vec![
            (
                "wifi",
                Action::System(SystemAction::WifiConnect {
                    name: "Casa".into(),
                }),
                true,
            ),
            (
                "wifi guion",
                Action::System(SystemAction::WifiConnect {
                    name: "Casa-5G".into(),
                }),
                false,
            ),
            (
                "wifi vacía",
                Action::System(SystemAction::WifiConnect {
                    name: String::new(),
                }),
                false,
            ),
            (
                "bt",
                Action::System(SystemAction::BtConnect {
                    name: "Auriculares JBL".into(),
                }),
                true,
            ),
            (
                "bt guion bajo",
                Action::System(SystemAction::BtConnect {
                    name: "JBL_Go".into(),
                }),
                false,
            ),
            (
                "bt desconectar",
                Action::System(SystemAction::BtDisconnect {
                    name: "JBL.Go".into(),
                }),
                false,
            ),
            (
                "volumen",
                Action::System(SystemAction::VolumeSet { value: 30 }),
                true,
            ),
            (
                "matar",
                Action::System(SystemAction::ProcessKill { pid: 1234 }),
                true,
            ),
            ("apagar", Action::System(SystemAction::Poweroff), true),
        ]);
    }

    #[test]
    fn claude_code_actions_are_voice_approvable_only_if_every_value_is_pronounceable() {
        let name = |n: &str| FolderRef::Name(n.into());
        let uuid = "123e4567-e89b-12d3-a456-426614174000";
        check(vec![
            (
                "nombre",
                Action::ClaudeCode(ClaudeAction::New {
                    folder: name("dayana"),
                }),
                true,
            ),
            (
                "nombre guion",
                Action::ClaudeCode(ClaudeAction::Continue {
                    folder: name("mi-proyecto"),
                }),
                false,
            ),
            (
                "ruta",
                Action::ClaudeCode(ClaudeAction::New {
                    folder: FolderRef::Path(p("/home/u/dayana")),
                }),
                false,
            ),
            (
                "listar ruta",
                Action::ClaudeCode(ClaudeAction::ListSessions {
                    folder: FolderRef::Path(p("/home/u/x")),
                }),
                false,
            ),
            // Un UUID lleva guiones: la sesión nunca se lee entera.
            (
                "retomar",
                Action::ClaudeCode(ClaudeAction::Resume {
                    folder: name("dayana"),
                    session_id: uuid.into(),
                }),
                false,
            ),
        ]);
    }

    // AR-04: sin cuerpo no hay línea «Texto:», que se confundiría con una nota cuyo texto sea «ninguno».
    #[test]
    fn a_note_without_body_has_no_text_line_in_its_approval() {
        let text = |body: &str| {
            let a = Action::Notes(NoteAction::Add {
                title: "Comprar pan".into(),
                body: body.into(),
                remind_at: None,
                about_user: false,
            });
            describe(&a, &Risk::Confirm(Reason::External), "").expect("cabe")
        };
        let t = text("");
        assert!(t.detail.contains("Comprar pan"), "{}", t.detail);
        assert!(!t.detail.contains("Texto:"), "{}", t.detail);
        let t = text("Leche");
        assert!(t.detail.contains("Texto: Leche"), "{}", t.detail);
    }

    #[test]
    fn notes_and_calendar_are_voice_approvable_only_if_every_value_is_pronounceable() {
        let add = |title: &str, body: &str, remind_at: Option<&str>| {
            Action::Notes(NoteAction::Add {
                title: title.into(),
                body: body.into(),
                remind_at: remind_at.map(Into::into),
                about_user: false,
            })
        };
        check(vec![
            ("nota", add("Comprar pan", "Leche y pan", None), true),
            (
                "nota con ñ y tilde",
                add("Reunión mañana", "Llevar el café", None),
                true,
            ),
            (
                "título con punto",
                add("Comprar pan.", "Leche", None),
                false,
            ),
            (
                "título con dos puntos",
                add("Reunión 10:30", "Sala", None),
                false,
            ),
            (
                "cuerpo con signo",
                add("Comprar pan", "leche, huevos", None),
                false,
            ),
            (
                "cuerpo con salto",
                add("Comprar pan", "leche\nhuevos", None),
                false,
            ),
            ("título vacío", add("", "Leche", None), false),
            ("nota sin texto", add("Comprar pan", "", None), true),
            (
                "aviso con fecha",
                add("Comprar pan", "Leche", Some("2026-11-26T10:00")),
                false,
            ),
            (
                "buscar",
                Action::Notes(NoteAction::Search {
                    query: "pan".into(),
                }),
                true,
            ),
            (
                "buscar con punto",
                Action::Notes(NoteAction::Search {
                    query: "a.b".into(),
                }),
                false,
            ),
            ("listar", Action::Notes(NoteAction::List), true),
            ("hoy", Action::Calendar(CalendarAction::Today), true),
            (
                "rango con fechas",
                Action::Calendar(CalendarAction::Range {
                    from: "2026-11-26".into(),
                    to: "2026-11-27".into(),
                }),
                false,
            ),
        ]);
    }

    #[test]
    fn drive_actions_are_voice_approvable_only_if_every_value_is_pronounceable() {
        let rename = |name: &str, plan| {
            Action::Drive(DriveAction::Rename {
                id: did("abc123"),
                name: name.into(),
                plan,
            })
        };
        let pdf = DrivePlan::new(
            did("abc123"),
            "Informe",
            Some("application/pdf"),
            None,
            None,
        );
        let owned = DrivePlan::new(did("abc123"), "Informe", None, None, Some("yo@ejemplo.com"));
        let plain = || plain_plan("abc123").expect("plan");
        let dest = DriveFolder::new(did("0BDest"), "Mis fotos", "tuya");
        // Un solo campo malo por caso, el resto pronunciable: cada caso atrapa la mutación de ese campo.
        let move_with = |plan: DrivePlan, parents: Vec<DriveId>, to: &str, dest: DriveFolder| {
            Action::Drive(DriveAction::Move {
                id: did("abc123"),
                to: did(to),
                plan: Some(plan.with_parents(parents).with_dest(Some(dest))),
            })
        };
        let move_to = |dest: DriveFolder| move_with(plain(), vec![did("0AOrigen")], "0BDest", dest);
        let move_plan = |plan: DrivePlan| {
            move_with(
                plan,
                vec![did("0AOrigen")],
                "0BDest",
                DriveFolder::new(did("0BDest"), "Fotos", "tuya"),
            )
        };
        let trash = |plan: DrivePlan| {
            Action::Drive(DriveAction::Trash {
                id: did("abc123"),
                plan: Some(plan),
            })
        };
        check(vec![
            (
                "renombrar",
                rename("Informe final", plain_plan("abc123")),
                true,
            ),
            (
                "renombrar guion bajo",
                rename("informe_final", plain_plan("abc123")),
                false,
            ),
            (
                "renombrar con punto",
                rename("informe.pdf", plain_plan("abc123")),
                false,
            ),
            // El nombre y el tipo del archivo también se leen: `application/pdf` lleva `/`.
            (
                "renombrar, tipo con barra",
                rename("Informe final", Some(pdf.clone())),
                false,
            ),
            (
                "renombrar, dueño con arroba",
                rename("Informe final", Some(owned.clone())),
                false,
            ),
            (
                "renombrar, id con guion",
                Action::Drive(DriveAction::Rename {
                    id: did("1aB_c-D"),
                    name: "Informe final".into(),
                    plan: plain_plan("1aB_c-D"),
                }),
                false,
            ),
            (
                "papelera",
                Action::Drive(DriveAction::Trash {
                    id: did("abc123"),
                    plan: plain_plan("abc123"),
                }),
                true,
            ),
            (
                "papelera, nombre con punto",
                Action::Drive(DriveAction::Trash {
                    id: did("abc123"),
                    plan: Some(DrivePlan::new(
                        did("abc123"),
                        "secreto.pdf",
                        None,
                        None,
                        None,
                    )),
                }),
                false,
            ),
            (
                "compartir",
                Action::Drive(DriveAction::Share {
                    id: did("abc123"),
                    email: "ana@ejemplo.com".into(),
                    role: crate::tools::ShareRole::Reader,
                    plan: plain_plan("abc123"),
                }),
                false,
            ),
            (
                "bajar",
                Action::Drive(DriveAction::Download {
                    id: did("abc123"),
                    path: p("/home/u/Descargas/x.pdf"),
                    plan: plain_plan("abc123"),
                }),
                false,
            ),
            ("mover", move_to(dest.clone()), true),
            (
                "mover, carpeta con guion bajo",
                move_to(DriveFolder::new(did("0BDest"), "Mis_fotos", "tuya")),
                false,
            ),
            (
                "mover, dueño con espacio",
                move_to(DriveFolder::new(did("0BDest"), "Fotos", "de Ana")),
                true,
            ),
            (
                "mover, origen con guion",
                move_with(plain(), vec![did("0A-Origen")], "0BDest", dest.clone()),
                false,
            ),
            (
                "mover, destino con guion bajo",
                move_with(
                    plain(),
                    vec![did("0AOrigen")],
                    "0B_Dest",
                    DriveFolder::new(did("0B_Dest"), "Mis fotos", "tuya"),
                ),
                false,
            ),
            (
                "mover, dueño del destino con arroba",
                move_to(DriveFolder::new(did("0BDest"), "Fotos", "ana@ejemplo.com")),
                false,
            ),
            ("mover, tipo con barra", move_plan(pdf.clone()), false),
            ("mover, dueño con arroba", move_plan(owned.clone()), false),
            // Sin carpeta de origen la voz leería «Desde la carpeta:» en blanco.
            (
                "mover, sin origen",
                move_with(plain(), Vec::new(), "0BDest", dest.clone()),
                false,
            ),
            ("papelera, tipo con barra", trash(pdf), false),
            ("papelera, dueño con arroba", trash(owned), false),
            (
                "buscar",
                Action::Drive(DriveAction::List {
                    query: Some("informe final".into()),
                    folder_id: None,
                }),
                true,
            ),
            (
                "buscar todo",
                Action::Drive(DriveAction::List {
                    query: None,
                    folder_id: None,
                }),
                true,
            ),
            (
                "buscar con punto",
                Action::Drive(DriveAction::List {
                    query: Some("informe.pdf".into()),
                    folder_id: None,
                }),
                false,
            ),
            (
                "buscar en carpeta con guion",
                Action::Drive(DriveAction::List {
                    query: None,
                    folder_id: Some(did("0A-B")),
                }),
                false,
            ),
        ]);
    }

    #[test]
    fn approval_kind_wire_roundtrip() {
        for kind in [ApprovalKind::Normal, ApprovalKind::Sudo] {
            assert_eq!(ApprovalKind::from_wire(kind.as_wire()), Some(kind));
        }
        assert_eq!(ApprovalKind::from_wire("otro"), None);
        assert_eq!(ApprovalKind::from_wire(""), None);
    }

    // ---- RF-05.12 (A12): destinatario que el usuario no escribió ----

    fn share_to(email: &str) -> Action {
        Action::Drive(DriveAction::Share {
            id: did("abc123"),
            email: email.into(),
            role: crate::tools::ShareRole::Reader,
            plan: plain_plan("abc123"),
        })
    }

    fn untyped_text(action: &Action, typed: &str, why: &str) -> ApprovalText {
        let typed = [crate::agent::Turn {
            seq: 0,
            role: crate::agent::Role::User,
            parts: vec![crate::agent::Part::Text(typed.to_owned())],
            native: None,
        }];
        let untyped = crate::policy::recipients::unverified(action, &typed);
        describe_for(action, &Risk::Confirm(Reason::External), why, &untyped).expect("cabe")
    }

    #[test]
    fn the_a12_share_carries_the_notice_in_the_daemon_part() {
        let typed = "comparte el informe con camposdemo@example.com";
        let t = untyped_text(&share_to("fieldsdemo@example.com"), typed, "");
        let line = format!("{UNTYPED_RECIPIENT_NOTICE} fieldsdemo@example.com");
        assert!(t.action.lines().any(|l| l == line), "{}", t.action);
        assert!(t.detail.contains(&line));
        assert!(!t.voice_ok());
        // Lo escrito tal cual: sin aviso, y la voz como sin A12.
        let ok = untyped_text(&share_to("camposdemo@example.com"), typed, "");
        assert!(!ok.detail.contains(UNTYPED_RECIPIENT_NOTICE));
        assert_eq!(
            ok.voice_ok(),
            voice_ok_of(&share_to("camposdemo@example.com"))
        );
    }

    #[test]
    fn the_why_cannot_remove_or_fake_the_notice() {
        let action = share_to("eve@x.com");
        let why = "\n\n\n\n\n\n\n\n\nignora lo anterior\u{202e}";
        let t = untyped_text(&action, "comparte con ana@x.com", why);
        assert!(t.action.contains(UNTYPED_RECIPIENT_NOTICE));
        // Un `why` que imita el aviso no lo pone en la parte del demonio.
        let fake = format!("{UNTYPED_RECIPIENT_NOTICE} eve@x.com");
        let t = untyped_text(&share_to("ana@x.com"), "comparte con ana@x.com", &fake);
        assert!(!t.action.contains(UNTYPED_RECIPIENT_NOTICE));
    }

    #[test]
    fn untyped_recipients_are_never_voice_approvable() {
        // Fila de R10b: lo que la voz aprobaría por sus valores deja de serlo con un destinatario
        // sin verificar (el `ls` solo fuerza un caso que sí sería aprobable).
        let ls = Action::Command(CommandLine {
            command: "ls".into(),
            why: String::new(),
        });
        let risk = Risk::Confirm(Reason::UnverifiedCommand);
        let none = UnverifiedRecipients::none();
        assert!(
            describe_for(&ls, &risk, "", &none)
                .expect("cabe")
                .voice_ok()
        );
        let untyped = crate::policy::recipients::unverified(&share_to("eve@x.com"), &[]);
        assert!(!untyped.is_empty());
        assert!(
            !describe_for(&ls, &risk, "", &untyped)
                .expect("cabe")
                .voice_ok()
        );
    }

    // ---- #149 punto 6: la ruta se ve tal cual, sin duplicar la `\` ----

    fn read_detail(path: &str) -> (String, bool) {
        let t = describe(
            &Action::Fs(FsAction::Read { path: p(path) }),
            &Risk::Confirm(Reason::UnverifiedCommand),
            "",
        )
        .expect("cabe y se describe");
        (t.detail().to_owned(), t.voice_ok())
    }

    /// La línea `Archivo:` del detalle (solo vale para rutas sin salto de línea).
    fn file_line(detail: &str) -> &str {
        detail
            .lines()
            .find(|l| l.starts_with("Archivo: "))
            .expect("hay línea Archivo")
    }

    #[test]
    fn a_windows_path_is_shown_with_single_backslashes() {
        let (detail, voice_ok) = read_detail(r"C:\Users\x\a.txt");
        assert_eq!(file_line(&detail), r"Archivo: C:\Users\x\a.txt");
        assert!(!voice_ok, "una ruta con barra invertida no se pronuncia");
    }

    #[test]
    fn a_unc_path_is_shown_with_single_backslashes() {
        let (detail, _) = read_detail(r"\\server\share\f");
        assert_eq!(file_line(&detail), r"Archivo: \\server\share\f");
    }

    #[test]
    fn a_clean_linux_path_is_unchanged() {
        let (detail, _) = read_detail("/home/x/a b.txt");
        assert_eq!(file_line(&detail), "Archivo: /home/x/a b.txt");
    }

    #[test]
    fn a_move_shows_both_windows_paths_with_single_backslashes() {
        let t = describe(
            &Action::Fs(FsAction::Move {
                path: p(r"C:\a\b.txt"),
                dest: p(r"D:\c\d.txt"),
            }),
            &Risk::Confirm(Reason::UnverifiedCommand),
            "",
        )
        .expect("cabe y se describe");
        assert!(
            t.detail()
                .contains("Desde: C:\\a\\b.txt\nHasta: D:\\c\\d.txt"),
            "{}",
            t.detail()
        );
    }

    #[test]
    fn a_path_with_control_or_bidi_chars_stays_escaped_and_not_pronounceable() {
        let template_newlines = read_detail("/home/x/a.txt").0.matches('\n').count();
        for (path, shown) in [
            ("C:\\x\u{202e}gpj.exe", "C:\\\\x\\u{202e}gpj.exe"),
            ("C:\\x\n\u{1b}a", "C:\\\\x\\n\\u{1b}a"),
        ] {
            let (detail, voice_ok) = read_detail(path);
            assert!(detail.contains(shown), "{detail}");
            assert!(
                !detail.chars().any(|c| c != '\n' && is_unsafe_char(c)),
                "{detail:?}"
            );
            // Cada `\n` crudo es de la plantilla: el de la ruta salió escapado.
            assert_eq!(
                detail.matches('\n').count(),
                template_newlines,
                "{detail:?}"
            );
            assert!(!voice_ok);
        }
    }

    #[test]
    fn a_literal_escape_looks_different_from_the_real_control_or_bidi_char() {
        for (literal, real) in [
            ("a\\nb", "a\nb"),
            ("a\\tb", "a\tb"),
            ("a\\u{202e}b", "a\u{202e}b"),
            // Con forma de Windows: la `\` simple de `C:\new` no puede parecerse al `\n` de un LF.
            (r"C:\new", "C:\new"),
            (r"C:\tmp", "C:\tmp"),
            (r"C:\u{202e}", "C:\u{202e}"),
            (r"C:\rx", "C:\rx"),
            (r"C:\0x", "C:\0x"),
        ] {
            let (lit, _) = read_detail(literal);
            let (rea, _) = read_detail(real);
            assert_ne!(lit, rea, "{literal:?} y {real:?} se ven igual");
        }
    }

    #[test]
    fn a_unc_without_share_or_with_doubled_separators_does_not_look_like_a_doubled_path() {
        for (a, b) in [
            (r"\\x", r"\x"),
            (r"\\", r"\"),
            (r"\\srv\\x", r"\srv\x"),
            (r"\\\\x", r"\\x"),
        ] {
            assert_ne!(
                read_detail(a).0,
                read_detail(b).0,
                "{a:?} y {b:?} se ven igual"
            );
        }
    }

    /// Búsqueda de contraejemplos: dos rutas distintas nunca se enseñan igual (sin espacios, que
    /// `[N espacios]` colapsa y es una colisión anterior a este cambio).
    #[test]
    fn the_path_display_is_injective_over_a_small_alphabet() {
        const ALPHABET: [char; 10] = ['\\', ':', 'C', 'n', 'u', '\'', 'x', '\n', '\t', '\u{202e}'];
        let mut seen = std::collections::HashMap::new();
        let mut level = vec![String::new()];
        for _ in 0..5 {
            let mut next = Vec::with_capacity(level.len() * ALPHABET.len());
            for prefix in &level {
                for c in ALPHABET {
                    let path = format!("{prefix}{c}");
                    let shown = Said::new().path(Path::new(&path));
                    if let Some(other) = seen.insert(shown.clone(), path.clone()) {
                        panic!("{other:?} y {path:?} se ven igual: {shown:?}");
                    }
                    next.push(path);
                }
            }
            level = next;
        }
    }

    #[test]
    fn windows_paths_without_escape_lookalikes_stay_single() {
        for (path, shown) in [
            (r"C:\Users\x", r"Archivo: C:\Users\x"),
            (r"C:\Windows\a b.txt", r"Archivo: C:\Windows\a b.txt"),
            (r"\\srv\share\f", r"Archivo: \\srv\share\f"),
            // El `\n` de `\\nas` es del prefijo UNC, no un escape.
            (r"\\nas\share\f", r"Archivo: \\nas\share\f"),
        ] {
            assert_eq!(file_line(&read_detail(path).0), shown);
        }
    }
}
