//! Cliente de terminal `dayana-ui --send` (F1-U10, RF-08.4, RNF-04) y las partes puras, sin GTK,
//! de la ventana `--sudo` (F2-U12, RF-05.5) y de la ventana de Dayana (F4-U05a, RF-06.1).

use std::path::{Path, PathBuf};

use dayana_common::dbus_api::{
    ApprovalWire, DayanaProxy, KIND_NORMAL, KIND_SUDO, ROLE_ASSISTANT, ROLE_USER,
};
use dayana_common::{is_control_or_bidi, is_unsafe_char};

/// Señal `Message` recibida del demonio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signal {
    /// Nombre único del emisor en el bus.
    pub sender: String,
    pub session: u64,
    /// `ROLE_USER` o `ROLE_ASSISTANT`.
    pub role: String,
    pub text: String,
}

/// Orden pedida en la línea de comandos; solo la construye `parse_args`.
// shortcut: la regla de «texto no vacío» está en `parse_args` (con `sendable`),
// y la ventana la aplica con `sendable`;
// un constructor de `Send` si otro sitio llega a construirlo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Sin argumentos: la ventana de Dayana.
    Window,
    Send {
        text: String,
        new_session: bool,
    },
    /// `--sudo <id>`: ventana de administrador para la aprobación `sudo` con ese id.
    Sudo {
        id: std::num::NonZeroU64,
    },
}

/// Errores del cliente, con su código de salida. El `Display` es el texto para el usuario.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    #[error("Dayana no está activa")]
    NotRunning,
    #[error("el proceso que responde como Dayana no es el binario de Dayana")]
    Impostor,
    #[error(
        "el bus no dio credenciales completas (PID o uid) del proceso que responde como Dayana; no se puede verificar"
    )]
    IncompleteCredentials,
    #[error("{0}")]
    Dbus(String),
    #[error("el turno terminó pero la respuesta no llegó; mira el registro del demonio")]
    NoReply,
    /// El demonio negó `Approve` o `Reject` a esta ventana (F4-U09, ADR-28): no la abrió la isla.
    #[error("No autorizado: abre la ventana desde la isla o desde Aplicaciones")]
    Unauthorized,
    /// El demonio no pudo comprobar quién era esta ventana (F4-U09, SF 2): se puede reintentar.
    #[error("Dayana no pudo comprobar la ventana; inténtalo de nuevo")]
    Unverified,
    /// La orden salió pero Dayana no contestó en el plazo: pudo aplicarse o no.
    #[error("Dayana no confirmó en {secs} s; revisa si se aplicó")]
    Unconfirmed { secs: u64 },
    /// Uso incorrecto de la línea de comandos.
    #[error("uso incorrecto")]
    Usage,
}

/// Analiza nada (la ventana), `--send [--new] <texto>` (el texto puede empezar por `-`) o
/// `--sudo <id>`.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command, ClientError> {
    let mut args = args.into_iter();
    let first = args.next();
    if first.is_none() {
        return Ok(Command::Window);
    }
    if first.as_deref() == Some("--sudo") {
        let id = args.next().ok_or(ClientError::Usage)?;
        if args.next().is_some() {
            return Err(ClientError::Usage);
        }
        return sudo_id(&id).map(|id| Command::Sudo { id });
    }
    if first.as_deref() != Some("--send") {
        return Err(ClientError::Usage);
    }
    let mut text = args.next().ok_or(ClientError::Usage)?;
    let new_session = text == "--new";
    if new_session {
        text = args.next().ok_or(ClientError::Usage)?;
    }
    if args.next().is_some() || sendable(&text).is_none() {
        return Err(ClientError::Usage);
    }
    Ok(Command::Send { text, new_session })
}

