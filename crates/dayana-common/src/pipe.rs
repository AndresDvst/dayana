//! Contrato de la tubería de Windows entre el demonio y la ventana o la isla (W-05, RNF-04, ADR-65).
//!
//! Un JSON por línea. Todo lo que llega por la tubería es hostil: las líneas se leen con tope, los
//! campos desconocidos son un error y ningún error repite lo recibido (puede llevar el *nonce*).
//! Es código puro: corre igual en Linux y en Windows.

use std::fmt;
use std::io::{self, BufRead};

use serde::{Deserialize, Serialize};

use crate::callers::{ApprovalId, CallerClass};
use crate::dbus_api::ApprovalWire;

/// Tope de una línea de la tubería: 1 MiB.
pub const MAX_LINE: usize = 1024 * 1024;

/// El nombre de la tubería del demonio para el usuario `sid`: `\\.\pipe\dayana-<SID>` (ADR-65). Lo usan
/// el demonio, para crearla, y la ventana, para abrirla: un solo sitio.
#[must_use]
pub fn pipe_name(sid: &str) -> String {
    format!(r"\\.\pipe\dayana-{sid}")
}

/// Lee una línea sin su `\n`. `Ok(None)` si el lector termina limpio; `InvalidData` si pasa de `max`
/// bytes (sin sacar del lector más de `max + 1`); `UnexpectedEof` si el fin llega a media línea.
pub fn read_bounded_line<R: BufRead>(reader: &mut R, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(io::ErrorKind::UnexpectedEof.into())
            };
        }
        let newline = buf.iter().position(|b| *b == b'\n');
        // Nunca se toma más de lo que falta para `max + 1`: ese byte de más basta para saber que sobra.
        let take = newline.unwrap_or(buf.len()).min(max + 1 - line.len());
        line.extend_from_slice(&buf[..take]);
        let found = newline == Some(take);
        reader.consume(take + usize::from(found));
        if line.len() > max {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "línea demasiado larga",
            ));
        }
        if found {
            return Ok(Some(line));
        }
    }
}

/// Un mensaje que no se pudo leer o escribir. No lleva nada de la línea: serde_json repite valores.
#[derive(Debug, thiserror::Error)]
pub enum PipeError {
    #[error("mensaje de la tubería no válido")]
    Invalid,
    #[error("no se pudo codificar el mensaje de la tubería")]
    Encode,
}

/// `nonce` y `digest`: 64 dígitos hexadecimales en el cable, `[u8; 32]` en memoria.
mod hex32 {
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        let hex: String = value.iter().map(|b| format!("{b:02x}")).collect();
        s.serialize_str(&hex)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let text = String::deserialize(d)?;
        // Solo ASCII hexadecimal: así cada par se puede cortar por bytes sin partir un carácter.
        if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(D::Error::custom("hex no válido"));
        }
        let mut out = [0u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            let digits = text
                .get(2 * i..2 * i + 2)
                .ok_or_else(|| D::Error::custom("hex no válido"))?;
            *byte = u8::from_str_radix(digits, 16).map_err(D::Error::custom)?;
        }
        Ok(out)
    }
}

/// Primer mensaje del cliente.
// `PartialEq` se queda: las pruebas de integración (otro crate, sin `cfg(test)` de esta biblioteca) lo
// comparan con `assert_eq!`. El nonce se canjea con `ct_eq`, no con esto.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Opening {
    /// El *nonce* que el demonio dio al hijo que lanzó; se manda una sola vez.
    Hello {
        #[serde(with = "hex32")]
        nonce: [u8; 32],
    },
    /// Pide al demonio que lance la ventana. No da ningún rol.
    OpenWindow,
}

// A mano: el `Debug` derivado mostraría el *nonce*.
impl fmt::Debug for Opening {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hello { .. } => f.write_str("Hello { .. }"),
            Self::OpenWindow => f.write_str("OpenWindow"),
        }
    }
}

