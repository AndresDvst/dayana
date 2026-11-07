//! Verificación del emisor D-Bus (arquitectura §4, ADR-02): `classify` es pura;
//! la lectura de `/proc` queda aparte y cualquier error equivale a `Denied`.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Tope de antecesores: una cadena más larga es anómala y da error (nunca se trunca,
/// porque truncar podría esconder al demonio y convertir un hijo suyo en `Window`).
const MAX_DEPTH: usize = 64;

const GNOME_SHELL: &str = "/usr/bin/gnome-shell";

/// Ejecutable del emisor según `readlink /proc/<pid>/exe`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CallerExe {
    Path(PathBuf),
    /// El enlace terminaba en " (deleted)": el binario fue reemplazado o borrado.
    Deleted,
}

/// Lo que se sabe del emisor, ya leído de `/proc`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CallerInfo {
    pid: u32,
    exe: CallerExe,
    /// Antecesores por `PPid`, del padre hacia arriba (hasta el PID 1).
    ancestors: Vec<u32>,
}

/// Contexto del demonio necesario para clasificar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonContext {
    pub pid: u32,
    /// `current_exe()` del demonio; el `dayana-ui` válido es `parent()/dayana-ui`.
    pub exe: PathBuf,
    /// PID exacto de cada ventana sudo lanzada, por id de aprobación.
    pub sudo_windows: HashMap<u64, u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallerClass {
    Island,
    Window,
    SudoWindow(u64),
    Denied,
}

/// Métodos D-Bus protegidos. En F1 solo existe `SendText`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    SendText,
}

/// El único `dayana-ui` válido: el hermano del binario del demonio.
fn ui_path(ctx: &DaemonContext) -> Option<PathBuf> {
    ctx.exe.parent().map(|dir| dir.join("dayana-ui"))
}

/// Clasifica al emisor. Pura: sin E/S.
fn classify(caller: &CallerInfo, ctx: &DaemonContext) -> CallerClass {
    // Lo primero: un binario borrado se deniega aunque su PID esté registrado.
    let CallerExe::Path(exe) = &caller.exe else {
        return CallerClass::Denied;
    };
    if exe == Path::new(GNOME_SHELL) {
        return CallerClass::Island;
    }
    if ui_path(ctx).as_ref() != Some(exe) {
        return CallerClass::Denied;
    }
    let from_daemon = caller.ancestors.contains(&ctx.pid);
    let mut ids = ctx
        .sudo_windows
        .iter()
        .filter(|(_, pid)| **pid == caller.pid)
        .map(|(id, _)| *id);
    if let Some(id) = ids.next() {
        // Un PID registrado solo puede ser su ventana sudo: hija del demonio y sin ambigüedad.
        return if from_daemon && ids.next().is_none() {
            CallerClass::SudoWindow(id)
        } else {
            CallerClass::Denied
        };
    }
    if from_daemon {
        CallerClass::Denied
    } else {
        CallerClass::Window
    }
}

