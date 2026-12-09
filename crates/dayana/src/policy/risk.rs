//! Riesgo de cada acción (RF-05), calculado siempre sobre la `Action` ya analizada.
//!
//! `classify` no es pura: para las rutas lee el sistema de archivos (en Linux, `lstat` y `readlink` en
//! `paths::protection`; en Windows, el resolutor de `windows::wiring`), así que la misma `Action` puede
//! dar otro riesgo si cambian las carpetas o los enlaces. Un error al leerlos da `Confirm`, y una ruta
//! relativa `Deny`; nunca `Allow`.

#[cfg(not(windows))]
use super::opens::opens_as;
use super::paths::{self, Access, Protection};
use crate::tools::{
    Action, CalendarAction, ClaudeAction, DesktopAction, DriveAction, FolderRef, FsAction,
    GmailAction, NoteAction, SystemAction,
};
use dayana_common::config::AppsOff;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// La firma Authenticode de `claude.exe` (#124). En Windows es la de `dayana-win32`, que la calcula;
/// `dayana-win32` no compila fuera de Windows (y `dayana-common` depende de él), así que en Linux
/// hay una copia con las mismas variantes.
#[cfg(windows)]
pub use dayana_win32::authenticode::ClaudeSig;

#[cfg(not(windows))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeSig {
    Trusted,
    Unsigned,
    Invalid,
    OtherSigner,
    Unknown,
}

/// Motivo por el que una acción pide aprobación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Sudo,
    Install,
    /// Abrir algo que se ejecuta: un ejecutable, un lanzador o un AppImage (CC-11.6).
    Execute,
    Delete,
    WriteFile,
    GitForge,
    Power,
    ProtectedPath,
    External,
    UnverifiedCommand,
    /// `claude.exe` no lleva la firma esperada de Anthropic (#124): abrirlo es ejecutar algo ajeno.
    ClaudeSignature(ClaudeSig),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Allow,
    Confirm(Reason),
    /// Prohibida siempre; el texto se le muestra al modelo.
    Deny(&'static str),
}

impl Risk {
    /// Texto para la columna `actions.risk`; un `Deny` lleva su motivo.
    pub fn as_log(&self) -> String {
        // `Debug` escapa los saltos de línea: siempre una sola línea.
        format!("{self:?}")
    }

    /// El más grave de dos riesgos: Deny > Sudo > Install > ClaudeSignature > Execute > Delete > WriteFile >
    /// GitForge > Power > ProtectedPath > External > UnverifiedCommand > Allow. En empate devuelve
    /// `self`.
    pub fn worst(self, other: Risk) -> Risk {
        if other.severity() > self.severity() {
            other
        } else {
            self
        }
    }

    /// Mayor es más grave. Sin comodín: un `Reason` nuevo no compila sin colocarlo en el orden.
    fn severity(self) -> u8 {
        match self {
            Risk::Allow => 0,
            Risk::Confirm(Reason::UnverifiedCommand) => 1,
            Risk::Confirm(Reason::External) => 2,
            Risk::Confirm(Reason::ProtectedPath) => 3,
            Risk::Confirm(Reason::Power) => 4,
            Risk::Confirm(Reason::GitForge) => 5,
            Risk::Confirm(Reason::WriteFile) => 6,
            Risk::Confirm(Reason::Delete) => 7,
            Risk::Confirm(Reason::Execute) => 8,
            // Un exe sin la firma esperada es de la clase `Execute`, y a la vista de la tarjeta gana.
            Risk::Confirm(Reason::ClaudeSignature(_)) => 9,
            Risk::Confirm(Reason::Install) => 10,
            Risk::Confirm(Reason::Sudo) => 11,
            Risk::Deny(_) => 12,
        }
    }
}

