//! La ventana de Dayana en Windows (W-06b). La lógica pura va aquí, sin `cfg(windows)`, para
//! probarla en Linux.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::num::{NonZeroU32, NonZeroU64};
use std::path::Path;
use std::time::{Duration, Instant};

use dayana_common::dbus_api::ApprovalWire;
use dayana_common::image::check_image_file;
use dayana_common::shell_op::{EXIT_FAILED, EXIT_OK, ShellOp};
use dayana_common::ui_text::{
    Card, CardKind, RUN_DELAY, approval_card, run_enabled, shown_digest, sudo_card,
};

/// Qué papel tiene este proceso (M1, D-92). Lo elige quien lo lanza, con un argumento.
#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    Window,
    Sudo { id: NonZeroU64 },
    Island,
    ShellOp { op_handle: NonZeroU64 },
}

/// Lo que `dayana-win-ui` entiende de su línea de órdenes: el modo y, solo si lo lanzó el demonio con
/// `--window`, de dónde leer el *nonce* y qué PID debe tener el servidor (ADR-65).
#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub mode: Mode,
    pub launch: Option<LaunchArgs>,
}

/// `--window --nonce-handle <n> --server-pid <p>`. Ninguno de los dos es secreto: el *nonce* viaja
/// por el *handle*, no por argv.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchArgs {
    /// El número del *handle* heredado del que se lee el *nonce*.
    pub handle: NonZeroU64,
    /// El PID del demonio: el único proceso al que se le da el *nonce*.
    pub server_pid: NonZeroU32,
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

const USAGE: &str = "uso: dayana-win-ui --window [--nonce-handle <n> --server-pid <p>] | --sudo <id> [--nonce-handle <n> --server-pid <p>] | --island --nonce-handle <n> --server-pid <p> | --shell-op --op-handle <n>";

