//! W-12a, tanda B2 (#48, RF-06.5, RF-07.13): lo que la isla de Windows decide sobre Meet, sin nada de
//! Windows para probarlo en Linux. La ventana (`ui_island`) pinta lo que sale de aquí.
//! Los títulos de las ventanas son de terceros: se sanean aquí y NUNCA van a un registro.

use std::io;
use std::time::{Duration, Instant};

use dayana_common::dbus_api::MeetWire;
use dayana_common::island::Size;
use dayana_common::pipe::MeetProp;
use dayana_common::{sanitize_line, window_title};

use crate::LinkError;

/// Un clic justo después de cambiar lo que hay bajo el cursor no cuenta (RF-06.5, como `model.js`).
pub const MEET_SETTLE: Duration = Duration::from_millis(300);
/// Lo más que se espera la respuesta del demonio (arrancar tarda hasta 5 s y parar, hasta 10 s).
pub const MEET_REPLY_WITHIN: Duration = Duration::from_secs(15);
/// Cuánto se ve un mensaje.
pub const MEET_MESSAGE_FOR: Duration = Duration::from_secs(8);
/// Tope de los textos del demonio (errores y aviso).
const MEET_TEXT_MAX: usize = 200;
/// Ancho de la píldora cuando enseña algo de Meet. El mismo que usa `ui_island` para sus textos.
const WIDE: i32 = 320;
/// Alto de la fila del personaje.
const ROW: i32 = 40;

pub const MEET_TOO_SOON: &str = "El botón acaba de cambiar; vuelve a pulsarlo";
pub const MEET_NO_REPLY: &str = "Sin respuesta; mira si la reunión cambió";
pub const MEET_NO_WINDOWS: &str =
    "No hay ninguna ventana que pueda grabar: abre la reunión primero";
pub const MEET_LIST_FAILED: &str = "No pude ver las ventanas abiertas";
pub const MEET_SEND_FAILED: &str = "No pude pedírselo a Dayana";
pub const MEET_REFUSED: &str = "Dayana devolvió un error";
const HINT: &str = "Recuerda avisar a los participantes";
const UNKNOWN: &str = "Meet: estado desconocido";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeetButton {
    Start,
    Stop,
}

impl MeetButton {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Start => "Reunión",
            Self::Stop => "Parar",
        }
    }

    /// El nombre para Narrador (RNF-04).
    #[must_use]
    pub fn accessible_name(self) -> &'static str {
        match self {
            Self::Start => "Reunión: elegir la app y empezar a transcribirla",
            Self::Stop => "Parar: detener la transcripción de la reunión",
        }
    }
}

/// Lo que la píldora enseña de Meet. Los textos vacíos no se pintan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MeetLines {
    pub button: Option<MeetButton>,
    /// `false` mientras hay una llamada sin contestar.
    pub enabled: bool,
    pub status: String,
    pub hint: String,
    /// El aviso que dura lo que la reunión (p. ej. «grabo todo el sonido del equipo»).
    pub notice: String,
    pub message: String,
}

impl MeetLines {
    /// Hay algo que pintar debajo de la fila del personaje.
    #[must_use]
    pub fn has_details(&self) -> bool {
        [&self.status, &self.hint, &self.notice, &self.message]
            .iter()
            .any(|text| !text.is_empty())
    }

    /// La píldora necesita el ancho de Meet.
    #[must_use]
    pub fn wide(&self) -> bool {
        self.button.is_some() || self.has_details()
    }
}

/// El tamaño de la píldora ancha con `details` píxeles lógicos de textos debajo.
#[must_use]
pub fn wide_pill(details: f32) -> Size {
    // Conversión saturada: un alto negativo o `NaN` da 0.
    Size {
        w: WIDE,
        h: ROW.saturating_add(details.ceil().max(0.0) as i32),
    }
}

/// Una ventana de la lista: el PID que se pide y el título ya saneado. Sin `Debug`: no va al registro.
#[derive(Clone, PartialEq, Eq)]
pub struct MeetApp {
    pub pid: u32,
    pub title: String,
}

