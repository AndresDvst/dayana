//! Barrera Landlock de `run_command` (ADR-43b, R-96): el hijo no puede escribir en la configuración
//! de Dayana. Se aplica en un hilo de un solo uso que lanza y muere: el demonio nunca queda
//! restringido. Sin `unsafe` propio (ADR-22): las llamadas al sistema van dentro del crate `landlock`.
//!
//! Landlock solo admite listas de permitidos. Para «todo menos la configuración» se da escritura
//! *beneath* a cada entrada hermana de la cadena de antepasados de cada ruta protegida; los
//! antepasados y las rutas protegidas no llevan regla, así que quedan sin escritura.

use landlock::{
    ABI, AccessFs, CompatLevel, Compatible, PathBeneath, Ruleset, RulesetAttr, RulesetCreatedAttr,
    RulesetStatus,
};
use rustix::fs::{Dir, FileType, Mode, OFlags, fstat, openat};
use rustix::io::Errno;
use std::collections::HashSet;
use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

/// ABI mínima: la 3 trae `TRUNCATE`; sin ella pasaría un `truncate -s0 config.toml`.
const ABI_MIN: ABI = ABI::V3;
/// Entradas como mucho por antepasado: acota el tiempo y las reglas de un `/tmp` enorme. Pasado el
/// tope, falla cerrado.
const MAX_ENTRIES: usize = 4096;

/// Identidad de una entrada: `(dev, ino)`. Comparar así, y no por nombre, evita que un cambio de
/// nombre en mitad de la enumeración dé permiso sobre lo protegido.
type Id = (u64, u64);

