//! Barrera Landlock de `run_command` (ADR-43b, R-96): el hijo no puede escribir en la configuración
//! de Dayana. Se aplica en un hilo de un solo uso que lanza y muere: el demonio nunca queda
//! restringido. Sin `unsafe` propio (ADR-22): las llamadas al sistema van dentro del crate `landlock`.
//!
//! Landlock solo admite listas de permitidos. Para «todo menos la configuración» se da escritura
//! *beneath* a cada entrada hermana de la cadena de antepasados de cada ruta protegida; los
//! antepasados y las rutas protegidas no llevan regla, así que quedan sin escritura.
//!
//! Los dos pasos (preparar las reglas y lanzar) van en hilos propios que se esperan desde async con
//! plazo: un FUSE colgado en `~` no congela el demonio (SF, G2 de MB-02b).

use crate::reaper::Own;
use landlock::{
    ABI, AccessFs, CompatLevel, Compatible, PathBeneath, Ruleset, RulesetAttr, RulesetCreated,
    RulesetCreatedAttr, RulesetStatus,
};
use rustix::fs::{Dir, FileType, Mode, OFlags, fstat, openat};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, getpgid, kill_process_group};
use std::collections::HashSet;
use std::fmt;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::process::Child;
use tokio::sync::oneshot;

/// ABI mínima: la 3 trae `TRUNCATE`; sin ella pasaría un `truncate -s0 config.toml`.
const ABI_MIN: ABI = ABI::V3;
/// Entradas como mucho por antepasado: acota el tiempo y las reglas de un `~` o un `~/.config`
/// enormes. Pasado el tope, falla cerrado.
const MAX_ENTRIES: usize = 4096;
/// Plazo de cada paso en su hilo (preparar y lanzar). Si vence, falla cerrado y no se lanza nada.
const STEP_TIMEOUT: Duration = Duration::from_secs(10);
/// Nombre del hilo de un solo uso (lo buscan las pruebas en `/proc/self/task`).
pub(crate) const THREAD_NAME: &str = "dayana-barrera";

// Categorías para el modelo: breves y sin rutas. El detalle va al registro.
const UNREADABLE: &str = "carpeta ilegible";
const TOO_MANY: &str = "demasiadas entradas";
const NO_LANDLOCK: &str = "núcleo sin Landlock";
const TIMED_OUT: &str = "tiempo agotado";
const INTERNAL: &str = "fallo interno";

/// Identidad de una entrada: `(dev, ino)`. Comparar así, y no por nombre, evita que un cambio de
/// nombre en mitad de la enumeración dé permiso sobre lo protegido.
type Id = (u64, u64);
/// Un antepasado abierto para listar, con su ruta para el registro.
type Ancestor = (OwnedFd, PathBuf);

/// Por qué no se aplicó la barrera: `category` va al modelo; `Display` (con rutas), al registro.
#[derive(Debug)]
pub(crate) struct Failure {
    category: &'static str,
    detail: String,
}

impl Failure {
    fn new(category: &'static str, detail: impl Into<String>) -> Self {
        Failure {
            category,
            detail: detail.into(),
        }
    }

    /// La categoría breve y sin rutas («carpeta ilegible», «tiempo agotado»…).
    pub(crate) fn category(&self) -> &'static str {
        self.category
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.category, self.detail)
    }
}

/// Un fallo de E/S en la operación `op` sobre `path`.
fn unreadable(op: &str, path: &Path, e: impl fmt::Display) -> Failure {
    Failure::new(UNREADABLE, format!("{op} {}: {e}", path.display()))
}

/// Cada ruta protegida tal cual y resuelta: un enlace en la ruta no deja libre su destino.
fn chains(protected: &[PathBuf]) -> Result<Vec<PathBuf>, Failure> {
    let mut chains = Vec::with_capacity(protected.len() * 2);
    for p in protected {
        if !p.is_absolute() {
            return Err(Failure::new(
                INTERNAL,
                format!("ruta protegida no absoluta: {}", p.display()),
            ));
        }
        chains.push(p.clone());
        match std::fs::canonicalize(p) {
            Ok(real) => chains.push(real),
            // Si no existe, su último antepasado existente queda bloqueado y nadie puede crearla.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(unreadable("realpath", p, e)),
        }
    }
    Ok(chains)
}