/// Analiza los argumentos (sin el nombre del programa). Estricto: sin nada, repetido, de más o
/// que no sea UTF-8 es un error, para no adivinar un modo (M1).
pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Args, UsageError> {
    let args = args
        .into_iter()
        .map(|a| {
            a.into_string()
                .map_err(|_| UsageError(format!("argumento que no es UTF-8; {USAGE}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let bad = || UsageError(USAGE.to_owned());
    let plain = |mode| Ok(Args { mode, launch: None });
    // Un `launch` solo acompaña a `--window`, `--island` o `--sudo`; la orden de un solo uso no lo lleva.
    let launched = |mode: Mode, handle: &str, pid: &str| -> Result<Args, UsageError> {
        let handle = digits::<u64>(handle).and_then(NonZeroU64::new);
        let server_pid = digits::<u32>(pid).and_then(NonZeroU32::new);
        handle
            .zip(server_pid)
            .map(|(handle, server_pid)| Args {
                mode,
                launch: Some(LaunchArgs { handle, server_pid }),
            })
            .ok_or_else(bad)
    };
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--window"] => plain(Mode::Window),
        // La orden de un solo uso: el demonio la lanza con el *handle* de la tubería por la que la manda.
        ["--shell-op", "--op-handle", handle] => digits::<u64>(handle)
            .and_then(NonZeroU64::new)
            .map(|op_handle| Mode::ShellOp { op_handle })
            .ok_or_else(bad)
            .and_then(plain),
        ["--sudo", id] => sudo_mode(id).ok_or_else(bad).and_then(plain),
        // Lanzados por el demonio: la isla y la ventana llevan el *handle* y el PID del servidor.
        // La isla a secas no vale: solo la lanza el demonio (W-10a).
        ["--window", "--nonce-handle", handle, "--server-pid", pid] => {
            launched(Mode::Window, handle, pid)
        }
        ["--island", "--nonce-handle", handle, "--server-pid", pid] => {
            launched(Mode::Island, handle, pid)
        }
        ["--sudo", id, "--nonce-handle", handle, "--server-pid", pid] => sudo_mode(id)
            .ok_or_else(bad)
            .and_then(|mode| launched(mode, handle, pid)),
        _ => Err(bad()),
    }
}

/// `--sudo <id>`: el id de la aprobación.
fn sudo_mode(id: &str) -> Option<Mode> {
    digits::<u64>(id)
        .and_then(NonZeroU64::new)
        .map(|id| Mode::Sudo { id })
}

/// Solo dígitos ASCII (`parse` admitiría un `+` inicial) y que quepa en `T`.
fn digits<T: std::str::FromStr>(text: &str) -> Option<T> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}

/// Ejecuta la orden de `--shell-op` con SU operación y da el código de salida. Las dos llegan por
/// parámetro para fijar el reparto con dobles. El aviso de fallo no lleva la ruta ni el destino.
pub fn perform(
    op: ShellOp,
    recycle: impl FnOnce(&Path) -> io::Result<()>,
    open: impl FnOnce(&str) -> io::Result<()>,
    wallpaper: impl FnOnce(&Path) -> io::Result<()>,
) -> u8 {
    let done = match op {
        ShellOp::Trash { path } => recycle(Path::new(&path)),
        ShellOp::Open { target } => open(&target),
        // El hijo no se fía de la orden: solo una imagen local llega al shell.
        ShellOp::Wallpaper { path } => {
            let path = Path::new(&path);
            check_image_file(path).and_then(|()| wallpaper(path))
        }
    };
    match done {
        Ok(()) => EXIT_OK,
        Err(e) => {
            crate::diag!("{}", failure_line(&e));
            EXIT_FAILED
        }
    }
}

/// La línea de registro de una orden fallida: el tipo y el código (un HRESULT o un error de Win32), con
/// la etiqueta fija de la API si la dio `dayana-win32`; nunca el texto del error, que puede llevar rutas.
fn failure_line(e: &io::Error) -> String {
    #[cfg(windows)]
    if let Some((api, code)) = dayana_win32::com_code_of(e) {
        return format!(
            "dayana-win-ui: la orden falló ({:?}, {api}, código {:#010x})",
            e.kind(),
            code.cast_unsigned()
        );
    }
    match e.raw_os_error() {
        Some(code) => format!(
            "dayana-win-ui: la orden falló ({:?}, código {:#010x})",
            e.kind(),
            code.cast_unsigned()
        ),
        None => format!("dayana-win-ui: la orden falló ({:?})", e.kind()),
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;

    fn denied_hresult() -> i32 {
        0x8007_0005_u32.cast_signed()
    }

    #[test]
    fn the_failure_line_carries_the_hresult_and_never_the_text() {
        let denied = io::Error::from_raw_os_error(denied_hresult());
        assert_eq!(
            failure_line(&denied),
            format!(
                "dayana-win-ui: la orden falló ({:?}, código 0x80070005)",
                denied.kind()
            )
        );
        #[cfg(windows)]
        {
            let labeled = dayana_win32::com_code_error("SetWallpaper", denied_hresult());
            assert_eq!(
                failure_line(&labeled),
                "dayana-win-ui: la orden falló (Other, SetWallpaper, código 0x80070005)"
            );
        }
        let with_path = io::Error::new(io::ErrorKind::NotFound, r"C:\Users\yo\secreto.png");
        let line = failure_line(&with_path);
        assert!(
            !line.contains("secreto") && !line.contains("código"),
            "{line}"
        );
    }
}

/// El foco inicial de una aprobación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Cancel,
}

/// Una aprobación en pantalla: ignora Aprobar hasta [`RUN_DELAY`] y da el id junto con el *digest* de
/// lo mostrado (M10). Solo existe para tarjetas con botones: las `normal` y, solo en su ventana
/// (`sudo`), la petición de `sudo`.
#[derive(Clone)]
pub struct ApprovalView {
    id: u64,
    card: Card,
    shown_at: Instant,
}

// A mano y opaco, como `Nonce`: el texto de la tarjeta no debe salir en un registro ni en un pánico.
impl fmt::Debug for ApprovalView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovalView")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl ApprovalView {
    /// La de la ventana `--sudo <own>` (W-08a, RF-05, ADR-66): solo la petición de `sudo` de SU id.
    pub fn sudo(wire: &ApprovalWire, own: NonZeroU64, shown_at: Instant) -> Option<Self> {
        let card = sudo_card(wire).filter(|_| wire.id == own.get())?;
        Some(Self {
            id: wire.id,
            card,
            shown_at,
        })
    }

    /// `None` salvo una tarjeta `Normal` con id. `shown_at` es el instante en que la tarjeta se
    /// PINTÓ por primera vez (la tanda B lo fija al mostrarse); una tarjeta nueva crea una vista nueva.
    pub fn new(wire: &ApprovalWire, shown_at: Instant) -> Option<Self> {
        let card = approval_card(wire)?;
        let id = card.approve_id?;
        (card.kind == CardKind::Normal).then_some(Self { id, card, shown_at })
    }

    /// La misma tarjeta como si se pintara de nuevo en `now` (D9): si el servidor rechaza un `approve`,
    /// el retardo de [`RUN_DELAY`] empieza otra vez.
    #[must_use]
    pub fn shown_again(&self, now: Instant) -> Self {
        Self {
            shown_at: now,
            ..self.clone()
        }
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
    fn approve(&self, now: Instant) -> Option<(u64, [u8; 32])> {
        // Un reloj anterior a `shown_at` no es «ya pasó el retraso» (y no hace pánico).
        let elapsed = now.checked_duration_since(self.shown_at)?;
        (elapsed >= RUN_DELAY).then(|| (self.id, shown_digest(&self.card)))
    }

    /// Como [`Self::approve`], pero solo con entrada real (O-1, ADR-64): la ventana activa desde
    /// hace [`RUN_DELAY`] (`active_since`) y quieta, el final del texto visto y un clic con el
    /// pulsado Y el soltado dentro del botón, o una tecla con «Aprobar» enfocado. Un `active_since`
    /// posterior a `now` no aprueba.
    pub fn approve_with(&self, now: Instant, input: &ApproveInput) -> Option<(u64, [u8; 32])> {
        let digest = self.approve(now)?;
        let since_activated = now.checked_duration_since(input.active_since?)?;
        if !run_enabled(since_activated) || !input.seen_all || !input.window_unmoved {
            return None;
        }
        let real = match input.activation? {
            Activation::Click { down, up } => {
                input.approve_rect.contains(down.0, down.1)
                    && input.approve_rect.contains(up.0, up.1)
            }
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
    /// Clic del ratón: dónde se pulsó y dónde se soltó, en píxeles físicos de pantalla.
    Click { down: (i32, i32), up: (i32, i32) },
    /// Tecla (Intro o espacio).
    Key,
}

impl Activation {
    /// Desde `RealInput::click`: `Some((down, up))` es un clic y `None`, una tecla.
    pub fn from_click(click: Option<((i32, i32), (i32, i32))>) -> Self {
        match click {
            Some((down, up)) => Self::Click { down, up },
            None => Self::Key,
        }
    }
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
    /// Pasa la geometría del botón de Slint (píxeles lógicos del área cliente) a píxeles físicos de
    /// pantalla, desde el `origin` del área cliente en pantalla. Conservador: solo cuentan los
    /// píxeles que caen del todo dentro (`ceil` a izquierda y arriba, `floor` a derecha y abajo).
    /// `None` si algo no es finito, `scale <= 0`, queda vacío o desborda `i32`.
    pub fn from_logical(
        origin: (i32, i32),
        pos: (f32, f32),
        size: (f32, f32),
        scale: f32,
    ) -> Option<Self> {
        // Un eje: `[inicio, fin)` físico, ya sumado al origen.
        let axis = |origin: i32, pos: f32, len: f32| -> Option<(i32, i32)> {
            let start = (pos * scale).ceil();
            let end = ((pos + len) * scale).floor();
            // `i32::MAX as f32` redondea hacia arriba; por eso `<` frente a 2^31.
            let fits = |v: f32| (-2_147_483_648.0..2_147_483_648.0).contains(&v);
            if !(fits(start) && fits(end)) {
                return None;
            }
            let (start, end) = (
                origin.checked_add(start as i32)?,
                origin.checked_add(end as i32)?,
            );
            (start < end).then_some((start, end))
        };
        if !(scale.is_finite() && scale > 0.0) {
            return None;
        }
        let (left, right) = axis(origin.0, pos.0, size.0)?;
        let (top, bottom) = axis(origin.1, pos.1, size.1)?;
        Some(Self {
            left,
            top,
            right,
            bottom,
        })
    }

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
    /// `true` si la ventana no se movió ni cambió de tamaño entre la marca y la decisión, ni desde
    /// que empezó a contar `active_since`.
    pub window_unmoved: bool,
}

/// Mantiene un instante «desde cuándo»: con `on` conserva el que ya había (o fija `now`); sin `on`
/// lo borra.
pub fn track(since: &mut Option<Instant>, on: bool, now: Instant) {
    if on {
        since.get_or_insert(now);
    } else {
        *since = None;
    }
}

/// ¿Está quieta la ventana? Su rectángulo se conoce (`rect`) y es el mismo que el del tick anterior.
/// Dos desconocidos no cuentan como quieta (falla cerrado).
pub fn still(rect: Option<(i32, i32, i32, i32)>, last: Option<(i32, i32, i32, i32)>) -> bool {
    rect.is_some() && rect == last
}

/// ¿No se movió la ventana desde la marca de entrada hasta ahora? El rectángulo de la marca (`marked`)
/// y el del último tick estable (`last_tick`) tienen que ser el de ahora (`now`).
pub fn window_unmoved(
    marked: Option<(i32, i32, i32, i32)>,
    now: (i32, i32, i32, i32),
    last_tick: Option<(i32, i32, i32, i32)>,
) -> bool {
    marked == Some(now) && last_tick == Some(now)
}

/// ¿Es de confianza el foco de «Aprobar»? Solo si lo ganó (`gained`) tras un Tab real. Consume SIEMPRE
/// la marca de navegación (`take_navigation`), también al perder el foco, para que no quede una marca
/// vieja que valga más tarde.
pub fn focus_trusted(gained: bool, take_navigation: impl FnOnce() -> bool) -> bool {
    let tab = take_navigation();
    gained && tab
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

/// Por qué falla la tubería con el demonio (ADR-63). Ninguna variante lleva datos: ni el *nonce* ni lo
/// que llegó por la tubería (D7) pueden salir en un mensaje de error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// Al otro lado no está el proceso que debía (PID distinto): no se le habla.
    ServerMismatch,
    /// La tubería se cerró o falló.
    Closed,
    /// Todas las instancias de la tubería siguen ocupadas pasado el plazo (`ERROR_PIPE_BUSY`).
    Busy,
    /// El servidor mandó algo que no es el protocolo: se cierra la conexión (D7).
    Protocol,
    /// No se pudo leer el *nonce* del *handle* heredado.
    NonceUnavailable,
    /// El servidor no contestó a tiempo (D8).
    Timeout,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ServerMismatch => "el servidor de la tubería no es el esperado",
            Self::Closed => "la tubería con Dayana se cerró",
            Self::Busy => "la tubería con Dayana está ocupada",
            Self::Protocol => "Dayana mandó un mensaje que no se entiende",
            Self::NonceUnavailable => "no se pudo leer la clave de un solo uso",
            Self::Timeout => "Dayana no contestó a tiempo",
        })
    }
}

impl std::error::Error for LinkError {}

/// Quién dice un mensaje del servidor. `user` nunca llega: la ventana pinta su propio texto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageRole {
    Assistant,
    Error,
}

/// Lo que llega del demonio.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// La aprobación pendiente, o `None` si no hay ninguna.
    Approval(Option<ApprovalWire>),
    /// Texto de la respuesta del turno (o un error del turno).
    Message { role: MessageRole, text: String },
    /// La contestación a una llamada: el `id` es el que devolvió `approve`, `reject` o `send_text`.
    Reply {
        id: u64,
        ok: bool,
        error: Option<String>,
    },
    /// El estado de Dayana (`Prop::State`), tal como llegó: puede ser uno que esta versión no conoce.
    /// Es de la isla (W-10a); la ventana lo ignora, pero sin cerrarse.
    State(String),
    /// El acento (`Prop::Accent`), tal como llegó y sin validar. Lo pintan la isla y la ventana.
    Accent(String),
    /// La posición de la isla (`Prop::IslandPosition`), tal como llegó y sin validar. Es de la isla; la
    /// ventana la ignora.
    IslandPosition(String),
    /// En qué está Meet (`Prop::Meet`), tal como llegó. Solo lo recibe la isla.
    Meet(dayana_common::pipe::MeetProp),
}