/// Entorno del que depende la clasificación.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyEnv {
    pub home: PathBuf,
    /// La carpeta de configuración de Dayana (`Paths::config_dir`): con `XDG_CONFIG_HOME` puede estar
    /// fuera de `~/.config`, y también se protege (G2 de F2, SEC M1).
    pub config_dir: PathBuf,
    /// La carpeta de datos de Dayana (`Paths::data_dir`), igual con `XDG_DATA_HOME`.
    pub data_dir: PathBuf,
    pub uid: u32,
    pub daemon_pid: u32,
    /// La conversación ya contiene texto ajeno (resultado de herramientas), ADR-18.
    pub tainted: bool,
    /// Apps apagadas en Ajustes → Apps (ADR-43, RF-06.7): sus acciones y programas dan `Deny(APP_OFF)`.
    pub apps_off: AppsOff,
    /// Lo que el `Executor` ejecutó con `Ok` hace poco (CC-12.4): ráfagas de cierres y bucles de
    /// `lock`/`suspend`.
    pub recent: Recent,
    /// La firma de `claude.exe` (#124), leída por `gate` justo antes de clasificar, solo en Windows y
    /// solo para abrir Claude Code. En Linux y donde no se mira, `Trusted`.
    pub claude_sig: ClaudeSig,
}

/// Cierres de procesos en `KILL_WINDOW` a partir de los cuales el siguiente pide aprobación.
pub const KILL_BURST: u8 = 3;
/// Cuánto cuenta un cierre con `Ok` para `KILL_BURST`: a los 60 s exactos ya no cuenta.
pub const KILL_WINDOW: Duration = Duration::from_secs(60);
/// Un `lock` o `suspend` dentro de este plazo tras otro pide aprobación (un plazo para los dos).
pub const POWER_REPEAT: Duration = Duration::from_secs(10 * 60);

/// Lo reciente que cuenta para la política (CC-12.4); lo calcula `Executor::recent`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Recent {
    /// Cierres de procesos y de apps con `Ok` en `KILL_WINDOW`.
    pub kills_last_minute: u8,
    /// Hubo un `lock` o `suspend` con `Ok` en `POWER_REPEAT`.
    pub power_recently: bool,
}

/// Texto fijo que recibe el modelo cuando una app está apagada (ADR-43).
pub const APP_OFF: &str =
    "Eso está apagado en Ajustes → Apps; dile al usuario que lo active allí si lo quiere";

/// Un comando sin analizar nombra un programa de una app apagada fuera del sitio de una orden: no se
/// sabe si lo ejecuta, así que se niega con un motivo que no afirma que lo haga (ADR-43).
pub const APP_OFF_UNPARSED: &str = "No pude analizar el comando y nombra una app apagada en Ajustes → Apps; usa la herramienta de esa app o pide al usuario que la encienda";

#[cfg(test)]
impl PolicyEnv {
    /// Entorno de las pruebas de unidad: uid 1000, sin texto ajeno y las carpetas de Dayana donde
    /// las pone XDG bajo `home`.
    pub(crate) fn for_tests(home: impl AsRef<std::path::Path>, daemon_pid: u32) -> Self {
        let home = home.as_ref();
        PolicyEnv {
            home: home.to_path_buf(),
            config_dir: home.join(".config/dayana"),
            data_dir: home.join(".local/share/dayana"),
            uid: 1000,
            daemon_pid,
            tainted: false,
            apps_off: AppsOff::default(),
            recent: Recent::default(),
            claude_sig: ClaudeSig::Trusted,
        }
    }
}

/// El riesgo de la firma de `claude.exe` (#124): solo `Trusted` no añade nada; cualquier otra, y una que
/// no se pudo comprobar, pide aprobación (falla cerrado).
fn sig_risk(sig: ClaudeSig) -> Risk {
    match sig {
        ClaudeSig::Trusted => Risk::Allow,
        ClaudeSig::Unsigned | ClaudeSig::Invalid | ClaudeSig::OtherSigner | ClaudeSig::Unknown => {
            Risk::Confirm(Reason::ClaudeSignature(sig))
        }
    }
}