/// El id de `--sudo`: solo dígitos ASCII (`parse` admitiría `+5`), distinto de cero y dentro de
/// `u64`. Lo pasa el demonio; cualquier otra cosa es un error de uso.
fn sudo_id(arg: &str) -> Result<std::num::NonZeroU64, ClientError> {
    if arg.is_empty() || !arg.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ClientError::Usage);
    }
    // Los dígitos ya están comprobados: solo falla con 0 o con un número que no cabe.
    arg.parse().map_err(|_| ClientError::Usage)
}

/// Texto de ayuda que se muestra con un uso incorrecto.
pub fn usage() -> &'static str {
    "uso: dayana-ui [--send [--new] \"<texto>\"]\n  \
     (nada)  abre la ventana de Dayana\n  \
     --send  envía el texto a Dayana e imprime su respuesta\n  \
     --new   empieza una conversación nueva"
}

/// Compara uid y ejecutable del dueño del nombre con los esperados. Sin uid no se puede
/// verificar, y también se rechaza.
pub fn owner_is_dayana(
    owner_uid: Option<u32>,
    my_uid: u32,
    owner_exe: &Path,
    expected: &Path,
) -> Result<(), ClientError> {
    match owner_uid {
        None => Err(ClientError::IncompleteCredentials),
        Some(uid) if uid == my_uid && owner_exe == expected => Ok(()),
        Some(_) => Err(ClientError::Impostor),
    }
}

/// El demonio esperado: `dayana` junto a nuestro ejecutable.
pub fn expected_daemon(my_exe: &Path) -> Option<PathBuf> {
    my_exe.parent().map(|dir| dir.join("dayana"))
}

/// Texto del primer mensaje del asistente de esa sesión y de ese emisor.
pub fn pick_reply<'a>(messages: &'a [Signal], owner: &str, session: u64) -> Option<&'a str> {
    messages
        .iter()
        .find(|m| m.sender == owner && m.session == session && m.role == ROLE_ASSISTANT)
        .map(|m| m.text.as_str())
}

/// La respuesta a `text`: la primera del asistente tras su última señal de usuario en esa
/// sesión, porque otro cliente de la misma sesión pudo recibir antes la suya. El demonio emite
/// siempre la del usuario antes; si falta, se perdió y no se adivina. Vacía cuenta como ausente.
// shortcut: dos clientes que envían exactamente el mismo texto a la misma sesión a la vez pueden cruzar las respuestas; poner un id por turno en la señal si dos `--send` a la vez en la misma sesión cruzan respuestas en uso real (F4.13 lo descartó).
pub fn reply_to<'a>(
    messages: &'a [Signal],
    owner: &str,
    session: u64,
    text: &str,
) -> Option<&'a str> {
    let start = messages.iter().rposition(|m| {
        m.sender == owner && m.session == session && m.role == ROLE_USER && m.text == text
    })?;
    pick_reply(&messages[start..], owner, session).filter(|reply| !reply.trim().is_empty())
}

/// Quita los caracteres de [`is_control_or_bidi`] salvo `\n` y `\t`: el texto de fuera no puede
/// mandar secuencias ANSI u OSC a la terminal ni cambiar con marcas bidi el orden visible.
pub fn strip_controls(text: &str) -> String {
    text.chars()
        .filter(|c| !is_control_or_bidi(*c) || matches!(c, '\n' | '\t'))
        .collect()
}

/// Lo que hace `--send` con un valor de la propiedad `Approval` (F4-U09, RF-05.4, P-26): solo
/// avisa, nunca responde. Aprueban la isla, la ventana o la voz; un pty puede falsificar una TTY
/// (R-22). Los textos son fijos: nada que venga del demonio llega a la terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Ninguna pendiente (id 0) o la misma que ya se avisó: no se avisa dos veces.
    Ignore,
    /// Avisar con este texto y seguir esperando.
    Notice(String),
}

