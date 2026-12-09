//! La conexión de la política de Windows con `risk::classify` y con `run_command` (W-07b, tanda 3;
//! RF-05, ADR-67, ADR-68 y ADR-70). Sin `cfg`: todo se prueba en Linux con dobles.
//!
//! - [`WinPolicy`]: las carpetas conocidas, las rutas de Dayana y el resolutor de rutas, instalados UNA
//!   vez por el arranque ([`install`]) y leídos por [`get`]. Sin instalar, [`command_risk`] niega
//!   (falla cerrado).
//! - [`plan_for`] da el MISMO plan al clasificar y al ejecutar; [`classify_action`] es `plan_for` más
//!   `classify_line` más las apps apagadas (ADR-43).
//! - [`command_spec`] es el `CmdSpec` que lanza la barrera: `cmd.exe /d /c` de System32 para las órdenes
//!   internas, la ruta absoluta del PATH del sistema para un `.exe`, `git` endurecido y el entorno vacío
//!   (el mínimo lo pone la propia barrera). Una ruta fuera de [`system_path_dirs`] no se ejecuta.
//!
//! No hay `winget_source_note`: aquí `winget` da `NotFound` (su alias vive en una carpeta que escribe el
//! usuario); instalar, actualizar y desinstalar van por UAC (`tools::sudo_windows`).

use super::command::{CommandCtx, RunPlan, classify_line, program_name, run_plan};
use super::paths::{
    KnownFolders, PathResolver, protection_via, takes_never, takes_protected, text_check,
};
use crate::exec::{CmdEnv, CmdMode, CmdSpec};
use crate::policy::blacklist::word_off;
use crate::policy::paths::{Access, Protection};
use crate::policy::risk::{APP_OFF, Reason, Risk};
use dayana_common::config::AppsOff;
use dayana_common::paths::Paths;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// Lo que dice el riesgo `Deny` cuando la política de Windows no se instaló (fallo cerrado).
pub const NO_POLICY: &str = "la política de Windows no está cargada; el comando no se ejecuta";

/// El `Deny` de una ruta cuando la política de Windows no se instaló (fallo cerrado).
pub const NO_POLICY_PATH: &str = "la política de Windows no está cargada; la ruta no se usa";

/// Lo que recibe el modelo si el riesgo cambió entre autorizar y ejecutar (el mismo texto que en Linux).
pub const RISK_CHANGED: &str = "el riesgo del comando cambió desde que se autorizó (algo cambió en el \
     disco); no se ejecutó. Vuelve a pedirlo.";

/// Lo que recibe el modelo con `winget`: no se ejecuta desde `WindowsApps` (la escribe el usuario).
pub const WINGET_NOT_RUN: &str = "winget no se ejecuta desde una carpeta que escribe el usuario; solo \
     instala, actualiza y desinstala, por UAC, como «winget install paquete» sin comillas";

/// Con qué se clasifica y se ejecuta en Windows. Se construye con [`WinPolicy::new`]: el PATH del sistema
/// sale de las carpetas conocidas, nunca del entorno.
pub struct WinPolicy {
    kf: KnownFolders,
    paths: Paths,
    resolver: Box<dyn PathResolver + Send + Sync>,
    system_path_dirs: Vec<String>,
}

impl WinPolicy {
    pub fn new(
        kf: KnownFolders,
        paths: Paths,
        resolver: Box<dyn PathResolver + Send + Sync>,
    ) -> Self {
        let system_path_dirs = system_path_dirs(&kf);
        Self {
            kf,
            paths,
            resolver,
            system_path_dirs,
        }
    }

    pub fn kf(&self) -> &KnownFolders {
        &self.kf
    }

    /// Las rutas de Dayana (`secrets.bin`, la configuración…): lo que la política nunca deja leer.
    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// Quien abre las rutas una vez y da su forma final (ADR-68).
    pub fn resolver(&self) -> &(dyn PathResolver + Send + Sync) {
        &*self.resolver
    }

    /// Las carpetas donde se busca un programa y fuera de las cuales nada se ejecuta.
    pub fn system_path_dirs(&self) -> &[String] {
        &self.system_path_dirs
    }
}

/// El PATH del sistema, FIJO y en este orden: `System32`, `Windows` (el padre de `System32`),
/// `System32\Wbem`, `System32\WindowsPowerShell\v1.0` y `<ProgramFiles>\Git\cmd`. Nada del usuario.
pub fn system_path_dirs(kf: &KnownFolders) -> Vec<String> {
    let system32 = kf.system32();
    // `KnownFolders::new` ya exige unidad y sin barra final: siempre hay un padre; si no, se repite
    // `System32` y no se añade nada nuevo.
    let windows = system32
        .rsplit_once(['\\', '/'])
        .map_or(system32, |(parent, _)| parent);
    vec![
        system32.to_owned(),
        windows.to_owned(),
        format!(r"{system32}\Wbem"),
        format!(r"{system32}\WindowsPowerShell\v1.0"),
        format!(r"{}\Git\cmd", kf.program_files()),
    ]
}

/// Riesgo de usar `path` con ese acceso, con las rutas de Windows (ADR-68): lo que el texto ya rechaza
/// o desvía (UNC, dispositivo) se decide sin resolver. Sin política, `Deny`.
pub fn path_risk(path: &str, access: Access, wp: Option<&WinPolicy>) -> Risk {
    let Some(wp) = wp else {
        return Risk::Deny(NO_POLICY_PATH);
    };
    match protection_via(path, access, wp.kf(), wp.paths(), wp.resolver()) {
        Protection::Free => Risk::Allow,
        Protection::Confirm => Risk::Confirm(Reason::ProtectedPath),
        Protection::Never => Risk::Deny("ruta prohibida"),
    }
}

/// Riesgo de crear, escribir, mover o mandar a la papelera `path`: el de escribir en ella; `Deny` si
/// con ella se iría algo que no se toca nunca (la configuración de Dayana, `secrets.bin` o `gcloud`) y,
/// si es antepasado de algo protegido, confirmación (#129). Sin política, `Deny`.
pub fn trash_risk(path: &str, wp: Option<&WinPolicy>) -> Risk {
    if wp.is_some_and(|wp| takes_never(path, wp.kf(), wp.paths(), wp.resolver())) {
        return Risk::Deny("ruta prohibida");
    }
    let risk = path_risk(path, Access::Write, wp);
    if wp.is_some_and(|wp| takes_protected(path, wp.kf(), wp.paths(), wp.resolver())) {
        risk.worst(Risk::Confirm(Reason::ProtectedPath))
    } else {
        risk
    }
}