/// Quita las ventanas del escritorio y del Explorador (su audio sería casi todo el sistema, RF-07.13);
/// las que no se pueden comprobar tampoco se ofrecen.
#[must_use]
pub fn without_shell(
    mut windows: Vec<(u32, String)>,
    is_shell: impl Fn(u32) -> io::Result<bool>,
) -> Vec<(u32, String)> {
    let mut failed = None;
    windows.retain(|(pid, _)| match is_shell(*pid) {
        Ok(shell) => !shell,
        Err(e) => {
            failed = Some(e.kind());
            false
        }
    });
    if let Some(kind) = failed {
        crate::diag!("dayana-win-ui: hay ventanas sin comprobar, no se ofrecen ({kind:?})");
    }
    windows
}

/// Las ventanas que se ofrecen, en el orden de Windows (la de delante primero): sin las de este
/// proceso, las de Dayana ni el escritorio.
#[must_use]
pub fn meet_apps(windows: impl IntoIterator<Item = (u32, String)>, own_pid: u32) -> Vec<MeetApp> {
    windows
        .into_iter()
        .filter(|(pid, title)| *pid != own_pid && title != "Dayana" && title != "Program Manager")
        .map(|(pid, title)| {
            let title = window_title(&title);
            let title = if title.trim().is_empty() {
                "(sin título)".to_owned()
            } else {
                title
            };
            MeetApp { pid, title }
        })
        .collect()
}

/// Qué hay que hacer tras pulsar el botón de la píldora.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    ListWindows,
    Stop,
    Nothing,
}

/// Meet tal como está en la isla.
#[derive(Default)]
pub struct MeetUi {
    prop: Option<MeetProp>,
    button_since: Option<Instant>,
    picker: Option<(Vec<MeetApp>, Instant)>,
    /// El `id` de la llamada sin contestar.
    pending: Option<u64>,
    message: String,
}

impl MeetUi {
    fn state(&self) -> Option<MeetWire> {
        self.prop.as_ref().map(|p| MeetWire::parse(&p.state))
    }

    fn button(&self) -> Option<MeetButton> {
        match self.state()? {
            MeetWire::Off => Some(MeetButton::Start),
            MeetWire::Recording => Some(MeetButton::Stop),
            // Lo desconocido no arranca ni para a ciegas.
            MeetWire::Finishing | MeetWire::Disabled | MeetWire::Unknown => None,
        }
    }

    pub fn on_prop(&mut self, prop: MeetProp, now: Instant) {
        let before = self.button();
        self.prop = Some(prop);
        if self.button() != before {
            self.button_since = Some(now);
        }
        if self.state() != Some(MeetWire::Off) {
            self.picker = None;
        }
        if self.state() == Some(MeetWire::Disabled) {
            self.message.clear();
        }
    }

    /// El botón de la píldora.
    pub fn press(&mut self, now: Instant) -> Press {
        let Some(button) = self.button() else {
            return Press::Nothing;
        };
        if self.pending.is_some() {
            return Press::Nothing;
        }
        if !settled(self.button_since, now) {
            self.message = MEET_TOO_SOON.to_owned();
            return Press::Nothing;
        }
        self.message.clear();
        match button {
            MeetButton::Start => Press::ListWindows,
            MeetButton::Stop => Press::Stop,
        }
    }

    /// Enseña la lista, o dice por qué no hay.
    pub fn open_picker(
        &mut self,
        windows: io::Result<Vec<(u32, String)>>,
        own_pid: u32,
        now: Instant,
    ) {
        match windows.map(|w| meet_apps(w, own_pid)) {
            Ok(apps) if apps.is_empty() => self.message = MEET_NO_WINDOWS.to_owned(),
            Ok(apps) => self.picker = Some((apps, now)),
            Err(e) => {
                crate::diag!(
                    "dayana-win-ui: no se pudo listar las ventanas ({:?})",
                    e.kind()
                );
                self.message = MEET_LIST_FAILED.to_owned();
            }
        }
    }