/// Lo bloqueado (cada ruta, su destino y sus antepasados) y los antepasados abiertos para listar,
/// sin repetir. Todo lo bloqueado se reúne antes de enumerar: un antepasado más profundo es una
/// entrada de otro menos profundo y no debe recibir permiso.
fn blocked_and_dirs(chains: &[PathBuf]) -> Result<(HashSet<Id>, Vec<Ancestor>), Failure> {
    let mut blocked: HashSet<Id> = HashSet::new();
    let mut listed: HashSet<Id> = HashSet::new();
    let mut dirs = Vec::new();
    for leaf in chains {
        // La propia ruta: el enlace (`lstat`) y su destino (`stat`).
        for (op, st) in [
            ("lstat", rustix::fs::lstat(leaf)),
            ("stat", rustix::fs::stat(leaf)),
        ] {
            match st {
                Ok(st) => {
                    blocked.insert((st.st_dev, st.st_ino));
                }
                Err(Errno::NOENT) => {}
                Err(e) => return Err(unreadable(op, leaf, e)),
            }
        }
        for dir in leaf.ancestors().skip(1) {
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
            let fd = match rustix::fs::open(dir, flags, Mode::empty()) {
                Ok(fd) => fd,
                // Lo que aún no existe no tiene entradas que permitir.
                Err(Errno::NOENT) => continue,
                Err(e) => return Err(unreadable("abrir", dir, e)),
            };
            let st = fstat(&fd).map_err(|e| unreadable("fstat", dir, e))?;
            blocked.insert((st.st_dev, st.st_ino));
            if listed.insert((st.st_dev, st.st_ino)) {
                dirs.push((fd, dir.to_path_buf()));
            }
        }
    }
    Ok((blocked, dirs))
}

/// Llama a `grant` con cada entrada de `dir` (en `path`) que no esté bloqueada ni sea un enlace
/// simbólico, abierta con `O_PATH` sin seguir enlaces, y si es carpeta.
fn list_dir(
    dir: &OwnedFd,
    path: &Path,
    blocked: &HashSet<Id>,
    grant: &mut dyn FnMut(OwnedFd, bool) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let mut entries = Dir::read_from(dir).map_err(|e| unreadable("listar", path, e))?;
    let mut count = 0;
    while let Some(entry) = entries.read() {
        let entry = entry.map_err(|e| unreadable("leer una entrada de", path, e))?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        count += 1;
        if count > MAX_ENTRIES {
            return Err(Failure::new(
                TOO_MANY,
                format!("{} tiene más de {MAX_ENTRIES} entradas", path.display()),
            ));
        }
        let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let at = || path.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
        let fd = match openat(dir, name, flags, Mode::empty()) {
            Ok(fd) => fd,
            // Se borró entre listar y abrir: no queda nada a lo que dar permiso.
            Err(Errno::NOENT) => continue,
            Err(e) => return Err(unreadable("abrir", &at(), e)),
        };
        let st = fstat(&fd).map_err(|e| unreadable("fstat", &at(), e))?;
        let kind = FileType::from_raw_mode(st.st_mode);
        // Un enlace simbólico nunca recibe permiso, ni siquiera el que apunta a otro sitio.
        if kind == FileType::Symlink || blocked.contains(&(st.st_dev, st.st_ino)) {
            continue;
        }
        grant(fd, kind == FileType::Directory)?;
    }
    Ok(())
}

/// Recorre las entradas que reciben escritura y llama a `grant` con cada una. De una en una: así
/// los descriptores abiertos no crecen con el tamaño de `~` (el límite blando suele ser 1024).
/// `Err` si no puede leer algo de la cadena: nunca da permisos a medias.
fn visit(
    protected: &[PathBuf],
    grant: &mut dyn FnMut(OwnedFd, bool) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let chains = chains(protected)?;
    let (blocked, dirs) = blocked_and_dirs(&chains)?;
    for (dir, path) in &dirs {
        list_dir(dir, path, &blocked, grant)?;
    }
    Ok(())
}