/// La conexión con rol ya establecida con el demonio: existe solo si el servidor se comprobó.
///
/// Las llamadas devuelven el `id` con el que se pidió: la contestación llega después como
/// [`Event::Reply`] con ese mismo `id`. Tras un error de protocolo o de la tubería, el enlace queda
/// cerrado y todo da `Closed`.
pub trait Link {
    fn approve(&mut self, id: u64, digest: [u8; 32]) -> Result<u64, LinkError>;
    fn reject(&mut self, id: u64) -> Result<u64, LinkError>;
    fn send_text(&mut self, text: &str) -> Result<u64, LinkError>;
    /// Como `send_text`, pero retoma la sesión `id` (> 0) del Historial (#117, T8). Solo la ventana.
    fn resume_session(&mut self, id: i64, text: &str) -> Result<u64, LinkError>;
    /// Pide al demonio que relea `[ui]` y aplique el acento y la posición (W-11b). Solo la ventana.
    fn reload_ui(&mut self) -> Result<u64, LinkError>;
    /// Pide al demonio que valide la configuración y se reinicie para aplicarla (#117, T9). Solo la
    /// ventana. `Ok` solo dice que el reinicio quedó pedido.
    fn reload_config(&mut self) -> Result<u64, LinkError>;
    /// Pide transcribir la reunión de la app del proceso `pid` (RF-06.5). Solo la isla.
    fn start_meet(&mut self, pid: u32) -> Result<u64, LinkError>;
    /// Pide terminar la reunión. Solo la isla.
    fn stop_meet(&mut self) -> Result<u64, LinkError>;
    fn next_event(&mut self) -> Result<Event, LinkError>;