    #[must_use]
    pub fn picker(&self) -> Option<&[MeetApp]> {
        self.picker.as_ref().map(|(apps, _)| apps.as_slice())
    }

    pub fn close_picker(&mut self) {
        self.picker = None;
    }

    /// El PID de la fila pulsada, y cierra la lista. Una pulsación recién abierta no cuenta.
    pub fn pick(&mut self, row: usize, now: Instant) -> Option<u32> {
        let (apps, since) = self.picker.as_ref()?;
        if !settled(Some(*since), now) {
            return None;
        }
        let pid = apps.get(row)?.pid;
        self.picker = None;
        Some(pid)
    }

    /// Lo que dio `start_meet` o `stop_meet`.
    pub fn sent(&mut self, call: Result<u64, LinkError>) {
        match call {
            Ok(id) => {
                self.pending = Some(id);
                self.message.clear();
            }
            Err(e) => {
                crate::diag!("dayana-win-ui: no se pudo pedir la reunión ({e})");
                self.message = MEET_SEND_FAILED.to_owned();
            }
        }
    }

    /// `true` si la respuesta era de Meet.
    pub fn on_reply(&mut self, id: u64, ok: bool, error: Option<String>) -> bool {
        if self.pending != Some(id) {
            return false;
        }
        self.pending = None;
        if !ok {
            let text = sanitize_line(error.as_deref().unwrap_or_default(), MEET_TEXT_MAX);
            self.message = if text.trim().is_empty() {
                MEET_REFUSED.to_owned()
            } else {
                text
            };
        }
        true
    }

    /// Venció el plazo de la llamada `id`; `true` si seguía sin contestar.
    pub fn reply_late(&mut self, id: u64) -> bool {
        if self.pending != Some(id) {
            return false;
        }
        self.pending = None;
        self.message = MEET_NO_REPLY.to_owned();
        true
    }

    pub fn clear_message(&mut self) {
        self.message.clear();
    }

    /// Hay una duración que avanza.
    #[must_use]
    pub fn ticking(&self) -> bool {
        self.state() == Some(MeetWire::Recording)
            && self.prop.as_ref().is_some_and(|p| p.started_at > 0)
    }

    /// Lo que se pinta; `now_unix`, en segundos desde 1970.
    // shortcut: no hay «sin audio desde hace N s» ni aviso al cambiar la salida de audio por defecto
    // (`MeetProp` no los trae); cuando el demonio los publique.
    #[must_use]
    pub fn lines(&self, now_unix: u64) -> MeetLines {
        let mut lines = MeetLines {
            button: self.button(),
            enabled: self.pending.is_none(),
            message: self.message.clone(),
            ..MeetLines::default()
        };
        let Some(prop) = &self.prop else {
            return lines;
        };
        lines.status = match MeetWire::parse(&prop.state) {
            MeetWire::Off | MeetWire::Disabled => return lines,
            MeetWire::Recording => {
                lines.hint = HINT.to_owned();
                if prop.started_at > 0 {
                    let elapsed = duration(now_unix.saturating_sub(prop.started_at));
                    format!("Meet · grabando {elapsed}")
                } else {
                    "Meet · grabando".to_owned()
                }
            }
            MeetWire::Finishing => {
                let parts = if prop.pending == 1 { "parte" } else { "partes" };
                format!("Terminando · {} {parts}", prop.pending)
            }
            MeetWire::Unknown => UNKNOWN.to_owned(),
        };
        lines.notice = sanitize_line(prop.notice.as_deref().unwrap_or_default(), MEET_TEXT_MAX);
        lines
    }
}

fn settled(since: Option<Instant>, now: Instant) -> bool {
    since.is_some_and(|since| now.saturating_duration_since(since) >= MEET_SETTLE)
}

/// `mm:ss`, o `h:mm:ss` desde una hora.
fn duration(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}
