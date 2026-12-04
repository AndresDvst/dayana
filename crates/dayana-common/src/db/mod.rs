//! Base de datos SQLite de Dayana: sesiones, turnos (solo añadir), notas y registro de acciones.
//! Esquema en `schema.sql` (docs/arquitectura.md §9). Versionado con `PRAGMA user_version`.

use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};

/// Versión del esquema que crea y entiende esta compilación.
pub const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = include_str!("../schema.sql");
mod history;
mod notes;
mod record;
mod summary;
mod types;

pub use summary::NextReminder;
pub use types::{
    ACTIONS_SHOWN, ActionRow, Approval, ApprovedBy, Channel, DbError, HISTORY_SHOWN, NOTES_SHOWN,
    NOTES_WINDOW_SHOWN, NativeTurn, NewAction, NewNote, NoteFailure, NotePage, NoteSource, Outcome,
    Page, ResumeRows, ResumeTurn, SessionRow, ShownRole, ShownTool, ShownTurn, StoredNote,
    StoredTurn,
};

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
        // shortcut: en Windows el VFS de SQLite no aplica NOFOLLOW; allí defienden `check_private_file`
        // (`symlink_metadata`) y la DACL de la carpeta, que se comprueba en G3-E1.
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
        // `NOFOLLOW`: un enlace puesto tras la comprobación tampoco se sigue. En Windows el VFS de
        // SQLite no lo aplica: ahí defienden `check_private_file` y la DACL de la carpeta (G3-E1).
        let mut conn = Connection::open_with_flags(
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
            SCHEMA_VERSION => {}
            v => return Err(DbError::UnknownVersion(v)),
        }
        // Después de los PRAGMA: desde aquí la escritora solo puede tocar `notes` (CC-12.4).
        if !read_only {
            conn.authorizer(Some(notes_only))?;
        }
        Ok(Db { conn })
    }
}

/// Autorizador de la escritora de notas de la ventana (CC-12.4): lee cualquier tabla y solo
/// escribe en `notes`. Permite lo que emite `db/notes.rs` (C6): SELECT con funciones, `BEGIN
/// IMMEDIATE`/`COMMIT`/`ROLLBACK` e INSERT/UPDATE/DELETE en `notes`. Todo lo demás se niega.
fn notes_only(ctx: AuthContext<'_>) -> Authorization {
    match ctx.action {
        AuthAction::Select
        | AuthAction::Read { .. }
        | AuthAction::Function { .. }
        | AuthAction::Transaction { .. } => Authorization::Allow,
        // También `INSERT INTO notes … SELECT … FROM turns`: copia lo que la ventana ya puede leer.
        AuthAction::Insert { table_name }
        | AuthAction::Update { table_name, .. }
        | AuthAction::Delete { table_name }
            if table_name == "notes" =>
        {
            Authorization::Allow
        }
        // Escrituras en otras tablas, esquema, PRAGMA, ATTACH, SAVEPOINT (C6: no se usa), CTE
        // recursivas y `Unknown`.
        AuthAction::Insert { .. }
        | AuthAction::Update { .. }
        | AuthAction::Delete { .. }
        | AuthAction::Unknown { .. }
        | AuthAction::CreateIndex { .. }
        | AuthAction::CreateTable { .. }
        | AuthAction::CreateTempIndex { .. }
        | AuthAction::CreateTempTable { .. }
        | AuthAction::CreateTempTrigger { .. }
        | AuthAction::CreateTempView { .. }
        | AuthAction::CreateTrigger { .. }
        | AuthAction::CreateView { .. }
        | AuthAction::DropIndex { .. }
        | AuthAction::DropTable { .. }
        | AuthAction::DropTempIndex { .. }
        | AuthAction::DropTempTable { .. }
        | AuthAction::DropTempTrigger { .. }
        | AuthAction::DropTempView { .. }
        | AuthAction::DropTrigger { .. }
        | AuthAction::DropView { .. }
        | AuthAction::Pragma { .. }
        // `VACUUM` y `VACUUM INTO` no tienen acción propia: hacen un ATTACH interno, que llega aquí.
        | AuthAction::Attach { .. }
        | AuthAction::Detach { .. }
        | AuthAction::AlterTable { .. }
        | AuthAction::Reindex { .. }
        | AuthAction::Analyze { .. }
        | AuthAction::CreateVtable { .. }
        | AuthAction::DropVtable { .. }
        | AuthAction::Savepoint { .. }
        | AuthAction::Recursive => Authorization::Deny,
        // `AuthAction` es `#[non_exhaustive]`: una acción que llegue con otra versión de rusqlite
        // también se niega (falla cerrado).
        _ => Authorization::Deny,
    }
}

