//! Base de datos SQLite de Dayana: sesiones, turnos (solo añadir), notas y registro de acciones.
//! Esquema en `schema.sql` (docs/arquitectura.md §9). Versionado con `PRAGMA user_version`.

use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};

/// Versión del esquema que crea y entiende esta compilación.
pub const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = include_str!("schema.sql");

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
}

/// Por qué falló una escritura de notas, para el editor de la ventana: así `dayana-ui` decide el
/// aviso sin depender de `rusqlite`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteFailure {
    /// La BD estuvo bloqueada más de 2 s: se puede reintentar.
    Busy,
    /// La hora local del aviso no existe o no es válida.
    InvalidReminder,
    /// Cualquier otro fallo, con su texto.
    Other(String),
}

impl From<&DbError> for NoteFailure {
    fn from(e: &DbError) -> NoteFailure {
        match e {
            _ if e.is_busy() => NoteFailure::Busy,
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
    fn as_sql(self) -> &'static str {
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

/// `kind` de la parte `p` (una fila de `json_each(parts_json)`): `text`, `tool` o `skip` (de tipo
/// desconocido o mal formada), o NULL si el turno no tiene partes (`p.type` NULL, por el `LEFT
/// JOIN`). Las guardas de `p.type` van antes de `->>`, que falla sobre lo que no es objeto.
macro_rules! part_kind {
    () => {
        "CASE
             WHEN p.type IS NULL THEN NULL
             WHEN p.type IS NOT 'object' THEN 'skip'
             ELSE CASE p.value ->> '$.type'
                 WHEN 'text' THEN
                     CASE json_type(p.value, '$.data') WHEN 'text' THEN 'text' ELSE 'skip' END
                 WHEN 'tool_call' THEN
                     CASE json_type(p.value, '$.data.name') WHEN 'text' THEN 'tool' ELSE 'skip' END
                 ELSE 'skip'
             END
         END"
    };
}

/// El texto de la parte `p` si es `text` y el nombre si es `tool`; solo se lee cuando
/// [`part_kind!`] no es `skip`. Las dos necesitan el alias `p` de `json_each(…) p` en la consulta.
macro_rules! part_value {
    () => {
        "CASE WHEN p.type = 'object' THEN
             CASE p.value ->> '$.type'
                 WHEN 'text' THEN p.value ->> '$.data'
                 WHEN 'tool_call' THEN p.value ->> '$.data.name'
             END
         END"
    };
}

/// Una sesión en el Historial de la ventana (F4-U06, RF-06.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub id: i64,
    /// `started_at` en hora local, `AAAA-MM-DD HH:MM:SS`.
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
    /// `ts` en hora local.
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
    fn cut(mut rows: Vec<T>, shown: i64) -> Page<T> {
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
    /// `created_at` en hora local, `AAAA-MM-DD HH:MM:SS`.
    pub at_local: String,
    /// Las partes `text`, en orden y unidas con `\n`; vacío si no hay ninguna.
    pub text: String,
    /// Los nombres de las herramientas llamadas, en orden.
    pub tools: Vec<String>,
    /// Partes que no se pueden mostrar: de tipo desconocido, mal formadas, un `text` que no es
    /// texto o un `tool_call` sin nombre.
    pub skipped: usize,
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
const NOTES_ASKED: i64 = NOTES_SHOWN as i64 + 1;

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

/// Conexión abierta a la base de datos de Dayana.
#[derive(Debug)]
pub struct Db {
    conn: Connection,
}

impl Db {
    /// Abre o crea la base en `path` (el directorio padre debe existir).
    /// Activa WAL, `busy_timeout = 2000`, claves foráneas y el modo defensivo; crea el esquema
    /// si `user_version` es 0.
    pub fn open(path: &Path) -> Result<Db, DbError> {
        // Solo absolutas: el SQLite empaquetado se compila con SQLITE_USE_URI y trataría como URI
        // cualquier nombre que empiece por `file:`, aunque no se pase SQLITE_OPEN_URI.
        if !path.is_absolute() {
            return Err(DbError::RelativePath {
                path: path.to_path_buf(),
            });
        }
        prepare_file(path)?;
        // Sin CREATE: el archivo ya lo creó `prepare_file` con modo 600. `NOFOLLOW`: un enlace
        // puesto tras la comprobación no se sigue.
        let mut conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        configure(&conn)?;
        // Antes de activar WAL (que reescribe la cabecera): una versión desconocida no se toca.
        let version = user_version(&conn)?;
        let mode: String =
            conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))?;
        // shortcut: rama sin prueba (WAL solo falla sin memoria compartida, p. ej. en NFS), probarla si se añade un VFS de pruebas.
        if mode != "wal" {
            return Err(DbError::SettingRejected {
                setting: "journal_mode",
                value: mode,
            });
        }
        if version == 0 {
            // shortcut: la relectura en IMMEDIATE protege la carrera de dos procesos que crean la BD a la vez y no se prueba; probarla si la ventana llega a crearla.
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if user_version(&tx)? == 0 {
                tx.execute_batch(SCHEMA)?;
                tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            }
            tx.commit()?;
        }
        Ok(Db { conn })
    }

    /// Abre la base que ya creó el demonio, para la ventana (F4-U05a). No crea nada: ni el archivo
    /// ni el esquema. Exige lo mismo que [`Db::open`] al archivo y a los ajustes, y solo acepta
    /// [`SCHEMA_VERSION`]: una base vacía (versión 0) u otra versión no se tocan.
    pub fn open_existing(path: &Path) -> Result<Db, DbError> {
        Db::open_checked(path, true)
    }

    /// Como [`Db::open_existing`], pero puede escribir: solo para la página de Notas (F4-U07),
    /// que escribe en `IMMEDIATE`. Las demás páginas leen por la conexión de solo lectura.
    pub fn open_notes_writer(path: &Path) -> Result<Db, DbError> {
        Db::open_checked(path, false)
    }

    /// Abre sin crear nada, con las comprobaciones del archivo y los ajustes de `open`, y solo con
    /// [`SCHEMA_VERSION`]. Con `read_only`, SQLite rechaza cualquier escritura (`query_only`).
    fn open_checked(path: &Path, read_only: bool) -> Result<Db, DbError> {
        // Mismo motivo que en `open`: una ruta `file:` sería una URI.
        if !path.is_absolute() {
            return Err(DbError::RelativePath {
                path: path.to_path_buf(),
            });
        }
        check_private_file(path)?;
        // Sin `SQLITE_OPEN_CREATE`: si el archivo desaparece entre medias, falla en vez de crearlo.
        // `NOFOLLOW`: un enlace puesto tras la comprobación tampoco se sigue.
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        configure(&conn)?;
        if read_only {
            conn.pragma_update(None, "query_only", "ON")?;
            let query_only: i64 = conn.pragma_query_value(None, "query_only", |r| r.get(0))?;
            if query_only != 1 {
                return Err(DbError::SettingRejected {
                    setting: "query_only",
                    value: query_only.to_string(),
                });
            }
        }
        match conn.pragma_query_value(None, "user_version", |r| r.get(0))? {
            SCHEMA_VERSION => Ok(Db { conn }),
            v => Err(DbError::UnknownVersion(v)),
        }
    }

    /// La conversación más reciente de texto o de voz (D-16); `None` si no hay ninguna. Las de
    /// compactación y los resúmenes de Meet no son conversaciones.
    pub fn latest_session(&self) -> Result<Option<i64>, DbError> {
        // `ORDER BY id DESC LIMIT 1` y no `MAX(id)`: baja por la clave primaria y para en la primera.
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM sessions WHERE channel IN ('text', 'voice') ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Los turnos `user` y `assistant` de la sesión, por `seq`, como los muestra la ventana; los
    /// `tool` no salen. Vacío si la sesión no existe o no tiene turnos. Una parte que no se puede
    /// mostrar no tumba la lectura: se salta y se cuenta en `skipped`.
    pub fn conversation_turns(&self, session_id: i64) -> Result<Vec<ShownTurn>, DbError> {
        // Una fila por parte, en el orden del arreglo, o una con `kind` NULL si el turno no tiene
        // partes (`p.type` NULL).
        let mut st = self.conn.prepare(concat!(
            "SELECT
                 t.id,
                 t.role = 'user',
                 datetime(t.created_at, 'localtime'),
                 ",
            part_kind!(),
            ",
                 ",
            part_value!(),
            "
             FROM turns t
             LEFT JOIN json_each(t.parts_json) p
             WHERE t.session_id = ?1 AND t.role IN ('user', 'assistant')
             ORDER BY t.seq, p.key"
        ))?;
        let mut rows = st.query([session_id])?;
        let mut shown: Vec<ShownTurn> = Vec::new();
        let mut last_id = None;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            if last_id != Some(id) {
                last_id = Some(id);
                // El `WHERE` solo deja `user` y `assistant`.
                let role = if r.get(1)? {
                    ShownRole::User
                } else {
                    ShownRole::Assistant
                };
                shown.push(ShownTurn {
                    role,
                    at_local: r.get(2)?,
                    text: String::new(),
                    tools: Vec::new(),
                    skipped: 0,
                });
            }
            let Some(turn) = shown.last_mut() else {
                continue;
            };
            match r.get::<_, Option<String>>(3)?.as_deref() {
                None => {}
                Some("text") => {
                    if !turn.text.is_empty() {
                        turn.text.push('\n');
                    }
                    turn.text.push_str(&r.get::<_, String>(4)?);
                }
                Some("tool") => turn.tools.push(r.get(4)?),
                Some(_) => turn.skipped += 1,
            }
        }
        Ok(shown)
    }

    /// Las [`HISTORY_SHOWN`] sesiones más recientes con algún turno, sin las de compactación, de
    /// la más nueva a la más vieja. Ver [`Db::history_page`], que además dice si hay más.
    pub fn history_sessions(&self) -> Result<Vec<SessionRow>, DbError> {
        self.history_rows(HISTORY_SHOWN)
    }

    /// Como [`Db::history_sessions`], y si quedaron sesiones más antiguas fuera del tope.
    pub fn history_page(&self) -> Result<Page<SessionRow>, DbError> {
        Ok(Page::cut(
            self.history_rows(HISTORY_SHOWN + 1)?,
            HISTORY_SHOWN,
        ))
    }

    /// La vista previa es la primera línea no vacía del texto del primer turno `user` (sus
    /// partes `text` unidas con `\n`, en orden; las partes raras se saltan).
    fn history_rows(&self, limit: i64) -> Result<Vec<SessionRow>, DbError> {
        let mut st = self.conn.prepare(concat!(
            "SELECT
                 s.id,
                 COALESCE(datetime(s.started_at, 'localtime'), s.started_at),
                 s.channel,
                 s.compacted_from,
                 COALESCE((
                     SELECT group_concat(",
            part_value!(),
            ", char(10) ORDER BY p.key)
                     FROM turns t, json_each(t.parts_json) p
                     WHERE t.session_id = s.id AND t.role = 'user'
                       AND t.seq = (SELECT MIN(seq) FROM turns
                                    WHERE session_id = s.id AND role = 'user')
                       AND ",
            part_kind!(),
            " = 'text'
                 ), '')
             FROM sessions s
             WHERE s.channel != 'compaction'
               AND EXISTS (SELECT 1 FROM turns WHERE session_id = s.id)
             ORDER BY s.id DESC
             LIMIT ?1"
        ))?;
        let rows = st.query_map([limit], |r| {
            let text: String = r.get(4)?;
            Ok(SessionRow {
                id: r.get(0)?,
                started_local: r.get(1)?,
                channel: r.get(2)?,
                compacted_from: r.get(3)?,
                // Sin ninguna línea con texto, la vista previa queda vacía.
                preview: text
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("")
                    .to_owned(),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Las [`ACTIONS_SHOWN`] acciones más recientes, de la más nueva a la más vieja. Con
    /// `only_critical`, solo las que pedían aprobación (`approval != 'no_requerida'`), filtradas
    /// antes del tope: las no críticas no tapan a las críticas. Ver [`Db::actions_page`].
    pub fn recent_actions(&self, only_critical: bool) -> Result<Vec<ActionRow>, DbError> {
        self.action_rows(only_critical, ACTIONS_SHOWN)
    }

    /// Como [`Db::recent_actions`], y si quedaron acciones más antiguas fuera del tope.
    pub fn actions_page(&self, only_critical: bool) -> Result<Page<ActionRow>, DbError> {
        Ok(Page::cut(
            self.action_rows(only_critical, ACTIONS_SHOWN + 1)?,
            ACTIONS_SHOWN,
        ))
    }

    fn action_rows(&self, only_critical: bool, limit: i64) -> Result<Vec<ActionRow>, DbError> {
        let mut st = self.conn.prepare(
            "SELECT COALESCE(datetime(ts, 'localtime'), ts), tool, summary, risk, approval,
                    approved_by, outcome, exit_code
             FROM actions
             WHERE NOT ?1 OR approval != 'no_requerida'
             ORDER BY id DESC
             LIMIT ?2",
        )?;
        let rows = st.query_map(params![only_critical, limit], |r| {
            Ok(ActionRow {
                ts_local: r.get(0)?,
                tool: r.get(1)?,
                summary: r.get(2)?,
                risk: r.get(3)?,
                approval: r.get(4)?,
                approved_by: r.get(5)?,
                outcome: r.get(6)?,
                exit_code: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Hora local `AAAA-MM-DD HH:MM` (la zona horaria sale de SQLite, sin otra dependencia).
    pub fn local_now(&self) -> Result<String, DbError> {
        Ok(self.conn.query_row(
            "SELECT strftime('%Y-%m-%d %H:%M','now','localtime')",
            [],
            |r| r.get(0),
        )?)
    }

    /// Hora UTC `AAAA-MM-DDTHH:MM:SSZ`, el formato de `notes.remind_at` (de SQLite, como `local_now`).
    pub fn utc_now(&self) -> Result<String, DbError> {
        Ok(self
            .conn
            .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ','now')", [], |r| {
                r.get(0)
            })?)
    }

    /// Inserta una sesión y devuelve su id.
    pub fn insert_session(
        &self,
        started_at: &str,
        channel: Channel,
        system_prompt: &str,
        tools_json: &str,
        compacted_from: Option<i64>,
    ) -> Result<i64, DbError> {
        self.conn.execute(
            "INSERT INTO sessions(started_at, channel, system_prompt, tools_json, compacted_from) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                started_at,
                channel.as_sql(),
                system_prompt,
                tools_json,
                compacted_from
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Turnos de la sesión más reciente de `channel`, desde su último turno que no es `tool` hasta el
    /// final, por `seq`; vacío si no hay sesión o no tiene turnos.
    pub fn last_turns(&self, channel: Channel) -> Result<Vec<StoredTurn>, DbError> {
        let mut st = self.conn.prepare(
            "WITH s AS (SELECT MAX(id) AS id FROM sessions WHERE channel = ?1) \
             SELECT session_id, seq, role, parts_json FROM turns \
             WHERE session_id = (SELECT id FROM s) AND seq >= (SELECT MAX(seq) FROM turns \
             WHERE session_id = (SELECT id FROM s) AND role != 'tool') \
             ORDER BY seq",
        )?;
        let rows = st.query_map([channel.as_sql()], |r| {
            Ok(StoredTurn {
                session_id: r.get(0)?,
                seq: r.get(1)?,
                role: r.get(2)?,
                parts_json: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Añade una fila a `actions` (solo añadir) y devuelve su id. Rechaza, sin tocar el esquema, lo
    /// que no puede ocurrir: algo ejecutado (`ok`, `error`, `cancelada`) sin `no_requerida` ni
    /// `aprobada`, algo crítico (`needs_approval`) que llegó a ejecutarse con `no_requerida` (G2 de
    /// F2, TD M4 y N3) o un `exit_code` sin ejecución.
    pub fn insert_action(&self, a: &NewAction<'_>) -> Result<i64, DbError> {
        let ran = match a.outcome {
            Outcome::Ok | Outcome::Error | Outcome::Cancelled => true,
            Outcome::NotExecuted | Outcome::AuthCancelled => false,
        };
        // Un `error` sin código ni duración es un fallo al preparar (un disco ilegible), antes de
        // preguntar ni ejecutar nada: con `no_requerida` es una fila posible aunque sea crítica.
        let launched = match a.outcome {
            Outcome::Ok | Outcome::Cancelled => true,
            Outcome::Error => a.exit_code.is_some() || a.duration_ms.is_some(),
            Outcome::NotExecuted | Outcome::AuthCancelled => false,
        };
        let approved_by = match a.approval {
            Approval::Approved(by) => Some(by.as_sql()),
            Approval::NotRequired if launched && a.needs_approval => {
                return Err(DbError::ImpossibleAction(
                    "crítica ejecutada sin pedir aprobación",
                ));
            }
            Approval::NotRequired => None,
            Approval::Rejected | Approval::Expired | Approval::Cancelled if ran => {
                return Err(DbError::ImpossibleAction("ejecutada sin aprobación"));
            }
            Approval::Rejected | Approval::Expired | Approval::Cancelled => None,
        };
        if a.exit_code.is_some() && !ran {
            return Err(DbError::ImpossibleAction("código de salida sin ejecución"));
        }
        self.conn.execute(
            "INSERT INTO actions(ts, session_id, tool, summary, detail_json, risk, approval, \
             approved_by, outcome, exit_code, duration_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                a.ts,
                a.session_id,
                a.tool,
                a.summary,
                a.detail_json,
                a.risk,
                a.approval.as_sql(),
                approved_by,
                a.outcome.as_sql(),
                a.exit_code,
                a.duration_ms
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Añade un turno (el historial es de solo añadir) y devuelve su id.
    pub fn insert_turn(
        &self,
        session_id: i64,
        seq: i64,
        role: &str,
        parts_json: &str,
        native: Option<NativeTurn<'_>>,
        created_at: &str,
    ) -> Result<i64, DbError> {
        self.conn.execute(
            "INSERT INTO turns(session_id, seq, role, parts_json, native_provider, native_model, \
             native_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                session_id,
                seq,
                role,
                parts_json,
                native.map(|n| n.provider),
                native.map(|n| n.model),
                native.map(|n| n.json),
                created_at
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }
}

impl Db {
    /// Guarda una nota y devuelve su id. `remind_local` pasa de hora local a UTC con SQLite; si esa
    /// hora local no existe o no es válida (no vuelve a ser la misma), da `InvalidReminder` y no se
    /// guarda nada.
    pub fn insert_note(&self, n: &NewNote<'_>) -> Result<i64, DbError> {
        let remind_at = match n.remind_local {
            Some(local) => Some(self.local_to_utc(local)?),
            None => None,
        };
        // `updated_at` empieza igual que `created_at` (N4).
        self.conn.execute(
            "INSERT INTO notes(created_at, updated_at, title, body, remind_at, source, about_user) \
             VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                n.created_at,
                n.title,
                n.body,
                remind_at,
                n.source.as_sql(),
                n.about_user
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// `AAAA-MM-DDTHH:MM:SSZ` de una hora local `AAAA-MM-DD HH:MM`. La ida y vuelta rechaza lo que
    /// SQLite normaliza en silencio (el 30 de febrero pasa a marzo) y las horas que no existen por el
    /// cambio de hora (N3).
    // shortcut: la hora repetida del otoño (p. ej. 02:30 dos veces) vuelve igual con los dos instantes, así que pasa y SQLite elige uno sin avisar; preguntar cuál si un recordatorio cae en la hora repetida del otoño y el usuario lo nota.
    fn local_to_utc(&self, local: &str) -> Result<String, DbError> {
        let (utc, back): (Option<String>, Option<String>) = self.conn.query_row(
            "SELECT u, strftime('%Y-%m-%d %H:%M', u, 'localtime') \
             FROM (SELECT strftime('%Y-%m-%dT%H:%M:%SZ', ?1, 'utc') AS u)",
            params![local],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        match (utc, back) {
            (Some(utc), Some(back)) if back == local => Ok(utc),
            _ => Err(DbError::InvalidReminder),
        }
    }

    /// Las [`NOTES_SHOWN`] últimas notas, de la más nueva a la más vieja, y si hay más.
    pub fn list_notes(&self) -> Result<NotePage, DbError> {
        let notes = self.query_notes(
            "SELECT id, created_at, title, body, \
             strftime('%Y-%m-%d %H:%M', remind_at, 'localtime'), about_user \
             FROM notes ORDER BY id DESC LIMIT ?1",
            params![NOTES_ASKED],
        )?;
        Ok(page(notes))
    }

    /// Notas cuyo título o cuerpo contiene `query` (`%`, `_` y `\` valen tal cual): las
    /// [`NOTES_SHOWN`] más nuevas, y si hay más.
    // shortcut: `LIKE` solo ignora mayúsculas en ASCII («Ñ» no encuentra «ñ», «É» no encuentra «é»); usar una columna normalizada o FTS5 si el usuario busca con tildes en mayúscula.
    pub fn search_notes(&self, query: &str) -> Result<NotePage, DbError> {
        let pattern = format!("%{}%", escape_like(query));
        let notes = self.query_notes(
            r"SELECT id, created_at, title, body,
              strftime('%Y-%m-%d %H:%M', remind_at, 'localtime'), about_user
              FROM notes WHERE title LIKE ?1 ESCAPE '\' OR body LIKE ?1 ESCAPE '\'
              ORDER BY id DESC LIMIT ?2",
            params![pattern, NOTES_ASKED],
        )?;
        Ok(page(notes))
    }

    /// Solo las notas marcadas `about_user`, de la más nueva a la más vieja.
    // shortcut: como mucho 50, de sobra para el bloque de 300 tokens del prompt (N7); subirlo si ese tope crece.
    pub fn about_user_notes(&self) -> Result<Vec<StoredNote>, DbError> {
        self.query_notes(
            "SELECT id, created_at, title, body, \
             strftime('%Y-%m-%d %H:%M', remind_at, 'localtime'), about_user \
             FROM notes WHERE about_user = 1 ORDER BY id DESC LIMIT 50",
            params![],
        )
    }

    /// Las [`NOTES_WINDOW_SHOWN`] notas más recientes para la página de Notas, y si hay más.
    pub fn window_notes(&self) -> Result<Page<StoredNote>, DbError> {
        let notes = self.query_notes(
            "SELECT id, created_at, title, body, \
             strftime('%Y-%m-%d %H:%M', remind_at, 'localtime'), about_user \
             FROM notes ORDER BY id DESC LIMIT ?1",
            params![NOTES_WINDOW_SHOWN + 1],
        )?;
        Ok(Page::cut(notes, NOTES_WINDOW_SHOWN))
    }

    /// Cambia la nota `id` desde la ventana, en `IMMEDIATE`; `false` si ya no existe. Un aviso
    /// distinto (también quitarlo o ponerlo) vuelve a `reminded = 0`; el mismo no lo toca.
    /// `created_at` y `source` no cambian. Un aviso inválido da `InvalidReminder` antes de
    /// escribir nada.
    pub fn update_note(
        &self,
        id: i64,
        title: &str,
        body: &str,
        remind_local: Option<&str>,
        about_user: bool,
        updated_at: &str,
    ) -> Result<bool, DbError> {
        let remind_at = match remind_local {
            Some(local) => Some(self.local_to_utc(local)?),
            None => None,
        };
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        // En un `UPDATE`, todas las expresiones leen la fila de antes: `remind_at IS ?4` compara
        // con el aviso viejo.
        let changed = tx.execute(
            "UPDATE notes SET title = ?2, body = ?3, about_user = ?5, updated_at = ?6, \
             reminded = CASE WHEN remind_at IS ?4 THEN reminded ELSE 0 END, remind_at = ?4 \
             WHERE id = ?1",
            params![id, title, body, remind_at, about_user, updated_at],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Los recordatorios vencidos (`remind_at <= now_utc`, aún sin avisar), por orden de
    /// `remind_at` y de `id`, ya marcados `reminded = 1` en la misma transacción `IMMEDIATE`: si
    /// falla (p. ej. `Busy`), no se marca nada y el tic siguiente lo reintenta. Solo toca
    /// `reminded`, así que no pisa lo que guarde la ventana (`updated_at` sigue igual).
    // shortcut: sin índice, cada tic recorre `notes` entera; crear `ON notes(remind_at) WHERE reminded = 0` si las notas pasan de unos miles.
    pub fn take_due_reminders(&self, now_utc: &str) -> Result<Vec<(i64, String)>, DbError> {
        // Sin cerrojo de escritura (WAL): casi todos los tics no hay nada y no se toma el IMMEDIATE.
        let any: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM notes WHERE reminded = 0 AND remind_at <= ?1)",
            [now_utc],
            |r| r.get(0),
        )?;
        if !any {
            return Ok(Vec::new());
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let due = {
            let mut stmt = tx.prepare(
                "SELECT id, title FROM notes WHERE reminded = 0 AND remind_at <= ?1 \
                 ORDER BY remind_at, id",
            )?;
            let rows = stmt.query_map([now_utc], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<Result<Vec<(i64, String)>, _>>()?
        };
        // El mismo `WHERE` dentro del `IMMEDIATE`: nadie más escribe entre las dos sentencias.
        tx.execute(
            "UPDATE notes SET reminded = 1 WHERE reminded = 0 AND remind_at <= ?1",
            [now_utc],
        )?;
        tx.commit()?;
        Ok(due)
    }

    /// Borra la nota `id` desde la ventana, en `IMMEDIATE`; `false` si ya no existía.
    pub fn delete_note(&self, id: i64) -> Result<bool, DbError> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let deleted = tx.execute("DELETE FROM notes WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(deleted == 1)
    }

    /// Ejecuta una consulta cuyas columnas son las de `StoredNote`, en su orden.
    fn query_notes(
        &self,
        sql: &str,
        args: impl rusqlite::Params,
    ) -> Result<Vec<StoredNote>, DbError> {
        let mut st = self.conn.prepare(sql)?;
        let rows = st.query_map(args, |r| {
            Ok(StoredNote {
                id: r.get(0)?,
                created_at: r.get(1)?,
                title: r.get(2)?,
                body: r.get(3)?,
                remind_local: r.get(4)?,
                about_user: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// Las [`NOTES_SHOWN`] primeras de una consulta que pidió una de más.
fn page(mut notes: Vec<StoredNote>) -> NotePage {
    let more = notes.len() > NOTES_SHOWN;
    notes.truncate(NOTES_SHOWN);
    NotePage { notes, more }
}

/// Escapa `\`, `%` y `_` para un `LIKE ? ESCAPE '\'`.
fn escape_like(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Crea el archivo vacío con modo 600 si no existe: guarda conversaciones y notas, y SQLite
/// copia ese modo a `-wal` y `-shm`. Si ya existe, exige lo mismo que a `secrets.toml`.
fn prepare_file(path: &Path) -> Result<(), DbError> {
    let io = |source| DbError::Io {
        path: path.to_path_buf(),
        source,
    };
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => check_private_file(path),
        Err(e) => Err(io(e)),
    }
}

/// Un archivo normal, sin enlace y sin acceso de grupo ni de otros (lo mismo que `secrets.toml`).
/// Si no existe, `Io` con `NotFound`.
fn check_private_file(path: &Path) -> Result<(), DbError> {
    let meta = std::fs::symlink_metadata(path).map_err(|source| DbError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let kind = meta.file_type();
    let mode = meta.permissions().mode() & 0o7777;
    let reason = if kind.is_symlink() {
        "es un enlace simbólico".to_owned()
    } else if kind.is_dir() {
        "es un directorio".to_owned()
    } else if !kind.is_file() {
        "no es un archivo normal".to_owned()
    } else if mode & 0o077 != 0 {
        format!("modo {mode:o}")
    } else {
        return Ok(());
    };
    Err(DbError::InsecureFile {
        path: path.to_path_buf(),
        reason,
    })
}

/// Ajustes de cada conexión, de `open` y de `open_existing`: modo defensivo, `busy_timeout` de
/// 2 s y claves foráneas, comprobados.
fn configure(conn: &Connection) -> Result<(), DbError> {
    if !conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)? {
        return Err(DbError::SettingRejected {
            setting: "SQLITE_DBCONFIG_DEFENSIVE",
            value: "0".to_owned(),
        });
    }
    conn.busy_timeout(Duration::from_millis(2000))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    let foreign_keys: i64 = conn.pragma_query_value(None, "foreign_keys", |r| r.get(0))?;
    if foreign_keys != 1 {
        return Err(DbError::SettingRejected {
            setting: "foreign_keys",
            value: foreign_keys.to_string(),
        });
    }
    Ok(())
}

/// Lee `user_version` y rechaza las que esta compilación no conoce.
fn user_version(conn: &Connection) -> Result<i64, DbError> {
    match conn.pragma_query_value(None, "user_version", |r| r.get(0))? {
        v @ (0 | SCHEMA_VERSION) => Ok(v),
        v => Err(DbError::UnknownVersion(v)),
    }
}

#[cfg(test)]
#[path = "db_tests.rs"]
mod tests;