/// Siguiente paso según el tipo ([`KIND_NORMAL`] o [`KIND_SUDO`]), con lo que falta para que
/// caduque desde `now` (segundos Unix). `last_id` es la última aprobación avisada (0 si ninguna).
pub fn next_step(view: &ApprovalWire, last_id: u64, now: i64) -> Step {
    if view.id == 0 || view.id == last_id {
        return Step::Ignore;
    }
    let text = match view.kind.as_str() {
        KIND_NORMAL => "Apruébalo en la isla, en la ventana o di “sí”",
        KIND_SUDO => "Revisa la ventana de administrador",
        // Sin cuenta atrás: nadie puede contestarla desde aquí.
        _ => return Step::Notice(UNKNOWN_KIND_NOTICE.to_owned()),
    };
    Step::Notice(format!("{text} ({})", expires_in(view.expires_at, now)))
}

/// El aviso de `--send` ante una aprobación de un tipo que no conoce.
pub const UNKNOWN_KIND_NOTICE: &str =
    "Tipo de aprobación desconocido: no se puede responder; caducará sola";

/// «caduca en 2 min» o «caduca en 40 s»; los minutos se redondean hacia arriba.
fn expires_in(expires_at: i64, now: i64) -> String {
    match expires_at.saturating_sub(now).max(0) {
        0 => "caduca ya".to_owned(),
        left @ 1..60 => format!("caduca en {left} s"),
        left => format!("caduca en {} min", (left + 59) / 60),
    }
}

/// Segundos Unix de ahora. Un reloj anterior a 1970 da 0 y uno que no cabe, el máximo: la cuenta
/// atrás de `--send` solo informa (el plazo lo lleva el demonio) y no aprueba ni rechaza nada.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// `Approve` o `Reject` de la aprobación `id`; `true` si esta respuesta la resolvió. Cada ventana
/// traduce el error a su manera. `--send` no la usa: no aprueba nada (F4-U09).
pub async fn respond(proxy: &DayanaProxy<'_>, id: u64, approve: bool) -> zbus::Result<bool> {
    if approve {
        proxy.approve(id).await
    } else {
        proxy.reject(id).await
    }
}

/// Aviso tras responder: `None` si la respuesta resolvió la pendiente. El demonio da `false` sin
/// decir por qué, así que el texto no adivina la causa.
pub fn outcome_text(sent: &Result<bool, ClientError>) -> Option<String> {
    match sent {
        Ok(true) => None,
        Ok(false) => {
            Some("tu respuesta no se aplicó (caducó, ya tenía respuesta o no te tocaba)".to_owned())
        }
        Err(e) => Some(format!(
            "tu respuesta no llegó a Dayana ({e}); el turno puede seguir en el demonio"
        )),
    }
}

/// Código de salida del proceso para cada error: 2 si es de uso, 1 para el resto.
pub fn exit_code(e: &ClientError) -> u8 {
    match e {
        ClientError::Usage => 2,
        ClientError::NotRunning
        | ClientError::Impostor
        | ClientError::IncompleteCredentials
        | ClientError::Dbus(_)
        | ClientError::NoReply
        | ClientError::Unauthorized
        | ClientError::Unverified
        | ClientError::Unconfirmed { .. } => 1,
    }
}

/// Retardo antes de poder pulsar «Ejecutar».
pub const RUN_DELAY: std::time::Duration = std::time::Duration::from_millis(1500);

/// `true` si ya pasó [`RUN_DELAY`]: antes no se puede aprobar.
pub fn run_enabled(elapsed: std::time::Duration) -> bool {
    elapsed >= RUN_DELAY
}

/// Lo que el usuario hace en la ventana de `sudo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    /// Pulsar «Ejecutar».
    Run,
    /// Pulsar «Cancelar».
    Cancel,
    /// Cerrar la ventana: la X, Escape o el gestor de ventanas.
    Close,
}