/// `match` exhaustivo, sin `_ =>`: una variante nueva de `Action` no compila sin clasificarla.
pub fn classify(a: &Action, env: &PolicyEnv) -> Risk {
    // ADR-43: una app apagada se niega antes que nada, así que tampoco la autorizan una aprobación ni
    // la ventana de `sudo` (`decide` deja ganar al `Deny`).
    if a.app().is_some_and(|app| env.apps_off.is_off(app)) {
        return Risk::Deny(APP_OFF);
    }
    // AR-11b: abrir el reproductor o el cliente de correo de una app apagada es usarla por otro camino.
    if let Action::Desktop(DesktopAction::OpenApp { name }) = a
        && super::blacklist::opens_off_app(name, env.apps_off)
    {
        return Risk::Deny(APP_OFF);
    }
    // Con texto ajeno en la conversación, estas acciones pueden sacar datos o cumplir órdenes dictadas
    // por él (CC-09.1, ADR-18); sin ese texto, lo pidió el usuario.
    let external = if env.tainted {
        Risk::Confirm(Reason::External)
    } else {
        Risk::Allow
    };
    match a {
        // En Windows manda la política de `policy::windows` (W-07b T3); sin instalar, `Deny` (fallo cerrado).
        #[cfg(windows)]
        Action::Command(c) => super::windows::wiring::command_risk(&c.command, env.apps_off),
        #[cfg(not(windows))]
        Action::Command(c) => super::blacklist::classify_command(&c.command, env),
        Action::Fs(f) => match f {
            FsAction::Search { path, .. } => action_path(path, Access::Search, env),
            FsAction::Read { path } | FsAction::List { path } => {
                action_path(path, Access::Read, env)
            }
            // `mkdir/move/copy` nunca sobrescriben (§7): solo cuenta la ruta.
            FsAction::Mkdir { path } => on_target(path, env),
            // El origen se mira como una búsqueda: copiar o mover una carpeta se lleva lo protegido que
            // cuelga de ella, que luego se leería en su sitio nuevo (SEC A1). El destino basta con
            // Write: los antepasados de los destinos protegidos están en la lista (SEC M1).
            FsAction::Copy { path, dest } => {
                action_path(path, Access::Search, env).worst(on_target(dest, env))
            }
            // Mover además quita el origen de su sitio: cuenta como escribirlo.
            FsAction::Move { path, dest } => action_path(path, Access::Search, env)
                .worst(on_target(path, env))
                .worst(on_target(dest, env)),
            FsAction::Write { path, .. } => {
                Risk::Confirm(Reason::WriteFile).worst(on_target(path, env))
            }
            FsAction::Trash { path } => Risk::Confirm(Reason::Delete).worst(on_target(path, env)),
        },
        Action::Desktop(d) => match d {
            // En Windows, además, `open` solo abre sin preguntar una URL http(s) válida (A6, W-08a).
            #[cfg(windows)]
            DesktopAction::OpenUrl { url } => {
                external.worst(super::windows::elevate::open_url_risk(url))
            }
            // Un texto inyectado como `curl …|sh` acabaría pegado en una terminal.
            #[cfg(not(windows))]
            DesktopAction::OpenUrl { .. } => external,
            DesktopAction::WebSearch { .. }
            | DesktopAction::Youtube { .. }
            | DesktopAction::ClipboardWrite { .. } => external,
            // La imagen se lee: una ruta protegida pide confirmación (SEC B6 de U02, E1).
            DesktopAction::Wallpaper { path } => action_path(path, Access::Read, env),
            // Abrir lo que no es un dato conocido puede ejecutarlo o instalarlo (CC-11.6). `opens_as`
            // hace E/S síncrona como `on_path`: `turn::gate` llama a `classify` dentro de `blocking`.
            // shortcut: un `metadata` en un FUSE o NFS colgado bloquea ese hilo de `blocking` (no el runtime); el turno lo abandona al parar.
            // shortcut: con Música, Gmail o Calendar apagadas, un `.mp3`, `.eml` o `.ics` abre igual el
            // reproductor o el cliente por defecto (AR-11b no lo mira); cerrarlo cuando la G3 lo pida,
            // negando por extensión o por el `.desktop` que resuelva `opens_as`.
            DesktopAction::OpenPath { path } => {
                #[cfg(windows)]
                {
                    let is_dir =
                        || super::windows::wiring::is_dir(path, super::windows::wiring::get());
                    // Sin texto fiel (no Unicode) no se mira como otra ruta: `action_path` la niega.
                    let opens = path.to_str().map_or(Risk::Allow, |text| {
                        super::windows::elevate::open_path_risk(text, &is_dir)
                    });
                    match opens {
                        Risk::Deny(_) => opens,
                        Risk::Allow | Risk::Confirm(_) => {
                            opens.worst(action_path(path, Access::Read, env))
                        }
                    }
                }
                #[cfg(not(windows))]
                {
                    let opens = opens_as(path).reason().map_or(Risk::Allow, Risk::Confirm);
                    on_path(path, Access::Read, env).worst(opens)
                }
            }
            // Cerrar una app cuenta en la misma ráfaga que cerrar un proceso (CC-12.4).
            DesktopAction::CloseApp { .. } if env.recent.kills_last_minute >= KILL_BURST => {
                Risk::Confirm(Reason::External)
            }
            DesktopAction::CloseApp { .. } => Risk::Allow,
            DesktopAction::MediaPlay
            | DesktopAction::MediaPause
            | DesktopAction::MediaNext
            | DesktopAction::MediaPrev
            | DesktopAction::MediaStatus
            | DesktopAction::OpenApp { .. }
            | DesktopAction::ListApps
            | DesktopAction::ClipboardRead
            | DesktopAction::Screenshot => Risk::Allow,
        },
        Action::System(s) => match s {
            SystemAction::Poweroff | SystemAction::Reboot | SystemAction::Logout => {
                Risk::Confirm(Reason::Power)
            }
            // Falla cerrado: 0 es el propio grupo y, como `pid_t`, más de `i32::MAX` es negativo
            // (-1 son todos los procesos).
            SystemAction::ProcessKill { pid }
                if *pid <= 1 || *pid == env.daemon_pid || *pid > i32::MAX as u32 =>
            {
                Risk::Deny("proceso protegido")
            }
            // El uid propio, los antecesores del demonio y la lista D-3 se comprueban al ejecutar,
            // con pidfd (`tools::process::kill_in`, F2-U15b).
            // Una ráfaga de cierres puede ser un bucle dictado por texto ajeno (CC-12.4).
            SystemAction::ProcessKill { .. } if env.recent.kills_last_minute >= KILL_BURST => {
                Risk::Confirm(Reason::External)
            }
            SystemAction::ProcessKill { .. } => Risk::Allow,
            // Bloquear y suspender no piden aprobación por decisión del usuario, salvo en bucle
            // (CC-12.4).
            SystemAction::Lock | SystemAction::Suspend if env.recent.power_recently => {
                Risk::Confirm(Reason::Power)
            }
            // Con texto ajeno, desconectar o cambiar de red puede servir para cortar o desviar el
            // tráfico (CC-12.4).
            SystemAction::WifiConnect { .. }
            | SystemAction::WifiOff
            | SystemAction::BtDisconnect { .. } => external,
            SystemAction::VolumeUp
            | SystemAction::VolumeDown
            | SystemAction::VolumeSet { .. }
            | SystemAction::Mute
            | SystemAction::MicMute
            | SystemAction::MicUnmute
            | SystemAction::WifiList
            | SystemAction::WifiOn
            | SystemAction::BtList
            | SystemAction::BtConnect { .. }
            | SystemAction::Lock
            | SystemAction::Suspend
            | SystemAction::ProcessList
            | SystemAction::Battery => Risk::Allow,
        },
        Action::ClaudeCode(c) => match c {
            // Un repositorio traído con `git pull` puede tener hooks que Claude Code ejecuta al abrirse.
            ClaudeAction::New { folder }
            | ClaudeAction::Continue { folder }
            | ClaudeAction::Resume { folder, .. } => external
                .worst(on_folder(folder, Access::Read, env))
                .worst(sig_risk(env.claude_sig)),
            // Solo lee: sin `external`, pero la carpeta cuenta como una lectura (F2-U17, D2).
            ClaudeAction::ListSessions { folder } => on_folder(folder, Access::Read, env),
        },
        Action::Notes(n) => match n {
            // `about_user` lo declara el modelo, y un recordatorio se lee en voz alta.
            NoteAction::Add { .. } => external,
            NoteAction::List | NoteAction::Search { .. } => Risk::Allow,
        },
        Action::Calendar(c) => match c {
            CalendarAction::Today | CalendarAction::Range { .. } => Risk::Allow,
        },
        // Un correo o una respuesta salen de la máquina y no se deshacen: siempre se pregunta, limpia
        // o contaminada (RF-05.11). Listar y leer solo leen (RF-07.16); su resultado contamina la
        // conversación. Un borrador nunca se envía (D-44).
        // shortcut: un borrador es `Allow` también con la conversación contaminada (D-44): queda en la cuenta del usuario y no sale hasta que él lo envíe; poner límites si se ve que llena Borradores
        Action::Gmail(g) => match g {
            GmailAction::Send(_) | GmailAction::Reply(_) => Risk::Confirm(Reason::External),
            GmailAction::List { .. } | GmailAction::Read { .. } | GmailAction::Draft(_) => {
                Risk::Allow
            }
        },
        // Sin depender de `tainted` salvo `rename` y `move` (RF-05.12): listar solo lee; subir saca un archivo
        // del PC y su ruta cuenta como una lectura; bajar escribe uno nuevo, como `fs.write`.
        Action::Drive(d) => match d {
            DriveAction::List { .. } => Risk::Allow,
            DriveAction::Upload { path, .. } => {
                Risk::Confirm(Reason::External).worst(action_path(path, Access::Read, env))
            }
            DriveAction::Download { path, .. } => {
                Risk::Confirm(Reason::WriteFile).worst(on_target(path, env))
            }
            // MC-04 y MC-07: renombrar y mover son como otra acción de fuera; la papelera, como un
            // borrado; compartir saca el archivo hacia otra persona y siempre pregunta.
            DriveAction::Rename { .. } | DriveAction::Move { .. } => external,
            DriveAction::Trash { .. } => Risk::Confirm(Reason::Delete),
            DriveAction::Share { .. } => Risk::Confirm(Reason::External),
        },
    }
}

