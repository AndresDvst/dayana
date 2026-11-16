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

use landlock::{
    ABI, AccessFs, CompatLevel, Compatible, PathBeneath, Ruleset, RulesetAttr, RulesetCreated,
    RulesetCreatedAttr, RulesetStatus,
};
use rustix::fs::{Dir, FileType, Mode, OFlags, fstat, openat};
use rustix::io::Errno;
use std::collections::HashSet;
use std::fmt;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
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

/// Corre `f` en un hilo nuevo de un solo uso, dentro del runtime (el `spawn` de tokio lo usa), y lo
/// espera sin bloquear el runtime, con plazo `limit`. No se usa `spawn_blocking`: sus hilos se
/// reutilizan y uno restringido lo quedaría para siempre. Si vence, el valor que llegue tarde se
/// suelta en ese hilo: un hijo lanzado tarde muere por su `kill_on_drop` y, sin su `Own`, lo recoge
/// la cola de huérfanos de tokio o `reaper::sweep`.
pub(crate) async fn off_thread<T: Send + 'static>(
    limit: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    let runtime = tokio::runtime::Handle::try_current()
        .map_err(|e| Failure::new(INTERNAL, format!("sin runtime de tokio: {e}")))?;
    let (tx, rx) = oneshot::channel();
    std::thread::Builder::new()
        .name(THREAD_NAME.to_owned())
        .spawn(move || {
            // El runtime es `current_thread`: sin entrar, el `spawn` de tokio no tiene reactor.
            let _entered = runtime.enter();
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
                Ok(value) => {
                    // El `Err` trae el valor de vuelta y se suelta aquí mismo (ver arriba).
                    if tx.send(value).is_err() {
                        tracing::warn!(
                            "barrera: el paso acabó después del plazo; lo lanzado se mata al soltarse"
                        );
                    }
                }
                // `tx` se suelta sin enviar: el receptor lo ve como fallo interno.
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
    match tokio::time::timeout(limit, rx).await {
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
    off_thread(STEP_TIMEOUT, move || build(&protected).map(Prepared)).await?
}

impl Prepared {
    /// Llama a `spawn` en un hilo de un solo uso restringido con estas reglas: lo que lance hereda
    /// la barrera y el hilo muere al volver, así que el demonio sigue libre. Si la barrera no se
    /// aplica entera o vence el plazo, falla cerrado: el `Err` de fuera y `spawn` no se llama (o,
    /// si llega tarde, lo lanzado se mata).
    pub(crate) async fn spawn<T: Send + 'static>(
        &self,
        spawn: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> Result<io::Result<T>, Failure> {
        let ruleset = self
            .0
            .try_clone()
            .map_err(|e| Failure::new(INTERNAL, format!("duplicar las reglas: {e}")))?;
        off_thread(STEP_TIMEOUT, move || {
            restrict(ruleset)?;
            Ok(spawn())
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

    //! Puras, sin núcleo: qué rutas reciben permiso de escritura (sin aplicar ninguna regla).
    //! Un permiso se identifica por `(dev, ino)` del descriptor devuelto, como en el ADR-43b.

    use super::{INTERNAL, TIMED_OUT, TOO_MANY, enforced, grants, off_thread};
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

    #[tokio::test]
    async fn a_step_past_its_deadline_fails_without_blocking_the_runtime_and_kills_what_comes_late()
    {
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
        let pid = Arc::new(Mutex::new(None));
        let late_pid = Arc::clone(&pid);
        // Como un `visit` colgado en un FUSE: tarda más que el plazo y luego lanza.
        let got = off_thread(Duration::from_millis(50), move || {
            std::thread::sleep(Duration::from_millis(300));
            #[allow(clippy::disallowed_methods)] // un hijo de prueba, fuera del demonio
            let child = tokio::process::Command::new("sleep")
                .arg("30")
                .kill_on_drop(true)
                .spawn()
                .expect("lanzar sleep");
            *late_pid.lock().expect("pid") = child.id();
            child
        })
        .await;
        let e = got.expect_err("debía vencer el plazo");
        assert_eq!(e.category(), TIMED_OUT, "{e}");
        assert!(ticks.load(Ordering::SeqCst) >= 3, "el runtime se bloqueó");
        // Lo que llega tarde se mata: el `sleep 30` muere (o queda zombi hasta que lo recojan).
        let mut dead = false;
        for _ in 0..200 {
            let launched = *pid.lock().expect("pid");
            if let Some(pid) = launched
                && matches!(proc_state(pid), None | Some('Z'))
            {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        ticker.abort();
        assert!(dead, "el hijo lanzado tarde seguía vivo: {:?}", pid.lock());
    }

    #[tokio::test]
    async fn a_panic_in_the_barrier_thread_is_an_error_not_a_hang() {
        let got = off_thread(Duration::from_secs(5), || -> u8 {
            panic!("prueba de pánico en el hilo de la barrera")
        })
        .await;
        assert_eq!(got.expect_err("pánico").category(), INTERNAL);
    }
}
