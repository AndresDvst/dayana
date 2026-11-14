//! Cliente de terminal `dayana-ui --send` (F1-U10, RF-08.4, RNF-04) y las partes puras, sin GTK,
//! de la ventana `--sudo` (F2-U12, RF-05.5) y de la ventana de Dayana (F4-U05a, RF-06.1).

use std::io;
use std::os::fd::BorrowedFd;
use std::path::{Path, PathBuf};

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO, ROLE_ASSISTANT, ROLE_USER};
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
// shortcut: dos clientes que envían exactamente el mismo texto a la misma sesión a la vez pueden cruzar las respuestas; se arregla con un id por turno en la señal (F4).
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

/// Qué hace `--send` ante la aprobación pendiente que anuncia el demonio (F2-U05a, RF-05.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalPlan {
    /// Mostrar el texto y preguntar «¿Apruebas? [s/N]» en la terminal.
    Ask,
    /// Responder `Reject` con un aviso: no hay una persona que pueda contestar.
    Reject,
    /// `sudo`: solo la ventana de administrador contesta; se avisa y no se pregunta.
    WaitForSudoWindow,
}

/// Decide qué hacer según el tipo ([`KIND_NORMAL`] o [`KIND_SUDO`]) y si stdin es una terminal.
/// Aprobar exige un gesto humano: sin TTY, o con un tipo desconocido, se rechaza (falla cerrado).
pub fn plan_for(kind: &str, stdin_is_tty: bool) -> ApprovalPlan {
    match (kind, stdin_is_tty) {
        (KIND_SUDO, _) => ApprovalPlan::WaitForSudoWindow,
        (KIND_NORMAL, true) => ApprovalPlan::Ask,
        _ => ApprovalPlan::Reject,
    }
}

/// Lo que hace `--send` con un valor de la propiedad `Approval`. Los textos ya van sin
/// caracteres de control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Ninguna pendiente (id 0) o la misma que ya se atendió: no se pregunta dos veces.
    Ignore,
    /// Preguntar con este texto.
    Ask(String),
    /// Responder `Reject` y avisar con este motivo.
    Reject(String),
    /// `sudo`: avisar con este texto y no responder.
    WaitForSudoWindow(String),
}

/// Siguiente paso según [`plan_for`]. `last_id` es la última aprobación atendida (0 si ninguna).
pub fn next_step(view: &ApprovalWire, last_id: u64, stdin_is_tty: bool) -> Step {
    if view.id == 0 || view.id == last_id {
        return Step::Ignore;
    }
    let title = strip_controls(&view.title);
    match plan_for(&view.kind, stdin_is_tty) {
        ApprovalPlan::Ask => Step::Ask(prompt_text(&view.title, &view.detail)),
        ApprovalPlan::Reject => {
            let why = if stdin_is_tty {
                "es de un tipo desconocido"
            } else {
                "stdin no es una terminal"
            };
            Step::Reject(format!("se rechaza «{title}»: {why}"))
        }
        ApprovalPlan::WaitForSudoWindow => Step::WaitForSudoWindow(format!(
            "«{title}» necesita permisos de administrador. Revisa la ventana de administrador."
        )),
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

/// Una línea de `fd`, sin el `\n`, leída de byte en byte y sin búfer propio: lo que venga detrás
/// sigue en el fd para que `tcflush` lo descarte, y nada leído antes contesta otra pregunta
/// (SEC M3). `None` es el fin de la entrada, aunque quede texto a medias: sin Intro no hay
/// respuesta. En una terminal, el kernel limita la línea a 4 KiB.
pub fn read_line_unbuffered(fd: BorrowedFd<'_>) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match rustix::io::read(fd, &mut byte[..]) {
            Ok(0) => return Ok(None),
            Ok(_) if byte == *b"\n" => {
                // Un byte no UTF-8 queda como U+FFFD y ya no es «s»: se rechaza.
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            Ok(_) => line.extend_from_slice(&byte),
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// `true` solo para «s», «si» o «sí», sin importar mayúsculas ni espacios alrededor. Todo lo
/// demás (vacío, «n», «y», «sí.») es no.
pub fn approves(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "s" | "si" | "sí")
}

/// Lo que se muestra antes de preguntar: título y detalle sin caracteres de control (vienen del
/// demonio, pero pueden llevar texto del modelo) y, al final, «¿Apruebas? [s/N]». El detalle va
/// entero, sin recortar (G2 de F2-U04).
pub fn prompt_text(title: &str, detail: &str) -> String {
    format!(
        "{}\n{}\n¿Apruebas? [s/N] ",
        strip_controls(title),
        strip_controls(detail)
    )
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