/// Qué responde la ventana ante `action`. `Some(true)` aprueba, `Some(false)` rechaza y `None` no
/// hace nada. Cancelar y cerrar siempre rechazan. «Ejecutar» solo aprueba con la ventana activa y
/// tras [`RUN_DELAY`] desde su última activación (`since_active`; `None` si no está activa): el
/// clic que la trae al frente no puede caer sobre un «Ejecutar» ya armado (SEC M1 de F2-U12).
pub fn decision_for(
    action: WindowAction,
    active: bool,
    since_active: Option<std::time::Duration>,
) -> Option<bool> {
    match action {
        WindowAction::Cancel | WindowAction::Close => Some(false),
        WindowAction::Run => (active && since_active.is_some_and(run_enabled)).then_some(true),
    }
}

/// «Caduca en m:ss» con los segundos que faltan (mínimo 0), en segundos Unix.
pub fn expiry_text(expires_at: i64, now: i64) -> String {
    let left = expires_at.saturating_sub(now).max(0);
    format!("Caduca en {}:{:02}", left / 60, left % 60)
}

/// Como [`strip_controls`], y además `\n` y `\t` pasan a espacio.
pub fn one_line(s: &str) -> String {
    strip_controls(s)
        .chars()
        .map(|c| if matches!(c, '\n' | '\t') { ' ' } else { c })
        .collect()
}

/// Título de la sección de paquetes según el verbo (`install`, `remove`/`purge`) del comando.
/// Mira el primer verbo tras el programa, como hace el demonio al sacar los paquetes; un
/// programa que se llame como el verbo no cuenta.
pub fn packages_heading(argv: &str) -> &'static str {
    argv.split_whitespace()
        .skip(1)
        .find_map(|token| match token {
            "install" => Some("Qué va a instalar"),
            "remove" | "purge" => Some("Qué va a quitar"),
            _ => None,
        })
        .unwrap_or("Paquetes")
}

/// Nota bajo la lista de paquetes.
pub fn packages_note(n: usize) -> String {
    if n == 1 {
        "1 paquete · sacado del propio comando".to_owned()
    } else {
        format!("{n} paquetes · sacados del propio comando")
    }
}

/// `true` solo si la aprobación es de tipo `sudo` y es la que esta ventana debe atender.
pub fn is_own_sudo(id: u64, kind: &str, own: std::num::NonZeroU64) -> bool {
    id == own.get() && kind == KIND_SUDO
}

// ---------- Ventana de Dayana (F4-U05a): vistas puras, sin GTK ----------

/// El texto que se puede enviar, sin los espacios de los bordes; `None` si queda vacío.
pub fn sendable(text: &str) -> Option<&str> {
    Some(text.trim()).filter(|t| !t.is_empty())
}

/// Etiqueta y clase CSS de un valor de la propiedad `State`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateView {
    pub label: String,
    pub class: String,
    /// El valor no está en la tabla: la ventana lo deja en el registro.
    pub unknown: bool,
}

/// La misma tabla que la isla (`model.js`). Un valor desconocido no se muestra: la clase nunca
/// lleva texto de fuera.
pub fn state_view(state: &str) -> StateView {
    let (label, class) = match state {
        "idle" => ("Dayana", "dayana-idle"),
        "listening" => ("Escuchando", "dayana-listening"),
        "thinking" => ("Pensando", "dayana-thinking"),
        "approval" => ("Esperando aprobación", "dayana-approval"),
        "speaking" => ("Hablando", "dayana-speaking"),
        "muted" => ("Silenciada", "dayana-muted"),
        "paused_locked" => ("En pausa", "dayana-paused-locked"),
        "deaf" => ("Micrófono sin audio", "dayana-deaf"),
        _ => ("Estado desconocido", "dayana-unknown"),
    };
    StateView {
        label: label.to_owned(),
        class: class.to_owned(),
        unknown: class == "dayana-unknown",
    }
}

/// Como [`strip_controls`], y además quita lo invisible de [`is_unsafe_char`] (ancho cero,
/// selectores de variación, etiquetas…): nada puede esconderse en lo que se aprueba. Un espacio
/// raro pasa a espacio normal, para no pegar palabras.
pub fn strip_unsafe(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\n' | '\t' => Some(c),
            c if !is_unsafe_char(c) => Some(c),
            c if c.is_whitespace() => Some(' '),
            _ => None,
        })
        .collect()
}