/// Tabla de permisos método x clase.
#[must_use]
pub fn allowed(method: Method, class: CallerClass) -> bool {
    // Sin `_ =>`: cada `Method` nuevo debe decidir su permiso.
    match method {
        Method::SendText => matches!(class, CallerClass::Window),
    }
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

/// Lee ejecutable y antecesores de `pid` bajo `root` (en producción, `/proc`).
fn read_caller_in(root: &Path, pid: u32) -> io::Result<CallerInfo> {
    let exe_link = root.join(pid.to_string()).join("exe");
    let link = fs::read_link(&exe_link)?;
    let mut ancestors = Vec::new();
    let mut current = pid;
    // El único final válido es el PID 1: un PPid 0 antes, un ciclo o una cadena larga son error.
    while current != 1 {
        let parent = read_ppid(root, current)?;
        if parent == 0
            || parent == pid
            || ancestors.contains(&parent)
            || ancestors.len() == MAX_DEPTH
        {
            return Err(invalid(format!(
                "cadena de PPid rota, con ciclo o demasiado larga desde el PID {pid}"
            )));
        }
        ancestors.push(parent);
        current = parent;
    }
    // Un exec durante el recorrido invalida lo leído.
    // shortcut: sin prueba automática (exige un exec real a mitad del recorrido); el pidfd de dbus.rs fija el proceso pero no ve un exec, así que esta relectura sigue siendo la única defensa contra él; revisar en F2-U04.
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

/// `PPid` de `<root>/<pid>/status`; ausente o mal formado es error.
fn read_ppid(root: &Path, pid: u32) -> io::Result<u32> {
    let path = root.join(pid.to_string()).join("status");
    let status = fs::read_to_string(&path)?;
    match status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .map(|value| value.trim().parse::<u32>())
    {
        Some(Ok(ppid)) => Ok(ppid),
        _ => Err(invalid(format!("PPid ilegible en {}", path.display()))),
    }
}

/// Mismo archivo por (dev, ino); un fallo de lectura cuenta como distinto.
fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

// shortcut: la reutilización del PID la cubre el pidfd de dbus.rs (leído antes y después de clasificar), pero no un exec a mitad de la lectura de /proc; Window se define por no descender del demonio (evitable con doble fork o setsid): subreaper en F2-U02, el resto en F2-U04.
/// Lee `/proc` y clasifica; un error de lectura da `Denied`, nunca permiso.
#[must_use]
pub fn classify_pid(pid: u32, ctx: &DaemonContext) -> CallerClass {
    classify_pid_in(Path::new("/proc"), pid, ctx)
}

fn classify_pid_in(root: &Path, pid: u32, ctx: &DaemonContext) -> CallerClass {
    let caller = match read_caller_in(root, pid) {
        Ok(caller) => caller,
        Err(e) => {
            tracing::debug!(pid, error = %e, "no se pudo leer /proc del emisor");
            return CallerClass::Denied;
        }
    };
    let class = classify(&caller, ctx);
    // readlink solo da el texto de la ruta (un bind mount en otro mount namespace lo falsea):
    // el archivo que ejecuta el proceso debe ser el esperado, comparado por (dev, ino).
    let expected = match class {
        CallerClass::Island => Some(PathBuf::from(GNOME_SHELL)),
        CallerClass::Window | CallerClass::SudoWindow(_) => ui_path(ctx),
        CallerClass::Denied => None,
    };
    match expected {
        Some(path) if same_file(&root.join(pid.to_string()).join("exe"), &path) => class,
        _ => CallerClass::Denied,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const DAEMON_PID: u32 = 1000;

    fn ctx() -> DaemonContext {
        DaemonContext {
            pid: DAEMON_PID,
            exe: PathBuf::from("/opt/dayana/bin/dayana"),
            sudo_windows: HashMap::from([(7, 4242)]),
        }
    }

    fn caller(exe: &str, pid: u32, ancestors: &[u32]) -> CallerInfo {
        CallerInfo {
            pid,
            exe: CallerExe::Path(PathBuf::from(exe)),
            ancestors: ancestors.to_vec(),
        }
    }

    const UI: &str = "/opt/dayana/bin/dayana-ui";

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
    fn gnome_shell_es_isla() {
        let c = caller("/usr/bin/gnome-shell", 500, &[1]);
        assert_eq!(classify(&c, &ctx()), CallerClass::Island);
    }

    #[test]
    fn ui_hermano_que_no_desciende_del_demonio_es_ventana() {
        let c = caller(UI, 600, &[550, 1]);
        assert_eq!(classify(&c, &ctx()), CallerClass::Window);
    }

    #[test]
    fn ui_descendiente_del_demonio_sin_id_registrado_se_deniega() {
        let c = caller(UI, 601, &[DAEMON_PID, 1]);
        assert_eq!(classify(&c, &ctx()), CallerClass::Denied);
    }

    #[test]
    fn ui_en_otro_directorio_se_deniega() {
        let c = caller("/tmp/dayana-ui", 602, &[1]);
        assert_eq!(classify(&c, &ctx()), CallerClass::Denied);
    }

    #[test]
    fn sudo_window_solo_con_el_pid_exacto_registrado() {
        let ok = caller(UI, 4242, &[DAEMON_PID, 1]);
        assert_eq!(classify(&ok, &ctx()), CallerClass::SudoWindow(7));
        let otro = caller(UI, 4243, &[DAEMON_PID, 1]);
        assert_eq!(classify(&otro, &ctx()), CallerClass::Denied);
    }

    #[test]
    fn ejecutable_borrado_se_deniega_incluso_con_pid_registrado() {
        // Con el demonio entre los antecesores: sin la rama de Deleted daría SudoWindow(7).
        let mut c = caller(UI, 4242, &[DAEMON_PID, 1]);
        c.exe = CallerExe::Deleted;
        assert_eq!(classify(&c, &ctx()), CallerClass::Denied);
    }

    #[test]
    fn pid_registrado_que_no_desciende_del_demonio_se_deniega() {
        let c = caller(UI, 4242, &[550, 1]);
        assert_eq!(classify(&c, &ctx()), CallerClass::Denied);
    }

    #[test]
    fn mismo_pid_registrado_con_dos_ids_se_deniega() {
        let mut ctx = ctx();
        ctx.sudo_windows.insert(8, 4242);
        let c = caller(UI, 4242, &[DAEMON_PID, 1]);
        assert_eq!(classify(&c, &ctx), CallerClass::Denied);
    }

    #[test]
    fn herramientas_de_bus_se_deniegan() {
        for exe in ["/usr/bin/gdbus", "/usr/bin/busctl", "/usr/bin/python3"] {
            let c = caller(exe, 700, &[DAEMON_PID, 1]);
            assert_eq!(classify(&c, &ctx()), CallerClass::Denied, "{exe}");
        }
    }

    #[test]
    fn error_leyendo_proc_se_deniega() {
        // Un PID inexistente hace fallar la lectura de /proc.
        assert_eq!(classify_pid(u32::MAX, &ctx()), CallerClass::Denied);
    }

    #[test]
    fn tabla_send_text() {
        assert!(allowed(Method::SendText, CallerClass::Window));
        assert!(!allowed(Method::SendText, CallerClass::Island));
        assert!(!allowed(Method::SendText, CallerClass::SudoWindow(7)));
        assert!(!allowed(Method::SendText, CallerClass::Denied));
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
    fn temp_ctx(root: &TempDir, sudo_windows: HashMap<u64, u32>) -> (DaemonContext, PathBuf) {
        let bin = root.0.join("bin");
        fs::create_dir_all(&bin).expect("crea bin");
        let ctx = DaemonContext {
            pid: DAEMON_PID,
            exe: bin.join("dayana"),
            sudo_windows,
        };
        (ctx, bin.join("dayana-ui"))
    }

    #[test]
    fn exe_con_la_ruta_correcta_pero_sin_archivo_real_se_deniega() {
        let root = TempDir::new("colgante");
        let (ctx, ui) = temp_ctx(&root, HashMap::new());
        root.chain(&ui, &[(300, 200), (200, 1)]);
        // classify solo ve el texto de la ruta y diría Window; same_file lo deniega.
        let info = read_caller_in(&root.0, 300).expect("cadena válida");
        assert_eq!(classify(&info, &ctx), CallerClass::Window);
        assert_eq!(classify_pid_in(&root.0, 300, &ctx), CallerClass::Denied);
    }

    #[test]
    fn sudo_window_por_classify_pid_in() {
        let root = TempDir::new("sudo");
        let (ctx, ui) = temp_ctx(&root, HashMap::from([(9, 300)]));
        fs::write(&ui, "").expect("crea dayana-ui");
        root.chain(&ui, &[(300, DAEMON_PID), (DAEMON_PID, 1)]);
        assert_eq!(
            classify_pid_in(&root.0, 300, &ctx),
            CallerClass::SudoWindow(9)
        );
        fs::remove_file(&ui).expect("borra dayana-ui");
        assert_eq!(classify_pid_in(&root.0, 300, &ctx), CallerClass::Denied);
    }

    #[test]
    fn classify_pid_in_con_cadena_rota_se_deniega() {
        let root = TempDir::new("rota");
        let (ctx, ui) = temp_ctx(&root, HashMap::new());
        fs::write(&ui, "").expect("crea dayana-ui");
        // Control: con la cadena completa es Window (también pasa la comparación dev/ino).
        root.chain(&ui, &[(300, 200), (200, 1)]);
        assert_eq!(classify_pid_in(&root.0, 300, &ctx), CallerClass::Window);
        // Misma UI, pero un PPid 0 a mitad de la cadena.
        root.chain(&ui, &[(400, 350), (350, 0)]);
        assert_eq!(classify_pid_in(&root.0, 400, &ctx), CallerClass::Denied);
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
