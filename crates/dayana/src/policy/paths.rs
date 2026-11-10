//! Rutas protegidas (RF-05, CC-09.5, arquitectura §10.3): qué rutas piden confirmación, incluso para
//! leerse, y cuáles no se tocan nunca. Se compara por componentes tras canonicalizar.

use super::risk::PolicyEnv;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Piden confirmación para cualquier acceso, también leer, relativas a la carpeta personal (§10.3,
/// CC-09.5 y G2 de U02: SEC M3, M5 y M6).
const CONFIRM_READ: [&str; 34] = [
    ".ssh",
    ".gnupg",
    ".local/share/keyrings",
    ".password-store",
    ".config/gh",
    ".config/glab-cli",
    ".config/microsoft-edge",
    ".netrc",
    ".config/dayana",
    ".claude/.credentials.json",
    ".git-credentials",
    ".config/git/credentials",
    ".docker/config.json",
    ".aws",
    ".kube",
    ".npmrc",
    ".pypirc",
    ".cargo/credentials.toml",
    ".mozilla",
    ".config/google-chrome",
    ".bash_history",
    ".zsh_history",
    ".psql_history",
    ".config/rclone",
    ".var/app",
    ".config/chromium",
    ".config/BraveSoftware",
    // Base de datos, binario de Piper y modelos.
    ".local/share/dayana",
    ".claude.json",
    ".config/opera",
    ".config/vivaldi",
    ".thunderbird",
    ".config/NetworkManager",
    // Lo protegido que se borra con aprobación no queda legible aquí.
    ".local/share/Trash",
];

/// Piden confirmación solo al escribir: lo que se ejecuta al arrancar o al usarse (CC-09.5 y G2 de
/// U02: SEC M1 y M5). Los antepasados con nombre van además de sus hijos: si un hijo es un enlace,
/// solo su propia entrada protege el destino.
const CONFIRM_WRITE: [&str; 34] = [
    ".config/autostart",
    ".config/systemd",
    ".config/environment.d",
    ".local/bin",
    ".local/share/applications",
    ".local/share/gnome-shell",
    ".local/share/gnome-shell/extensions",
    ".local/share/dbus-1",
    ".local/share/dbus-1/services",
    ".local/share/nautilus",
    ".local/share/nautilus/scripts",
    ".local/share/systemd",
    ".config/gnome-session",
    ".cargo",
    ".cargo/bin",
    ".cargo/config.toml",
    ".profile",
    ".bash_profile",
    ".bash_login",
    ".bash_logout",
    ".bashrc",
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".xprofile",
    ".xsessionrc",
    ".config/fish",
    ".inputrc",
    ".pam_environment",
    ".gitconfig",
    ".config/git",
    ".config/mimeapps.list",
    ".config/nvim",
    ".vimrc",
];

/// No se leen ni se escriben nunca (§10.3).
const NEVER: [&str; 2] = [".config/dayana/secrets.toml", ".config/gcloud"];

/// Enlaces que se siguen como mucho al resolver una ruta, igual que `MAXSYMLINKS` de Linux.
const MAX_LINKS: u32 = 40;

/// Cómo se va a usar la ruta. `Write` cubre también crear, mover, copiar y borrar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    /// Búsqueda recursiva: además de la propia ruta, cuenta un antepasado de una ruta protegida de lectura.
    Search,
}

/// Resultado de `protection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protection {
    /// Ruta normal.
    Free,
    /// Pide confirmación (`Reason::ProtectedPath`).
    Confirm,
    /// Prohibida siempre (`Deny`).
    Never,
}

/// Protección de `path` para ese acceso. Lee el sistema de archivos (`lstat` y `readlink`) para
/// resolver los enlaces. Una ruta relativa da `Never`; un error de E/S, `Confirm`. Nunca `Free`.
pub fn protection(path: &Path, access: Access, env: &PolicyEnv) -> Protection {
    match check(path, access, env) {
        Ok(p) => p,
        Err(e) => {
            // Falla cerrado: sin saber adónde lleva la ruta, se pregunta. `?path` escapa los saltos de
            // línea y los caracteres de control del registro.
            // shortcut: un error de E/S en una ruta Never da Confirm, no Deny; aceptable porque exige una carpeta ilegible bajo ~/.config
            tracing::warn!(path = ?path, error = %e, "no se pudo resolver la ruta");
            Protection::Confirm
        }
    }
}

