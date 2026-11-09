//! Base de datos SQLite de Dayana: sesiones, turnos (solo añadir), notas y registro de acciones.
//! Esquema en `schema.sql` (docs/arquitectura.md §9). Versionado con `PRAGMA user_version`.

use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};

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
        // Sin CREATE: el archivo ya lo creó `prepare_file` con modo 600.
        let mut conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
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

    /// `(session_id, seq, role)` del último turno de la sesión más reciente de `channel`; `None`
    /// si no hay sesión o no tiene turnos.
    pub fn last_turn(&self, channel: Channel) -> Result<Option<(i64, i64, String)>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT session_id, seq, role FROM turns \
                 WHERE session_id = (SELECT MAX(id) FROM sessions WHERE channel = ?1) \
                 ORDER BY seq DESC LIMIT 1",
                [channel.as_sql()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?)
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
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(io(e)),
    }
    let meta = std::fs::symlink_metadata(path).map_err(io)?;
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
}