/// Los descriptores que recibirían escritura (para las pruebas; producción usa `visit` de uno en uno).
#[cfg(test)]
pub(crate) fn grants(protected: &[PathBuf]) -> Result<Vec<OwnedFd>, Failure> {
    let mut fds = Vec::new();
    visit(protected, &mut |fd, _| {
        fds.push(fd);
        Ok(())
    })?;
    Ok(fds)
}

/// La barrera solo cuenta si quedó entera y con `no_new_privs`.
pub(crate) fn enforced(status: RulesetStatus, no_new_privs: bool) -> bool {
    status == RulesetStatus::FullyEnforced && no_new_privs
}

/// El conjunto de reglas para `protected`, creado pero sin aplicar a nadie. `Err` si el núcleo no
/// tiene Landlock con ABI ≥ 3 o si la enumeración falla.
fn build(protected: &[PathBuf]) -> Result<RulesetCreated, Failure> {
    let handled = AccessFs::from_write(ABI_MIN);
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(handled)
        .and_then(Ruleset::create)
        .map_err(|e| Failure::new(NO_LANDLOCK, format!("crear las reglas: {e}")))?;
    visit(protected, &mut |fd, dir| {
        // A un archivo suelto solo se le da lo que admite un archivo (escribir y truncar).
        let access = if dir {
            handled
        } else {
            handled & AccessFs::from_file(ABI_MIN)
        };
        (&mut ruleset)
            .add_rule(PathBeneath::new(fd, access))
            .map_err(|e| Failure::new(NO_LANDLOCK, format!("añadir una regla: {e}")))?;
        Ok(())
    })?;
    Ok(ruleset)
}

/// Restringe el hilo que llama con `ruleset`. `Err` si no quedó entera o sin `no_new_privs`.
fn restrict(ruleset: RulesetCreated) -> Result<(), Failure> {
    let status = ruleset
        .restrict_self()
        .map_err(|e| Failure::new(NO_LANDLOCK, format!("restrict_self: {e}")))?;
    let shown = format!(
        "estado {:?}, no_new_privs {}",
        status.ruleset, status.no_new_privs
    );
    if !enforced(status.ruleset, status.no_new_privs) {
        return Err(Failure::new(NO_LANDLOCK, shown));
    }
    Ok(())
}

/// Hilos de la barrera como mucho que el que espera dio por perdidos y siguen vivos (un FUSE
/// colgado los deja en estado D con sus descriptores). Con tantos, se rechaza al momento sin crear
/// otro: un bucle del modelo no agota los descriptores del demonio.
const MAX_STUCK: usize = 4;
/// Los de producción; las pruebas llevan su propio contador.
static STUCK: AtomicUsize = AtomicUsize::new(0);

// Estado de cada paso, entre su hilo y el que lo espera: el primero que cambia `RUNNING` decide.
const RUNNING: u8 = 0;
const DONE: u8 = 1;
const ABANDONED: u8 = 2;

/// Lo que espera a un paso. Al soltarse (con el resultado, por plazo vencido o porque se soltó el
/// futuro del turno): si el hilo sigue, lo cuenta como perdido; si ya acabó y dejó algo sin
/// recoger, lo suelta con `abandon`.
struct Waiting<T> {
    state: Arc<AtomicU8>,
    stuck: &'static AtomicUsize,
    rx: oneshot::Receiver<T>,
    abandon: fn(T),
}

impl<T> Drop for Waiting<T> {
    fn drop(&mut self) {
        let gave_up =
            self.state
                .compare_exchange(RUNNING, ABANDONED, Ordering::SeqCst, Ordering::SeqCst);
        if gave_up.is_ok() {
            self.stuck.fetch_add(1, Ordering::SeqCst);
        } else if let Ok(late) = self.rx.try_recv() {
            (self.abandon)(late);
        }
    }
}