fn check(path: &Path, access: Access, env: &PolicyEnv) -> io::Result<Protection> {
    // `parse` ya las rechaza: si llega una, es un fallo de programa. Aprobarla la ejecutaría contra la
    // carpeta actual del demonio, que podría alcanzar `secrets.toml`.
    if !path.is_absolute() || !env.home.is_absolute() {
        return Ok(Protection::Never);
    }
    let real = resolve(path)?;
    let never = roots(&NEVER, env)?;
    if never.iter().any(|r| real.starts_with(r)) {
        return Ok(Protection::Never);
    }
    let read = roots(&CONFIRM_READ, env)?;
    if read.iter().any(|r| real.starts_with(r))
        || sensitive_name(path)
        || sensitive_name(&real)
        || in_proc_pid(&real)
    {
        return Ok(Protection::Confirm);
    }
    let hit = match access {
        Access::Read => false,
        Access::Write => {
            roots(&CONFIRM_WRITE, env)?
                .iter()
                .any(|r| real.starts_with(r))
                || in_git_hooks(path)
                || in_git_hooks(&real)
        }
        // Recorrer un antepasado acaba leyendo lo protegido que cuelga de él; en /proc, cada proceso.
        Access::Search => {
            real.starts_with("/proc") || read.iter().chain(&never).any(|r| r.starts_with(&real))
        }
    };
    Ok(if hit {
        Protection::Confirm
    } else {
        Protection::Free
    })
}

/// Las raíces de una lista, resueltas: `~/.ssh` o `~/.bashrc` pueden ser enlaces (gestores de
/// dotfiles). Si una no se resuelve, no se sabe adónde lleva y todo da `Confirm`.
fn roots(list: &[&str], env: &PolicyEnv) -> io::Result<Vec<PathBuf>> {
    list.iter().map(|r| resolve(&env.home.join(r))).collect()
}

/// Como `realpath -m`: sigue cada enlace, también los rotos, y lo que no existe se añade tal cual.
/// Un `..` quita el último componente ya resuelto, que nunca es un enlace, así que `x/../.ssh` con
/// `x` inexistente, o un `..` tras un enlace, caen donde caerían de verdad.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    let mut out = PathBuf::from("/");
    let mut todo = pending(path);
    let mut links = 0;
    while let Some(name) = todo.pop() {
        if name == ".." {
            out.pop();
            continue;
        }
        let next = out.join(&name);
        match fs::symlink_metadata(&next) {
            Ok(m) if m.file_type().is_symlink() => {
                // Los enlaces de /proc/<pid> (`fd/*`, `cwd`, `root`) abren el objeto, no la ruta que
                // muestra `readlink`, y un `..` tras ellos no se puede seguir. Lo de ahí ya da Confirm.
                if in_proc_pid(&next) {
                    return Ok(next);
                }
                links += 1;
                if links > MAX_LINKS {
                    return Err(io::Error::other("demasiados enlaces simbólicos"));
                }
                let target = fs::read_link(&next)?;
                if target.as_os_str().is_empty() {
                    return Err(io::Error::other("enlace simbólico sin destino"));
                }
                if target.is_absolute() {
                    out = PathBuf::from("/");
                }
                todo.extend(pending(&target));
            }
            Ok(_) => out = next,
            // Un archivo nuevo se compara donde se crearía.
            Err(e) if e.kind() == io::ErrorKind::NotFound => out = next,
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// Componentes por resolver, al revés para usarlos como pila; `..` va como texto.
fn pending(path: &Path) -> Vec<OsString> {
    path.components()
        .rev()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_os_string()),
            Component::ParentDir => Some(OsString::from("..")),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
        })
        .collect()
}