/// Crea el archivo vacío con modo 600 si no existe: guarda conversaciones y notas, y SQLite
/// copia ese modo a `-wal` y `-shm`. Si ya existe, exige lo mismo que a `secrets.toml`.
#[cfg(unix)]
fn prepare_file(path: &Path) -> Result<(), DbError> {
    use std::os::unix::fs::OpenOptionsExt;
    let io = |source| DbError::Io {
        path: path.to_path_buf(),
        source,
    };
    match std::fs::OpenOptions::new()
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

/// Como la de Unix, pero el archivo nace con la DACL privada (ADR-67); la carpeta ya lleva la ACE
/// del marcador. El `File` se suelta antes de volver: SQLite lo abre sin compartirlo con nadie más.
/// `-wal` y `-shm` heredan la DACL de la carpeta de datos, que se protege en W-04b/W-04c (ADR-67).
#[cfg(windows)]
fn prepare_file(path: &Path) -> Result<(), DbError> {
    prepare_file_with(path, dayana_win32::create_private_file_named)
}

/// [`prepare_file`] con el creador dado (las pruebas pasan dobles, porque Wine no reproduce lo que
/// hace `CreateFile` sobre una carpeta en Windows real).
#[cfg(windows)]
fn prepare_file_with(
    path: &Path,
    create: impl FnOnce(&Path, &str) -> std::io::Result<(std::fs::File, std::path::PathBuf)>,
) -> Result<(), DbError> {
    let io = |source| DbError::Io {
        path: path.to_path_buf(),
        source,
    };
    let (Some(dir), Some(name)) = (
        path.parent(),
        path.file_name().and_then(std::ffi::OsStr::to_str),
    ) else {
        return Err(io(std::io::Error::new(
            ErrorKind::InvalidInput,
            "la ruta no tiene carpeta o el nombre no es UTF-8",
        )));
    };
    // `CreateFile` sobre una carpeta da acceso denegado (sin BACKUP_SEMANTICS): el tipo se mira antes
    // de abrir, con el mismo motivo que en `open_existing`. Si no existe, se crea como siempre.
    match std::fs::symlink_metadata(path) {
        Ok(_) => return check_private_file(path),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(io(e)),
    }
    match create(dir, name) {
        Ok((file, _)) => {
            drop(file);
            Ok(())
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => check_private_file(path),
        Err(e) => Err(io(e)),
    }
}

/// Un archivo normal, sin enlace y sin acceso de grupo ni de otros (lo mismo que `secrets.toml`).
/// Si no existe, `Io` con `NotFound`. En Windows no se lee la ACL (D-95, W-04c).
fn check_private_file(path: &Path) -> Result<(), DbError> {
    let meta = std::fs::symlink_metadata(path).map_err(|source| DbError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let kind = meta.file_type();
    let reason = if kind.is_symlink() {
        "es un enlace simbólico".to_owned()
    } else if kind.is_dir() {
        "es un directorio".to_owned()
    } else if !kind.is_file() {
        "no es un archivo normal".to_owned()
    } else if let Some(reason) = group_or_other_access(&meta) {
        reason
    } else {
        return Ok(());
    };
    Err(DbError::InsecureFile {
        path: path.to_path_buf(),
        reason,
    })
}

#[cfg(unix)]
fn group_or_other_access(meta: &std::fs::Metadata) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode() & 0o7777;
    (mode & 0o077 != 0).then(|| format!("modo {mode:o}"))
}

#[cfg(not(unix))]
fn group_or_other_access(_meta: &std::fs::Metadata) -> Option<String> {
    None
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

// `tests` corre en todas partes (lo de modos y enlaces va con `cfg(unix)` dentro); `tests_windows`, solo en Windows.
// clippy solo reconoce `cfg(test)` a secas para `allow-*-in-tests`.
#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests;
#[cfg(all(test, windows))]
mod tests_windows;