/// Corre `f` en un hilo nuevo de un solo uso, dentro del runtime (el `spawn` de tokio lo usa), y lo
/// espera sin bloquear el runtime, con plazo `limit`. No se usa `spawn_blocking`: sus hilos se
/// reutilizan y uno restringido lo quedaría para siempre. Lo que llegue cuando ya nadie lo espera
/// se pasa a `abandon` (para un hijo: matar su grupo). Con `MAX_STUCK` hilos perdidos y vivos en
/// `stuck`, falla al momento sin crear otro.
pub(crate) async fn off_thread<T: Send + 'static>(
    limit: Duration,
    stuck: &'static AtomicUsize,
    f: impl FnOnce() -> T + Send + 'static,
    abandon: fn(T),
) -> Result<T, Failure> {
    let lost = stuck.load(Ordering::SeqCst);
    if lost >= MAX_STUCK {
        return Err(Failure::new(
            TIMED_OUT,
            format!("ya hay {lost} hilos de la barrera colgados; no se crea otro"),
        ));
    }
    let runtime = tokio::runtime::Handle::try_current()
        .map_err(|e| Failure::new(INTERNAL, format!("sin runtime de tokio: {e}")))?;
    let (tx, rx) = oneshot::channel();
    let state = Arc::new(AtomicU8::new(RUNNING));
    let theirs = Arc::clone(&state);
    std::thread::Builder::new()
        .name(THREAD_NAME.to_owned())
        .spawn(move || {
            // El runtime es `current_thread`: sin entrar, el `spawn` de tokio no tiene reactor.
            let _entered = runtime.enter();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
            let late = theirs
                .compare_exchange(RUNNING, DONE, Ordering::SeqCst, Ordering::SeqCst)
                .is_err();
            if late {
                stuck.fetch_sub(1, Ordering::SeqCst);
            }
            match outcome {
                Ok(value) if late => abandon(value),
                Ok(value) => {
                    // Si el que espera se fue justo ahora, el valor vuelve en el `Err`.
                    if let Err(value) = tx.send(value) {
                        abandon(value);
                    }
                }
                // `tx` se suelta sin enviar: el que espera lo ve como fallo interno.
                Err(panic) => {
                    let what = panic
                        .downcast_ref::<&str>()
                        .map(|s| (*s).to_owned())
                        .or_else(|| panic.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "sin texto".to_owned());
                    tracing::error!("barrera: el hilo entró en pánico: {what}");
                }
            }
        })
        .map_err(|e| Failure::new(INTERNAL, format!("crear el hilo: {e}")))?;
    let mut waiting = Waiting {
        state,
        stuck,
        rx,
        abandon,
    };
    match tokio::time::timeout(limit, &mut waiting.rx).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(_)) => Err(Failure::new(
            INTERNAL,
            "el hilo de la barrera entró en pánico",
        )),
        Err(_) => Err(Failure::new(
            TIMED_OUT,
            format!("el hilo de la barrera tardó más de {limit:?}"),
        )),
    }
}

/// Las reglas ya preparadas para un comando: cada etapa de la tubería las aplica en su hilo.
#[derive(Debug)]
pub(crate) struct Prepared(RulesetCreated);

/// Prepara la barrera para `protected` en un hilo propio con plazo (enumerar es lo que puede
/// colgarse). Va una vez antes de lanzar ninguna etapa: si falla, no ha corrido nada.
pub(crate) async fn prepare(protected: &[PathBuf]) -> Result<Prepared, Failure> {
    let protected = protected.to_vec();
    off_thread(
        STEP_TIMEOUT,
        &STUCK,
        move || build(&protected).map(Prepared),
        |_| tracing::warn!("barrera: la preparación acabó tras el plazo; sin hijo que parar"),
    )
    .await?
}

/// Lo que da el hilo que lanza: `Err` de fuera si la barrera no se aplicó.
pub(crate) type Spawned = Result<io::Result<(Child, Own)>, Failure>;