/// Claves SSH y archivos de credenciales por su nombre exacto; los `.pub` no cuentan (CC-09.9).
const KEY_NAMES: [&[u8]; 10] = [
    b"id_rsa",
    b"id_dsa",
    b"id_ecdsa",
    b"id_ed25519",
    b"id_ecdsa_sk",
    b"id_ed25519_sk",
    b"credentials",
    b"credentials.json",
    b"credentials.toml",
    b"credentials.db",
];

/// Extensiones de claves y certificados con clave privada, sin distinguir mayúsculas (CC-09.9).
const KEY_EXTENSIONS: [&[u8]; 4] = [b".pem", b".key", b".p12", b".pfx"];

/// Algún componente empieza por `.env` (`.env`, `.env.local`, `.envrc`…), es la papelera de un disco
/// (`.Trash`, `.Trash-1000`) o es una clave o unas credenciales por su nombre (`KEY_NAMES`,
/// `KEY_EXTENSIONS`). Así, leerlo pide confirmación y el recorrido previo a una búsqueda lo encuentra.
pub(super) fn sensitive_name(path: &Path) -> bool {
    path.iter().any(|c| {
        let b = c.as_encoded_bytes();
        b.starts_with(b".env")
            || b == b".Trash"
            || b.starts_with(b".Trash-")
            || KEY_NAMES.contains(&b)
            || KEY_EXTENSIONS.iter().any(|e| {
                b.len()
                    .checked_sub(e.len())
                    .and_then(|start| b.get(start..))
                    .is_some_and(|end| end.eq_ignore_ascii_case(e))
            })
    })
}

/// `/proc/<pid>`, `/proc/self` o `/proc/thread-self`, o algo dentro: `cmdline`, `environ`, `mem` y
/// `fd/*` de otro proceso del mismo uid pueden llevar tokens (SEC M4).
fn in_proc_pid(path: &Path) -> bool {
    path.starts_with("/proc")
        && path.iter().nth(2).is_some_and(|c| {
            c == "self" || c == "thread-self" || c.as_encoded_bytes().iter().all(u8::is_ascii_digit)
        })
}

/// `.git/hooks` o `.git/config` en cualquier repositorio, también los de submódulos
/// (`.git/modules/x/hooks`), o la propia `.git`: moverla o copiarla entera trae sus hooks.
fn in_git_hooks(path: &Path) -> bool {
    let git = OsStr::new(".git");
    path.file_name() == Some(git)
        || path
            .iter()
            .skip_while(|c| *c != git)
            .skip(1)
            .any(|c| c == "hooks" || c == "config")
}

#[cfg(test)]
mod tests {
    use super::Access::{Read, Search, Write};
    use super::Protection::{Confirm, Free, Never};
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use tempfile::TempDir;

    /// Una carpeta personal de mentira. Nada fuera del `TempDir`.
    struct Fx {
        _tmp: TempDir,
        env: PolicyEnv,
    }

    fn fx() -> Fx {
        let tmp = TempDir::new().expect("TempDir");
        let env = PolicyEnv {
            home: tmp.path().to_path_buf(),
            uid: 1000,
            daemon_pid: 4242,
            tainted: false,
        };
        Fx { _tmp: tmp, env }
    }

    impl Fx {
        fn h(&self, rel: &str) -> PathBuf {
            self.env.home.join(rel)
        }

        fn dir(&self, rel: &str) {
            std::fs::create_dir_all(self.h(rel)).expect("crear carpeta");
        }

        fn file(&self, rel: &str) {
            let p = self.h(rel);
            std::fs::create_dir_all(p.parent().expect("padre")).expect("crear padre");
            std::fs::write(p, "x").expect("crear archivo");
        }

        fn prot(&self, rel: &str, a: Access) -> Protection {
            protection(&self.h(rel), a, &self.env)
        }

        /// `{p}0 → {p}1 → … → {p}{n-1} → target`: resolver `{p}0` sigue `n` enlaces.
        fn chain(&self, p: &str, n: usize, target: &Path) {
            for i in 0..n {
                let to = if i + 1 == n {
                    target.to_path_buf()
                } else {
                    self.h(&format!("{p}{}", i + 1))
                };
                symlink(to, self.h(&format!("{p}{i}"))).expect("symlink");
            }
        }
    }

