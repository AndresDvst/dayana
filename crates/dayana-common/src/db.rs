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
    // shortcut: la hora repetida del otoño (p. ej. 02:30 dos veces) vuelve igual con los dos instantes, así que pasa y SQLite elige uno sin avisar; preguntar cuál si un aviso cae ahí (F5-U03).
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
mod tests {
    use super::*;
    use tempfile::TempDir;

    const NOW: &str = "2026-11-04T10:00:00Z";

    fn open_tmp() -> (TempDir, Db) {
        let dir = TempDir::new().unwrap();
        let db = Db::open(&dir.path().join("dayana.db")).unwrap();
        (dir, db)
    }

    /// BD preparada "a mano" (sin `Db::open`), con modo 600 para que `Db::open` la acepte.
    fn raw(dir: &TempDir) -> (PathBuf, Connection) {
        let path = dir.path().join("dayana.db");
        let conn = Connection::open(&path).unwrap();
        set_mode(&path, 0o600);
        (path, conn)
    }

    fn set_mode(p: &Path, mode: u32) {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mode_of(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    fn session(db: &Db) -> i64 {
        db.insert_session(NOW, Channel::Text, "sys", "[]", None)
            .unwrap()
    }

    fn turn(db: &Db, sid: i64, seq: i64) -> Result<i64, DbError> {
        db.insert_turn(sid, seq, "user", "[]", None, NOW)
    }

    fn pragma_i64(conn: &Connection, name: &str) -> i64 {
        conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))
            .unwrap()
    }

    fn journal_mode(conn: &Connection) -> String {
        conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap()
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn table_count(conn: &Connection) -> i64 {
        count(
            conn,
            "SELECT count(*) FROM sqlite_master WHERE type='table' \
             AND name IN ('sessions','turns','notes','actions')",
        )
    }

    fn assert_append_only(r: rusqlite::Result<usize>) {
        let e = r.unwrap_err().to_string();
        assert!(e.contains("solo añadir"), "{e}");
    }

    fn insert_action(db: &Db, approval: &str, outcome: &str) -> rusqlite::Result<usize> {
        db.conn.execute(
            "INSERT INTO actions(ts,tool,summary,risk,approval,outcome) \
             VALUES('t','run_command','s','Safe',?1,?2)",
            [approval, outcome],
        )
    }

    fn insert_note(db: &Db, source: &str) -> rusqlite::Result<usize> {
        db.conn.execute(
            "INSERT INTO notes(created_at,updated_at,title,body,source) VALUES('t','t','a','b',?1)",
            [source],
        )
    }

    // --- Apertura, versión y ajustes ---

    #[test]
    fn empty_db_gets_version_1_and_four_tables() {
        let (_d, db) = open_tmp();
        assert_eq!(pragma_i64(&db.conn, "user_version"), 1);
        assert_eq!(table_count(&db.conn), 4);
    }

    #[test]
    fn reopening_is_idempotent_and_keeps_data() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("dayana.db");
        let sid = session(&Db::open(&path).unwrap());
        let db = Db::open(&path).unwrap();
        assert_eq!(pragma_i64(&db.conn, "user_version"), 1);
        assert_eq!(table_count(&db.conn), 4);
        let n: i64 = db
            .conn
            .query_row("SELECT count(*) FROM sessions WHERE id=?1", [sid], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn unknown_user_version_is_rejected() {
        for v in [2, 99, -1] {
            let dir = TempDir::new().unwrap();
            let (path, conn) = raw(&dir);
            conn.pragma_update(None, "user_version", v).unwrap();
            drop(conn);
            let r = Db::open(&path);
            assert!(
                matches!(r, Err(DbError::UnknownVersion(x)) if x == v),
                "versión {v}: {r:?}"
            );
        }
    }

    #[test]
    fn unknown_version_leaves_db_untouched() {
        let dir = TempDir::new().unwrap();
        let (path, conn) = raw(&dir);
        conn.pragma_update(None, "user_version", 2).unwrap();
        drop(conn);
        assert!(matches!(Db::open(&path), Err(DbError::UnknownVersion(2))));
        let c = Connection::open(&path).unwrap();
        assert_eq!(journal_mode(&c), "delete");
        assert_eq!(count(&c, "SELECT count(*) FROM sqlite_master"), 0);
    }

    #[test]
    fn partial_schema_rolls_back_and_keeps_version_0() {
        let dir = TempDir::new().unwrap();
        let (path, conn) = raw(&dir);
        conn.execute_batch("CREATE TABLE notes(x)").unwrap();
        drop(conn);
        assert!(matches!(Db::open(&path), Err(DbError::Sqlite(_))));
        let c = Connection::open(&path).unwrap();
        assert_eq!(pragma_i64(&c, "user_version"), 0);
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM sqlite_master WHERE name <> 'notes'"
            ),
            0
        );
    }