    /// La aprobación que traía la primera `Prop` del saludo (la que había al abrir la ventana). Se da
    /// una sola vez; los `Link` que no la guardan dan `None`.
    fn take_initial_approval(&mut self) -> Option<ApprovalWire> {
        None
    }

    /// Un asa que puede ir a otro hilo para esperar eventos (`next_event`) mientras este enlace llama
    /// (`approve`, `send_text`): la E/S es dúplex y la interfaz nunca espera a la tubería (D1). Comparte
    /// el estado con este enlace. `None` si el enlace no admite dos hilos.
    fn reader(&self) -> Option<Box<dyn Link + Send>> {
        None
    }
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

/// Arranque (ADR-63, M1): la ventana normal, la isla y la ventana `--sudo` se conectan con rol si el
/// demonio las lanzó (`launch`); la ventana desde Inicio (sin `launch`) pide al demonio abrirla y sale, y la isla sin
/// `launch` no muestra nada ni pide nada (solo la lanza el demonio, W-10a). Un fallo se devuelve tal
/// cual (nunca se muestra nada) y quien llama lo comunica.
pub fn start(
    mode: Mode,
    launch: Option<Launch>,
    connector: &dyn Connector,
) -> Result<Start, LinkError> {
    let launched = |launch: Launch| connector.connect(&launch).map(Start::Show);
    match (mode, launch) {
        (Mode::Window | Mode::Island | Mode::Sudo { .. }, Some(launch)) => launched(launch),
        (Mode::Window, None) => connector.open_window().map(|()| Start::Exit),
        // Sin demonio, la isla y la ventana `sudo` no tienen nada que hacer; la orden de un solo uso va
        // por su rama, antes de llegar aquí.
        (Mode::Island | Mode::Sudo { .. }, None) | (Mode::ShellOp { .. }, _) => Ok(Start::Exit),
    }
}

pub mod island;
pub use island::{
    IslandShape, IslandUpdate, IslandView, is_vertical, island_shape, island_view,
    open_main_window, open_main_window_detached, place, run_events, tint, work_area_rect,
};

pub mod approval_state;
pub use approval_state::{
    ApprovalAction, ApprovalState, IslandApproval, IslandApprovalCard, island_approval,
};

pub mod character;

/// Meet en la isla sin Slint (W-12a): textos, lista de ventanas y llamadas.
pub mod meet;

/// El acento y el contraste alto (W-11b): lo que se pinta con ellos.
pub mod look;
pub use look::{IslandColors, Ring, SystemColors, SystemLook, island_colors, window_ring};

pub mod client;
pub mod diag;
pub mod pages;
/// El botón «Grabar "Dayana"» de Ajustes sin Slint (#110): lanza `--record-wake` y cuenta cómo fue.
pub mod record_wake;
/// El hijo real de ese botón: `dayana.exe --record-wake` sin consola, con su texto leído en hilos.
pub mod record_wake_proc;
/// Los Ajustes de la ventana sin Slint (W-11b, RF-06.7): cargar, foto y guardar.
pub mod settings;
pub use client::{
    BUSY_BUDGET, BUSY_STEP, ERROR_PIPE_BUSY, FIRST_PROP_TIMEOUT, NONCE_TIMEOUT, Opener,
    PipeConnector, RECONNECT_BUDGET, RECONNECT_STEP, REPLY_TIMEOUT, Reconnect, SHELL_OP_TIMEOUT,
    Transport, read_nonce, read_op, reconnect, retry_busy,
};

/// La tubería real con tokio (W-06b C): solo existe en Windows.
#[cfg(windows)]
pub mod named_pipe;

/// Ventana de Windows (W-06b, ADR-63): solo existe en Windows, donde está Slint.
#[cfg(windows)]
pub mod ui;

/// La tarjeta de aprobación como lógica propia (W-10a C2, #43): solo existe en Windows.
#[cfg(windows)]
pub mod card_host;

/// Las pestañas Historial y Notas de la ventana (W-11a): une `ui/pages.slint` con [`pages`].
#[cfg(windows)]
mod ui_pages;

/// La ventana de administrador (`--sudo <id>`, W-08a, ADR-66): solo existe en Windows.
#[cfg(windows)]
pub mod ui_sudo;

/// La pestaña Ajustes de la ventana (W-11b): une `ui/settings.slint` con [`settings`].
#[cfg(windows)]
mod ui_settings;

/// La ventana Slint de la isla (W-10a, ADR-64): solo existe en Windows.
#[cfg(windows)]
pub mod ui_island;