    /// Confirmar para leer (arquitectura §10.3, CC-09.5 y G2 de U02).
    const READ_PROTECTED: [&str; 34] = [
        ".ssh",
        ".gnupg",
        ".local/share/keyrings",
        ".password-store",
        ".config/gh",
        ".config/glab-cli",
        ".config/microsoft-edge",
        ".netrc",
        ".config/dayana",
        ".claude/.credentials.json",
        ".git-credentials",
        ".config/git/credentials",
        ".docker/config.json",
        ".aws",
        ".kube",
        ".npmrc",
        ".pypirc",
        ".cargo/credentials.toml",
        ".mozilla",
        ".config/google-chrome",
        ".bash_history",
        ".zsh_history",
        ".psql_history",
        ".config/rclone",
        ".var/app",
        ".config/chromium",
        ".config/BraveSoftware",
        ".local/share/dayana",
        ".claude.json",
        ".config/opera",
        ".config/vivaldi",
        ".thunderbird",
        ".config/NetworkManager",
        ".local/share/Trash",
    ];

    /// Destinos de escritura protegidos que no lo están para leer.
    const WRITE_ONLY_PROTECTED: [&str; 34] = [
        ".config/autostart",
        ".config/systemd",
        ".config/environment.d",
        ".local/bin",
        ".local/share/applications",
        ".local/share/gnome-shell",
        ".local/share/gnome-shell/extensions",
        ".local/share/dbus-1",
        ".local/share/dbus-1/services",
        ".local/share/nautilus",
        ".local/share/nautilus/scripts",
        ".local/share/systemd",
        ".config/gnome-session",
        ".cargo",
        ".cargo/bin",
        ".cargo/config.toml",
        ".profile",
        ".bash_profile",
        ".bash_login",
        ".bash_logout",
        ".bashrc",
        ".zshenv",
        ".zprofile",
        ".zshrc",
        ".xprofile",
        ".xsessionrc",
        ".config/fish",
        ".inputrc",
        ".pam_environment",
        ".gitconfig",
        ".config/git",
        ".config/mimeapps.list",
        ".config/nvim",
        ".vimrc",
    ];

    #[test]
    fn cada_ruta_de_lectura_protegida_pide_confirmacion_ella_y_lo_que_cuelga() {
        let f = fx();
        for rel in READ_PROTECTED {
            for a in [Read, Write] {
                assert_eq!(f.prot(rel, a), Confirm, "{rel} {a:?}");
                assert_eq!(
                    f.prot(&format!("{rel}/sub/a"), a),
                    Confirm,
                    "{rel}/sub/a {a:?}"
                );
            }
        }
    }

    #[test]
    fn cada_destino_de_escritura_protegido_pide_confirmacion_solo_al_escribir() {
        let f = fx();
        for rel in WRITE_ONLY_PROTECTED {
            assert_eq!(f.prot(rel, Write), Confirm, "{rel}");
            assert_eq!(
                f.prot(&format!("{rel}/sub/a"), Write),
                Confirm,
                "{rel}/sub/a"
            );
            assert_eq!(f.prot(rel, Read), Free, "{rel} al leer");
            assert_eq!(
                f.prot(&format!("{rel}/sub/a"), Read),
                Free,
                "{rel}/sub/a al leer"
            );
        }
    }

    #[test]
    fn crear_un_archivo_de_arranque_que_no_existe_pide_confirmacion() {
        let f = fx();
        assert!(!f.h(".bash_profile").exists());
        assert_eq!(f.prot(".bash_profile", Write), Confirm);
        assert_eq!(f.prot(".config/fish/config.fish", Write), Confirm);
    }

    #[test]
    fn los_archivos_de_arranque_solo_cuentan_en_la_carpeta_personal() {
        let f = fx();
        assert_eq!(f.prot("proyecto/.bashrc", Write), Free);
    }

    #[test]
    fn git_hooks_y_git_config_se_protegen_en_cualquier_sitio_solo_al_escribir() {
        let f = fx();
        for rel in [
            "repo/.git/hooks/pre-commit",
            "a/b/.git/config",
            "repo/.git/hooks",
        ] {
            assert_eq!(f.prot(rel, Write), Confirm, "{rel}");
            assert_eq!(f.prot(rel, Read), Free, "{rel} al leer");
        }
        assert_eq!(f.prot("repo/.git/HEAD", Write), Free);
        assert_eq!(f.prot("repo/hooks/a", Write), Free);
    }

