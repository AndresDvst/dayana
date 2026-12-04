//! La ventana de Dayana en Windows (W-06b). La lógica pura va aquí, sin `cfg(windows)`, para
//! probarla en Linux.

use std::ffi::OsString;
use std::fmt;
use std::num::NonZeroU64;
use std::time::{Duration, Instant};

use dayana_common::dbus_api::ApprovalWire;
use dayana_common::ui_text::{
    Card, CardKind, RUN_DELAY, approval_card, approve_enabled, shown_digest,
};

/// Qué papel tiene este proceso (M1, D-92). Lo elige quien lo lanza, con un argumento.
#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    Window,
    Sudo { id: NonZeroU64 },
    Island,
    ShellOp,
}

/// Argumentos que no son ninguno de los modos conocidos.
#[derive(Debug)]
pub struct UsageError(String);

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

const USAGE: &str = "uso: dayana-win-ui --window | --sudo <id> | --island | --shell-op";

/// Analiza los argumentos (sin el nombre del programa). Estricto: sin nada, repetido, de más o
/// que no sea UTF-8 es un error, para no adivinar un modo (M1).
pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Mode, UsageError> {
    let args = args
        .into_iter()
        .map(|a| {
            a.into_string()
                .map_err(|_| UsageError(format!("argumento que no es UTF-8; {USAGE}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let bad = || UsageError(USAGE.to_owned());
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--window"] => Ok(Mode::Window),
        ["--island"] => Ok(Mode::Island),
        ["--shell-op"] => Ok(Mode::ShellOp),
        ["--sudo", id] => {
            // Solo dígitos ASCII: `parse` admitiría un `+` inicial.
            if !id.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad());
            }
            let id = id.parse::<u64>().map_err(|_| bad())?;
            NonZeroU64::new(id)
                .map(|id| Mode::Sudo { id })
                .ok_or_else(bad)
        }
        _ => Err(bad()),
    }
}

/// En W-06b solo arranca la ventana normal; el resto falla cerrado hasta su unidad.
pub fn supported(mode: &Mode) -> Result<(), UsageError> {
    match mode {
        Mode::Window => Ok(()),
        other => Err(UsageError(format!(
            "el modo {other:?} todavía no está disponible en esta versión"
        ))),
    }
}

/// El foco inicial de una aprobación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Cancel,
}

/// Una aprobación normal en pantalla: ignora Aprobar hasta [`RUN_DELAY`] y da el id junto con el
/// *digest* de lo mostrado (M10). Solo existe para tarjetas con botones: `sudo` y los tipos
/// desconocidos no tienen vista.
#[derive(Debug, Clone)]
pub struct ApprovalView {
    id: u64,
    card: Card,
    shown_at: Instant,
}

impl ApprovalView {
    /// `None` salvo una tarjeta `Normal` con id. `shown_at` es el instante en que la tarjeta se
    /// PINTÓ por primera vez (la tanda B lo fija al mostrarse); una tarjeta nueva crea una vista nueva.
    pub fn new(wire: &ApprovalWire, shown_at: Instant) -> Option<Self> {
        let card = approval_card(wire)?;
        let id = card.approve_id?;
        (card.kind == CardKind::Normal).then_some(Self { id, card, shown_at })
    }

    /// Lo que se pinta: la misma tarjeta cuyo *digest* se devuelve al aprobar.
    pub fn card(&self) -> &Card {
        &self.card
    }

    /// M10: el foco empieza en Cancelar, para que una tecla suelta no apruebe.
    pub fn initial_focus(&self) -> Focus {
        Focus::Cancel
    }

    /// El id y el *digest* de lo mostrado, si ya pasó [`RUN_DELAY`].
    pub fn approve(&self, now: Instant) -> Option<(u64, [u8; 32])> {
        // Un reloj anterior a `shown_at` no es «ya pasó el retraso» (y no hace pánico).
        let elapsed = now.checked_duration_since(self.shown_at)?;
        (elapsed >= RUN_DELAY).then(|| (self.id, shown_digest(&self.card)))
    }

    /// Como [`Self::approve`], pero solo con entrada real (O-1, ADR-64): la ventana activa desde
    /// hace [`RUN_DELAY`] (`active_since`), el final del texto visto y un clic dentro del botón o
    /// una tecla con «Aprobar» enfocado. Un `active_since` posterior a `now` no aprueba.
    pub fn approve_with(&self, now: Instant, input: &ApproveInput) -> Option<(u64, [u8; 32])> {
        let digest = self.approve(now)?;
        let since_activated = now.checked_duration_since(input.active_since?)?;
        let since_shown = now.checked_duration_since(self.shown_at)?;
        if !approve_enabled(true, since_shown, since_activated) || !input.seen_all {
            return None;
        }
        let real = match input.activation? {
            Activation::Click { x, y } => input.approve_rect.contains(x, y),
            Activation::Key => input.approve_focused,
        };
        real.then_some(digest)
    }

    /// El id que se rechaza, sin esperar.
    pub fn reject(&self) -> u64 {
        self.id
    }
}

/// Cómo se activó «Aprobar». Sale de la marca de `dayana_win32::input_guard::RealInput`, cuya
/// conversión llega con la tanda B2-ui; solo existe si la entrada fue real y reciente
/// ([`REAL_INPUT_MAX_AGE`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activation {
    /// Clic del ratón en esta posición, en píxeles físicos de pantalla.
    Click { x: i32, y: i32 },
    /// Tecla (Intro o espacio).
    Key,
}