    #[test]
    fn garbage_file_is_rejected_and_left_unchanged() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("dayana.db");
        let garbage = vec![b'x'; 4096];
        std::fs::write(&path, &garbage).unwrap();
        set_mode(&path, 0o600);
        assert!(matches!(Db::open(&path), Err(DbError::Sqlite(_))));
        assert_eq!(std::fs::read(&path).unwrap(), garbage);
    }

    #[test]
    fn v1_db_in_delete_mode_is_switched_to_wal() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("dayana.db");
        let sid = session(&Db::open(&path).unwrap());
        let c = Connection::open(&path).unwrap();
        let m: String = c
            .pragma_update_and_check(None, "journal_mode", "DELETE", |r| r.get(0))
            .unwrap();
        assert_eq!(m, "delete");
        drop(c);
        let db = Db::open(&path).unwrap();
        assert_eq!(journal_mode(&db.conn), "wal");
        let n: i64 = db
            .conn
            .query_row("SELECT count(*) FROM sessions WHERE id=?1", [sid], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn pragmas_are_applied_on_open() {
        let (_d, db) = open_tmp();
        assert_eq!(journal_mode(&db.conn), "wal");
        assert_eq!(pragma_i64(&db.conn, "busy_timeout"), 2000);
        assert_eq!(pragma_i64(&db.conn, "foreign_keys"), 1);
        assert!(
            db.conn
                .db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE)
                .unwrap()
        );
    }

    #[test]
    fn defensive_mode_blocks_schema_tampering() {
        let (_d, db) = open_tmp();
        let r = db.conn.execute_batch(
            "PRAGMA writable_schema = ON; \
             DELETE FROM sqlite_master WHERE name = 'turns_no_delete';",
        );
        assert!(r.is_err(), "{r:?}");
        assert_eq!(
            count(
                &db.conn,
                "SELECT count(*) FROM sqlite_master WHERE name = 'turns_no_delete'"
            ),
            1
        );
    }

    // --- Archivo: permisos, tipo y nombres raros ---

    #[test]
    fn new_db_and_its_wal_files_are_private() {
        let (d, db) = open_tmp();
        let sid = session(&db);
        turn(&db, sid, 0).unwrap();
        // Con la conexión abierta tras escribir, `-wal` y `-shm` existen en modo WAL.
        for name in ["dayana.db", "dayana.db-wal", "dayana.db-shm"] {
            assert_eq!(mode_of(&d.path().join(name)), 0o600, "{name}");
        }
    }

    #[test]
    fn existing_file_must_be_private_regular_file() {
        let dir = TempDir::new().unwrap();
        let file = |name: &str, mode: u32| {
            let p = dir.path().join(name);
            std::fs::write(&p, b"").unwrap();
            set_mode(&p, mode);
            p
        };
        let reason = |p: &Path| match Db::open(p) {
            Err(DbError::InsecureFile { reason, .. }) => reason,
            r => panic!("{p:?} debería dar InsecureFile: {r:?}"),
        };

        let ok = file("ok.db", 0o600);
        assert_eq!(table_count(&Db::open(&ok).unwrap().conn), 4);

        let group = file("group.db", 0o640);
        assert_eq!(reason(&group), "modo 640");
        assert_eq!(
            mode_of(&group),
            0o640,
            "no se corrigen permisos en silencio"
        );

        let others = file("others.db", 0o604);
        assert_eq!(reason(&others), "modo 604");

        let link = dir.path().join("link.db");
        std::os::unix::fs::symlink(&ok, &link).unwrap();
        assert_eq!(reason(&link), "es un enlace simbólico");

        let folder = dir.path().join("folder.db");
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(reason(&folder), "es un directorio");
    }

    #[test]
    fn missing_parent_dir_is_io_error() {
        let dir = TempDir::new().unwrap();
        let r = Db::open(&dir.path().join("no/existe/dayana.db"));
        assert!(matches!(r, Err(DbError::Io { .. })), "{r:?}");
    }

    #[test]
    fn relative_path_is_rejected_before_touching_disk() {
        for name in ["file:dayana.db?mode=memory", "dayana.db"] {
            let r = Db::open(Path::new(name));
            assert!(
                matches!(r, Err(DbError::RelativePath { .. })),
                "{name}: {r:?}"
            );
            // Relativa al directorio actual, que la prueba no cambia.
            assert!(!Path::new(name).exists(), "{name} no debe crearse");
        }
    }

    #[test]
    fn absolute_path_with_uri_like_name_is_a_real_file() {
        let dir = TempDir::new().unwrap();
        let real = dir.path().join("file:dayana.db?mode=memory");
        let sid = session(&Db::open(&real).unwrap());
        assert_eq!(mode_of(&real), 0o600);
        let c = Connection::open(&real).unwrap();
        let n: i64 = c
            .query_row("SELECT count(*) FROM sessions WHERE id=?1", [sid], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, 1);
    }

    // --- Sesiones ---

    #[test]
    fn local_now_has_minute_format() {
        let dir = tempfile::tempdir().expect("tmp");
        let db = Db::open(&dir.path().join("t.db")).expect("abrir");
        let now = db.local_now().expect("hora");
        let b = now.as_bytes();
        let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
        assert!(
            now.len() == 16
                && digits(0..4)
                && b[4] == b'-'
                && digits(5..7)
                && b[7] == b'-'
                && digits(8..10)
                && b[10] == b' '
                && digits(11..13)
                && b[13] == b':'
                && digits(14..16),
            "formato inesperado: {now}"
        );
    }

    #[test]
    fn insert_session_roundtrip() {
        type Row = (
            i64,
            String,
            Option<String>,
            String,
            String,
            String,
            Option<i64>,
        );
        let (_d, db) = open_tmp();
        let mut prev = None;
        for (channel, text) in [
            (Channel::Voice, "voice"),
            (Channel::Text, "text"),
            (Channel::MeetSummary, "meet_summary"),
            (Channel::Compaction, "compaction"),
        ] {
            let id = db
                .insert_session(
                    "2026-11-04T10:00:01Z",
                    channel,
                    "eres Dayana",
                    "[{\"name\":\"t\"}]",
                    prev,
                )
                .unwrap();
            let row: Row = db
                .conn
                .query_row(
                    "SELECT id, started_at, ended_at, channel, system_prompt, tools_json, \
                     compacted_from FROM sessions WHERE id=?1",
                    [id],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                        ))
                    },
                )
                .unwrap();
            let expected: Row = (
                id,
                "2026-11-04T10:00:01Z".into(),
                None,
                text.into(),
                "eres Dayana".into(),
                "[{\"name\":\"t\"}]".into(),
                prev,
            );
            assert_eq!(row, expected);
            prev = Some(id);
        }
        assert!(
            db.insert_session(NOW, Channel::Text, "s", "[]", Some(999))
                .is_err()
        );
    }

    #[test]
    fn outcome_as_sql_matches_the_check_of_actions() {
        // `match` sin `_ =>`: un valor nuevo no compila hasta entrar en la lista.
        fn listed(o: Outcome) -> Outcome {
            match o {
                Outcome::Ok
                | Outcome::Error
                | Outcome::Cancelled
                | Outcome::NotExecuted
                | Outcome::AuthCancelled => o,
            }
        }
        let outcomes = [
            Outcome::Ok,
            Outcome::Error,
            Outcome::Cancelled,
            Outcome::NotExecuted,
            Outcome::AuthCancelled,
        ]
        .map(listed);
        let (_d, db) = open_tmp();
        let mut seen = Vec::new();
        for o in outcomes {
            let v = o.as_sql();
            assert!(
                insert_action(&db, "aprobada", v).is_ok(),
                "{v} fuera del CHECK"
            );
            seen.push(v);
        }
        // Y al revés: los valores del CHECK del esquema son exactamente estos.
        let line = SCHEMA
            .lines()
            .find(|l| l.trim_start().starts_with("outcome"))
            .unwrap();
        let inside = line.split('(').nth(2).unwrap().split(')').next().unwrap();
        let mut in_check: Vec<&str> = inside
            .split(',')
            .map(|x| x.trim().trim_matches('\''))
            .collect();
        in_check.sort_unstable();
        seen.sort_unstable();
        assert_eq!(seen, in_check);
        assert!(insert_action(&db, "aprobada", "inventado").is_err());
    }

    #[test]
    fn approval_as_sql_matches_the_check_of_actions() {
        // `match` sin `_ =>`: un valor nuevo no compila hasta entrar en la lista.
        fn listed(a: Approval) -> Approval {
            match a {
                Approval::NotRequired
                | Approval::Approved(_)
                | Approval::Rejected
                | Approval::Expired
                | Approval::Cancelled => a,
            }
        }
        let approvals = [
            Approval::NotRequired,
            Approval::Approved(ApprovedBy::Window),
            Approval::Rejected,
            Approval::Expired,
            Approval::Cancelled,
        ]
        .map(listed);
        let (_d, db) = open_tmp();
        let mut seen = Vec::new();
        for a in approvals {
            let v = a.as_sql();
            assert!(insert_action(&db, v, "ok").is_ok(), "{v} fuera del CHECK");
            seen.push(v);
        }
        // Y al revés: los valores del CHECK del esquema son exactamente estos.
        let line = SCHEMA
            .lines()
            .find(|l| l.trim_start().starts_with("approval"))
            .unwrap();
        let inside = line.split('(').nth(2).unwrap().split(')').next().unwrap();
        let mut in_check: Vec<&str> = inside
            .split(',')
            .map(|x| x.trim().trim_matches('\''))
            .collect();
        in_check.sort_unstable();
        seen.sort_unstable();
        assert_eq!(seen, in_check);
    }

    #[test]
    fn insert_action_stores_every_field_and_every_enum_value() {
        let (_d, db) = open_tmp();
        let full = NewAction {
            ts: "2026-11-09 10:00",
            session_id: Some(7),
            tool: "run_command",
            summary: "rm x",
            detail_json: Some("{\"a\":1}"),
            risk: "Confirm(Delete)",
            needs_approval: true,
            approval: Approval::Approved(ApprovedBy::Window),
            outcome: Outcome::Error,
            exit_code: Some(2),
            duration_ms: Some(15),
        };
        let id = db.insert_action(&full).unwrap();
        type Row = (String, Option<i64>, String, String, Option<String>, String);
        let row: Row = db
            .conn
            .query_row(
                "SELECT ts, session_id, tool, summary, detail_json, risk FROM actions WHERE id=?1",
                [id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            row,
            (
                "2026-11-09 10:00".into(),
                Some(7),
                "run_command".into(),
                "rm x".into(),
                Some("{\"a\":1}".into()),
                "Confirm(Delete)".into()
            )
        );
        let rest: (String, Option<String>, String, Option<i32>, Option<i64>) = db
            .conn
            .query_row(
                "SELECT approval, approved_by, outcome, exit_code, duration_ms FROM actions \
                 WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(
            rest,
            (
                "aprobada".into(),
                Some("window".into()),
                "error".into(),
                Some(2),
                Some(15)
            )
        );
        // Los opcionales ausentes quedan NULL, y cada fila nueva tiene su id.
        let bare = NewAction {
            session_id: None,
            detail_json: None,
            exit_code: None,
            duration_ms: None,
            approval: Approval::NotRequired,
            outcome: Outcome::NotExecuted,
            ..full
        };
        let second = db.insert_action(&bare).unwrap();
        assert!(second > id);
        let nulls = count(
            &db.conn,
            "SELECT count(*) FROM actions WHERE id > 0 AND session_id IS NULL \
             AND detail_json IS NULL AND approved_by IS NULL AND exit_code IS NULL \
             AND duration_ms IS NULL",
        );
        assert_eq!(nulls, 1);
        // Sigue siendo de solo añadir.
        assert_append_only(
            db.conn
                .execute("UPDATE actions SET summary='otra' WHERE id=?1", [id]),
        );
    }

    #[test]
    fn approved_by_comes_from_the_approver() {
        // `match` sin `_ =>`: un `ApprovedBy` nuevo no compila hasta entrar en la lista.
        fn text(a: ApprovedBy) -> &'static str {
            match a {
                ApprovedBy::Voice => "voice",
                ApprovedBy::Island => "island",
                ApprovedBy::Window => "window",
                ApprovedBy::SudoWindow => "sudo_window",
            }
        }
        let (_d, db) = open_tmp();
        for by in [
            ApprovedBy::Voice,
            ApprovedBy::Island,
            ApprovedBy::Window,
            ApprovedBy::SudoWindow,
        ] {
            let id = db
                .insert_action(&NewAction {
                    approval: Approval::Approved(by),
                    ..valid_action()
                })
                .unwrap();
            let stored: (String, Option<String>) = db
                .conn
                .query_row(
                    "SELECT approval, approved_by FROM actions WHERE id=?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(stored, ("aprobada".into(), Some(text(by).into())));
        }
    }

    /// Fila válida de partida: ejecutada sin aprobación y con su código.
    fn valid_action() -> NewAction<'static> {
        NewAction {
            ts: "2026-11-10 10:00",
            session_id: None,
            tool: "run_command",
            summary: "ls",
            detail_json: None,
            risk: "Allow",
            needs_approval: false,
            approval: Approval::NotRequired,
            outcome: Outcome::Ok,
            exit_code: Some(0),
            duration_ms: Some(1),
        }
    }

    #[test]
    fn insert_action_rejects_impossible_rows_and_stores_nothing() {
        let (_d, db) = open_tmp();
        let mut bad = Vec::new();
        for outcome in [Outcome::Ok, Outcome::Error, Outcome::Cancelled] {
            for approval in [Approval::Rejected, Approval::Expired, Approval::Cancelled] {
                bad.push(NewAction {
                    approval,
                    outcome,
                    exit_code: None,
                    ..valid_action()
                });
            }
        }
        for outcome in [Outcome::NotExecuted, Outcome::AuthCancelled] {
            bad.push(NewAction {
                outcome,
                exit_code: Some(0),
                ..valid_action()
            });
        }
        // Lo crítico ejecutado sin pedir aprobación (TD M4), con cualquier resultado de ejecución.
        // Decide la marca, no el texto (TD N3): un texto que no empieza por `Confirm` no la salva.
        for outcome in [Outcome::Ok, Outcome::Error, Outcome::Cancelled] {
            for risk in [
                "Confirm(Sudo)",
                "Confirm(Delete)",
                "Confirm(UnverifiedCommand)",
                "Allow",
                "sin_clasificar",
            ] {
                bad.push(NewAction {
                    risk,
                    needs_approval: true,
                    outcome,
                    exit_code: None,
                    ..valid_action()
                });
            }
        }
        // Un `error` crítico con código de salida también llegó a ejecutarse, aunque no tenga duración.
        bad.push(NewAction {
            risk: "Confirm(Delete)",
            needs_approval: true,
            outcome: Outcome::Error,
            exit_code: Some(1),
            duration_ms: None,
            ..valid_action()
        });
        for a in &bad {
            assert!(
                matches!(db.insert_action(a), Err(DbError::ImpossibleAction(_))),
                "{a:?}"
            );
        }
        assert_eq!(count(&db.conn, "SELECT count(*) FROM actions"), 0);
        // Y lo posible sí entra: sin ejecutar con cualquier aprobación, o ejecutado y aprobado.
        let mut good = vec![
            valid_action(),
            NewAction {
                approval: Approval::Approved(ApprovedBy::Island),
                outcome: Outcome::Cancelled,
                exit_code: None,
                ..valid_action()
            },
        ];
        for approval in [
            Approval::NotRequired,
            Approval::Approved(ApprovedBy::Window),
            Approval::Rejected,
            Approval::Expired,
            Approval::Cancelled,
        ] {
            for outcome in [Outcome::NotExecuted, Outcome::AuthCancelled] {
                good.push(NewAction {
                    approval,
                    outcome,
                    exit_code: None,
                    ..valid_action()
                });
                // Lo crítico que no se ejecutó entra con cualquier aprobación, también sin pedirla
                // (no cabía en la ventana, o la ventana `sudo` no se abrió).
                good.push(NewAction {
                    risk: "Confirm(Sudo)",
                    needs_approval: true,
                    approval,
                    outcome,
                    exit_code: None,
                    ..valid_action()
                });
            }
        }
        // Y lo crítico aprobado sí se ejecuta.
        good.push(NewAction {
            risk: "Confirm(Delete)",
            needs_approval: true,
            approval: Approval::Approved(ApprovedBy::Island),
            ..valid_action()
        });
        // Un fallo al preparar lo crítico (sin código ni duración) no ejecutó nada ni preguntó.
        good.push(NewAction {
            risk: "Confirm(WriteFile)",
            needs_approval: true,
            outcome: Outcome::Error,
            exit_code: None,
            duration_ms: None,
            ..valid_action()
        });
        for a in &good {
            assert!(db.insert_action(a).is_ok(), "{a:?}");
        }
    }

    // G2 de F2, TD N4: lo que se paró antes de clasificarlo entra sin riesgo conocido y sin contar
    // como crítico, aunque quede `cancelada` con `no_requerida`.
    #[test]
    fn an_unclassified_cancelled_row_is_stored_as_such() {
        let (_d, db) = open_tmp();
        let row = NewAction {
            summary: "rm x",
            detail_json: Some("{\"motivo\":\"cancelada_al_comprobar\"}"),
            risk: "sin_clasificar",
            needs_approval: false,
            outcome: Outcome::Cancelled,
            exit_code: None,
            duration_ms: None,
            ..valid_action()
        };
        let id = db.insert_action(&row).expect("cabe");
        let stored: (String, String, String) = db
            .conn
            .query_row(
                "SELECT risk, approval, outcome FROM actions WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .expect("leer");
        assert_eq!(
            stored,
            (
                "sin_clasificar".into(),
                "no_requerida".into(),
                "cancelada".into()
            )
        );
    }

    #[test]
    fn last_turns_returns_the_tail_from_the_last_turn_that_is_not_a_tool() {
        let (_d, db) = open_tmp();
        assert!(db.last_turns(Channel::Text).unwrap().is_empty());
        let old = db
            .insert_session(NOW, Channel::Text, "p", "[]", None)
            .unwrap();
        db.insert_turn(old, 0, "user", "[]", None, NOW).unwrap();
        let s = db
            .insert_session(NOW, Channel::Text, "p", "[]", None)
            .unwrap();
        assert!(
            db.last_turns(Channel::Text).unwrap().is_empty(),
            "la sesión más reciente aún no tiene turnos"
        );
        for (seq, role) in [(0, "user"), (1, "assistant"), (2, "tool"), (3, "tool")] {
            db.insert_turn(s, seq, role, &format!("[{seq}]"), None, NOW)
                .unwrap();
        }
        // Otro canal no cuenta.
        let other = db
            .insert_session(NOW, Channel::Voice, "p", "[]", None)
            .unwrap();
        db.insert_turn(other, 0, "user", "[]", None, NOW).unwrap();
        let tail = db.last_turns(Channel::Text).unwrap();
        let got: Vec<(i64, i64, &str, &str)> = tail
            .iter()
            .map(|t| (t.session_id, t.seq, t.role.as_str(), t.parts_json.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (s, 1, "assistant", "[1]"),
                (s, 2, "tool", "[2]"),
                (s, 3, "tool", "[3]")
            ]
        );
    }

    #[test]
    fn invalid_channel_is_rejected() {
        let (_d, db) = open_tmp();
        let r = db.conn.execute(
            "INSERT INTO sessions(started_at,channel,system_prompt,tools_json) VALUES('t','radio','s','[]')",
            [],
        );
        assert!(r.is_err());
    }

    #[test]
    fn sessions_are_frozen_except_ended_at() {
        let (_d, db) = open_tmp();
        let sid = session(&db);
        let other = session(&db);
        db.conn
            .execute("UPDATE sessions SET ended_at='fin' WHERE id=?1", [sid])
            .unwrap();
        for set in [
            "id = 50",
            "rowid = 51",
            "oid = 52",
            "started_at = 'x'",
            "channel = 'voice'",
            "system_prompt = 'x'",
            "tools_json = '[1]'",
            "compacted_from = ?2",
        ] {
            let sql = format!("UPDATE sessions SET {set} WHERE id=?1");
            let r = if set.contains("?2") {
                db.conn.execute(&sql, [sid, other])
            } else {
                db.conn.execute(&sql, [sid])
            };
            assert_append_only(r);
        }
        assert_append_only(db.conn.execute("DELETE FROM sessions WHERE id=?1", [sid]));
        assert_append_only(db.conn.execute(
            "REPLACE INTO sessions(id,started_at,channel,system_prompt,tools_json) \
             VALUES(?1,'x','voice','x','[1]')",
            [sid],
        ));
        let row: (
            i64,
            String,
            Option<String>,
            String,
            String,
            String,
            Option<i64>,
        ) = db
            .conn
            .query_row(
                "SELECT id, started_at, ended_at, channel, system_prompt, tools_json, \
                 compacted_from FROM sessions WHERE id=?1",
                [sid],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            row,
            (
                sid,
                NOW.into(),
                Some("fin".into()),
                "text".into(),
                "sys".into(),
                "[]".into(),
                None
            )
        );
        assert_eq!(count(&db.conn, "SELECT count(*) FROM sessions"), 2);
    }

    // --- Turnos ---

    #[test]
    fn insert_turn_roundtrip_all_columns() {
        type Row = (
            i64,
            i64,
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            String,
        );
        let (_d, db) = open_tmp();
        let sid = session(&db);
        let native = NativeTurn {
            provider: "anthropic",
            model: "claude-opus-5-5",
            json: "{\"thinking\":\"x\"}",
        };
        let a = db
            .insert_turn(
                sid,
                10,
                "assistant",
                "[{\"text\":\"hola\"}]",
                Some(native),
                "2026-11-04T10:00:02Z",
            )
            .unwrap();
        let b = db
            .insert_turn(sid, 11, "tool", "[{\"r\":1}]", None, "2026-11-04T10:00:03Z")
            .unwrap();
        assert!(b > a, "ids crecientes: {a} < {b}");
        let row = |id: i64| -> Row {
            db.conn
                .query_row(
                    "SELECT session_id, seq, role, parts_json, native_provider, native_model, \
                     native_json, created_at FROM turns WHERE id=?1",
                    [id],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                        ))
                    },
                )
                .unwrap()
        };
        let expected_a: Row = (
            sid,
            10,
            "assistant".into(),
            "[{\"text\":\"hola\"}]".into(),
            Some("anthropic".into()),
            Some("claude-opus-5-5".into()),
            Some("{\"thinking\":\"x\"}".into()),
            "2026-11-04T10:00:02Z".into(),
        );
        let expected_b: Row = (
            sid,
            11,
            "tool".into(),
            "[{\"r\":1}]".into(),
            None,
            None,
            None,
            "2026-11-04T10:00:03Z".into(),
        );
        assert_eq!(row(a), expected_a);
        assert_eq!(row(b), expected_b);
    }

    #[test]
    fn native_is_all_or_nothing() {
        let (_d, db) = open_tmp();
        let sid = session(&db);
        for (p, m, j) in [
            (Some("groq"), None, None),
            (Some("groq"), Some("m"), None),
            (None, None, Some("{}")),
        ] {
            let r = db.conn.execute(
                "INSERT INTO turns(session_id,seq,role,parts_json,native_provider,native_model,\
                 native_json,created_at) VALUES(?1,0,'assistant','[]',?2,?3,?4,'t')",
                params![sid, p, m, j],
            );
            assert!(r.is_err(), "{p:?} {m:?} {j:?}");
        }
    }

    #[test]
    fn turn_role_and_json_are_checked() {
        let (_d, db) = open_tmp();
        let sid = session(&db);
        assert!(db.insert_turn(sid, 0, "system", "[]", None, NOW).is_err());
        assert!(db.insert_turn(sid, 1, "user", "hola", None, NOW).is_err());
        let bad_native = NativeTurn {
            provider: "groq",
            model: "m",
            json: "{roto",
        };
        assert!(
            db.insert_turn(sid, 2, "assistant", "[]", Some(bad_native), NOW)
                .is_err()
        );
        assert!(
            db.insert_session(NOW, Channel::Text, "s", "no json", None)
                .is_err()
        );
    }

    #[test]
    fn turns_cannot_be_updated_or_deleted() {
        let (_d, db) = open_tmp();
        let sid = session(&db);
        let id = turn(&db, sid, 0).unwrap();
        assert_append_only(db.conn.execute("UPDATE turns SET role='tool'", []));
        assert_append_only(db.conn.execute("UPDATE turns SET rowid = 70", []));
        assert_append_only(db.conn.execute("DELETE FROM turns", []));
        let row: (i64, String, String) = db
            .conn
            .query_row("SELECT id, role, parts_json FROM turns", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(row, (id, "user".into(), "[]".into()));
    }

    #[test]
    fn turns_cannot_be_replaced() {
        let (_d, db) = open_tmp();
        let sid = session(&db);
        let id = turn(&db, sid, 0).unwrap();
        assert_append_only(db.conn.execute(
            "INSERT OR REPLACE INTO turns(session_id,seq,role,parts_json,created_at) \
             VALUES(?1,0,'assistant','[1]','otra')",
            [sid],
        ));
        assert_append_only(db.conn.execute(
            "REPLACE INTO turns(id,session_id,seq,role,parts_json,created_at) \
             VALUES(?1,?2,7,'assistant','[1]','otra')",
            [id, sid],
        ));
        let row: (i64, i64, String, String, String) = db
            .conn
            .query_row(
                "SELECT id, seq, role, parts_json, created_at FROM turns",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(row, (id, 0, "user".into(), "[]".into(), NOW.into()));
    }

    #[test]
    fn duplicate_seq_in_same_session_fails_but_other_session_ok() {
        let (_d, db) = open_tmp();
        let (a, b) = (session(&db), session(&db));
        turn(&db, a, 0).unwrap();
        assert!(turn(&db, a, 0).is_err());
        turn(&db, b, 0).unwrap();
    }

    #[test]
    fn turn_for_missing_session_fails() {
        let (_d, db) = open_tmp();
        assert!(turn(&db, 999, 0).is_err());
    }

    // --- Acciones y notas ---

    #[test]
    fn actions_are_append_only() {
        let (_d, db) = open_tmp();
        insert_action(&db, "aprobada", "ok").unwrap();
        let id = db.conn.last_insert_rowid();
        assert_append_only(db.conn.execute("UPDATE actions SET outcome='error'", []));
        assert_append_only(db.conn.execute("UPDATE actions SET rowid = 70", []));
        assert_append_only(db.conn.execute("DELETE FROM actions", []));
        assert_append_only(db.conn.execute(
            "REPLACE INTO actions(id,ts,tool,summary,risk,approval,outcome) \
             VALUES(?1,'t2','x','s','Safe','rechazada','error')",
            [id],
        ));
        let row: (i64, String, String, String) = db
            .conn
            .query_row("SELECT id, ts, approval, outcome FROM actions", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap();
        assert_eq!(row, (id, "t".into(), "aprobada".into(), "ok".into()));
    }

    #[test]
    fn check_lists_accept_every_value_and_reject_others() {
        let (_d, db) = open_tmp();
        for a in [
            "no_requerida",
            "aprobada",
            "rechazada",
            "caducada",
            "cancelada",
        ] {
            insert_action(&db, a, "ok").unwrap();
        }
        for o in ["ok", "error", "cancelada", "no_ejecutada", "auth_cancelada"] {
            insert_action(&db, "aprobada", o).unwrap();
        }
        assert!(insert_action(&db, "quizas", "ok").is_err());
        assert!(insert_action(&db, "aprobada", "roto").is_err());
        for s in ["voice", "window", "meet"] {
            insert_note(&db, s).unwrap();
        }
        assert!(insert_note(&db, "fax").is_err());
    }

    #[test]
    fn notes_flags_default_to_zero_and_reject_2() {
        let (_d, db) = open_tmp();
        insert_note(&db, "voice").unwrap();
        let flags: (i64, i64) = db
            .conn
            .query_row("SELECT about_user, reminded FROM notes", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(flags, (0, 0));
        for col in ["about_user", "reminded"] {
            let r = db.conn.execute(
                &format!(
                    "INSERT INTO notes(created_at,updated_at,title,body,source,{col}) \
                     VALUES('t','t','a','b','voice',2)"
                ),
                [],
            );
            assert!(r.is_err(), "{col}");
        }
    }

    // ---- F2-U18: notas ----

    fn note<'a>(title: &'a str, body: &'a str) -> NewNote<'a> {
        NewNote {
            created_at: "2026-11-12 09:00",
            title,
            body,
            remind_local: None,
            source: NoteSource::Window,
            about_user: false,
        }
    }

    #[test]
    fn note_source_matches_the_check_constraint() {
        let (_d, db) = open_tmp();
        for (source, text) in [
            (NoteSource::Voice, "voice"),
            (NoteSource::Window, "window"),
            (NoteSource::Meet, "meet"),
        ] {
            assert_eq!(source.as_sql(), text);
            insert_note(&db, source.as_sql()).unwrap();
        }
    }

    #[test]
    fn insert_note_stores_every_field_and_gives_it_back() {
        let (_d, db) = open_tmp();
        let id = db
            .insert_note(&NewNote {
                source: NoteSource::Voice,
                about_user: true,
                ..note("compra", "leche y pan")
            })
            .unwrap();
        let notes = db.list_notes().unwrap().notes;
        assert_eq!(
            notes,
            vec![StoredNote {
                id,
                created_at: "2026-11-12 09:00".into(),
                title: "compra".into(),
                body: "leche y pan".into(),
                remind_local: None,
                about_user: true,
            }]
        );
        let row: (String, String, String, i64, Option<String>) = db
            .conn
            .query_row(
                "SELECT created_at, updated_at, source, reminded, remind_at FROM notes",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        // `updated_at` empieza igual que `created_at` (N4); sin aviso no hay `remind_at`.
        assert_eq!(
            row,
            (
                "2026-11-12 09:00".into(),
                "2026-11-12 09:00".into(),
                "voice".into(),
                0,
                None
            )
        );
    }

    #[test]
    fn list_notes_gives_at_most_20_newest_first_and_says_there_are_more() {
        let (_d, db) = open_tmp();
        for i in 1..=25 {
            db.insert_note(&note(&format!("n{i}"), "b")).unwrap();
        }
        let page = db.list_notes().unwrap();
        let titles: Vec<String> = page.notes.into_iter().map(|n| n.title).collect();
        let expected: Vec<String> = (6..=25).rev().map(|i| format!("n{i}")).collect();
        assert_eq!(titles, expected);
        assert!(page.more);
    }

    // G2 de F2, SF M2: 20 justas no son «hay más»; 21, sí.
    #[test]
    fn list_and_search_say_there_are_more_only_past_20() {
        let (_d, db) = open_tmp();
        for i in 1..=20 {
            db.insert_note(&note(&format!("gato{i}"), "b")).unwrap();
        }
        let (list, search) = (db.list_notes().unwrap(), db.search_notes("gato").unwrap());
        assert_eq!((list.notes.len(), list.more), (20, false));
        assert_eq!((search.notes.len(), search.more), (20, false));
        db.insert_note(&note("gato21", "b")).unwrap();
        let (list, search) = (db.list_notes().unwrap(), db.search_notes("gato").unwrap());
        assert_eq!((list.notes.len(), list.more), (20, true));
        assert_eq!((search.notes.len(), search.more), (20, true));
        assert_eq!(search.notes[0].title, "gato21", "las más nuevas primero");
    }

    #[test]
    fn list_notes_on_an_empty_table_is_empty() {
        let (_d, db) = open_tmp();
        let empty = NotePage {
            notes: Vec::new(),
            more: false,
        };
        assert_eq!(db.list_notes().unwrap(), empty);
        assert_eq!(db.search_notes("x").unwrap(), empty);
        assert!(db.about_user_notes().unwrap().is_empty());
    }

    fn found(db: &Db, query: &str) -> Vec<String> {
        db.search_notes(query)
            .unwrap()
            .notes
            .into_iter()
            .map(|n| n.title)
            .collect()
    }

    #[test]
    fn search_notes_looks_in_title_and_body_newest_first() {
        let (_d, db) = open_tmp();
        db.insert_note(&note("gato", "negro")).unwrap();
        db.insert_note(&note("perro", "el gato duerme")).unwrap();
        db.insert_note(&note("pez", "rojo")).unwrap();
        assert_eq!(found(&db, "gato"), ["perro", "gato"]);
        assert!(found(&db, "ballena").is_empty());
    }

    #[test]
    fn search_notes_takes_percent_underscore_and_backslash_literally() {
        let (_d, db) = open_tmp();
        db.insert_note(&note("100% real", "x")).unwrap();
        db.insert_note(&note("a_b", "x")).unwrap();
        db.insert_note(&note("a\\b", "x")).unwrap();
        db.insert_note(&note("axb", "x")).unwrap();
        db.insert_note(&note("1000 real", "x")).unwrap();
        // Sin escapar, `%` y `_` serían comodines y `\` escaparía al siguiente carácter.
        assert_eq!(found(&db, "%"), ["100% real"]);
        assert_eq!(found(&db, "_"), ["a_b"]);
        assert_eq!(found(&db, "\\"), ["a\\b"]);
        assert_eq!(found(&db, "a_b"), ["a_b"]);
        assert_eq!(found(&db, "100%"), ["100% real"]);
    }

    #[test]
    fn search_notes_gives_at_most_20() {
        let (_d, db) = open_tmp();
        for i in 0..25 {
            db.insert_note(&note(&format!("gato{i}"), "b")).unwrap();
        }
        assert_eq!(found(&db, "gato").len(), 20);
    }

    #[test]
    fn about_user_notes_has_only_the_marked_ones_newest_first() {
        let (_d, db) = open_tmp();
        let about = |t, a| NewNote {
            about_user: a,
            ..note(t, "b")
        };
        for (t, a) in [("a1", true), ("n1", false), ("a2", true), ("n2", false)] {
            db.insert_note(&about(t, a)).unwrap();
        }
        let notes = db.about_user_notes().unwrap();
        let titles: Vec<&str> = notes.iter().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, ["a2", "a1"]);
        assert!(notes.iter().all(|n| n.about_user));
    }

    #[test]
    fn about_user_notes_gives_at_most_50_newest_first() {
        let (_d, db) = open_tmp();
        for i in 1..=55 {
            let title = format!("a{i}");
            db.insert_note(&NewNote {
                about_user: true,
                ..note(&title, "b")
            })
            .unwrap();
        }
        let titles: Vec<String> = db
            .about_user_notes()
            .unwrap()
            .into_iter()
            .map(|n| n.title)
            .collect();
        let expected: Vec<String> = (6..=55).rev().map(|i| format!("a{i}")).collect();
        assert_eq!(titles, expected);
    }

    /// `remind_at` crudo de la única nota.
    fn raw_remind(db: &Db) -> Option<String> {
        db.conn
            .query_row("SELECT remind_at FROM notes", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn remind_at_is_stored_in_utc_and_comes_back_local_whatever_the_time_zone() {
        for local in ["2099-06-01 09:30", "2000-01-15 23:45", "2099-12-31 23:59"] {
            let (_d, db) = open_tmp();
            db.insert_note(&NewNote {
                remind_local: Some(local),
                ..note("t", "b")
            })
            .unwrap();
            let raw = raw_remind(&db).expect("hay aviso");
            // Forma `AAAA-MM-DDTHH:MM:00Z`.
            let b = raw.as_bytes();
            assert_eq!(raw.len(), 20, "{raw}");
            assert!(raw.ends_with(":00Z") && b[10] == b'T', "{raw}");
            // Es lo que SQLite llama UTC de esa hora local, sea cual sea la zona del equipo.
            let utc: String = db
                .conn
                .query_row(
                    "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', ?1, 'utc')",
                    [local],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(raw, utc);
            // Ida y vuelta.
            assert_eq!(
                db.list_notes().unwrap().notes[0].remind_local.as_deref(),
                Some(local)
            );
            assert_eq!(
                found_remind(&db, "t").as_deref(),
                Some(local),
                "la búsqueda también vuelve a hora local"
            );
        }
    }

    fn found_remind(db: &Db, query: &str) -> Option<String> {
        db.search_notes(query).unwrap().notes.remove(0).remind_local
    }

    /// Con ella, la prueba de zona horaria corre en la zona de `TZ` en vez de lanzarse a sí misma.
    const TZ_CHILD: &str = "DAYANA_TEST_TZ_CHILD";

    // G2 de F2, PT M-2: la zona del equipo de pruebas (UTC en la VPS) no prueba la conversión. Se
    // vuelve a lanzar este binario con `TZ` y solo esta prueba, que hace la comprobación en `in_zone`.
    #[test]
    fn reminders_follow_the_time_zone_of_the_process() {
        if std::env::var_os(TZ_CHILD).is_some() {
            return in_zone();
        }
        let full = concat!(
            module_path!(),
            "::reminders_follow_the_time_zone_of_the_process"
        );
        // `module_path!` lleva el crate delante; el filtro de libtest, no.
        let name = full.split_once("::").map_or(full, |(_, rest)| rest);
        for zone in ["America/Bogota", "Europe/Madrid"] {
            // Sin `reaper::spawn_own`: es de `dayana`, y este binario de pruebas no es subreaper.
            #[allow(clippy::disallowed_methods)]
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture", "--test-threads=1"])
                .env("TZ", zone)
                .env(TZ_CHILD, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{zone}: {stdout}{stderr}");
            // Con un filtro que no casara, libtest saldría con 0 sin correr nada.
            assert!(stdout.contains(" 1 passed"), "{zone}: {stdout}");
        }
    }

    /// Lo que comprueba el subproceso, en la zona de su `TZ`.
    fn in_zone() {
        let zone = std::env::var("TZ").unwrap();
        // Bogotá es UTC−5 todo el año; Madrid, en junio, UTC+2.
        let utc = match zone.as_str() {
            "America/Bogota" => "2099-06-01T14:30:00Z",
            "Europe/Madrid" => "2099-06-01T07:30:00Z",
            other => panic!("zona inesperada: {other}"),
        };
        let local = "2099-06-01 09:30";
        let (_d, db) = open_tmp();
        db.insert_note(&NewNote {
            remind_local: Some(local),
            ..note("t", "b")
        })
        .unwrap();
        assert_eq!(raw_remind(&db).as_deref(), Some(utc), "{zone}");
        assert_eq!(
            db.list_notes().unwrap().notes[0].remind_local.as_deref(),
            Some(local),
            "{zone}: vuelve a la hora local"
        );
        if zone == "Europe/Madrid" {
            // El 29 de marzo de 2026 se pasa de las 02:00 a las 03:00: las 02:30 no existen.
            let gap = db.insert_note(&NewNote {
                remind_local: Some("2026-03-29 02:30"),
                ..note("hueco", "b")
            });
            assert!(matches!(gap, Err(DbError::InvalidReminder)), "{gap:?}");
            assert_eq!(
                db.list_notes().unwrap().notes.len(),
                1,
                "no guarda el hueco"
            );
        }
    }

    #[test]
    fn a_reminder_that_does_not_exist_is_an_error_and_stores_nothing() {
        let (_d, db) = open_tmp();
        for bad in [
            "2026-02-30 10:00",
            "2026-13-01 10:00",
            "2026-12-01 25:00",
            "no es una fecha",
            "",
        ] {
            let r = db.insert_note(&NewNote {
                remind_local: Some(bad),
                ..note("t", "b")
            });
            assert!(matches!(r, Err(DbError::InvalidReminder)), "{bad:?}: {r:?}");
        }
        assert!(db.list_notes().unwrap().notes.is_empty());
    }

    #[test]
    fn a_note_without_a_reminder_has_a_null_remind_at() {
        let (_d, db) = open_tmp();
        db.insert_note(&note("t", "b")).unwrap();
        assert_eq!(raw_remind(&db), None);
    }

    #[test]
    fn escape_like_escapes_backslash_percent_and_underscore_only() {
        assert_eq!(escape_like("50%_a\\b"), "50\\%\\_a\\\\b");
        assert_eq!(escape_like("sin nada ñ 😀"), "sin nada ñ 😀");
        assert_eq!(escape_like(""), "");
    }
}