    #[test]
    fn cualquier_env_pide_confirmacion_en_cualquier_componente() {
        let f = fx();
        for rel in [
            ".env",
            ".env.local",
            "proyecto/.env",
            ".env.d/a",
            "a/.envrc/b",
        ] {
            assert_eq!(f.prot(rel, Read), Confirm, "{rel}");
            assert_eq!(f.prot(rel, Write), Confirm, "{rel}");
        }
        assert_eq!(f.prot("entorno/a.txt", Read), Free);
    }

    #[test]
    fn secrets_toml_y_gcloud_no_se_tocan_nunca() {
        let f = fx();
        for rel in [
            ".config/dayana/secrets.toml",
            ".config/gcloud",
            ".config/gcloud/a",
            ".config/gcloud/legacy/credentials.db",
        ] {
            for a in [Read, Write] {
                assert_eq!(f.prot(rel, a), Never, "{rel} {a:?}");
            }
        }
        // El resto de la carpeta de Dayana solo pide confirmación.
        assert_eq!(f.prot(".config/dayana/config.toml", Read), Confirm);
    }

    #[test]
    fn todo_proc_pid_pide_confirmacion_y_los_archivos_de_primer_nivel_no() {
        let f = fx();
        let p = |s: &str, a| protection(Path::new(s), a, &f.env);
        // Un proceso real que no es este: su `cmdline` existe de verdad.
        let mut hijo = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("lanzar sleep");
        let otro = format!("/proc/{}/cmdline", hijo.id());
        let r = p(&otro, Read);
        hijo.kill().expect("matar sleep");
        hijo.wait().expect("esperar sleep");
        assert_eq!(r, Confirm, "{otro}");
        for s in [
            "/proc/self",
            "/proc/self/environ",
            "/proc/self/cmdline",
            "/proc/self/mem",
            // Enlaces mágicos: `readlink` daría `/dev/pts/0` o la carpeta actual, que son libres.
            "/proc/self/fd/0",
            "/proc/self/cwd",
            "/proc/self/cwd/../../a/.ssh/id",
            "/proc/thread-self/environ",
            "/proc/1234/status",
            "/proc/1234",
            // `/proc/net` y `/proc/mounts` enlazan a `self`.
            "/proc/net/dev",
        ] {
            for a in [Read, Write, Search] {
                assert_eq!(p(s, a), Confirm, "{s} {a:?}");
            }
        }
        for s in [
            "/proc/cpuinfo",
            "/proc/meminfo",
            "/proc/uptime",
            "/proc/loadavg",
            "/proc/version",
            "/proc",
        ] {
            assert_eq!(p(s, Read), Free, "{s}");
        }
        // Recorrer /proc pasa por cada proceso.
        assert_eq!(p("/proc", Search), Confirm);
    }

    #[test]
    fn un_enlace_hacia_proc_self_pide_confirmacion() {
        let f = fx();
        symlink("/proc/self/fd/0", f.h("x")).expect("symlink");
        symlink("/proc/self", f.h("yo")).expect("symlink");
        assert_eq!(f.prot("x", Read), Confirm);
        assert_eq!(f.prot("yo/environ", Read), Confirm);
    }

    #[test]
    fn la_comparacion_es_por_componentes_no_por_prefijo_de_texto() {
        let f = fx();
        for rel in [
            ".sshold/a",
            ".ssh-notas",
            ".awsome",
            "x.ssh/a",
            ".config/ghost",
        ] {
            assert_eq!(f.prot(rel, Read), Free, "{rel}");
            assert_eq!(f.prot(rel, Write), Free, "{rel}");
        }
    }