/// El texto de la ruta de una acción, solo si se puede llegar a abrir: Unicode, sin caracteres de control
/// y sin nada que [`text_check`] rechace o desvíe (UNC, dispositivo, relativa).
pub(crate) fn openable(path: &Path) -> Option<&str> {
    path.to_str()
        .filter(|t| !t.chars().any(char::is_control) && text_check(t).is_none())
}

/// Riesgo de la ruta de una acción (`fs`, `open`, fondo, Drive y carpeta de Claude Code; #115): lo que
/// [`openable`] no deja pasar se niega sin tocar el disco (en un comando, una UNC solo pregunta); lo
/// demás, [`path_risk`].
pub fn action_path_risk(path: &Path, access: Access, wp: Option<&WinPolicy>) -> Risk {
    openable(path).map_or(Risk::Deny("ruta prohibida"), |t| path_risk(t, access, wp))
}

/// Como [`action_path_risk`] para lo que una acción crea, escribe, mueve o borra: [`trash_risk`].
pub fn action_target_risk(path: &Path, wp: Option<&WinPolicy>) -> Risk {
    openable(path).map_or(Risk::Deny("ruta prohibida"), |t| trash_risk(t, wp))
}

/// ¿Es `path` una carpeta? Lo dice el *handle* del resolutor, que no sigue enlaces hacia la red; un
/// `stat` directo sí. Ante cualquier duda, `false`: abrirlo preguntará.
pub fn is_dir(path: &Path, wp: Option<&WinPolicy>) -> bool {
    let (Some(wp), Some(text)) = (wp, openable(path)) else {
        return false;
    };
    let meta = wp
        .resolver()
        .resolve(text)
        .and_then(|r| r.handle.map(|h| h.metadata()).transpose());
    match meta {
        Ok(meta) => meta.is_some_and(|m| m.is_dir()),
        Err(e) => {
            tracing::debug!(kind = ?e.kind(), "open: no se pudo saber si es una carpeta");
            false
        }
    }
}

/// Las palabras de `line`, partida por ` ` y por tab como lo hace `cmd` (sin vacías).
fn words(line: &str) -> impl Iterator<Item = &str> {
    line.split([' ', '\t']).filter(|w| !w.is_empty())
}

/// El plan de ejecución y los argumentos de `line`, partida por ` ` y por tab (como `classify_line`).
/// Se usa al clasificar y al ejecutar: así se lanza lo mismo que se clasificó.
pub fn plan_for(
    line: &str,
    wp: &WinPolicy,
    exists: &dyn Fn(&str) -> bool,
) -> (RunPlan, Vec<String>) {
    let mut words = words(line);
    let Some(argv0) = words.next() else {
        return (RunPlan::NotFound, Vec::new());
    };
    let dirs: Vec<&str> = wp.system_path_dirs().iter().map(String::as_str).collect();
    (
        run_plan(argv0, &dirs, exists),
        words.map(str::to_owned).collect(),
    )
}

/// Riesgo de `line` en Windows: `plan_for` + `classify_line` con el resolutor y las rutas de `wp`, y las
/// apps apagadas (ADR-43): si el programa (sin extensión ni mayúsculas, el escrito o la imagen) es de una
/// app apagada en `apps_off`, `Deny(APP_OFF)`, igual que en Linux.
pub fn classify_action(
    line: &str,
    wp: &WinPolicy,
    apps_off: AppsOff,
    exists: &dyn Fn(&str) -> bool,
) -> Risk {
    let (plan, _) = plan_for(line, wp, exists);
    let typed = words(line).next().map(program_name);
    let image = match &plan {
        RunPlan::External { abs } => Some(program_name(abs)),
        _ => None,
    };
    if typed
        .iter()
        .chain(image.iter())
        .any(|n| word_off(n, apps_off))
    {
        return Risk::Deny(APP_OFF);
    }
    let ctx = CommandCtx {
        kf: wp.kf(),
        paths: wp.paths(),
        resolver: wp.resolver(),
    };
    classify_line(line, &plan, &ctx)
}

/// Como [`classify_action`] pero con la política que haya (`None` = no instalada, `Deny(NO_POLICY)`).
pub fn command_risk_with(
    wp: Option<&WinPolicy>,
    line: &str,
    apps_off: AppsOff,
    exists: &dyn Fn(&str) -> bool,
) -> Risk {
    match wp {
        Some(wp) => classify_action(line, wp, apps_off, exists),
        // Una app apagada se niega igual que en Linux aunque no haya política (ADR-43): solo hace falta
        // el nombre escrito. La imagen resuelta sí necesita el plan, y este, la política.
        None if words(line)
            .next()
            .is_some_and(|w| word_off(&program_name(w), apps_off)) =>
        {
            Risk::Deny(APP_OFF)
        }
        None => Risk::Deny(NO_POLICY),
    }
}

/// El riesgo de un `run_command` en Windows con la política instalada y el disco de verdad.
pub fn command_risk(line: &str, apps_off: AppsOff) -> Risk {
    command_risk_with(get(), line, apps_off, &disk_exists)
}

/// ¿Existe `path` como archivo? El `exists` de producción de [`plan_for`].
pub fn disk_exists(path: &str) -> bool {
    present(std::fs::metadata(path))
}