/// De qué tipo es la aprobación de una tarjeta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    Normal,
    /// Solo la contesta su ventana de administrador.
    Sudo,
    /// Un `kind` que esta versión no conoce: no se puede contestar (falla cerrado).
    Unknown,
}

/// La tarjeta de una aprobación pendiente en la ventana (RF-05.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub kind: CardKind,
    /// El id que responden Aprobar y Rechazar; `None` (sin botones) salvo en las `normal`.
    pub approve_id: Option<u64>,
    pub title: String,
    pub text: String,
}

/// `None` sin pendiente (id 0). Una `normal` muestra su título y su detalle, limpios, con botones.
/// Un `sudo` remite a su ventana de administrador con un título fijo, sin botones ni nada de lo
/// que trae (el título también puede llevar el comando). Un tipo desconocido no se puede responder.
pub fn approval_card(view: &ApprovalWire) -> Option<Card> {
    if view.id == 0 {
        return None;
    }
    let title = || one_line(&strip_unsafe(&view.title));
    let (kind, approve_id, title, text) = match view.kind.as_str() {
        KIND_NORMAL => (
            CardKind::Normal,
            Some(view.id),
            title(),
            strip_unsafe(&view.detail),
        ),
        KIND_SUDO => (
            CardKind::Sudo,
            None,
            "Permiso de administrador".to_owned(),
            "Necesita permisos de administrador. Revisa la ventana de administrador.".to_owned(),
        ),
        _ => (
            CardKind::Unknown,
            None,
            title(),
            "Tipo de aprobación desconocido: no se puede responder desde aquí".to_owned(),
        ),
    };
    Some(Card {
        kind,
        approve_id,
        title,
        text,
    })
}

/// Tipo de una línea del detalle de una aprobación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Added,
    Removed,
    Context,
}

/// Las líneas del detalle sin caracteres de control ni invisibles ([`strip_unsafe`]), cada una
/// con su tipo según el prefijo (`+` o `-`), que se conserva. El detalle va entero, sin recortar.
pub fn diff_lines(detail: &str) -> Vec<(LineKind, String)> {
    detail
        .lines()
        .map(|line| {
            let line = strip_unsafe(line);
            let kind = match line.chars().next() {
                Some('+') => LineKind::Added,
                Some('-') => LineKind::Removed,
                _ => LineKind::Context,
            };
            (kind, line)
        })
        .collect()
}

/// «Aprobar» de la ventana (O-1): con la ventana activa y [`RUN_DELAY`] desde que se vio la
/// tarjeta y desde la última activación, para que el clic que la trae al frente no apruebe.
pub fn approve_enabled(
    active: bool,
    since_shown: std::time::Duration,
    since_activated: std::time::Duration,
) -> bool {
    active && run_enabled(since_shown) && run_enabled(since_activated)
}

/// `true` si `State` acaba de volver a reposo: la ventana relee entonces la conversación.
pub fn became_idle(previous: &str, now: &str) -> bool {
    previous != "idle" && now == "idle"
}

/// Cuánto falta para que [`approve_enabled`] pueda dar `true`; `None` si ya lo da o si la ventana
/// no está activa (entonces lo vuelve a mirar `is-active`).
pub fn approve_wait(
    active: bool,
    since_shown: std::time::Duration,
    since_activated: std::time::Duration,
) -> Option<std::time::Duration> {
    if !active || approve_enabled(active, since_shown, since_activated) {
        return None;
    }
    let left = |since| RUN_DELAY.saturating_sub(since);
    Some(left(since_shown).max(left(since_activated)))
}

/// La nota bajo un turno con partes que no se pueden mostrar; `None` si no hay ninguna.
pub fn skipped_text(skipped: usize) -> Option<String> {
    match skipped {
        0 => None,
        1 => Some("(1 parte no se puede mostrar)".to_owned()),
        n => Some(format!("({n} partes no se pueden mostrar)")),
    }
}