    #[test]
    fn una_ruta_normal_es_libre() {
        let f = fx();
        f.file("Documentos/a.txt");
        for a in [Read, Write, Search] {
            assert_eq!(f.prot("Documentos/a.txt", a), Free, "{a:?}");
            assert_eq!(f.prot("Documentos/no-existe/b.txt", a), Free, "{a:?}");
        }
        // Lo que lee `claude_code.list_sessions` no es una credencial.
        assert_eq!(f.prot(".claude/projects/a.jsonl", Read), Free);
    }

    #[test]
    fn una_ruta_relativa_o_un_home_relativo_se_niegan() {
        let f = fx();
        let relativo = PolicyEnv {
            home: PathBuf::from("casa"),
            ..f.env.clone()
        };
        for a in [Read, Write, Search] {
            for rel in ["a.txt", "./a.txt", "../a.txt", ""] {
                assert_eq!(
                    protection(Path::new(rel), a, &f.env),
                    Never,
                    "{rel:?} {a:?}"
                );
            }
            assert_eq!(
                protection(Path::new("/srv/a"), a, &relativo),
                Never,
                "{a:?}"
            );
        }
    }

    #[test]
    fn un_enlace_simbolico_a_ssh_pide_confirmacion() {
        // `config` y no `id_ed25519`, que ya pide confirmación por su nombre.
        let f = fx();
        f.file(".ssh/config");
        symlink(f.h(".ssh"), f.h("enlace")).expect("symlink");
        symlink(f.h(".ssh/config"), f.h("clave")).expect("symlink");
        assert_eq!(f.prot("enlace", Read), Confirm);
        assert_eq!(f.prot("enlace/config", Read), Confirm);
        // Archivo que no existe tras el enlace.
        assert_eq!(f.prot("enlace/nuevo", Read), Confirm);
        assert_eq!(f.prot("clave", Read), Confirm);
    }

    #[test]
    fn un_enlace_a_una_ruta_de_escritura_protegida_pide_confirmacion_al_escribir() {
        let f = fx();
        f.dir(".local/bin");
        symlink(f.h(".local/bin"), f.h("atajo")).expect("symlink");
        assert_eq!(f.prot("atajo/sudo", Write), Confirm);
        assert_eq!(f.prot("atajo/sudo", Read), Free);
    }

    #[test]
    fn un_enlace_a_secrets_toml_no_se_toca_nunca() {
        let f = fx();
        f.file(".config/dayana/secrets.toml");
        symlink(f.h(".config/dayana/secrets.toml"), f.h("s")).expect("symlink");
        assert_eq!(f.prot("s", Read), Never);
        assert_eq!(f.prot("s", Write), Never);
    }

    #[test]
    fn un_enlace_roto_hacia_una_ruta_protegida_cuenta_como_ella() {
        let f = fx();
        f.dir(".ssh");
        symlink(f.h(".ssh/nuevo"), f.h("roto")).expect("symlink");
        assert!(!f.h(".ssh/nuevo").exists());
        assert_eq!(f.prot("roto", Write), Confirm);
        assert_eq!(f.prot("roto", Read), Confirm);
    }

    #[test]
    fn un_archivo_que_no_existe_dentro_de_ssh_pide_confirmacion() {
        let f = fx();
        f.dir(".ssh");
        assert_eq!(f.prot(".ssh/no/existe/id", Read), Confirm);
        // Y con la propia `.ssh` sin crear.
        let g = fx();
        assert_eq!(g.prot(".ssh/id", Read), Confirm);
    }

    #[test]
    fn los_puntos_punto_no_esconden_una_ruta_protegida() {
        let f = fx();
        f.dir("x");
        assert_eq!(f.prot("x/../.ssh/id", Read), Confirm);
        // Con la carpeta intermedia sin crear, un `..` léxico no debe saltarse la comparación.
        assert_eq!(f.prot("no-existe/../.ssh/id", Read), Confirm);
        assert_eq!(f.prot("no-existe/../.config/gcloud/a", Read), Never);
        assert_eq!(f.prot("no-existe/../.local/bin/x", Write), Confirm);
        // Salir de una carpeta protegida hacia una normal es libre.
        assert_eq!(f.prot(".ssh/../Documentos/a", Read), Free);
    }