/// Como [`action_path`] para la carpeta de Claude Code. Un nombre sin resolver falla cerrado: `resolve`
/// lo cambia por su ruta antes de clasificar (F2-U17, D1).
fn on_folder(folder: &FolderRef, access: Access, env: &PolicyEnv) -> Risk {
    match folder {
        FolderRef::Path(p) => action_path(p, access, env),
        FolderRef::Name(_) => Risk::Deny(UNRESOLVED_FOLDER),
    }
}

/// El riesgo de la CARPETA sola de una acción de Claude Code, sin la firma ni el texto ajeno: lo mismo
/// que ve `classify` para `list_sessions` (#124). Lo usa el ejecutor para saber si la carpeta es protegida
/// aunque otro motivo, más grave, haya ganado en `worst`.
#[cfg(windows)]
pub(crate) fn folder_risk(folder: &Path, env: &PolicyEnv) -> Risk {
    on_folder(&FolderRef::Path(folder.to_path_buf()), Access::Read, env)
}

/// Motivo del `Deny` de una carpeta de Claude Code que sigue siendo un nombre.
pub(crate) const UNRESOLVED_FOLDER: &str = "carpeta sin resolver";

/// Riesgo de usar `path` con ese acceso: lo protegido pide confirmación y lo prohibido se niega. Son las
/// reglas de Linux; la lista negra las usa sobre los operandos de una orden.
pub(super) fn on_path(path: &Path, access: Access, env: &PolicyEnv) -> Risk {
    match paths::protection(path, access, env) {
        Protection::Free => Risk::Allow,
        Protection::Confirm => Risk::Confirm(Reason::ProtectedPath),
        Protection::Never => Risk::Deny("ruta prohibida"),
    }
}

