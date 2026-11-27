//! Tipos públicos de la base de datos: errores, enums de columnas, filas y entradas.

use std::path::PathBuf;

use rusqlite::ErrorCode;

/// Errores de la base de datos.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// Fallo de SQLite (incluye CHECK, claves foráneas y los triggers "solo añadir").
    #[error("error de SQLite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// La base tiene un `user_version` que no conocemos; no se toca.
    #[error("versión de esquema desconocida: {0}")]
    UnknownVersion(i64),
    /// No se pudo crear o comprobar el archivo (p. ej., falta el directorio padre).
    #[error("no se pudo crear o comprobar {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// La ruta no es absoluta. Se rechaza antes de tocar el disco.
    #[error("la ruta de la base de datos debe ser absoluta: {}", path.display())]
    RelativePath { path: PathBuf },
    /// El archivo ya existía pero no es un archivo normal privado. No se corrige en silencio.
    #[error(
        "{} no es seguro para la base de datos ({reason}): debe ser un archivo normal sin acceso de grupo ni de otros (chmod 600)",
        path.display()
    )]
    InsecureFile { path: PathBuf, reason: String },
    /// SQLite no aceptó un ajuste del que depende la seguridad o la integridad de los datos.
    #[error("SQLite no aceptó `{setting}` (quedó en «{value}»)")]
    SettingRejected {
        setting: &'static str,
        value: String,
    },
    /// Una fila de `actions` que no puede ocurrir (p. ej. ejecutada sin aprobar); no se guarda.
    #[error("fila de acciones imposible: {0}")]
    ImpossibleAction(&'static str),
    /// La hora local de un aviso no existe o no es válida (formato que SQLite no entiende, día
    /// inexistente o hueco del cambio de hora): no se guarda.
    #[error("la hora local del aviso no existe o no es válida")]
    InvalidReminder,
}

impl DbError {
    /// Otra conexión (el demonio) tenía la BD bloqueada más que el `busy_timeout` de 2 s: se
    /// puede reintentar.
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            DbError::Sqlite(rusqlite::Error::SqliteFailure(f, _)) if f.code == ErrorCode::DatabaseBusy
        )
    }

    /// El autorizador de la escritora de notas (CC-12.4) negó la sentencia: no se reintenta.
    pub fn is_denied(&self) -> bool {
        matches!(
            self,
            DbError::Sqlite(rusqlite::Error::SqliteFailure(f, _))
                if f.code == ErrorCode::AuthorizationForStatementDenied
        )
    }
}

/// Por qué falló una escritura de notas, para el editor de la ventana: así `dayana-ui` decide el
/// aviso sin depender de `rusqlite`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteFailure {
    /// La BD estuvo bloqueada más de 2 s: se puede reintentar.
    Busy,
    /// La hora local del aviso no existe o no es válida.
    InvalidReminder,
    /// El autorizador negó una escritura fuera de `notes` (CC-12.4).
    Denied,
    /// Cualquier otro fallo, con su texto.
    Other(String),
}

impl From<&DbError> for NoteFailure {
    fn from(e: &DbError) -> NoteFailure {
        match e {
            _ if e.is_busy() => NoteFailure::Busy,
            _ if e.is_denied() => NoteFailure::Denied,
            DbError::InvalidReminder => NoteFailure::InvalidReminder,
            other => NoteFailure::Other(other.to_string()),
        }
    }
}

/// Canal de una sesión. Enum y no texto: el CHECK de SQL y el tipo no pueden divergir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Voice,
    Text,
    MeetSummary,
    /// Petición de resumen al compactar (F1-U07); la historia la oculta por canal.
    Compaction,
}

impl Channel {
    pub(super) fn as_sql(self) -> &'static str {
        match self {
            Channel::Voice => "voice",
            Channel::Text => "text",
            Channel::MeetSummary => "meet_summary",
            Channel::Compaction => "compaction",
        }
    }
}

/// Resultado de una acción en `actions.outcome`. Enum y no texto, igual que `Channel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Error,
    Cancelled,
    NotExecuted,
    AuthCancelled,
}

impl Outcome {
    /// Valor guardado; coincide con el `CHECK` de `actions.outcome`.
    pub fn as_sql(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Error => "error",
            Outcome::Cancelled => "cancelada",
            Outcome::NotExecuted => "no_ejecutada",
            Outcome::AuthCancelled => "auth_cancelada",
        }
    }
}

/// De dónde viene una nota, en `notes.source`. Enum y no texto, igual que `Channel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteSource {
    Voice,
    Window,
    Meet,
}

impl NoteSource {
    /// Valor guardado; coincide con el `CHECK` de `notes.source`.
    pub fn as_sql(self) -> &'static str {
        match self {
            NoteSource::Voice => "voice",
            NoteSource::Window => "window",
            NoteSource::Meet => "meet",
        }
    }
}