/// Recorre las entradas que reciben escritura y llama a `grant` con cada una, abierta con `O_PATH`
/// sin seguir enlaces, y si es carpeta. De una en una: así los descriptores abiertos no crecen con
/// el tamaño de `~` o de `/tmp` (el límite blando suele ser 1024). `Err` si no puede leer algo de la
/// cadena: nunca da permisos a medias.
fn visit(
    protected: &[PathBuf],
    grant: &mut dyn FnMut(OwnedFd, bool) -> io::Result<()>,
) -> io::Result<()> {
    // Cada ruta tal cual y resuelta: un enlace en la ruta no deja libre su destino.
    let mut chains = Vec::with_capacity(protected.len() * 2);
    for p in protected {
        if !p.is_absolute() {
            return Err(io::Error::other("una ruta protegida no es absoluta"));
        }
        chains.push(p.clone());
        match std::fs::canonicalize(p) {
            Ok(real) => chains.push(real),
            // Si no existe, su último antepasado existente queda bloqueado y nadie puede crearla.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    // Primero todo lo bloqueado (rutas y antepasados), luego la enumeración: un antepasado más
    // profundo es una entrada de otro menos profundo y no debe recibir permiso.
    let mut blocked: HashSet<Id> = HashSet::new();
    let mut listed: HashSet<Id> = HashSet::new();
    let mut dirs: Vec<OwnedFd> = Vec::new();
    for leaf in &chains {
        // La propia ruta: el enlace (`lstat`) y su destino (`stat`).
        for st in [rustix::fs::lstat(leaf), rustix::fs::stat(leaf)] {
            match st {
                Ok(st) => {
                    blocked.insert((st.st_dev, st.st_ino));
                }
                Err(Errno::NOENT) => {}
                Err(e) => return Err(e.into()),
            }
        }
        for dir in leaf.ancestors().skip(1) {
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
            let fd = match rustix::fs::open(dir, flags, Mode::empty()) {
                Ok(fd) => fd,
                // Lo que aún no existe no tiene entradas que permitir.
                Err(Errno::NOENT) => continue,
                Err(e) => return Err(e.into()),
            };
            let st = fstat(&fd)?;
            blocked.insert((st.st_dev, st.st_ino));
            if listed.insert((st.st_dev, st.st_ino)) {
                dirs.push(fd);
            }
        }
    }
    for dir in &dirs {
        let mut entries = Dir::read_from(dir)?;
        let mut count = 0;
        while let Some(entry) = entries.read() {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            count += 1;
            if count > MAX_ENTRIES {
                return Err(io::Error::other(format!(
                    "una carpeta de la ruta de la configuración tiene más de {MAX_ENTRIES} entradas"
                )));
            }
            let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let fd = match openat(dir, name, flags, Mode::empty()) {
                Ok(fd) => fd,
                // Se borró entre listar y abrir: no queda nada a lo que dar permiso.
                Err(Errno::NOENT) => continue,
                Err(e) => return Err(e.into()),
            };
            let st = fstat(&fd)?;
            let kind = FileType::from_raw_mode(st.st_mode);
            // Un enlace simbólico nunca recibe permiso, ni siquiera el que apunta a otro sitio.
            if kind == FileType::Symlink || blocked.contains(&(st.st_dev, st.st_ino)) {
                continue;
            }
            grant(fd, kind == FileType::Directory)?;
        }
    }
    Ok(())
}

/// Los descriptores que recibirían escritura (para las pruebas; producción usa `visit` de uno en uno).
#[cfg(test)]
pub(crate) fn grants(protected: &[PathBuf]) -> io::Result<Vec<OwnedFd>> {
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

/// Restringe el hilo que llama: solo puede escribir en lo que da `visit`. `Err` si el núcleo no
/// tiene Landlock con ABI ≥ 3 o la barrera no quedó entera.
fn confine(protected: &[PathBuf]) -> io::Result<()> {
    let handled = AccessFs::from_write(ABI_MIN);
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(handled)
        .and_then(Ruleset::create)
        .map_err(io::Error::other)?;
    visit(protected, &mut |fd, dir| {
        // A un archivo suelto solo se le da lo que admite un archivo (escribir y truncar).
        let access = if dir {
            handled
        } else {
            handled & AccessFs::from_file(ABI_MIN)
        };
        (&mut ruleset)
            .add_rule(PathBeneath::new(fd, access))
            .map_err(io::Error::other)?;
        Ok(())
    })?;
    let status = ruleset.restrict_self().map_err(io::Error::other)?;
    if !enforced(status.ruleset, status.no_new_privs) {
        return Err(io::Error::other(
            "Landlock no quedó aplicado entero o sin no_new_privs",
        ));
    }
    Ok(())
}

/// Llama a `spawn` en un hilo de un solo uso restringido con Landlock: lo que lance hereda la
/// barrera y el hilo muere al volver, así que el demonio sigue libre (no se usa `spawn_blocking`:
/// sus hilos se reutilizan). Si la barrera no se aplica entera, falla cerrado: `Err` y `spawn` no
/// se llama. Necesita estar dentro del runtime de tokio (el `spawn` de tokio lo usa).
pub(crate) fn spawn_confined<T: Send>(
    protected: &[PathBuf],
    spawn: impl FnOnce() -> io::Result<T> + Send,
) -> io::Result<T> {
    let runtime = tokio::runtime::Handle::try_current().map_err(io::Error::other)?;
    std::thread::scope(|s| {
        let worker = std::thread::Builder::new()
            .name("dayana-barrera".to_owned())
            .spawn_scoped(s, move || {
                // El runtime es `current_thread`: sin entrar, el `spawn` de tokio no tiene reactor.
                let _entered = runtime.enter();
                confine(protected)?;
                spawn()
            })?;
        // Unido a mano: un pánico vuelve como `Err` y `scope` no lo relanza.
        worker
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("el hilo de la barrera entró en pánico")))
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

    //! Puras, sin núcleo: qué rutas reciben permiso de escritura (sin aplicar ninguna regla).
    //! Un permiso se identifica por `(dev, ino)` del descriptor devuelto, como en el ADR-43b.

    use super::{enforced, grants};
    use landlock::RulesetStatus;
    use std::collections::HashSet;
    use std::fs;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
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
}
