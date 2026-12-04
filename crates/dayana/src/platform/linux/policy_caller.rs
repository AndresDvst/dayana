//! Lectura de `/proc` para clasificar al emisor D-Bus (ADR-02); solo de Linux. La parte pura,
//! `classify`, sigue en `policy/caller.rs`.

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::policy::caller::{
    CallerClass, CallerExe, CallerInfo, DaemonContext, GNOME_SHELL, classify, ui_path,
};
use crate::procfs;

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

/// Lee ejecutable y antecesores de `pid` bajo `root` (en producción, `/proc`).
fn read_caller_in(root: &Path, pid: u32) -> io::Result<CallerInfo> {
    let exe_link = root.join(pid.to_string()).join("exe");
    let link = fs::read_link(&exe_link)?;
    // El único final válido es el PID 1: un PPid 0 antes, un ciclo o una cadena larga son error.
    let ancestors = procfs::ancestors(root, pid).strict()?;
    // Un exec durante el recorrido invalida lo leído. El pidfd no ve un exec: lo cubren esta
    // relectura y `same_file` tras clasificar. Sin prueba automática (exigiría un exec real a mitad
    // del recorrido); se acepta así (F2.6): un exec hacia `dayana-ui` exige código del mismo
    // usuario, y los hijos del modelo se deniegan por ascendencia.
    if fs::read_link(&exe_link)? != link {
        return Err(invalid(format!(
            "el ejecutable del PID {pid} cambió al leerlo"
        )));
    }
    let exe = if link.as_os_str().as_bytes().ends_with(b" (deleted)") {
        CallerExe::Deleted
    } else {
        CallerExe::Path(link)
    };
    Ok(CallerInfo {
        pid,
        exe,
        ancestors,
    })
}

/// Mismo archivo por (dev, ino); un fallo de lectura cuenta como distinto.
fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

// Límites aceptados (F2.6, ADR-16): la reutilización del PID la cubre el pidfd obligatorio de
// dbus.rs (leído antes y después de clasificar) y un exec a mitad de la lectura, la relectura de
// `exe` y `same_file`. Window se define por no descender del demonio, que es *subreaper* (F2-U19,
// R-21): un `dayana-ui` que se desliga (doble fork o `setsid`) sigue descendiendo de él y da `None`.
// R-22 (cerrado en F4-U09, ADR-28): lo que se lanza a través de un proceso fuera de su árbol
// (`systemd-run --user`, `gnome-terminal`, un `tmux` o `screen` ya abiertos, `at`/`cron`,
// `gio launch` o la activación por D-Bus, `flatpak-spawn --host`, `bwrap`, `ssh` a la propia
// máquina) ya no llega a Window: Window exige además que el padre directo sea el dueño verificado
// de `org.gnome.Shell`, y el resto de `dayana-ui` es `Terminal`, que no aprueba ni rechaza. El
// gesto humano de la TTY ya no cuenta: `--send` no aprueba. Límite aceptado: código del usuario
// que ya corre dentro de gnome-shell (otra extensión) puede lanzar un `dayana-ui` como la isla; por
// eso `gnome-shell` y `mutter` están en la lista negra (R-36) y el modelo no puede lanzarlos, y
// activar una extensión (`gnome-extensions enable`, `gsettings set`, `dconf write`) pide aprobación.
// También dan Window, a propósito, Alt+F2 y el lanzador de GNOME: los lanza gnome-shell por un gesto
// humano en el escritorio.
/// Lee `/proc` y clasifica; un error de lectura da `None`, nunca permiso.
#[must_use]
pub fn classify_pid(pid: u32, ctx: &DaemonContext, shell_pid: Option<u32>) -> Option<CallerClass> {
    classify_pid_in(Path::new(procfs::PROC_ROOT), pid, ctx, shell_pid)
}

/// ¿Es `/proc/<pid>/exe` el gnome-shell del sistema, comparado por inodo? Sirve para verificar al
/// dueño de `org.gnome.Shell` (`dbus::shell_owner`); un error de lectura da `false`.
#[must_use]
pub fn is_gnome_shell(pid: u32) -> bool {
    is_gnome_shell_in(Path::new(procfs::PROC_ROOT), pid, Path::new(GNOME_SHELL))
}