/// Quién contestó la aprobación; se guarda en `actions.approved_by`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovedBy {
    Voice,
    Island,
    Window,
    SudoWindow,
}

impl ApprovedBy {
    pub fn as_sql(self) -> &'static str {
        match self {
            ApprovedBy::Voice => "voice",
            ApprovedBy::Island => "island",
            ApprovedBy::Window => "window",
            ApprovedBy::SudoWindow => "sudo_window",
        }
    }
}

/// Estado de la aprobación en `actions.approval`; `approved_by` sale de `Approved`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    NotRequired,
    Approved(ApprovedBy),
    Rejected,
    Expired,
    Cancelled,
}

impl Approval {
    /// Valor guardado; coincide con el `CHECK` de `actions.approval`.
    pub fn as_sql(self) -> &'static str {
        match self {
            Approval::NotRequired => "no_requerida",
            Approval::Approved(_) => "aprobada",
            Approval::Rejected => "rechazada",
            Approval::Expired => "caducada",
            Approval::Cancelled => "cancelada",
        }
    }
}

/// Una fila nueva de `actions` (RF-08.3). `risk` ya viene en texto: `Risk::as_log()`, o
/// `sin_clasificar` si se paró antes de clasificarla.
#[derive(Debug, Clone, Copy)]
pub struct NewAction<'a> {
    pub ts: &'a str,
    pub session_id: Option<i64>,
    pub tool: &'a str,
    pub summary: &'a str,
    pub detail_json: Option<&'a str>,
    pub risk: &'a str,
    /// El riesgo pedía aprobación (un `Confirm`). Es lo que mira [`Db::insert_action`], no el texto
    /// de `risk` (G2 de F2, TD N3).
    pub needs_approval: bool,
    pub approval: Approval,
    pub outcome: Outcome,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<i64>,
}

/// Un turno guardado, tal como lo lee `Db::last_turns`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTurn {
    pub session_id: i64,
    pub seq: i64,
    pub role: String,
    pub parts_json: String,
}

/// Un turno leído para retomar una sesión (`Db::session_for_resume`, ADR-59 de PN.5): como
/// [`StoredTurn`] más el nativo y sin `session_id` (todos son de la misma sesión).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeTurn {
    pub seq: i64,
    pub role: String,
    pub parts_json: String,
    /// Formato nativo del proveedor que lo produjo, todo o nada (el esquema lo exige).
    pub native_provider: Option<String>,
    pub native_model: Option<String>,
    pub native_json: Option<String>,
}

/// La sesión y sus turnos para retomarla (`Db::session_for_resume`, ADR-59 de PN.5). El tope de
/// 1 MiB (CC-01) se comprueba antes, con [`Db::resume_bytes`], sin leer los turnos en memoria
/// (R-122).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeRows {
    pub session_id: i64,
    pub started_at: String,
    /// `text`, `voice`, `meet_summary` o `compaction` (la cabeza ya se filtró por canal).
    pub channel: String,
    pub system_prompt: String,
    pub tools_json: String,
    pub turns: Vec<ResumeTurn>,
}

/// Quién habla en un turno que se muestra; los turnos `tool` no se muestran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShownRole {
    User,
    Assistant,
}

impl ShownRole {
    /// El mismo texto que `turns.role`.
    pub fn as_str(self) -> &'static str {
        match self {
            ShownRole::User => "user",
            ShownRole::Assistant => "assistant",
        }
    }
}

/// Una sesión en el Historial de la ventana (F4-U06, RF-06.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub id: i64,
    /// `started_at` tal cual: ya se guarda en hora local (`Db::local_now`, `AAAA-MM-DD HH:MM`).
    pub started_local: String,
    /// `voice`, `text` o `meet_summary` (las `compaction` no salen).
    pub channel: String,
    /// La sesión que esta resume y continúa, si la hay.
    pub compacted_from: Option<i64>,
    /// La primera línea del primer turno `user`; vacía si no tiene texto que mostrar.
    pub preview: String,
}

/// Una fila del Registro de la ventana (F4-U06, RF-08.3), con los valores tal como se guardan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRow {
    /// `ts` tal cual: ya se guarda en hora local (`AAAA-MM-DD HH:MM`).
    pub ts_local: String,
    pub tool: String,
    pub summary: String,
    pub risk: String,
    /// Uno de los de [`Approval::as_sql`].
    pub approval: String,
    /// Uno de los de [`ApprovedBy::as_sql`], si se aprobó.
    pub approved_by: Option<String>,
    /// Uno de los de [`Outcome::as_sql`].
    pub outcome: String,
    pub exit_code: Option<i64>,
}

/// Una lista con tope: las primeras filas y si quedaron más fuera (como [`NotePage`]). Siempre
/// `rows.len() <= tope`; si `more`, son exactamente el tope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub rows: Vec<T>,
    pub more: bool,
}