/// Una llamada del cliente tras un `Hello` válido; el servidor la contesta con un `Reply` del mismo `id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub id: u64,
    pub call: CallKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum CallKind {
    SendText {
        text: String,
        /// Retomar la sesión `id` (> 0) dentro de la vieja, como `resume` de `Send` en Linux (#117, T8).
        /// Solo la ventana. Sin él no se escribe la clave: un demonio viejo (`deny_unknown_fields`) la rechazaría.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<i64>,
    },
    /// `digest`: el de lo que la ventana mostró (`ui_text::shown_digest`); sin él no hay aprobación.
    Approve {
        approval: u64,
        #[serde(with = "hex32")]
        digest: [u8; 32],
    },
    Reject {
        approval: u64,
    },
    Cancel,
    /// Tras un Guardar de Ajustes: el demonio relee SOLO `[ui]` de su `config.toml` y manda el acento y
    /// la posición nuevos (W-11b). Sin argumentos. Solo la clase `Window`.
    ReloadUi,
    /// Tras un Guardar de Ajustes que cambió algo más que `[ui]`: el demonio valida `config.toml` y
    /// los secretos, comprueba que no está ocupado y se reinicia (#117, T9; paridad con `ReloadConfig`
    /// de D-Bus). Sin argumentos. Solo la clase `Window`.
    ReloadConfig,
    /// Empieza a transcribir la reunión de la app del proceso `pid` (RF-06.5, RF-07.13). Solo la isla.
    /// El demonio no se fía del PID: lo comprueba contra las ventanas visibles en ese momento.
    StartMeet {
        pid: u32,
    },
    /// Termina la reunión. Solo la isla.
    StopMeet,
}

/// Del servidor al cliente.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum ServerMsg {
    Reply {
        id: u64,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Prop(Prop),
    Message {
        role: Role,
        text: String,
    },
}

/// Quién habla en un `ServerMsg::Message`; en el cable, `"assistant"` o `"error"`. Un rol desconocido es
/// un mensaje no válido.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Assistant,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Prop {
    /// La aprobación pendiente; `None` si no hay.
    Approval(Option<ApprovalWire>),
    /// El estado de Dayana, con el texto de `WireState` (el mismo que la propiedad `State` de D-Bus).
    /// Solo lo reciben la ventana y la isla. Un valor que no es de esta versión llega igual, como texto.
    State(String),
    /// `[ui] accent` (`system` o `#RRGGBB`), con el texto de `Accent::as_config_str`. Solo la ventana y la isla.
    Accent(String),
    /// `[ui] island_position` (RF-06.12), con el texto de `IslandPosition::as_str`. Solo la ventana y la isla.
    IslandPosition(String),
    /// En qué está Meet (RF-06.5, RF-07.13). Solo la isla.
    Meet(MeetProp),
}

/// Meet, tal como lo ve la isla.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeetProp {
    /// El texto de `MeetWire`; un valor de otra versión llega igual.
    pub state: String,
    /// Inicio de la reunión, en segundos desde 1970; 0 sin reunión.
    pub started_at: u64,
    /// Trozos aún sin transcribir.
    pub pending: u32,
    /// Lo que la isla tiene que enseñar mientras dure (se graba todo el sonido del equipo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

fn parse<'a, T: Deserialize<'a>>(line: &'a [u8]) -> Result<T, PipeError> {
    serde_json::from_slice(line).map_err(|_| PipeError::Invalid)
}

/// La línea, sin el `\n`.
pub fn parse_opening(line: &[u8]) -> Result<Opening, PipeError> {
    parse(line)
}

/// La línea, sin el `\n`.
pub fn parse_call(line: &[u8]) -> Result<Call, PipeError> {
    parse(line)
}

/// La línea, sin el `\n`.
pub fn parse_server_msg(line: &[u8]) -> Result<ServerMsg, PipeError> {
    parse(line)
}

/// El JSON y un único `\n` al final (serde_json escapa los saltos de línea de dentro).
pub fn encode_line<T: Serialize>(msg: &T) -> Result<Vec<u8>, PipeError> {
    let mut line = serde_json::to_vec(msg).map_err(|_| PipeError::Encode)?;
    line.push(b'\n');
    Ok(line)
}

/// El rol que el demonio ató a un *nonce* al emitirlo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NonceRole {
    Window,
    Island,
    SudoWindow(ApprovalId),
}

/// Qué puede hacer un cliente de la tubería (el exe ya está comprobado: sin él no se llega aquí).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    OpenWindowOnly,
    Class(CallerClass),
}

/// Sin *nonce*: solo `OpenWindow`. Con *nonce*, la clase del rol. Nunca `Terminal`: por la tubería no
/// hay forma de serlo.
#[must_use]
pub fn classify_pipe_client(nonce: Option<NonceRole>) -> Access {
    match nonce {
        None => Access::OpenWindowOnly,
        Some(NonceRole::Window) => Access::Class(CallerClass::Window),
        Some(NonceRole::Island) => Access::Class(CallerClass::Island),
        Some(NonceRole::SudoWindow(id)) => Access::Class(CallerClass::SudoWindow(id)),
    }
}