/// `root/<pid>/exe` es el mismo archivo que `shell`, por (dev, ino) y no por el texto de la ruta.
fn is_gnome_shell_in(root: &Path, pid: u32, shell: &Path) -> bool {
    same_file(&root.join(pid.to_string()).join("exe"), shell)
}

fn classify_pid_in(
    root: &Path,
    pid: u32,
    ctx: &DaemonContext,
    shell_pid: Option<u32>,
) -> Option<CallerClass> {
    let caller = match read_caller_in(root, pid) {
        Ok(caller) => caller,
        Err(e) => {
            tracing::debug!(pid, error = %e, "no se pudo leer /proc del emisor");
            return None;
        }
    };
    let class = classify(&caller, ctx, shell_pid)?;
    // readlink solo da el texto de la ruta (un bind mount en otro mount namespace lo falsea):
    // el archivo que ejecuta el proceso debe ser el esperado, comparado por (dev, ino).
    let expected = match class {
        CallerClass::Island => Some(PathBuf::from(GNOME_SHELL)),
        CallerClass::Window | CallerClass::Terminal | CallerClass::SudoWindow(_) => ui_path(ctx),
    };
    match expected {
        Some(path) if same_file(&root.join(pid.to_string()).join("exe"), &path) => Some(class),
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::approval::Approvals;
    use crate::policy::caller::SudoSlot;
    use crate::policy::caller::tests::{DAEMON_PID, SHELL, id, launched};
    use std::os::unix::fs::symlink;

    /// Directorio temporal único por prueba; se borra al soltarse, aunque la prueba falle.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("dayana-f1u08-{name}-{}", std::process::id()));
            fs::create_dir_all(&dir).expect("crea el temporal");
            Self(dir)
        }

        /// Simula `/proc/<pid>`: `status` con la línea de PPid dada y `exe` como enlace.
        fn proc_entry(&self, pid: u32, ppid_line: &str, exe: &Path) {
            let dir = self.0.join(pid.to_string());
            fs::create_dir_all(&dir).expect("crea <pid>");
            fs::write(dir.join("status"), format!("Name:\tfalso\n{ppid_line}\n"))
                .expect("escribe status");
            symlink(exe, dir.join("exe")).expect("crea exe");
        }

        /// Una entrada por cada (pid, ppid), todas con el mismo `exe`.
        fn chain(&self, exe: &Path, links: &[(u32, u32)]) {
            for &(pid, ppid) in links {
                self.proc_entry(pid, &format!("PPid:\t{ppid}"), exe);
            }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            if let Err(e) = fs::remove_dir_all(&self.0) {
                eprintln!("no se pudo borrar {}: {e}", self.0.display());
            }
        }
    }

    fn invalid_data(r: io::Result<CallerInfo>) -> bool {
        matches!(r, Err(e) if e.kind() == io::ErrorKind::InvalidData)
    }

    #[test]
    fn lector_proc_sobre_el_propio_proceso() {
        let info =
            read_caller_in(Path::new("/proc"), std::process::id()).expect("lee /proc propio");
        assert_eq!(info.pid, std::process::id());
        assert_eq!(
            info.exe,
            CallerExe::Path(std::env::current_exe().expect("current_exe"))
        );
        assert_eq!(
            info.ancestors.first(),
            Some(&std::os::unix::process::parent_id())
        );
        assert_eq!(info.ancestors.last(), Some(&1));
    }

    #[test]
    fn proc_simulado_cadena_hasta_el_pid_1() {
        let root = TempDir::new("cadena");
        root.chain(
            Path::new("/x/dayana-ui"),
            &[(300, 200), (200, 100), (100, 1)],
        );
        let info = read_caller_in(&root.0, 300).expect("cadena válida");
        assert_eq!(info.ancestors, [200, 100, 1]);
        assert_eq!(info.exe, CallerExe::Path(PathBuf::from("/x/dayana-ui")));
    }

    #[test]
    fn proc_simulado_ciclo_es_error() {
        let root = TempDir::new("ciclo");
        root.chain(Path::new("/x"), &[(300, 200), (200, 300)]);
        assert!(invalid_data(read_caller_in(&root.0, 300)));
    }

    #[test]
    fn proc_simulado_ciclo_que_no_pasa_por_el_pid_inicial() {
        let root = TempDir::new("ciclo2");
        root.chain(Path::new("/x"), &[(300, 200), (200, 100), (100, 200)]);
        assert!(invalid_data(read_caller_in(&root.0, 300)));
    }

    #[test]
    fn proc_simulado_tope_de_64_antecesores() {
        // k → k-1 hasta el 1: el PID 65 tiene 64 antecesores y el 66, 65.
        let root = TempDir::new("tope");
        let links: Vec<(u32, u32)> = (2..=66).map(|k| (k, k - 1)).collect();
        root.chain(Path::new("/x"), &links);
        assert_eq!(
            read_caller_in(&root.0, 65)
                .expect("64 vale")
                .ancestors
                .len(),
            64
        );
        assert!(invalid_data(read_caller_in(&root.0, 66)));
    }

    #[test]
    fn proc_simulado_ppid_ausente_o_no_numerico_es_error() {
        let root = TempDir::new("ppid");
        root.proc_entry(300, "Uid:\t1000", Path::new("/x"));
        root.proc_entry(301, "PPid:\tabc", Path::new("/x"));
        root.proc_entry(302, "PPid:\t-1", Path::new("/x"));
        for pid in [300, 301, 302] {
            assert!(invalid_data(read_caller_in(&root.0, pid)), "{pid}");
        }
    }

    #[test]
    fn proc_simulado_ppid_0_antes_del_1_es_error() {
        let root = TempDir::new("ppid0");
        root.chain(Path::new("/x"), &[(300, 200), (200, 0)]);
        assert!(invalid_data(read_caller_in(&root.0, 300)));
    }

    #[test]
    fn proc_simulado_ejecutable_borrado() {
        let root = TempDir::new("borrado");
        root.chain(Path::new("/x/dayana-ui (deleted)"), &[(300, 1)]);
        let info = read_caller_in(&root.0, 300).expect("cadena válida");
        assert_eq!(info.exe, CallerExe::Deleted);
    }

    /// Demonio en `<temporal>/bin/dayana`; devuelve también la ruta del `dayana-ui`
    /// hermano, sin crearlo.
    fn temp_ctx(root: &TempDir) -> (DaemonContext, PathBuf) {
        let bin = root.0.join("bin");
        fs::create_dir_all(&bin).expect("crea bin");
        let ctx = DaemonContext {
            pid: DAEMON_PID,
            exe: bin.join("dayana"),
            sudo: SudoSlot::new(Approvals::new()),
        };
        (ctx, bin.join("dayana-ui"))
    }

    #[test]
    fn exe_con_la_ruta_correcta_pero_sin_archivo_real_se_deniega() {
        let root = TempDir::new("colgante");
        let (ctx, ui) = temp_ctx(&root);
        root.chain(&ui, &[(300, 200), (200, 1)]);
        // classify solo ve el texto de la ruta y diría Window; same_file lo deniega.
        let info = read_caller_in(&root.0, 300).expect("cadena válida");
        assert_eq!(classify(&info, &ctx, Some(200)), Some(CallerClass::Window));
        assert_eq!(classify_pid_in(&root.0, 300, &ctx, Some(200)), None);
    }

    #[tokio::test]
    async fn sudo_window_por_classify_pid_in() {
        let root = TempDir::new("sudo");
        let (ctx, ui) = temp_ctx(&root);
        fs::write(&ui, "").expect("crea dayana-ui");
        // El PID real del hijo registrado; el `/proc` es simulado.
        let (pid, _window) = launched(&ctx.sudo, id(9));
        root.chain(&ui, &[(pid, DAEMON_PID), (DAEMON_PID, 1)]);
        assert_eq!(
            classify_pid_in(&root.0, pid, &ctx, SHELL),
            Some(CallerClass::SudoWindow(id(9)))
        );
        fs::remove_file(&ui).expect("borra dayana-ui");
        assert_eq!(classify_pid_in(&root.0, pid, &ctx, SHELL), None);
    }

    #[test]
    fn classify_pid_in_con_cadena_rota_se_deniega() {
        let root = TempDir::new("rota");
        let (ctx, ui) = temp_ctx(&root);
        fs::write(&ui, "").expect("crea dayana-ui");
        // Control: con la cadena completa es Window (también pasa la comparación dev/ino).
        root.chain(&ui, &[(300, 200), (200, 1)]);
        assert_eq!(
            classify_pid_in(&root.0, 300, &ctx, Some(200)),
            Some(CallerClass::Window)
        );
        // Misma UI, pero un PPid 0 a mitad de la cadena.
        root.chain(&ui, &[(400, 350), (350, 0)]);
        assert_eq!(classify_pid_in(&root.0, 400, &ctx, Some(350)), None);
    }

    #[test]
    fn classify_pid_in_distingue_window_de_terminal_por_el_padre() {
        let root = TempDir::new("terminal");
        let (ctx, ui) = temp_ctx(&root);
        fs::write(&ui, "").expect("crea dayana-ui");
        root.chain(&ui, &[(300, 200), (200, 1)]);
        assert_eq!(
            classify_pid_in(&root.0, 300, &ctx, Some(200)),
            Some(CallerClass::Window)
        );
        assert_eq!(
            classify_pid_in(&root.0, 300, &ctx, Some(201)),
            Some(CallerClass::Terminal)
        );
        assert_eq!(
            classify_pid_in(&root.0, 300, &ctx, None),
            Some(CallerClass::Terminal)
        );
        // Terminal también compara el inodo: sin el archivo real se deniega.
        fs::remove_file(&ui).expect("borra dayana-ui");
        assert_eq!(classify_pid_in(&root.0, 300, &ctx, Some(201)), None);
    }

    #[test]
    fn un_exe_que_no_es_gnome_shell_no_verifica_al_dueno() {
        let root = TempDir::new("falso-shell");
        let (_ctx, ui) = temp_ctx(&root);
        fs::write(&ui, "").expect("crea un archivo cualquiera");
        root.chain(&ui, &[(300, 1)]);
        // El texto de la ruta no basta: se compara el inodo con /usr/bin/gnome-shell.
        let gnome = Path::new(GNOME_SHELL);
        assert!(!is_gnome_shell_in(&root.0, 300, gnome));
        assert!(
            !is_gnome_shell_in(&root.0, 999, gnome),
            "sin /proc/<pid> es falso"
        );
    }

    #[test]
    fn is_gnome_shell_in_compara_el_inodo_y_no_el_contenido() {
        let root = TempDir::new("inodo-shell");
        let bin = root.0.join("bin");
        fs::create_dir_all(&bin).expect("crea bin");
        let shell = bin.join("gnome-shell");
        fs::write(&shell, "gnome-shell").expect("crea el shell de prueba");
        // Un enlace duro es el mismo inodo: es el shell aunque la ruta sea otra.
        let hard = bin.join("enlace-duro");
        fs::hard_link(&shell, &hard).expect("enlace duro");
        root.chain(&hard, &[(300, 1)]);
        assert!(is_gnome_shell_in(&root.0, 300, &shell));
        // Una copia con el mismo contenido es otro inodo: no lo es.
        let copy = bin.join("copia");
        fs::copy(&shell, &copy).expect("copia");
        root.chain(&copy, &[(301, 1)]);
        assert!(!is_gnome_shell_in(&root.0, 301, &shell));
    }

    #[test]
    fn same_file_compara_dev_e_ino() {
        let dir = TempDir::new("same");
        let a = dir.0.join("a");
        let b = dir.0.join("b");
        fs::write(&a, "x").expect("crea a");
        fs::write(&b, "x").expect("crea b");
        symlink(&a, dir.0.join("enlace")).expect("crea enlace");
        assert!(same_file(&a, &a));
        assert!(same_file(&dir.0.join("enlace"), &a));
        assert!(!same_file(&a, &b));
        assert!(!same_file(&a, &dir.0.join("no-existe")));
    }
}