impl<T> Page<T> {
    /// De `rows` pedidas con una de más: si llegó esa, hay más.
    pub(super) fn cut(mut rows: Vec<T>, shown: i64) -> Page<T> {
        // Los topes son constantes pequeñas y positivas: siempre caben en `usize`.
        let shown = usize::try_from(shown).unwrap_or(usize::MAX);
        let more = rows.len() > shown;
        rows.truncate(shown);
        Page { rows, more }
    }
}

/// Sesiones que da `history_sessions` como mucho.
pub const HISTORY_SHOWN: i64 = 200;
/// Acciones que da `recent_actions` como mucho.
pub const ACTIONS_SHOWN: i64 = 500;

/// Un turno tal como lo muestra la ventana (F4-U05a, RF-06.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownTurn {
    pub role: ShownRole,
    /// `created_at` tal cual: ya se guarda en hora local (`Db::local_now`, `AAAA-MM-DD HH:MM`).
    pub at_local: String,
    /// Las partes `text`, en orden y unidas con `\n`; vacío si no hay ninguna.
    pub text: String,
    /// Las llamadas a herramientas, en orden, con lo que dicen que hicieron (AR-09b).
    pub calls: Vec<ShownTool>,
    /// Partes que no se pueden mostrar: de tipo desconocido, mal formadas, un `text` que no es
    /// texto o un `tool_call` sin nombre.
    pub skipped: usize,
}

impl ShownTurn {
    /// Los nombres de las herramientas llamadas, en orden.
    #[must_use]
    pub fn tools(&self) -> Vec<&str> {
        self.calls.iter().map(|c| c.name.as_str()).collect()
    }
}

/// Una llamada a una herramienta tal como la pinta la Conversación (AR-09b): el nombre y los
/// pocos argumentos que dicen **qué** hizo. Nunca el contenido (`body`, `content`, `command`):
/// la consulta ni siquiera los lee. Son texto del modelo sin sanear; quien los pinta los sanea.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShownTool {
    pub name: String,
    pub action: Option<String>,
    pub path: Option<String>,
    pub dest: Option<String>,
    /// El argumento `name` (una app, una red, un dispositivo, un archivo de Drive).
    pub target_name: Option<String>,
    pub query: Option<String>,
    pub folder: Option<String>,
    pub url: Option<String>,
    pub email: Option<String>,
    pub title: Option<String>,
    pub from: Option<String>,
    /// `to`: el primer destinatario si es una lista, o el texto (Calendar).
    pub to: Option<String>,
    /// Cuántos destinatarios hay en `to` además del primero.
    pub to_more: i64,
    pub value: Option<String>,
    /// Cómo acabó, según el `tool_result` con su `call_id` en un turno `tool` posterior:
    /// `Some(true)` bien, `Some(false)` error o rechazo, `None` sin resultado (turno cortado).
    pub ok: Option<bool>,
}

/// Una nota nueva (F2-U18). `created_at` es la hora local del turno y `remind_local`, la hora local
/// `AAAA-MM-DD HH:MM` del aviso: se guarda en UTC (`…Z`) en `notes.remind_at`.
#[derive(Debug, Clone, Copy)]
pub struct NewNote<'a> {
    pub created_at: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub remind_local: Option<&'a str>,
    pub source: NoteSource,
    pub about_user: bool,
}

/// Una nota leída de la base; `remind_local` ya vuelve a la hora local `AAAA-MM-DD HH:MM`, calculada
/// con la zona horaria actual del equipo: si cambia la zona, cambia la hora mostrada, no el instante.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredNote {
    pub id: i64,
    pub created_at: String,
    pub title: String,
    pub body: String,
    pub remind_local: Option<String>,
    pub about_user: bool,
}

/// Notas que dan `list_notes` y `search_notes` como mucho.
pub const NOTES_SHOWN: usize = 20;
/// Notas que da `window_notes` como mucho.
pub const NOTES_WINDOW_SHOWN: i64 = 500;
/// Las que piden: una de más, que si llega dice que hay más.
pub(super) const NOTES_ASKED: i64 = NOTES_SHOWN as i64 + 1;

/// Lo que da una consulta de notas con tope: las [`NOTES_SHOWN`] primeras y si quedaron más fuera
/// (G2 de F2, SF M2): sin la señal, el modelo diría que no hay más. Siempre
/// `notes.len() <= NOTES_SHOWN`; si `more`, son exactamente `NOTES_SHOWN`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotePage {
    pub notes: Vec<StoredNote>,
    pub more: bool,
}

/// Formato nativo del proveedor que produjo un turno; se reenvía sin cambios a ese mismo
/// proveedor (CLAUDE.md §9). Todo o nada: el esquema rechaza tenerlo a medias.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeTurn<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub json: &'a str,
}