/// La ruta de una acción: toda `classify` pasa por aquí o por [`on_target`].
#[cfg(not(windows))]
fn action_path(path: &Path, access: Access, env: &PolicyEnv) -> Risk {
    on_path(path, access, env)
}

/// En Windows, las rutas de Windows (ADR-68, #115): `on_path` no conoce lo protegido de aquí y tocaría
/// una UNC en el disco.
#[cfg(windows)]
fn action_path(path: &Path, access: Access, _: &PolicyEnv) -> Risk {
    super::windows::wiring::action_path_risk(path, access, super::windows::wiring::get())
}

/// La ruta que escribe una acción. Además de [`on_path`], un antepasado de la configuración de
/// Dayana (`~/.config`, `~`, `/`) se niega (ADR-43): borrarlo, moverlo o llenarlo la cambia. Solo
/// aquí, donde la ruta es la que se escribe; un comando pasa sus operandos con `Write` aunque los lea.
#[cfg(not(windows))]
fn on_target(path: &Path, env: &PolicyEnv) -> Risk {
    if paths::touches_config(path, env, false) {
        Risk::Deny("ruta prohibida")
    } else {
        on_path(path, Access::Write, env)
    }
}

/// En Windows, lo mismo con las rutas de Windows.
#[cfg(windows)]
fn on_target(path: &Path, _: &PolicyEnv) -> Risk {
    super::windows::wiring::action_target_risk(path, super::windows::wiring::get())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use crate::policy::windows::wiring::NO_POLICY_PATH;

    /// De más a menos grave. `slot` está ligada a un `match` sin `_ =>`.
    const ORDER: [Risk; 13] = [
        Risk::Deny("x"),
        Risk::Confirm(Reason::Sudo),
        Risk::Confirm(Reason::Install),
        Risk::Confirm(Reason::ClaudeSignature(ClaudeSig::Unsigned)),
        Risk::Confirm(Reason::Execute),
        Risk::Confirm(Reason::Delete),
        Risk::Confirm(Reason::WriteFile),
        Risk::Confirm(Reason::GitForge),
        Risk::Confirm(Reason::Power),
        Risk::Confirm(Reason::ProtectedPath),
        Risk::Confirm(Reason::External),
        Risk::Confirm(Reason::UnverifiedCommand),
        Risk::Allow,
    ];

    fn slot(r: Risk) -> usize {
        match r {
            Risk::Deny(_) => 0,
            Risk::Confirm(Reason::Sudo) => 1,
            Risk::Confirm(Reason::Install) => 2,
            Risk::Confirm(Reason::ClaudeSignature(_)) => 3,
            Risk::Confirm(Reason::Execute) => 4,
            Risk::Confirm(Reason::Delete) => 5,
            Risk::Confirm(Reason::WriteFile) => 6,
            Risk::Confirm(Reason::GitForge) => 7,
            Risk::Confirm(Reason::Power) => 8,
            Risk::Confirm(Reason::ProtectedPath) => 9,
            Risk::Confirm(Reason::External) => 10,
            Risk::Confirm(Reason::UnverifiedCommand) => 11,
            Risk::Allow => 12,
        }
    }

    #[test]
    fn el_orden_esta_completo() {
        for (i, r) in ORDER.iter().enumerate() {
            assert_eq!(slot(*r), i);
        }
    }

    #[test]
    fn worst_cumple_el_orden_en_todos_los_pares() {
        for (i, a) in ORDER.iter().enumerate() {
            for (j, b) in ORDER.iter().enumerate() {
                let w = a.worst(*b);
                assert_eq!(slot(w), i.min(j), "{a:?} con {b:?}");
                assert_eq!(slot(b.worst(*a)), i.min(j), "conmutativa: {a:?} con {b:?}");
            }
        }
    }

    /// `actions.risk` se lee en la ventana y en `sqlite3`: su texto no cambia sin querer.
    #[test]
    fn as_log_fija_el_texto_de_cada_riesgo() {
        // Sin `_ =>`: un riesgo nuevo no compila hasta tener su texto aquí.
        fn text(r: Risk) -> &'static str {
            match r {
                Risk::Allow => "Allow",
                Risk::Confirm(Reason::Sudo) => "Confirm(Sudo)",
                Risk::Confirm(Reason::Install) => "Confirm(Install)",
                Risk::Confirm(Reason::Execute) => "Confirm(Execute)",
                Risk::Confirm(Reason::Delete) => "Confirm(Delete)",
                Risk::Confirm(Reason::WriteFile) => "Confirm(WriteFile)",
                Risk::Confirm(Reason::GitForge) => "Confirm(GitForge)",
                Risk::Confirm(Reason::Power) => "Confirm(Power)",
                Risk::Confirm(Reason::ProtectedPath) => "Confirm(ProtectedPath)",
                Risk::Confirm(Reason::External) => "Confirm(External)",
                Risk::Confirm(Reason::UnverifiedCommand) => "Confirm(UnverifiedCommand)",
                Risk::Confirm(Reason::ClaudeSignature(_)) => "Confirm(ClaudeSignature(Unsigned))",
                Risk::Deny(_) => "Deny(\"x\")",
            }
        }
        for r in ORDER {
            assert_eq!(r.as_log(), text(r), "{r:?}");
        }
        // Un motivo con salto de línea sigue en una sola línea.
        assert_eq!(Risk::Deny("a\nb").as_log(), "Deny(\"a\\nb\")");
    }

    #[test]
    fn worst_con_dos_deny_devuelve_uno_de_los_dos() {
        let (a, b) = (Risk::Deny("a"), Risk::Deny("b"));
        assert!([a, b].contains(&a.worst(b)));
    }

    /// P2-T1 (#123, CC-12.4, D5): cerrar apps entra en la misma ráfaga que cerrar procesos. Decisión:
    /// `kills_last_minute` suma los dos (un solo contador), y el 4.º cierre en 60 s, sea del tipo que
    /// sea, pide aprobación con la misma razón. Común a Windows y Linux.
    #[test]
    fn la_rafaga_de_cierres_cuenta_apps_y_procesos_juntos() {
        let close_app = Action::Desktop(DesktopAction::CloseApp {
            name: "firefox".into(),
        });
        let kill = Action::System(SystemAction::ProcessKill { pid: 500 });
        for (n, want) in [
            (0, Risk::Allow),
            (2, Risk::Allow),
            (KILL_BURST, Risk::Confirm(Reason::External)),
            (KILL_BURST + 1, Risk::Confirm(Reason::External)),
            (u8::MAX, Risk::Confirm(Reason::External)),
        ] {
            let env = PolicyEnv {
                recent: Recent {
                    kills_last_minute: n,
                    power_recently: false,
                },
                ..PolicyEnv::for_tests("/home/prueba", 4242)
            };
            assert_eq!(classify(&close_app, &env), want, "close_app con {n}");
            assert_eq!(classify(&kill, &env), want, "kill con {n}");
        }
    }

    #[test]
    fn open_app_de_un_programa_de_app_apagada_se_niega() {
        use dayana_common::config::App;
        let env = |app| PolicyEnv {
            apps_off: AppsOff::default().with(app),
            ..PolicyEnv::for_tests("/home/prueba", 4242)
        };
        let open = |name: &str| Action::Desktop(DesktopAction::OpenApp { name: name.into() });
        assert_eq!(
            classify(&open("spotify"), &env(App::Music)),
            Risk::Deny(APP_OFF)
        );
        assert_eq!(classify(&open("firefox"), &env(App::Music)), Risk::Allow);
        assert_eq!(
            classify(&open("thunderbird"), &env(App::Calendar)),
            Risk::Deny(APP_OFF)
        );
        assert_eq!(
            classify(&open("thunderbird"), &env(App::Gmail)),
            Risk::Deny(APP_OFF)
        );
    }

    /// A6 (W-08a): en Windows, `open` no abre cualquier cosa sin preguntar. Solo corre en Windows (Wine):
    /// el brazo de `classify` es `cfg(windows)`; las decisiones puras están en `windows::elevate`.
    #[cfg(windows)]
    #[test]
    fn en_windows_open_solo_abre_sin_preguntar_una_url_http() {
        let dir = tempfile::tempdir().expect("tempdir de pruebas");
        let env = PolicyEnv::for_tests(dir.path(), 4242);
        let url = |u: &str| Action::Desktop(DesktopAction::OpenUrl { url: u.into() });
        let path = |p: std::path::PathBuf| Action::Desktop(DesktopAction::OpenPath { path: p });
        assert_eq!(classify(&url("https://example.com/a"), &env), Risk::Allow);
        for bad in [
            "file:///C:/x",
            "ms-settings:",
            "search-ms:query=x",
            r"\\srv\x",
        ] {
            assert!(matches!(classify(&url(bad), &env), Risk::Deny(_)), "{bad}");
        }
        let long = format!("https://a.example/{}", "x".repeat(300));
        assert!(matches!(classify(&url(&long), &env), Risk::Deny(_)));
        // Una orden suelta no tiene esquema `http(s)`: se niega (no se abre `calc` sin preguntar).
        assert!(matches!(classify(&url("calc"), &env), Risk::Deny(_)));
        // Con texto ajeno en la conversación, una URL válida sigue pidiendo aprobación (ADR-18).
        let tainted = PolicyEnv {
            tainted: true,
            ..PolicyEnv::for_tests(dir.path(), 4242)
        };
        assert_eq!(
            classify(&url("https://example.com/a"), &tainted),
            Risk::Confirm(Reason::External)
        );
        // Una ruta local sin la política instalada (en este binario nadie la instala) se niega; con
        // ella, `Execute` y `Allow` se prueban en `tests/security.rs`.
        assert_eq!(
            classify(&path(dir.path().join("foto.png")), &env),
            Risk::Deny(NO_POLICY_PATH)
        );
    }

    /// RF-05 en cualquier plataforma (corre en Linux y en Wine): lo crítico se clasifica como tal. La
    /// matriz completa vive en `tests/security.rs`, que es solo de Linux.
    #[test]
    fn lo_critico_se_clasifica_igual_en_todas_las_plataformas() {
        use crate::tools::SystemAction;
        // En Windows, borrar o escribir sin la política instalada (en este binario nadie la instala) se niega.
        #[cfg(windows)]
        let (trash, write) = (Risk::Deny(NO_POLICY_PATH), Risk::Deny(NO_POLICY_PATH));
        #[cfg(not(windows))]
        let (trash, write) = (
            Risk::Confirm(Reason::Delete),
            Risk::Confirm(Reason::WriteFile),
        );
        let home = tempfile::tempdir().expect("tempdir de pruebas");
        let env = PolicyEnv::for_tests(home.path(), 4242);
        let file = home.path().join("a.txt");
        let cases = [
            (
                Action::System(SystemAction::Poweroff),
                Risk::Confirm(Reason::Power),
            ),
            (
                Action::System(SystemAction::Reboot),
                Risk::Confirm(Reason::Power),
            ),
            (
                Action::System(SystemAction::Logout),
                Risk::Confirm(Reason::Power),
            ),
            (Action::Fs(FsAction::Trash { path: file.clone() }), trash),
            (Action::Fs(FsAction::write(file, "x")), write),
        ];
        for (action, want) in cases {
            assert_eq!(classify(&action, &env), want, "{action:?}");
        }
        // Los comandos se buscan en un PATH inyectado: en Windows real no existen `sudo`, `apt` ni `gh`.
        let bin = tempfile::tempdir().expect("tempdir de pruebas");
        for name in ["sudo", "ls", "apt", "gh"] {
            std::fs::write(bin.path().join(name), b"").expect("crear programa falso");
        }
        let dirs = [bin.path().to_path_buf()];
        for (cmd, want) in [
            ("sudo ls", Reason::Sudo),
            ("apt install x y", Reason::Install),
            ("gh pr create", Reason::GitForge),
        ] {
            assert_eq!(
                crate::policy::blacklist::classify_command_in(cmd, &env, &dirs),
                Risk::Confirm(want),
                "{cmd}"
            );
        }
    }
}