/// Un lanzamiento que llegó cuando ya nadie lo esperaba: se mata el grupo del hijo (sus nietos
/// también) y se suelta (`kill_on_drop`); lo recoge la cola de huérfanos de tokio o `reaper::sweep`.
pub(crate) fn abandon_spawned(late: Spawned) {
    let Ok(Ok((child, own))) = late else {
        tracing::warn!("barrera: el lanzamiento acabó tras el plazo sin hijo que parar");
        return;
    };
    let pid = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(Pid::from_raw);
    // El hijo es nuestro y aún no se ha recogido: su grupo es el de su tubería.
    let killed = pid
        .ok_or(Errno::SRCH)
        .and_then(|pid| getpgid(Some(pid)))
        .and_then(|pgid| kill_process_group(pgid, Signal::KILL));
    match killed {
        Ok(()) => tracing::warn!(
            pid = own.pid(),
            "barrera: el lanzamiento acabó tras el plazo; había hijo y se mató su grupo"
        ),
        Err(e) => tracing::warn!(
            pid = own.pid(),
            "barrera: el lanzamiento acabó tras el plazo; había hijo y no se pudo matar su grupo: {e}"
        ),
    }
    drop(child);
    drop(own);
}

impl Prepared {
    /// Llama a `spawn` en un hilo de un solo uso restringido con estas reglas: lo que lance hereda
    /// la barrera y el hilo muere al volver, así que el demonio sigue libre. Si la barrera no se
    /// aplica entera o vence el plazo, falla cerrado: el `Err` de fuera y `spawn` no se llama (o,
    /// si llega tarde, se mata lo lanzado con su grupo).
    pub(crate) async fn spawn(
        &self,
        spawn: impl FnOnce() -> io::Result<(Child, Own)> + Send + 'static,
    ) -> Spawned {
        let ruleset = self
            .0
            .try_clone()
            .map_err(|e| Failure::new(INTERNAL, format!("duplicar las reglas: {e}")))?;
        off_thread(
            STEP_TIMEOUT,
            &STUCK,
            move || {
                restrict(ruleset)?;
                Ok(spawn())
            },
            abandon_spawned,
        )
        .await?
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

    //! Puras, sin núcleo: qué rutas reciben permiso de escritura (sin aplicar ninguna regla).
    //! Un permiso se identifica por `(dev, ino)` del descriptor devuelto, como en el ADR-43b.

    use super::{
        INTERNAL, MAX_STUCK, Spawned, TIMED_OUT, TOO_MANY, abandon_spawned, enforced, grants,
        off_thread,
    };
    use crate::reaper;
    use landlock::RulesetStatus;
    use std::collections::HashSet;
    use std::fs;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tempfile::TempDir;

    type Id = (u64, u64);

    /// Un `home` temporal: `.config/dayana/config.toml`, `a/`, `.config/b/`, `f.txt` y
    /// `link -> .config/dayana`.
    struct Tree {
        _tmp: TempDir,
        home: PathBuf,
    }

    fn tree() -> Tree {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp
            .path()
            .canonicalize()
            .expect("canonicalize")
            .join("home");
        for d in ["a", ".config/b", ".config/dayana"] {
            fs::create_dir_all(home.join(d)).expect("crear carpeta");
        }
        fs::write(home.join(".config/dayana/config.toml"), "x").expect("config");
        fs::write(home.join("f.txt"), "x").expect("f.txt");
        symlink(".config/dayana", home.join("link")).expect("link");
        Tree { _tmp: tmp, home }
    }

    /// Identidad de la propia entrada (un enlace simbólico no se sigue).
    fn id(p: &Path) -> Id {
        let s = rustix::fs::lstat(p).unwrap_or_else(|e| panic!("lstat {}: {e}", p.display()));
        (s.st_dev, s.st_ino)
    }

    fn granted(fds: &[OwnedFd]) -> HashSet<Id> {
        fds.iter()
            .map(|fd| {
                let s = rustix::fs::fstat(fd).expect("fstat del descriptor");
                (s.st_dev, s.st_ino)
            })
            .collect()
    }

    fn grants_of(protected: &[&Path]) -> HashSet<Id> {
        let protected: Vec<PathBuf> = protected.iter().map(|p| p.to_path_buf()).collect();
        granted(&grants(&protected).expect("grants"))
    }

    #[test]
    fn siblings_of_the_protected_chain_get_permission() {
        let t = tree();
        let got = grants_of(&[&t.home.join(".config/dayana")]);
        for ok in ["a", ".config/b", "f.txt"] {
            assert!(
                got.contains(&id(&t.home.join(ok))),
                "{ok} debía recibir permiso"
            );
        }
    }

    #[test]
    fn protected_folder_its_ancestors_and_links_get_none() {
        let t = tree();
        let protected = t.home.join(".config/dayana");
        let got = grants_of(&[&protected]);
        assert!(!got.contains(&id(&protected)), "la carpeta protegida");
        for ancestor in protected.ancestors().skip(1) {
            assert!(
                !got.contains(&id(ancestor)),
                "el antepasado {} no debía recibir permiso",
                ancestor.display()
            );
        }
        // Un enlace simbólico no se abre con permiso, ni siquiera el que apunta a lo protegido.
        assert!(!got.contains(&id(&t.home.join("link"))), "link");
    }

    #[test]
    fn without_the_dayana_folder_dot_config_stays_blocked() {
        let t = tree();
        let protected = t.home.join(".config/dayana");
        fs::remove_file(t.home.join("link")).expect("quitar link");
        fs::remove_dir_all(&protected).expect("quitar dayana");
        let got = grants_of(&[&protected]);
        // Nadie puede crear `dayana` dentro de `.config`; el resto de `.config` sí se escribe.
        assert!(!got.contains(&id(&t.home.join(".config"))), ".config");
        assert!(!got.contains(&id(&t.home)), "home");
        assert!(got.contains(&id(&t.home.join(".config/b"))), ".config/b");
    }

    #[test]
    fn two_protected_paths_block_both_chains() {
        // `XDG_CONFIG_HOME=~/xdg`: la configuración está en dos sitios.
        let t = tree();
        let (first, second) = (t.home.join(".config/dayana"), t.home.join("xdg/dayana"));
        fs::create_dir_all(&second).expect("xdg/dayana");
        fs::create_dir_all(t.home.join("xdg/otra")).expect("xdg/otra");
        let got = grants_of(&[&first, &second]);
        for blocked in [".config", ".config/dayana", "xdg", "xdg/dayana"] {
            assert!(!got.contains(&id(&t.home.join(blocked))), "{blocked}");
        }
        for ok in ["a", ".config/b", "xdg/otra", "f.txt"] {
            assert!(got.contains(&id(&t.home.join(ok))), "{ok}");
        }
    }

    #[test]
    fn a_protected_path_given_as_a_link_is_also_taken_resolved() {
        let t = tree();
        let got = grants_of(&[&t.home.join("link")]);
        assert!(
            !got.contains(&id(&t.home.join(".config/dayana"))),
            "destino"
        );
        assert!(!got.contains(&id(&t.home.join(".config"))), ".config");
        assert!(got.contains(&id(&t.home.join(".config/b"))), ".config/b");
    }

    /// Devuelve los permisos a su sitio al soltarse, para que el `TempDir` pueda borrarse.
    struct Restore(PathBuf);

    impl Drop for Restore {
        fn drop(&mut self) {
            // En un Drop de pruebas no hay a quién devolver el error.
            if fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755)).is_err() {
                eprintln!(
                    "no se pudieron restaurar los permisos de {}",
                    self.0.display()
                );
            }
        }
    }

    #[test]
    fn an_unreadable_ancestor_is_an_error_not_a_silent_skip() {
        if rustix::process::geteuid().is_root() {
            eprintln!(
                "AVISO: root lee cualquier carpeta; se omite la prueba del antepasado ilegible"
            );
            return;
        }
        let t = tree();
        let dot_config = t.home.join(".config");
        // Se puede atravesar (x) pero no listar (sin r): la ruta protegida existe y no se enumera.
        fs::set_permissions(&dot_config, fs::Permissions::from_mode(0o300)).expect("chmod");
        let _restore = Restore(dot_config);
        let protected = vec![t.home.join(".config/dayana")];
        assert!(
            grants(&protected).is_err(),
            "con un antepasado ilegible no debe haber permisos a medias"
        );
    }

    #[test]
    fn only_fully_enforced_with_no_new_privs_counts() {
        use RulesetStatus::{FullyEnforced, NotEnforced, PartiallyEnforced};
        // `RulesetStatus` no es `Copy`: el arreglo se crea en cada vuelta y cada estado se usa una vez.
        for nnp in [true, false] {
            for status in [FullyEnforced, PartiallyEnforced, NotEnforced] {
                let want = matches!(status, FullyEnforced) && nnp;
                let shown = format!("{status:?}");
                assert_eq!(enforced(status, nnp), want, "{shown} nnp={nnp}");
            }
        }
    }

    #[test]
    fn a_sibling_with_the_protected_name_gets_permission_and_the_protected_one_does_not() {
        // Se compara por `(dev, ino)`, no por nombre: `~/dayana` es una entrada más de `~`.
        let t = tree();
        fs::create_dir_all(t.home.join("dayana")).expect("~/dayana");
        let got = grants_of(&[&t.home.join(".config/dayana")]);
        assert!(got.contains(&id(&t.home.join("dayana"))), "~/dayana");
        assert!(
            !got.contains(&id(&t.home.join(".config/dayana"))),
            ".config/dayana"
        );
    }

    /// `extra` archivos más en `~` (que ya tiene `a`, `.config`, `f.txt` y `link`).
    fn tree_with(extra: usize) -> Tree {
        let t = tree();
        for i in 0..extra {
            fs::write(t.home.join(format!("n{i}")), "").expect("entrada");
        }
        t
    }

    #[test]
    fn more_than_max_entries_in_an_ancestor_fails_closed() {
        let t = tree_with(4097);
        let e = grants(&[t.home.join(".config/dayana")]).expect_err("4101 entradas en ~");
        assert_eq!(e.category(), TOO_MANY, "{e}");
        assert!(e.to_string().contains(&*t.home.to_string_lossy()), "{e}");
    }

    #[test]
    fn a_big_but_normal_home_still_works() {
        let t = tree_with(1500);
        assert!(grants(&[t.home.join(".config/dayana")]).is_ok());
    }

    #[test]
    fn a_relative_protected_path_is_an_error() {
        let e = grants(&[PathBuf::from(".config/dayana")]).expect_err("ruta relativa");
        assert_eq!(e.category(), INTERNAL, "{e}");
    }

    /// Estado del proceso `pid` en `/proc` (`None` si ya no existe).
    fn proc_state(pid: u32) -> Option<char> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat.rsplit_once(") ")?.1.chars().next()
    }

    /// Espera hasta 4 s a que `pid` muera (o quede zombi hasta que lo recojan).
    async fn dies(pid: u32) -> bool {
        for _ in 0..200 {
            if matches!(proc_state(pid), None | Some('Z')) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    /// Un pid escrito en `path` (por el hijo de prueba), si ya está.
    fn read_pid(path: &Path) -> Option<u32> {
        fs::read_to_string(path).ok()?.trim().parse().ok()
    }

    #[tokio::test]
    async fn a_step_past_its_deadline_fails_without_blocking_the_runtime_and_kills_the_late_group()
    {
        static STUCK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        // El runtime sigue atendiendo otra tarea mientras el hilo está colgado.
        let ticks = Arc::new(AtomicUsize::new(0));
        let ticker = {
            let ticks = Arc::clone(&ticks);
            tokio::spawn(async move {
                loop {
                    ticks.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
        };
        let tmp = tempfile::tempdir().expect("tempdir");
        let grandchild = tmp.path().join("nieto");
        let child_pid = Arc::new(Mutex::new(None));
        let late_pid = Arc::clone(&child_pid);
        let script = format!("sleep 30 & echo $! > '{}'; wait", grandchild.display());
        let witness = grandchild.clone();
        // Como un `visit` colgado en un FUSE: tarda más que el plazo y luego lanza (con un nieto).
        let got = off_thread(
            Duration::from_millis(50),
            &STUCK,
            move || -> Spawned {
                std::thread::sleep(Duration::from_millis(300));
                let mut cmd = tokio::process::Command::new("sh");
                cmd.arg("-c")
                    .arg(script)
                    .process_group(0)
                    .kill_on_drop(true);
                #[allow(clippy::disallowed_methods)] // dentro de `spawn_own`, como el ejecutor
                let spawned = reaper::spawn_own(|| cmd.spawn(), tokio::process::Child::id);
                if let Ok((child, _)) = &spawned {
                    *late_pid.lock().expect("pid") = child.id();
                }
                // Que el nieto ya exista cuando se mate el grupo: si no, la prueba no probaría nada.
                for _ in 0..200 {
                    if read_pid(&witness).is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(spawned)
            },
            abandon_spawned,
        )
        .await;
        let e = got.expect_err("debía vencer el plazo");
        assert_eq!(e.category(), TIMED_OUT, "{e}");
        assert!(ticks.load(Ordering::SeqCst) >= 3, "el runtime se bloqueó");
        // Lo que llega tarde se mata con su grupo: el `sh` y el `sleep 30` que dejó.
        let mut pids = None;
        for _ in 0..200 {
            let child = *child_pid.lock().expect("pid");
            if let (Some(child), Some(nieto)) = (child, read_pid(&grandchild)) {
                pids = Some((child, nieto));
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (child, nieto) = pids.expect("el paso tardío debía lanzar el hijo y el nieto");
        assert!(dies(child).await, "el hijo lanzado tarde seguía vivo");
        assert!(
            dies(nieto).await,
            "el nieto del hijo lanzado tarde seguía vivo"
        );
        ticker.abort();
        assert_eq!(
            STUCK.load(Ordering::SeqCst),
            0,
            "el hilo tardío debía descontarse"
        );
    }

    #[tokio::test]
    async fn with_max_stuck_threads_alive_the_next_step_fails_at_once_without_a_thread() {
        static STUCK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        static STARTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let limit = Duration::from_millis(100);
        let hang = || {
            STARTED.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(1500));
        };
        for n in 1..=MAX_STUCK {
            let e = off_thread(limit, &STUCK, hang, drop)
                .await
                .expect_err("colgado");
            assert_eq!(e.category(), TIMED_OUT, "{e}");
            assert_eq!(STUCK.load(Ordering::SeqCst), n);
        }
        // El quinto: al momento, con la misma categoría y sin crear hilo (`hang` no corre).
        let t = std::time::Instant::now();
        let e = off_thread(limit, &STUCK, hang, drop)
            .await
            .expect_err("con 4 colgados");
        assert!(
            t.elapsed() < limit,
            "debía fallar al momento: {:?}",
            t.elapsed()
        );
        assert_eq!(e.category(), TIMED_OUT, "{e}");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            STARTED.load(Ordering::SeqCst),
            MAX_STUCK,
            "se creó otro hilo"
        );
        // Al acabar los colgados (aunque tarde) se descuentan y se vuelve a poder.
        for _ in 0..200 {
            if STUCK.load(Ordering::SeqCst) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(STUCK.load(Ordering::SeqCst), 0);
        let ok = off_thread(limit, &STUCK, || 7, drop).await;
        assert_eq!(ok.expect("ya sin colgados"), 7);
    }

    #[tokio::test]
    async fn a_panic_in_the_barrier_thread_is_an_error_not_a_hang() {
        static STUCK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let got = off_thread(
            Duration::from_secs(5),
            &STUCK,
            || -> u8 { panic!("prueba de pánico en el hilo de la barrera") },
            drop,
        )
        .await;
        assert_eq!(got.expect_err("pánico").category(), INTERNAL);
        assert_eq!(STUCK.load(Ordering::SeqCst), 0);
    }
}