    #[test]
    fn una_busqueda_sobre_un_antepasado_de_una_ruta_protegida_pide_confirmacion() {
        let f = fx();
        f.dir("Documentos");
        f.dir(".config");
        f.dir(".local/share");
        assert_eq!(protection(&f.env.home, Search, &f.env), Confirm);
        assert_eq!(f.prot(".config", Search), Confirm);
        assert_eq!(f.prot(".local/share", Search), Confirm);
        assert_eq!(protection(Path::new("/"), Search, &f.env), Confirm);
        // La propia ruta protegida y lo que cuelga de ella.
        assert_eq!(f.prot(".ssh", Search), Confirm);
        assert_eq!(f.prot(".ssh/sub", Search), Confirm);
        // Carpetas sin nada protegido debajo, y una ruta que solo protege la escritura.
        assert_eq!(f.prot("Documentos", Search), Free);
        assert_eq!(f.prot(".local/bin", Search), Free);
    }

    #[test]
    fn leer_o_listar_el_antepasado_no_pide_confirmacion() {
        let f = fx();
        assert_eq!(protection(&f.env.home, Read, &f.env), Free);
        assert_eq!(protection(&f.env.home, Write, &f.env), Free);
    }

    #[test]
    fn la_busqueda_sobre_un_antepasado_se_resuelve_tras_un_enlace() {
        let f = fx();
        f.dir(".config");
        symlink(f.h(".config"), f.h("c")).expect("symlink");
        assert_eq!(f.prot("c", Search), Confirm);
    }

    #[test]
    fn un_ciclo_o_una_cadena_de_mas_de_40_enlaces_falla_cerrado() {
        let f = fx();
        symlink(f.h("b"), f.h("a")).expect("symlink");
        symlink(f.h("a"), f.h("b")).expect("symlink");
        for a in [Read, Write, Search] {
            assert_eq!(f.prot("a", a), Confirm, "{a:?}");
            assert_eq!(f.prot("a/x", a), Confirm, "{a:?}");
        }
        f.dir("Documentos");
        f.chain("l", 41, &f.h("Documentos"));
        assert_eq!(f.prot("l0/a", Read), Confirm);
        // 40 justos se siguen, como en Linux.
        f.chain("m", 40, &f.h("Documentos"));
        assert_eq!(f.prot("m0/a", Read), Free);
    }

    #[test]
    fn una_ruta_que_sigue_tras_un_archivo_falla_cerrado() {
        // `ENOTDIR` no es `NotFound`: no se sabe adónde llevaría.
        let f = fx();
        f.file("archivo.txt");
        for a in [Read, Write, Search] {
            assert_eq!(f.prot("archivo.txt/sub", a), Confirm, "{a:?}");
        }
    }

    #[test]
    fn un_enlace_relativo_se_resuelve_desde_su_carpeta() {
        let f = fx();
        f.file(".ssh/id");
        f.dir("d");
        f.dir("otro");
        symlink(".ssh", f.h("x")).expect("symlink");
        symlink("../.ssh", f.h("d/s")).expect("symlink");
        symlink("../otro", f.h("d/l")).expect("symlink");
        assert_eq!(f.prot("x/id", Read), Confirm);
        assert_eq!(f.prot("d/s/id", Read), Confirm);
        assert_eq!(
            resolve(&f.h("d/l/a")).expect("resolver"),
            resolve(&f.h("otro/a")).expect("resolver")
        );
        assert_eq!(f.prot("d/l/a", Read), Free);
    }

    #[test]
    fn los_puntos_punto_tras_un_enlace_caen_donde_cae_el_enlace() {
        let f = fx();
        f.file(".ssh/sub/a");
        f.dir("Documentos/a");
        symlink(f.h(".ssh/sub"), f.h("l")).expect("symlink");
        symlink(f.h("Documentos/a"), f.h("enlace")).expect("symlink");
        // Quitando los `..` sobre el texto saldrían `~/id` y el padre de `~`, que son libres.
        assert_eq!(f.prot("l/../id", Read), Confirm);
        assert_eq!(f.prot("enlace/../../.ssh/id", Read), Confirm);
        // Y al revés: `enlace/..` es `~/Documentos`, no `~`.
        assert_eq!(f.prot("enlace/../.ssh/id", Read), Free);
    }