/// Solo `NotFound` es ausente: cualquier otro error (sin permiso…) cuenta como presente, falla cerrado
/// (así no se ignora un `.exe` que sí está). `Ok` vale si es un archivo.
fn present(meta: std::io::Result<std::fs::Metadata>) -> bool {
    match meta {
        Ok(m) => m.is_file(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// El `CmdSpec` de una línea ya clasificada y autorizada.
/// - `External{abs}` → `[abs, args…]`, solo si la carpeta de `abs` es EXACTAMENTE una de
///   [`system_path_dirs`] (sin distinguir mayúsculas; ni subcarpetas ni nombres que solo empiezan igual).
/// - `Internal(n)` → `[<system32>\cmd.exe, "/d", "/c", n, args…]`.
/// - `NotFound`, o una ruta fuera de esas carpetas → `Err` con un texto claro para el modelo; con
///   `program` = `winget`, [`WINGET_NOT_RUN`].
/// - `git` (por el nombre o por la imagen, sin extensión ni mayúsculas): delante de todo,
///   `-c core.fsmonitor=false -c core.hooksPath=NUL`, y `GIT_CONFIG_NOSYSTEM=1` en el entorno;
///   `--no-ext-diff --no-textconv` justo después de `diff`, `log`, `show` o `blame`.
/// - `workdir` = el perfil, `env` = `Clean` vacío (salvo `git`), sin tubería ni `arg0` ni `read_only`.
pub fn command_spec(
    program: &str,
    plan: &RunPlan,
    args: &[String],
    wp: &WinPolicy,
    mode: CmdMode,
    timeout: Duration,
) -> Result<CmdSpec, String> {
    let not_run = |why: &str| {
        if program_name(program) == "winget" {
            WINGET_NOT_RUN.to_owned()
        } else {
            let shown: String = program.chars().take(64).collect();
            format!("{shown:?}: {why}; no se ejecutó")
        }
    };
    let mut env = Vec::new();
    let argv: Vec<String> = match plan {
        RunPlan::NotFound => return Err(not_run("no se encontró en el PATH del sistema")),
        RunPlan::Internal(name) => {
            let cmd = system_cmd(wp);
            [cmd, "/d".to_owned(), "/c".to_owned(), (*name).to_owned()]
                .into_iter()
                .chain(args.iter().cloned())
                .collect()
        }
        RunPlan::External { abs } => {
            let in_system = abs.rsplit_once('\\').is_some_and(|(dir, _)| {
                wp.system_path_dirs()
                    .iter()
                    .any(|d| d.eq_ignore_ascii_case(dir))
            });
            if !in_system {
                return Err(not_run("no está en una carpeta del sistema"));
            }
            if program_name(abs) == "git" || program_name(program) == "git" {
                env.push(("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()));
                harden_git(abs, args)
            } else {
                std::iter::once(abs.clone())
                    .chain(args.iter().cloned())
                    .collect()
            }
        }
    };
    Ok(CmdSpec {
        argv,
        arg0: None,
        pipe: Vec::new(),
        env: CmdEnv::Clean(env),
        workdir: PathBuf::from(wp.kf().profile()),
        timeout,
        mode,
        read_only: Vec::new(),
    })
}

/// El `cmd.exe` de `System32` (nunca `%COMSPEC%`).
fn system_cmd(wp: &WinPolicy) -> String {
    format!(r"{}\cmd.exe", wp.kf().system32())
}

/// `git` sin lo que ejecuta código del repositorio (ADR-70): sin `fsmonitor` ni hooks, y sin diff
/// externo ni `textconv` justo tras `diff`, `log`, `show` o `blame`.
// shortcut: solo se saltan `-C <dir>` y `-c <k=v>` para hallar el subcomando; otra opción global con
// valor (`--git-dir x`) lo confundiría, y la clasificación ya la deja en aprobación, mejorar si estorba.
fn harden_git(abs: &str, args: &[String]) -> Vec<String> {
    let mut argv: Vec<String> = [
        abs,
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=NUL",
    ]
    .map(str::to_owned)
    .into();
    let mut i = 0;
    let sub = loop {
        match args.get(i).map(String::as_str) {
            Some("-C" | "-c") => i += 2,
            Some(a) if a.starts_with('-') => i += 1,
            Some(a) => break Some(a),
            None => break None,
        }
    };
    let at = sub.map(|_| i);
    for (j, a) in args.iter().enumerate() {
        argv.push(a.clone());
        if at == Some(j) && ["diff", "log", "show", "blame"].contains(&a.to_lowercase().as_str()) {
            argv.extend(["--no-ext-diff".to_owned(), "--no-textconv".to_owned()]);
        }
    }
    argv
}

/// Entre autorizar y ejecutar el riesgo no puede haber cambiado (TOCTOU): `Ok` solo si es el mismo.
pub fn recheck(authorized: Risk, now: Risk) -> Result<(), &'static str> {
    if authorized == now {
        Ok(())
    } else {
        Err(RISK_CHANGED)
    }
}

static WIN: OnceLock<WinPolicy> = OnceLock::new();

/// La política ya estaba instalada: solo se instala una vez por proceso.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlreadyInstalled;

/// La instala el arranque (`main_windows::prepare`), una sola vez.
pub fn install(wp: WinPolicy) -> Result<(), AlreadyInstalled> {
    WIN.set(wp).map_err(|_| AlreadyInstalled)
}

/// La política instalada; `None` si el arranque no la instaló.
pub fn get() -> Option<&'static WinPolicy> {
    WIN.get()
}

#[cfg(test)]
mod tests {
    use super::super::command::RunPlan;
    use super::super::fakes::{FakeResolver, kf, paths};
    use super::*;
    use crate::policy::risk::APP_OFF;
    use dayana_common::config::App;
    use std::path::PathBuf;

    const UNV: Risk = Risk::Confirm(Reason::UnverifiedCommand);
    const CMD: &str = r"C:\Windows\System32\cmd.exe";
    const GIT: &str = r"C:\Program Files\Git\cmd\git.exe";
    const SECONDS: Duration = Duration::from_secs(30);

    fn wp() -> WinPolicy {
        WinPolicy::new(kf(), paths(), Box::new(FakeResolver::identity()))
    }

    fn wp_with(resolver: FakeResolver) -> WinPolicy {
        WinPolicy::new(kf(), paths(), Box::new(resolver))
    }

    /// Un doble de `exists`: solo existe lo que se dice (sin distinguir mayúsculas).
    fn only(files: &'static [&'static str]) -> impl Fn(&str) -> bool {
        move |p| files.iter().any(|f| f.eq_ignore_ascii_case(p))
    }

    fn none(_: &str) -> bool {
        false
    }

    fn off(app: App) -> AppsOff {
        AppsOff::default().with(app)
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    /// `plan_for` + `command_spec` de una línea, como lo hace la ejecución.
    fn spec_of(
        line: &str,
        wp: &WinPolicy,
        exists: &dyn Fn(&str) -> bool,
    ) -> Result<CmdSpec, String> {
        let (plan, args) = plan_for(line, wp, exists);
        let program = line
            .split([' ', '\t'])
            .find(|w| !w.is_empty())
            .unwrap_or("");
        command_spec(program, &plan, &args, wp, CmdMode::Capture, SECONDS)
    }

    // ---- system_path_dirs ----

    #[test]
    fn el_path_del_sistema_es_la_lista_fija_y_en_su_orden() {
        assert_eq!(
            system_path_dirs(&kf()),
            strings(&[
                r"C:\Windows\System32",
                r"C:\Windows",
                r"C:\Windows\System32\Wbem",
                r"C:\Windows\System32\WindowsPowerShell\v1.0",
                r"C:\Program Files\Git\cmd",
            ])
        );
    }

    #[test]
    fn el_path_del_sistema_no_lleva_nada_del_usuario() {
        for dir in system_path_dirs(&kf()) {
            let d = dir.to_lowercase();
            for user in [r"c:\users", "appdata", "programdata", "windowsapps", ".."] {
                assert!(!d.contains(user), "{dir} lleva {user}");
            }
        }
    }

    #[test]
    fn el_path_del_sistema_sigue_a_las_carpetas_conocidas() {
        let other = KnownFolders::new(
            r"D:\Users\x",
            r"D:\Users\x\AppData\Roaming",
            r"D:\Users\x\AppData\Local",
            r"D:\ProgramData",
            r"D:\Archivos",
            r"D:\WIN\System32",
        )
        .expect("carpetas válidas");
        assert_eq!(
            system_path_dirs(&other),
            strings(&[
                r"D:\WIN\System32",
                r"D:\WIN",
                r"D:\WIN\System32\Wbem",
                r"D:\WIN\System32\WindowsPowerShell\v1.0",
                r"D:\Archivos\Git\cmd",
            ])
        );
    }

    #[test]
    fn la_politica_guarda_su_path_y_sus_carpetas() {
        let p = wp();
        assert_eq!(p.system_path_dirs(), system_path_dirs(&kf()).as_slice());
        assert_eq!(p.kf(), &kf());
    }

    // ---- el fondo de pantalla ----

    /// El fondo se clasifica como cualquier ruta de acción que se lee (#115, `risk::classify`).
    fn wallpaper_risk(path: &str, wp: Option<&WinPolicy>) -> Risk {
        action_path_risk(std::path::Path::new(path), Access::Read, wp)
    }

    /// Una UNC se niega por el texto: ni se resuelve (abrirla filtraría NTLM).
    #[test]
    fn el_fondo_desde_una_unc_o_un_dispositivo_se_niega_sin_tocarlo() {
        let seen = std::sync::Arc::new(FakeResolver::identity());
        struct Shared(std::sync::Arc<FakeResolver>);
        impl super::super::paths::PathResolver for Shared {
            fn resolve(&self, input: &str) -> std::io::Result<super::super::paths::Resolved> {
                self.0.resolve(input)
            }
        }
        let wp = WinPolicy::new(kf(), paths(), Box::new(Shared(seen.clone())));
        for bad in [
            r"\\srv\x\a.png",
            "//srv/x/a.png",
            r"\/localhost\c$\a.png",
            r"\\?\C:\a.png",
            r"\??\UNC\srv\a.png",
            "a.png",
            r"C:\a.png:ads",
            "C:\\a\n.png",
        ] {
            assert!(
                matches!(wallpaper_risk(bad, Some(&wp)), Risk::Deny(_)),
                "{bad:?}"
            );
        }
        assert_eq!(seen.calls(), 0, "nada de esto llega al disco");
    }

    #[test]
    fn el_fondo_sigue_las_rutas_protegidas() {
        let wp = wp();
        let risk = |p: &str| wallpaper_risk(p, Some(&wp));
        assert_eq!(risk(r"C:\Users\x\Pictures\a.png"), Risk::Allow);
        for protected in [r"C:\Users\x\.ssh\a.png", r"C:\Users\x\Pictures\.env.png"] {
            assert_eq!(
                risk(protected),
                Risk::Confirm(Reason::ProtectedPath),
                "{protected}"
            );
        }
        assert!(matches!(
            risk(r"C:\Users\x\AppData\Local\Dayana\secrets.bin"),
            Risk::Deny(_)
        ));
        assert_eq!(
            wallpaper_risk(r"C:\Users\x\a.png", None),
            Risk::Deny(NO_POLICY_PATH)
        );
    }

    // ---- plan_for ----

    #[test]
    fn una_orden_interna_es_su_plan_con_sus_argumentos() {
        assert_eq!(
            plan_for("dir x", &wp(), &none),
            (RunPlan::Internal("dir"), strings(&["x"]))
        );
        // Se parte por ` ` y tab, y los separadores seguidos no dejan argumentos vacíos.
        assert_eq!(
            plan_for("DIR\tx   y", &wp(), &none),
            (RunPlan::Internal("dir"), strings(&["x", "y"]))
        );
    }

    #[test]
    fn un_exe_se_busca_en_el_path_del_sistema() {
        let (plan, args) = plan_for("git status", &wp(), &only(&[GIT]));
        assert_eq!(
            plan,
            RunPlan::External {
                abs: GIT.to_owned()
            }
        );
        assert_eq!(args, strings(&["status"]));
        // Gana la primera carpeta del PATH en la que existe.
        let both = only(&[r"C:\Windows\System32\ping.exe", r"C:\Windows\ping.exe"]);
        assert_eq!(
            plan_for("ping x", &wp(), &both).0,
            RunPlan::External {
                abs: r"C:\Windows\System32\ping.exe".to_owned()
            }
        );
    }

    #[test]
    fn lo_que_solo_esta_en_una_carpeta_del_usuario_no_se_encuentra() {
        let user = only(&[
            r"C:\Users\x\AppData\Local\Microsoft\WindowsApps\winget.exe",
            r"C:\Users\x\AppData\Local\Tools\tool.exe",
        ]);
        assert_eq!(plan_for("winget list", &wp(), &user).0, RunPlan::NotFound);
        assert_eq!(plan_for("tool", &wp(), &user).0, RunPlan::NotFound);
    }

    #[test]
    fn una_linea_vacia_no_tiene_plan_ni_argumentos() {
        assert_eq!(plan_for("", &wp(), &none), (RunPlan::NotFound, Vec::new()));
        assert_eq!(
            plan_for(" \t ", &wp(), &none),
            (RunPlan::NotFound, Vec::new())
        );
    }

    // ---- classify_action ----

    #[test]
    fn classify_action_es_plan_for_mas_classify_line() {
        let git = only(&[GIT]);
        assert_eq!(
            classify_action("git status", &wp(), AppsOff::default(), &git),
            Risk::Allow
        );
        // El mismo texto sin el programa en el PATH del sistema no se fía.
        assert_eq!(
            classify_action("git status", &wp(), AppsOff::default(), &none),
            UNV
        );
        assert_eq!(
            classify_action("dir x", &wp(), AppsOff::default(), &none),
            Risk::Allow
        );
    }

    #[test]
    fn classify_action_pasa_las_rutas_de_dayana_a_la_politica() {
        assert_eq!(
            classify_action("type secrets.bin", &wp(), AppsOff::default(), &none),
            Risk::Deny("ruta prohibida")
        );
    }

    #[test]
    fn classify_action_usa_el_resolutor_de_la_politica() {
        let secret = paths().secrets_file.to_string_lossy().into_owned();
        let linked = wp_with(FakeResolver::identity().map(r"C:\Users\x\enlace", &secret, 1));
        assert_eq!(
            classify_action(
                r"type C:\Users\x\enlace",
                &linked,
                AppsOff::default(),
                &none
            ),
            Risk::Deny("ruta prohibida"),
            "un enlace a lo de «nunca» se mira por su destino"
        );
        assert_eq!(
            classify_action(r"type C:\Users\x\enlace", &wp(), AppsOff::default(), &none),
            Risk::Allow,
            "sin el enlace, es una ruta libre"
        );
    }

    #[test]
    fn dir_de_un_archivo_de_system32_con_enlaces_duros_pide_confirmacion_y_la_carpeta_no() {
        // En Windows real, System32 son enlaces duros con WinSxS: se confirma (ADR-68). La carpeta no.
        let file = format!(r"{}\cmd.exe", kf().system32());
        let line = format!("dir {file}");
        let with_links = |links| wp_with(FakeResolver::identity().map(&file, &file, links));
        assert!(
            matches!(
                classify_action(&line, &with_links(2), AppsOff::default(), &none),
                Risk::Confirm(_)
            ),
            "links 2 pide confirmación"
        );
        assert_eq!(
            classify_action(&line, &with_links(1), AppsOff::default(), &none),
            Risk::Allow,
            "links 1 se permite"
        );
        let folder = format!("dir {}", kf().system32());
        assert_eq!(
            classify_action(&folder, &wp(), AppsOff::default(), &none),
            Risk::Allow,
            "la carpeta se permite"
        );
    }

    #[test]
    fn un_programa_de_una_app_apagada_se_niega_con_cualquier_extension_y_mayuscula() {
        for (app, line) in [
            (App::Github, "gh auth status"),
            (App::Github, "GH.EXE auth status"),
            (App::Github, "Gh.Exe"),
            (App::Music, "spotify"),
            (App::Music, "SPOTIFY.EXE"),
        ] {
            assert_eq!(
                classify_action(line, &wp(), off(app), &none),
                Risk::Deny(APP_OFF),
                "{} · {line}",
                app.name()
            );
        }
    }

    #[test]
    fn la_app_apagada_se_niega_tambien_con_la_imagen_encontrada() {
        let gh = only(&[r"C:\Windows\System32\gh.exe"]);
        assert_eq!(
            classify_action("gh auth status", &wp(), off(App::Github), &gh),
            Risk::Deny(APP_OFF)
        );
    }

    #[test]
    fn sin_apagar_la_app_no_se_niega_y_otra_app_apagada_no_afecta() {
        assert_ne!(
            classify_action("gh auth status", &wp(), AppsOff::default(), &none),
            Risk::Deny(APP_OFF)
        );
        assert_ne!(
            classify_action("gh auth status", &wp(), off(App::Music), &none),
            Risk::Deny(APP_OFF)
        );
        assert_eq!(
            classify_action("dir x", &wp(), off(App::Github), &none),
            Risk::Allow
        );
    }

    // ---- command_risk_with ----

    #[test]
    fn sin_politica_instalada_el_riesgo_es_denegar() {
        for line in ["dir x", "git status", "", "gh auth status"] {
            assert_eq!(
                command_risk_with(None, line, AppsOff::default(), &only(&[GIT])),
                Risk::Deny(NO_POLICY),
                "{line:?}"
            );
        }
    }

    #[test]
    fn con_politica_el_riesgo_es_el_de_classify_action() {
        let p = wp();
        let git = only(&[GIT]);
        for line in [
            "dir x",
            "git status",
            "del x",
            "gh auth status",
            "type secrets.bin",
        ] {
            for off in [AppsOff::default(), off(App::Github)] {
                assert_eq!(
                    command_risk_with(Some(&p), line, off, &git),
                    classify_action(line, &p, off, &git),
                    "{line:?}"
                );
            }
        }
    }

    #[test]
    fn sin_politica_una_app_apagada_se_niega_con_el_texto_de_app_apagada() {
        let github = off(App::Github);
        for line in ["gh auth status", "GH.exe auth status"] {
            assert_eq!(
                command_risk_with(None, line, github, &none),
                Risk::Deny(APP_OFF),
                "{line:?}"
            );
        }
        // Otra app apagada o ninguna: sigue siendo la política que falta.
        assert_eq!(
            command_risk_with(None, "gh auth status", off(App::Music), &none),
            Risk::Deny(NO_POLICY)
        );
    }

    // ---- recheck (TOCTOU) ----

    #[test]
    fn el_mismo_riesgo_pasa_y_cualquier_cambio_se_rechaza() {
        let confirm = Risk::Confirm(Reason::WriteFile);
        assert_eq!(recheck(Risk::Allow, Risk::Allow), Ok(()));
        assert_eq!(recheck(confirm, confirm), Ok(()));
        for (authorized, now) in [
            (Risk::Allow, UNV),
            (Risk::Allow, Risk::Deny("ruta prohibida")),
            (confirm, Risk::Allow),
            (confirm, Risk::Confirm(Reason::Delete)),
            (UNV, Risk::Deny(NO_POLICY)),
        ] {
            assert_eq!(
                recheck(authorized, now),
                Err(RISK_CHANGED),
                "{authorized:?} → {now:?}"
            );
        }
    }

    #[test]
    fn el_texto_del_cambio_de_riesgo_dice_que_no_se_ejecuto() {
        assert!(RISK_CHANGED.contains("cambió desde que se autorizó"));
        assert!(RISK_CHANGED.contains("no se ejecutó"));
    }

    // ---- command_spec ----

    #[test]
    fn una_orden_interna_va_por_el_cmd_de_system32() {
        let s = spec_of("dir x", &wp(), &none).expect("dir x");
        assert_eq!(s.argv, strings(&[CMD, "/d", "/c", "dir", "x"]));
        // En minúsculas, como la orden interna del plan, aunque se escribiera otra cosa.
        let s = spec_of("DIR x y", &wp(), &none).expect("DIR x y");
        assert_eq!(s.argv, strings(&[CMD, "/d", "/c", "dir", "x", "y"]));
        let s = spec_of("echo hola", &wp(), &none).expect("echo");
        assert_eq!(s.argv, strings(&[CMD, "/d", "/c", "echo", "hola"]));
    }

    #[test]
    fn el_comando_se_lanza_en_el_perfil_con_el_entorno_vacio_y_sin_tuberia() {
        let s = spec_of("dir x", &wp(), &none).expect("dir x");
        assert_eq!(s.workdir, PathBuf::from(r"C:\Users\x"));
        assert_eq!(s.env, crate::exec::CmdEnv::Clean(Vec::new()));
        assert!(s.pipe.is_empty());
        assert_eq!(s.arg0, None);
        assert!(s.read_only.is_empty());
        assert_eq!((s.mode, s.timeout), (CmdMode::Capture, SECONDS));
    }

    #[test]
    fn el_modo_y_el_plazo_son_los_que_se_piden() {
        let (plan, args) = plan_for("dir x", &wp(), &none);
        let long = Duration::from_secs(900);
        let s = command_spec("dir", &plan, &args, &wp(), CmdMode::Approved, long).expect("spec");
        assert_eq!((s.mode, s.timeout), (CmdMode::Approved, long));
    }

    #[test]
    fn un_exe_del_sistema_se_lanza_por_su_ruta_absoluta_con_sus_argumentos() {
        let ping = only(&[r"C:\Windows\System32\ping.exe"]);
        let s = spec_of("ping -n 1 x", &wp(), &ping).expect("ping");
        assert_eq!(
            s.argv,
            strings(&[r"C:\Windows\System32\ping.exe", "-n", "1", "x"])
        );
        assert_eq!(s.env, crate::exec::CmdEnv::Clean(Vec::new()));
    }

    #[test]
    fn git_va_endurecido_delante_del_subcomando() {
        let git = only(&[GIT]);
        let s = spec_of("git status", &wp(), &git).expect("git status");
        assert_eq!(
            s.argv,
            strings(&[
                GIT,
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=NUL",
                "status"
            ])
        );
        assert_eq!(
            s.env,
            crate::exec::CmdEnv::Clean(vec![("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned())])
        );
    }

    #[test]
    fn git_sin_extension_ni_mayusculas_tambien_va_endurecido() {
        let git = only(&[GIT]);
        for line in ["GIT status", "Git.EXE status"] {
            let s = spec_of(line, &wp(), &git).expect(line);
            // `run_plan` conserva el nombre escrito (Windows no distingue mayúsculas).
            assert!(s.argv[0].eq_ignore_ascii_case(GIT), "{line}: {:?}", s.argv);
            assert_eq!(
                s.argv[1..5],
                strings(&["-c", "core.fsmonitor=false", "-c", "core.hooksPath=NUL"]),
                "{line}"
            );
        }
    }

    #[test]
    fn diff_log_show_y_blame_llevan_ademas_sin_diff_externo_ni_textconv() {
        let git = only(&[GIT]);
        for sub in ["diff", "log", "show", "blame"] {
            let s = spec_of(&format!("git {sub} a.txt"), &wp(), &git).expect(sub);
            assert_eq!(
                s.argv,
                strings(&[
                    GIT,
                    "-c",
                    "core.fsmonitor=false",
                    "-c",
                    "core.hooksPath=NUL",
                    sub,
                    "--no-ext-diff",
                    "--no-textconv",
                    "a.txt"
                ]),
                "{sub}"
            );
        }
    }

    #[test]
    fn el_subcomando_tras_dash_c_de_git_tambien_se_endurece() {
        let git = only(&[GIT]);
        let s = spec_of("git -C repo diff", &wp(), &git).expect("git -C repo diff");
        let at = |flag: &str| s.argv.iter().position(|a| a == flag);
        let diff = at("diff").expect("lleva diff");
        assert_eq!(at("--no-ext-diff"), Some(diff + 1), "{:?}", s.argv);
        assert_eq!(at("--no-textconv"), Some(diff + 2), "{:?}", s.argv);
        assert_eq!(at("core.hooksPath=NUL").map(|i| i < diff), Some(true));
    }

    #[test]
    fn los_demas_subcomandos_de_git_no_llevan_las_opciones_de_diff() {
        let git = only(&[GIT]);
        for sub in ["status", "branch", "commit", "rev-parse"] {
            let s = spec_of(&format!("git {sub}"), &wp(), &git).expect(sub);
            assert!(!s.argv.iter().any(|a| a == "--no-ext-diff"), "{sub}");
            assert!(!s.argv.iter().any(|a| a == "--no-textconv"), "{sub}");
        }
    }

    #[test]
    fn lo_que_no_es_git_no_lleva_nada_de_git() {
        let ping = only(&[r"C:\Windows\System32\ping.exe"]);
        let s = spec_of("ping x", &wp(), &ping).expect("ping");
        assert!(!s.argv.iter().any(|a| a.contains("core.")), "{:?}", s.argv);
        let s = spec_of("dir x", &wp(), &none).expect("dir");
        assert_eq!(s.env, crate::exec::CmdEnv::Clean(Vec::new()));
    }

    #[test]
    fn winget_no_se_ejecuta_ni_desde_windowsapps() {
        // El doble de `exists` lo «halla» en la carpeta del alias, pero `plan_for` no la mira.
        let alias = only(&[r"C:\Users\x\AppData\Local\Microsoft\WindowsApps\winget.exe"]);
        for line in ["winget list", "WINGET.EXE search x", "winget install x"] {
            let why = spec_of(line, &wp(), &alias).expect_err(line);
            assert!(
                why.contains("winget") && why.contains("UAC"),
                "{line}: {why}"
            );
        }
        // Un plan `External` a mano en esa carpeta tampoco se ejecuta.
        let plan = RunPlan::External {
            abs: r"C:\Users\x\AppData\Local\Microsoft\WindowsApps\winget.exe".to_owned(),
        };
        let why = command_spec(
            "winget",
            &plan,
            &strings(&["list"]),
            &wp(),
            CmdMode::Capture,
            SECONDS,
        )
        .expect_err("alias de WindowsApps");
        assert!(why.contains("winget") && why.contains("UAC"), "{why}");
    }

    #[test]
    fn un_programa_fuera_de_las_carpetas_del_sistema_no_se_ejecuta() {
        for abs in [
            r"C:\Users\x\AppData\Local\Tools\tool.exe",
            r"C:\Users\x\Downloads\tool.exe",
            r"C:\ProgramData\tool.exe",
            r"C:\Windows\System32x\tool.exe",
            r"C:\Windows\System32\drivers\tool.exe",
            r"C:\Windows\Temp\tool.exe",
            r"D:\Windows\System32\tool.exe",
            r"C:\Program Files\Git\cmd2\tool.exe",
            r"C:\Program Files\Git\tool.exe",
        ] {
            let plan = RunPlan::External {
                abs: abs.to_owned(),
            };
            let r = command_spec("tool", &plan, &[], &wp(), CmdMode::Capture, SECONDS);
            assert!(r.is_err(), "{abs} no debería ejecutarse: {r:?}");
        }
    }

    #[test]
    fn un_programa_en_las_carpetas_del_sistema_se_ejecuta_sin_distinguir_mayusculas() {
        for abs in [
            r"C:\Windows\System32\tool.exe",
            r"c:\windows\system32\TOOL.EXE",
            r"C:\Windows\tool.exe",
            r"C:\Windows\System32\Wbem\tool.exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\tool.exe",
            r"C:\Program Files\Git\cmd\tool.exe",
        ] {
            let plan = RunPlan::External {
                abs: abs.to_owned(),
            };
            let s = command_spec("tool", &plan, &[], &wp(), CmdMode::Capture, SECONDS)
                .unwrap_or_else(|e| panic!("{abs}: {e}"));
            assert_eq!(s.argv, vec![abs.to_owned()]);
        }
    }

    #[test]
    fn lo_que_no_se_encuentra_no_se_ejecuta_y_dice_cual_era() {
        let why = spec_of("noexiste x", &wp(), &none).expect_err("no se halla");
        assert!(why.contains("noexiste"), "{why}");
        assert!(!why.contains("winget"), "{why}");
    }

    #[test]
    fn una_interna_de_cmd_fuera_de_las_cuatro_no_se_ejecuta() {
        for line in ["del x", "copy a b", "mklink a b", "rd x", "ren a b"] {
            let r = spec_of(line, &wp(), &none);
            assert!(r.is_err(), "{line}: {r:?}");
        }
    }

    /// Un resolutor que no se puede llamar: abrir una UNC filtraría NTLM (ADR-68).
    struct Untouchable;

    impl PathResolver for Untouchable {
        fn resolve(&self, input: &str) -> std::io::Result<super::super::paths::Resolved> {
            panic!("no se debía resolver {input:?}")
        }
    }

    #[test]
    fn trash_risk_denies_every_ancestor_of_what_is_never_touched() {
        let short = r"C:\Users\x\APPDAT~1";
        let wp = wp_with(FakeResolver::identity().map(short, r"\\?\C:\Users\x\AppData\Roaming", 1));
        for path in [
            r"C:\Users\x\AppData\Roaming",
            r"c:\users\x\appdata\roaming",
            r"C:\USERS\X\APPDATA\LOCAL",
            r"c:\users\x\appdata\local\",
            r"C:\Users\x\AppData\Local\Dayana",
            r"C:\Users\x",
            r"c:\USERS\x",
            "C:/Users/x/AppData",
            r"C:\",
            short,
        ] {
            assert_eq!(
                trash_risk(path, Some(&wp)),
                Risk::Deny("ruta prohibida"),
                "{path}"
            );
        }
    }

    #[test]
    fn trash_risk_does_not_deny_a_sibling_with_a_similar_prefix() {
        for path in [
            r"C:\Users\xavier",
            r"C:\Users\x\AppData\Roaming2",
            r"C:\Users\x\AppData\Loc",
            r"C:\Users\x\Documents\a.txt",
        ] {
            assert_eq!(trash_risk(path, Some(&wp())), Risk::Allow, "{path}");
        }
        assert_eq!(
            trash_risk(r"C:\Users\x\a.txt", None),
            Risk::Deny(NO_POLICY_PATH)
        );
    }

    /// #129: crear, mover o copiar sobre un antepasado de lo protegido toca lo que cuelga; leerlo, no.
    #[test]
    fn writing_an_ancestor_of_what_is_protected_asks_and_reading_it_does_not() {
        let junction = r"C:\Users\x\atajo";
        let fresh = r"C:\Users\x\atajo2\Microsoft";
        let wp = wp_with(
            FakeResolver::identity()
                .map(junction, r"C:\ProgramData\Microsoft", 1)
                .missing(fresh)
                .map(r"C:\Users\x\atajo2", r"C:\ProgramData", 1),
        );
        for path in [
            r"C:\Users\x\AppData\Roaming\Microsoft\Windows",
            r"C:\ProgramData",
            r"c:\programdata\microsoft\windows",
            r"C:\Program Files",
            r"C:\Windows\System32",
            r"C:\Windows",
            r"C:\Users\x\Documents",
            junction,
            fresh,
        ] {
            let text = Path::new(path);
            assert_eq!(
                action_target_risk(text, Some(&wp)),
                Risk::Confirm(Reason::ProtectedPath),
                "{path}"
            );
            assert_eq!(
                path_risk(path, Access::Read, Some(&wp)),
                Risk::Allow,
                "{path} al leer"
            );
        }
        for path in [r"C:\ProgramData2", r"C:\Program Files\Otra", r"D:\"] {
            assert_eq!(trash_risk(path, Some(&wp)), Risk::Allow, "{path}");
        }
    }

    /// #137: `.config` es antepasado de `.config\gcloud` y `.config\dayana\secrets.toml` (la lista `NEVER`
    /// de Linux, también bajo el perfil): moverla se llevaría un «nunca», como en Linux.
    #[test]
    fn writing_an_ancestor_of_a_never_path_under_the_profile_is_denied() {
        let wp = wp_with(FakeResolver::identity());
        let path = r"C:\Users\x\.config";
        assert_eq!(
            action_target_risk(Path::new(path), Some(&wp)),
            Risk::Deny("ruta prohibida")
        );
        assert_eq!(path_risk(path, Access::Read, Some(&wp)), Risk::Allow);
    }

    /// #129: lo que se ejecuta al abrir una consola, un editor o Claude Desktop pide confirmación al
    /// escribir, también con Documentos redirigida (OneDrive); leerlo no.
    #[test]
    fn writing_what_runs_on_its_own_asks_even_with_redirected_documents() {
        let kf = kf()
            .with_documents(r"D:\OneDrive\Documentos")
            .expect("carpeta válida");
        let wp = WinPolicy::new(kf, paths(), Box::new(FakeResolver::identity()));
        for path in [
            r"C:\Users\x\AppData\Roaming\npm\codex.cmd",
            r"C:\Users\x\AppData\Roaming\Claude\claude_desktop_config.json",
            r"C:\Users\x\AppData\Local\Microsoft\Windows Terminal\settings.json",
            r"C:\Users\x\AppData\Local\Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json",
            r"D:\proyecto\.vscode\tasks.json",
            r"D:\OneDrive\Documentos\PowerShell\Modules\m\m.psm1",
            r"D:\OneDrive\Documentos\WindowsPowerShell\Microsoft.PowerShell_profile.ps1",
        ] {
            assert_eq!(
                path_risk(path, Access::Write, Some(&wp)),
                Risk::Confirm(Reason::ProtectedPath),
                "{path}"
            );
            assert_eq!(
                path_risk(path, Access::Read, Some(&wp)),
                Risk::Allow,
                "{path} al leer"
            );
        }
    }

    #[test]
    fn path_risk_without_a_policy_denies() {
        for access in [Access::Read, Access::Write] {
            assert_eq!(
                path_risk(r"C:\Users\x\a.txt", access, None),
                Risk::Deny(NO_POLICY_PATH)
            );
        }
    }

    #[test]
    fn path_risk_decides_unc_and_device_paths_without_resolving() {
        let wp = WinPolicy::new(kf(), paths(), Box::new(Untouchable));
        for access in [Access::Read, Access::Write] {
            assert_eq!(
                path_risk(r"\\srv\x", access, Some(&wp)),
                Risk::Confirm(Reason::ProtectedPath)
            );
            for path in [r"\\?\C:\x", r"\\.\pipe\x", ""] {
                let risk = path_risk(path, access, Some(&wp));
                assert!(matches!(risk, Risk::Deny(_)), "{path:?}: {risk:?}");
            }
        }
    }

    /// #115: la ruta de una acción que el texto rechaza o desvía se niega sin resolver (en `path_risk`
    /// una UNC solo pregunta).
    #[test]
    fn an_action_path_that_the_text_rejects_is_denied_without_resolving() {
        let wp = WinPolicy::new(kf(), paths(), Box::new(Untouchable));
        let deny = Risk::Deny("ruta prohibida");
        for path in [
            r"\\srv\x",
            "//srv/x",
            r"\\?\UNC\srv\x",
            r"\??\UNC\srv\x",
            r"\\.\pipe\x",
            "relativa",
            "C:\\a\u{1}",
        ] {
            let p = std::path::Path::new(path);
            for access in [Access::Read, Access::Write, Access::Search] {
                assert_eq!(action_path_risk(p, access, Some(&wp)), deny, "{path:?}");
            }
            assert_eq!(action_target_risk(p, Some(&wp)), deny, "{path:?}");
            assert!(!is_dir(p, Some(&wp)), "{path:?}");
        }
    }

    #[test]
    fn an_action_path_uses_the_windows_rules_and_a_target_also_the_ancestors() {
        let wp = wp();
        let p = std::path::Path::new;
        let ssh = p(r"C:\Users\x\.ssh\id");
        let protected = Risk::Confirm(Reason::ProtectedPath);
        assert_eq!(action_path_risk(ssh, Access::Read, Some(&wp)), protected);
        assert_eq!(action_target_risk(ssh, Some(&wp)), protected);
        // Un antepasado de lo de Dayana se lee, pero no se escribe ni se mueve (ADR-43).
        let above = p(r"C:\Users\x\AppData\Roaming");
        assert_eq!(
            action_path_risk(above, Access::Read, Some(&wp)),
            Risk::Allow
        );
        assert_eq!(
            action_target_risk(above, Some(&wp)),
            Risk::Deny("ruta prohibida")
        );
        let free = p(r"C:\Users\x\a.txt");
        for risk in [
            action_path_risk(free, Access::Read, None),
            action_target_risk(free, None),
        ] {
            assert_eq!(risk, Risk::Deny(NO_POLICY_PATH));
        }
        // Sin *handle* que mirar, no se da por carpeta: abrirlo preguntará.
        let profile = p(r"C:\Users\x");
        assert!(!is_dir(profile, Some(&wp)));
        assert!(!is_dir(profile, None));
    }

    #[test]
    fn path_risk_maps_the_protection_to_the_risk() {
        let wp = wp();
        let read = |path| path_risk(path, Access::Read, Some(&wp));
        assert_eq!(read(r"C:\Users\x\Documents\a.txt"), Risk::Allow);
        assert_eq!(
            read(r"C:\Users\x\.ssh\id_ed25519"),
            Risk::Confirm(Reason::ProtectedPath)
        );
        let never = read(&paths().secrets_file.to_string_lossy());
        assert!(matches!(never, Risk::Deny(_)), "{never:?}");
    }

    // ---- #144: git con `-c core.*` y `disk_exists` ----

    #[test]
    fn git_con_c_core_del_usuario_se_niega_de_extremo_a_extremo() {
        let git = only(&[GIT]);
        for line in [
            "git -c core.hooksPath=X status",
            "git -ccore.pager=calc log",
            "git --config-env=core.fsmonitor=V status",
        ] {
            assert!(
                matches!(
                    classify_action(line, &wp(), AppsOff::default(), &git),
                    Risk::Deny(_)
                ),
                "{line}"
            );
        }
        assert_eq!(
            classify_action("git -c user.name=x status", &wp(), AppsOff::default(), &git),
            UNV
        );
    }

    #[test]
    fn present_solo_da_ausente_con_not_found() {
        use std::io::{Error, ErrorKind};
        assert!(!present(Err(Error::from(ErrorKind::NotFound))));
        assert!(present(Err(Error::from(ErrorKind::PermissionDenied))));
        assert!(present(Err(Error::from(ErrorKind::Other))));
        let exe = std::env::current_exe().expect("ruta del ejecutable");
        assert!(present(std::fs::metadata(&exe)));
        let dir = exe.parent().expect("carpeta del ejecutable");
        assert!(
            !present(std::fs::metadata(dir)),
            "una carpeta no es un archivo"
        );
    }

    /// Un error que no es «no existe» (aquí, sin permiso para entrar en la carpeta) cuenta como presente:
    /// falla cerrado, así no se ignora un `.exe` que sí está. Con Windows y Wine no hay modo de quitar el
    /// permiso de lectura, así que solo corre en Linux; la decisión sale de `metadata`, no de `is_file`.
    #[cfg(unix)]
    #[test]
    fn disk_exists_con_un_error_distinto_de_not_found_cuenta_como_presente() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("carpeta temporal");
        let locked = dir.path().join("cerrada");
        std::fs::create_dir(&locked).expect("crear la carpeta");
        std::fs::write(locked.join("x.exe"), b"").expect("crear el archivo");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000))
            .expect("quitar permisos");
        let file = locked.join("x.exe");
        let denied = std::fs::metadata(&file)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
        let got = disk_exists(file.to_str().expect("ruta UTF-8"));
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700))
            .expect("devolver permisos");
        // shortcut: con root el permiso no se aplica; la prueba no dice nada, mejorar con un doble de `exists`.
        if !denied {
            return;
        }
        assert!(got, "PermissionDenied no puede contar como ausente");
        // Lo que de verdad no existe sigue siendo falso.
        assert!(!disk_exists(
            dir.path()
                .join("no-existe.exe")
                .to_str()
                .expect("ruta UTF-8")
        ));
    }
}