/// Rectángulo del botón en píxeles físicos de pantalla: `[left, right) × [top, bottom)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    fn contains(&self, x: i32, y: i32) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }
}

/// Lo que la capa de ventana sabe al pulsar «Aprobar»; [`ApprovalView::approve_with`] decide.
#[derive(Debug, Clone, Copy)]
pub struct ApproveInput {
    /// La entrada real consumida con `take_real_input(REAL_INPUT_MAX_AGE)`; `None` si no hubo.
    pub activation: Option<Activation>,
    /// Dónde está el botón «Aprobar» ahora, en píxeles físicos de pantalla.
    pub approve_rect: ScreenRect,
    /// `true` si «Aprobar» tiene el foco del teclado.
    pub approve_focused: bool,
    /// `true` si se ve el final del detalle ([`dayana_common::ui_text::seen_all`]).
    pub seen_all: bool,
    /// Desde cuándo está activa la ventana; `None` si no lo está.
    pub active_since: Option<Instant>,
}

/// Antigüedad máxima de la entrada real que se acepta para aprobar (se pasa a `take_real_input`).
pub const REAL_INPUT_MAX_AGE: Duration = Duration::from_millis(250);

/// El secreto de un solo uso que da el demonio al lanzar a la ventana (ADR-65).
pub struct Nonce([u8; 32]);

impl Nonce {
    pub fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

// A mano para que el nonce nunca salga en un registro.
impl fmt::Debug for Nonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Nonce(..)")
    }
}

/// Lo que da el demonio al lanzar a la ventana: el nonce y el PID del servidor esperado (ADR-65).
#[derive(Debug)]
pub struct Launch {
    pub nonce: Nonce,
    pub server_pid: u32,
}

/// Por qué falla la tubería con el demonio (ADR-63).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// Al otro lado no está el proceso que debía (PID distinto): no se le habla.
    ServerMismatch,
    /// La tubería se cerró o falló.
    Closed,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ServerMismatch => "el servidor de la tubería no es el esperado",
            Self::Closed => "la tubería con Dayana se cerró",
        })
    }
}

impl std::error::Error for LinkError {}

/// Lo que llega del demonio.
#[derive(Debug, Clone)]
pub enum Event {
    /// Una aprobación pendiente.
    Approval(ApprovalWire),
    // shortcut: los demás eventos llegan con el protocolo de W-05 (#32), tanda C.
}

/// La conexión con rol ya establecida con el demonio: existe solo si el servidor se comprobó.
pub trait Link {
    fn approve(&mut self, id: u64, digest: [u8; 32]) -> Result<(), LinkError>;
    fn reject(&mut self, id: u64) -> Result<(), LinkError>;
    fn send_text(&mut self, text: &str) -> Result<(), LinkError>;
    fn next_event(&mut self) -> Result<Event, LinkError>;
}

/// Abre la tubería con el demonio.
pub trait Connector {
    /// Con rol (lanzada por el demonio): exige que el servidor sea `launch.server_pid` y manda el
    /// nonce; si no, `ServerMismatch`.
    fn connect(&self, launch: &Launch) -> Result<Box<dyn Link>, LinkError>;
    /// Sin rol (acceso directo de Inicio, M1): solo pide abrir la ventana; el demonio no admite
    /// nada más (D-92).
    fn open_window(&self) -> Result<(), LinkError>;
}

/// Qué hace el proceso tras arrancar: mostrar la ventana o salir.
pub enum Start {
    Show(Box<dyn Link>),
    Exit,
}

/// Arranque (ADR-63, M1): solo `Window` hace algo. Lanzada por el demonio, conecta y muestra; desde
/// Inicio (sin `launch`) pide al demonio abrirla y sale. Un fallo se devuelve tal cual (nunca se
/// muestra nada) y quien llama lo comunica.
pub fn start(
    mode: Mode,
    launch: Option<Launch>,
    connector: &dyn Connector,
) -> Result<Start, LinkError> {
    if mode != Mode::Window {
        return Ok(Start::Exit);
    }
    match launch {
        Some(launch) => connector.connect(&launch).map(Start::Show),
        None => connector.open_window().map(|()| Start::Exit),
    }
}

/// Ventana de Windows (W-06b, ADR-63): solo existe en Windows, donde está Slint.
#[cfg(windows)]
pub mod ui;