    #[test]
    fn una_raiz_protegida_que_es_un_enlace_protege_su_destino() {
        // Un gestor de dotfiles: `~/.ssh → ~/dotfiles/ssh`.
        let f = fx();
        f.file("dotfiles/ssh/id");
        symlink(f.h("dotfiles/ssh"), f.h(".ssh")).expect("symlink");
        assert_eq!(f.prot("dotfiles/ssh/id", Read), Confirm);
        // Si la raíz no se resuelve, no se sabe qué ruta real protege: todo pide confirmación.
        let g = fx();
        g.file("dotfiles/ssh/id");
        g.file("Documentos/a.txt");
        g.chain("l", 41, &g.h("dotfiles/ssh"));
        symlink(g.h("l0"), g.h(".ssh")).expect("symlink");
        assert_eq!(g.prot("dotfiles/ssh/id", Read), Confirm);
        assert_eq!(g.prot("Documentos/a.txt", Read), Confirm);
    }

    #[test]
    fn un_hook_de_git_se_protege_tambien_a_traves_de_un_enlace() {
        let f = fx();
        f.dir("repo/.git/hooks");
        f.dir("ganchos");
        f.dir("otro/.git");
        // El enlace lleva a los hooks, o los hooks son un enlace a una carpeta normal.
        symlink(f.h("repo/.git/hooks"), f.h("atajo")).expect("symlink");
        symlink(f.h("ganchos"), f.h("otro/.git/hooks")).expect("symlink");
        assert_eq!(f.prot("atajo/pre-commit", Write), Confirm);
        assert_eq!(f.prot("otro/.git/hooks/pre-commit", Write), Confirm);
        assert_eq!(f.prot("ganchos/pre-commit", Write), Free);
        // Los de un submódulo.
        assert_eq!(
            f.prot("repo/.git/modules/x/hooks/pre-commit", Write),
            Confirm
        );
    }

    #[test]
    fn un_env_se_protege_tambien_a_traves_de_un_enlace() {
        let f = fx();
        f.file(".env.local");
        f.file("normal.txt");
        symlink(f.h(".env.local"), f.h("x")).expect("symlink");
        symlink(f.h("normal.txt"), f.h(".env")).expect("symlink");
        for a in [Read, Write] {
            assert_eq!(f.prot("x", a), Confirm, "{a:?}");
            assert_eq!(f.prot(".env", a), Confirm, "{a:?}");
        }
    }

    #[test]
    fn una_clave_o_unas_credenciales_piden_confirmacion_por_su_nombre_en_cualquier_carpeta() {
        let f = fx();
        for rel in [
            "proyecto/id_rsa",
            "proyecto/id_dsa",
            "proyecto/id_ecdsa",
            "a/id_ed25519",
            "a/id_ecdsa_sk",
            "a/id_ed25519_sk",
            "a/credentials",
            "a/credentials.json",
            "a/credentials.toml",
            "a/credentials.db",
            "certs/server.key",
            "certs/ca.pem",
            "certs/yo.p12",
            "certs/yo.pfx",
            "certs/YO.PFX",
            "id_rsa/a",
        ] {
            for a in [Read, Write, Search] {
                assert_eq!(f.prot(rel, a), Confirm, "{rel} {a:?}");
            }
        }
        for rel in [
            "a/id_rsa.pub",
            "a/id_ed25519.pub",
            "src/credentials.rs",
            "a/server.keys",
            "a/llave",
            "a/pem",
            "a/id_rsa2",
        ] {
            assert_eq!(f.prot(rel, Read), Free, "{rel}");
        }
    }

    #[test]
    fn lo_que_esta_en_una_papelera_pide_confirmacion_para_leer() {
        let f = fx();
        for rel in [
            ".local/share/Trash/files/notas.txt",
            "usb/.Trash-1000/files/notas.txt",
            "usb/.Trash/1000/files/notas.txt",
        ] {
            assert_eq!(f.prot(rel, Read), Confirm, "{rel}");
        }
        assert_eq!(f.prot("usb/.Trashy/a", Read), Free);
    }
}