/// El texto del aviso de la ventana cuando no hay un demonio verificado.
pub fn banner_text(e: &ClientError) -> String {
    match e {
        ClientError::NotRunning => "Dayana no está activa".to_owned(),
        other => format!(
            "Dayana no está activa ({})",
            one_line(&strip_unsafe(&other.to_string()))
        ),
    }
}

/// El aviso tras `Approve` o `Reject` en la ventana; `None` si la respuesta resolvió la pendiente.
/// Un plazo agotado no dice que no llegó: pudo aplicarse.
pub fn answer_text(sent: &Result<bool, ClientError>) -> Option<String> {
    match sent {
        Ok(true) => None,
        Ok(false) => Some("Ya no estaba pendiente".to_owned()),
        Err(e @ ClientError::Unconfirmed { .. }) => Some(e.to_string()),
        // F4-U09: el demonio negó la respuesta o no pudo comprobar la ventana; el texto dice qué hacer.
        Err(e @ (ClientError::Unauthorized | ClientError::Unverified)) => Some(e.to_string()),
        Err(e) => Some(format!(
            "La respuesta no llegó a Dayana: {}",
            one_line(&strip_unsafe(&e.to_string()))
        )),
    }
}

/// El aviso tras Detener; `None` si había un turno y se paró.
pub fn cancel_text(done: &Result<bool, ClientError>) -> Option<String> {
    match done {
        Ok(true) => None,
        Ok(false) => Some("No había nada que detener".to_owned()),
        Err(e @ ClientError::Unconfirmed { .. }) => Some(e.to_string()),
        Err(e) => Some(format!(
            "No se pudo detener: {}",
            one_line(&strip_unsafe(&e.to_string()))
        )),
    }
}

/// Qué id manda un clic en la tarjeta, o `None` si ese botón no puede responder ahora (O-1,
/// RF-05.4). Solo responde una tarjeta con `approve_id` (una `normal`) y sin otra respuesta en
/// curso. Rechazar no espera; Aprobar exige además que la tarjeta se haya visto, que no haya
/// caducado y [`approve_enabled`].
pub fn answer_id(
    card: Option<&Card>,
    answering: bool,
    approve: bool,
    active: bool,
    since_shown: Option<std::time::Duration>,
    since_activated: std::time::Duration,
    expired: bool,
) -> Option<u64> {
    let id = card?.approve_id?;
    if answering {
        return None;
    }
    if !approve {
        return Some(id);
    }
    let shown = since_shown?;
    (!expired && approve_enabled(active, shown, since_activated)).then_some(id)
}

/// La aprobación que muestra la ventana y desde cuándo (la cuenta de Aprobar).
#[derive(Debug, Default)]
pub struct Shown {
    pub view: ApprovalWire,
    pub card: Option<Card>,
    /// Cuándo apareció esta vista; `None` si no hay tarjeta.
    pub shown_at: Option<std::time::Instant>,
    /// Se envió una respuesta y aún no cambió `Approval`.
    pub answering: bool,
    /// La época del demonio con la que se vio (ver [`deliverable`]).
    pub epoch: u64,
}

impl Shown {
    /// Cambia a `view`; `true` si cambió algo (el id, el contenido o `expires_at`). Entonces la
    /// cuenta empieza en `now` y no hay respuesta en curso. La misma vista no toca nada.
    pub fn set(&mut self, view: ApprovalWire, now: std::time::Instant) -> bool {
        if self.view == view {
            return false;
        }
        self.card = approval_card(&view);
        self.shown_at = self.card.as_ref().map(|_| now);
        self.answering = false;
        self.view = view;
        true
    }
}

/// Una respuesta solo sale hacia el demonio con el que se vio la tarjeta: tras un cambio de dueño
/// los ids vuelven a empezar y el mismo número sería otra aprobación.
pub fn deliverable(order_epoch: u64, current: u64) -> bool {
    order_epoch == current
}
