//! `sudo` y `winget install|upgrade|uninstall` en Windows, por UAC (W-08a, parte 3, #38; RF-05, RF-05.5,
//! RF-08.3, ADR-66 y D-93). Sin `cfg`: lo que toca Windows pasa por [`Elevator`], así que las pruebas
//! corren en Linux con un doble; el real es `platform::windows::elevator::RealElevator`.
//!
//! - [`sudo_request`]: valida la línea antes de preguntar (forma, UAC, el `.exe` y sus argumentos).
//! - [`run`]: solo con la aprobación de la ventana de `sudo`, vuelve a validarlo todo, compara con lo
//!   mostrado, abre y mide el `.exe` y lo lanza con el *handle* abierto. Sin captura de salida (A5).
//!
//! Todo falla cerrado: ante la duda, no se lanza nada.

use super::command::{APPROVED_TIMEOUT, MAX_SUDO_SHOWN_CHARS, SUDO_LEFT_RUNNING, SudoRequest};
use crate::exec::ToolOutput;
use crate::policy::approval::ApprovedBy;
use crate::policy::risk::Reason;
use crate::policy::windows::command::program_name;
use crate::policy::windows::elevate::{
    ElevateError, ElevatedExe, quote_args, sudo_exe, uac_allows, winget_exe,
};
use crate::policy::{Authorized, Clearance};
use crate::tools::{Action, CANCELLED, Halted, blocking, done};
use dayana_common::db::Outcome;
use dayana_common::is_unsafe_char;
use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Lo que se espera tras un «para» a saber cómo acabó: el programa elevado puede estar ya en marcha.
const CANCEL_GRACE: Duration = Duration::from_secs(2);
/// `ERROR_CANCELLED`: el usuario dijo que no en UAC.
const UAC_CANCELLED: i32 = 1223;
/// `ERROR_SUCCESS_REBOOT_REQUIRED`: «hecho, falta reiniciar».
const REBOOT_REQUIRED: u32 = 3010;
/// `ERROR_SUCCESS_REBOOT_INITIATED`: «hecho, el instalador inició un reinicio».
const REBOOT_INITIATED: u32 = 1641;
/// Los que elevan: no se aceptan como programa de otro `sudo`.
const ELEVATORS: [&str; 5] = ["sudo", "runas", "gsudo", "psexec", "psexec64"];
/// Los intérpretes: con ellos lo que muestra la ventana no es lo que se haría (ADR-66).
// shortcut: es una lista de nombres; otro intérprete (python, perl, node, ruby, java…) que esté en el PATH del sistema pasa, con su ventana de administrador mostrando el comando; ampliar si aparece en actions
const SHELLS: [&str; 9] = [
    "cmd",
    "powershell",
    "powershell_ise",
    "pwsh",
    "wscript",
    "cscript",
    "mshta",
    "wsl",
    "bash",
];

const SUDO_SHELL: &str = "un sudo no puede lanzar cmd, PowerShell ni otro intérprete; usa el .exe del \
     sistema (reg.exe, sc.exe…)";
const NO_ELEVATOR: &str = "no hay quien eleve en este equipo; sudo no se ejecutó";
const BAD_FORM: &str = "en Windows manda «sudo programa argumentos» (o runas o gsudo), sin opciones \
     suyas, o «winget install|upgrade|uninstall …»";
const BAD_WORD: &str = "un sudo no puede llevar comillas, %, caracteres de control, espacios que no \
     se vean ni letras de derecha a izquierda o de uso privado";
const HIDDEN_PATH: &str = "la ruta del programa lleva caracteres que la ventana de administrador no puede mostrar tal cual";
const NO_SYSTEM_PATH: &str = "no se pudo leer el PATH del sistema";
const NO_WINGET: &str = "no se pudo buscar el paquete de winget";
/// #107: un manifiesto local no se enseña bien en la ventana; se rechaza.
const NO_MANIFEST: &str =
    "winget con --manifest o -m no está permitido; usa el id del paquete (p. ej. Git.Git)";
const NOT_APPROVED: &str = "no lo aprobó la ventana de administrador; no se ejecutó";
const SHOWN_DIFFERS: &str =
    "el comando no es el que mostró la ventana de administrador; no se ejecutó";
const NOT_VERIFIED: &str = "no se pudo abrir y comprobar el programa; no se ejecutó";

/// El sistema que necesita una elevación. Es un trait para sustituirlo por un doble de prueba; no es
/// una frontera de seguridad: lo es `Authorized`.
// Oculto como `CommandRunner`: fuera de `Executor` y del turno nadie eleva.
#[doc(hidden)]
pub trait Elevator: Send + Sync + fmt::Debug {
    /// `(EnableLUA, ConsentPromptBehaviorAdmin)`; `None` si falta o no se puede leer.
    fn uac(&self) -> (Option<u32>, Option<u32>);
    /// El PATH del SISTEMA, ya expandido.
    fn system_path(&self) -> io::Result<Vec<String>>;
    /// ¿Existe ese archivo?
    fn exists(&self, path: &str) -> bool;
    /// ¿El `.exe`, su carpeta y sus antepasados solo los pueden sustituir los administradores?
    fn admin_only(&self, exe: &str) -> io::Result<bool>;
    /// La carpeta del paquete de `winget`; `None` si no está instalado.
    fn appx_dir(&self) -> io::Result<Option<String>>;
    fn program_files(&self) -> Option<String>;
    /// Abre el `.exe` sin dejar que se escriba ni se borre, lo comprueba sobre ese *handle* y da la
    /// guardia que lo mantiene abierto y su SHA-256.
    fn open_verified(&self, exe: &ElevatedExe) -> io::Result<(Box<dyn Send>, String)>;
    /// Lanza con UAC y espera el código de salida. Bloquea. Un `Err` de clase `ResourceBusy` sin
    /// código del SO quiere decir que se lanzó y puede seguir en marcha.
    fn runas(&self, exe: &ElevatedExe, params: &str, timeout: Duration) -> io::Result<u32>;
}

/// Lo que se apunta de una elevación (RF-08.3); el resultado y la aprobación son columnas de la fila.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elevation {
    pub exe: String,
    pub sha256: String,
    pub params: String,
}

/// Una línea de `sudo` ya validada.
struct Prepared {
    request: SudoRequest,
    exe: ElevatedExe,
    params: String,
}

/// Qué se eleva.
enum Target<'a> {
    Program(&'a str),
    Winget,
}

/// #107 (RF-05): letras RTL y caracteres de uso privado que la ventana puede reordenar u ocultar.
fn is_rtl_or_private_use(c: char) -> bool {
    let u = u32::from(c);
    (0x0590..=0x08FF).contains(&u)
        || (0xFB1D..=0xFDFF).contains(&u)
        || (0xFE70..=0xFEFE).contains(&u)
        || (0x10800..=0x10FFF).contains(&u)
        || (0x1E800..=0x1EFFF).contains(&u)
        || (0xE000..=0xF8FF).contains(&u)
        || (0xF0000..=0xFFFFD).contains(&u)
        || (0x100000..=0x10FFFD).contains(&u)
}

/// Un token de manifiesto local en winget: `--manifest`, `-m` o `/m`, solos o con algo pegado
/// (`-mC:\x.yaml`, `-m:x`, `/m=x`, `--manifest:x`). Se tapa de más: cualquier palabra que empiece así.
fn word_is_manifest(w: &str) -> bool {
    let w = w.to_ascii_lowercase();
    ["-m", "/m", "--manifest"].iter().any(|p| w.starts_with(p))
}

/// Las dos formas válidas, partidas por ` ` y tab: como no hay comillas, así no es ambiguo.
fn parse(line: &str) -> Result<(Target<'_>, Vec<String>), &'static str> {
    let words: Vec<&str> = line.split([' ', '\t']).filter(|w| !w.is_empty()).collect();
    let odd = |c: char| {
        c.is_whitespace() || c == '"' || c == '%' || is_unsafe_char(c) || is_rtl_or_private_use(c)
    };
    if words.iter().any(|w| w.chars().any(odd)) {
        return Err(BAD_WORD);
    }
    let is = |word: &str, any: &[&str]| any.iter().any(|a| word.eq_ignore_ascii_case(a));
    let owned = |v: &[&str]| v.iter().map(|w| (*w).to_owned()).collect();
    match words.as_slice() {
        [first, program, args @ ..] if is(first, &["sudo", "runas", "gsudo"]) => {
            let name = program_name(program);
            if program.starts_with(['-', '/']) || ELEVATORS.contains(&name.as_str()) {
                return Err(BAD_FORM);
            }
            // `~`: un nombre corto 8.3 (`powers~1`) se saltaría la lista.
            if SHELLS.contains(&name.trim_end_matches('.')) || name.contains('~') {
                return Err(SUDO_SHELL);
            }
            if name.eq_ignore_ascii_case("winget") {
                // #107: con `sudo` solo se instala, actualiza o desinstala; `configure`, `import`… no.
                if !args
                    .first()
                    .is_some_and(|v| is(v, &["install", "upgrade", "uninstall"]))
                {
                    return Err(ElevateError::WingetVerb.text());
                }
                // #107: `sudo winget … --manifest` no puede saltarse el rechazo de la forma winget.
                if args.iter().copied().any(word_is_manifest) {
                    return Err(NO_MANIFEST);
                }
            }
            Ok((Target::Program(program), owned(args)))
        }
        [first, verb, rest @ ..]
            if is(first, &["winget"]) && is(verb, &["install", "upgrade", "uninstall"]) =>
        {
            if rest.iter().copied().any(word_is_manifest) {
                return Err(NO_MANIFEST);
            }
            Ok((Target::Winget, owned(&words[1..])))
        }
        _ => Err(BAD_FORM),
    }
}

/// Todo lo que se comprueba antes de preguntar y otra vez antes de lanzar. Lee el disco y el registro.
fn prepare(line: &str, why: &str, el: &dyn Elevator) -> Result<Prepared, &'static str> {
    let (target, args) = parse(line)?;
    let (enable_lua, consent) = el.uac();
    uac_allows(enable_lua, consent)?;
    // `sudo_exe` y `winget_exe` preguntan por la carpeta; aquí se mira justo después el exe entero (él,
    // su carpeta y sus antepasados), que la incluye.
    let later = |_: &str| true;
    let exe = match target {
        Target::Program(name) => {
            let dirs = el.system_path().map_err(|e| {
                tracing::warn!(error = %e, "sudo: no se pudo leer el PATH del sistema");
                NO_SYSTEM_PATH
            })?;
            sudo_exe(name, &dirs, &|p| el.exists(p), &later)?
        }
        Target::Winget => {
            let dir = el.appx_dir().map_err(|e| {
                tracing::warn!(error = %e, "sudo: no se pudo buscar el paquete de winget");
                NO_WINGET
            })?;
            winget_exe(dir.as_deref(), el.program_files().as_deref(), &later)?
        }
    };
    // shortcut: la imagen de la ventana de administrador (`dayana-win-ui.exe`) no pasa por `admin_only`: la fija el demonio al lanzarla (`SudoUiSpawner`) y la tubería la exige (ADR-65.3); comprobar su carpeta con `admin_only_exe` al lanzarla, cuando se pueda tocar `pipe_server/os.rs` (#107, D1-T8 d)
    match el.admin_only(exe.path()) {
        Ok(true) => {}
        Ok(false) => return Err(ElevateError::SudoNotAdminDir.text()),
        Err(e) => {
            tracing::warn!(exe = ?exe.path(), error = %e, "sudo: no se pudo comprobar quién escribe el exe");
            return Err(ElevateError::SudoNotAdminDir.text());
        }
    }
    // RF-05: la ventana quitaría o reordenaría esos caracteres y mostraría otra ruta.
    if exe
        .path()
        .chars()
        .any(|c| is_unsafe_char(c) || is_rtl_or_private_use(c))
    {
        return Err(HIDDEN_PATH);
    }
    let params = quote_args(&args)?;
    let request = SudoRequest::elevated(&exe, &args, params.clone(), why);
    // El mismo tope que en Linux: la ventana lo enseña entero.
    if request.argv().join(" ").chars().count() > MAX_SUDO_SHOWN_CHARS {
        return Err(
            "el comando de administrador es demasiado largo para mostrarlo entero; divídelo",
        );
    }
    Ok(Prepared {
        request,
        exe,
        params,
    })
}

/// Valida un `sudo` antes de pedir la aprobación. `Err` es el texto para el modelo. Sin quien eleve, no.
pub fn sudo_request(
    line: &str,
    why: &str,
    elevator: Option<&dyn Elevator>,
) -> Result<SudoRequest, String> {
    let Some(el) = elevator else {
        return Err(NO_ELEVATOR.to_owned());
    };
    prepare(line, why, el).map(|p| p.request).map_err(|why| {
        tracing::warn!("sudo rechazado: {why}");
        format!("{why}; no se ejecutó")
    })
}

/// Ejecuta un `Confirm(Sudo)` aprobado por su ventana, con `shown`, la copia de lo que mostró. Da el
/// resultado y, si se llegó a abrir el `.exe`, lo que va al registro.
pub async fn run(
    elevator: Option<Arc<dyn Elevator>>,
    a: &Authorized,
    cancel: &CancellationToken,
    shown: &SudoRequest,
) -> (ToolOutput, Option<Elevation>) {
    let refused = |text: &str| (done(Outcome::NotExecuted, text), None);
    let Action::Command(asked) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "sudo: la acción autorizada no es un comando"
        );
        return refused("no es un comando; no se ejecutó");
    };
    // El tipo asegura que hubo aprobación, no quién la dio: eso se mira aquí (RF-05).
    if !matches!(a.clearance(), Clearance::Approved(Reason::Sudo, g) if g.by() == ApprovedBy::SudoWindow)
    {
        let (risk, approval) = (a.risk(), a.approval());
        tracing::error!(?risk, ?approval, "sudo: sin la aprobación de su ventana");
        return refused(NOT_APPROVED);
    }
    let Some(el) = elevator else {
        return refused(NO_ELEVATOR);
    };
    let (line, why, shown) = (asked.command.clone(), asked.why.clone(), shown.clone());
    let checker = Arc::clone(&el);
    let check = move || {
        let ready =
            prepare(&line, &why, &*checker).map_err(|why| format!("{why}; no se ejecutó"))?;
        if ready.request.argv() != shown.argv() {
            return Err(SHOWN_DIFFERS.to_owned());
        }
        let (held, sha256) = checker.open_verified(&ready.exe).map_err(|e| {
            tracing::warn!(exe = ?ready.exe.path(), error = %e, "sudo: no se pudo verificar el exe");
            NOT_VERIFIED.to_owned()
        })?;
        Ok((ready, held, sha256))
    };
    let (ready, held, sha256) = match blocking(check, cancel, Duration::ZERO).await {
        Ok(Ok(checked)) => checked,
        Ok(Err(why)) => {
            tracing::warn!("sudo: {why}");
            return refused(&why);
        }
        Err(Halted::Cancelled) => return (done(Outcome::Cancelled, CANCELLED), None),
        Err(Halted::Failed(e)) => {
            tracing::warn!("sudo: falló la comprobación del comando: {e}");
            return (
                done(
                    Outcome::Error,
                    "no se pudo comprobar el comando; no se ejecutó",
                ),
                None,
            );
        }
    };
    let record = Elevation {
        exe: ready.exe.path().to_owned(),
        sha256,
        params: ready.params.clone(),
    };
    if cancel.is_cancelled() {
        return (done(Outcome::Cancelled, CANCELLED), Some(record));
    }
    let installer = program_name(ready.exe.path());
    let stop = cancel.clone();
    let launch = move || {
        // El *handle* sigue abierto hasta que `runas` vuelve: nadie cambia el exe entre medias.
        let _held = held;
        // Un «para» que llega antes de lanzar todavía lo evita.
        (!stop.is_cancelled()).then(|| el.runas(&ready.exe, &ready.params, APPROVED_TIMEOUT))
    };
    let out = match blocking(launch, cancel, CANCEL_GRACE).await {
        Ok(Some(ended)) => report(ended, &installer),
        Ok(None) => done(Outcome::Cancelled, CANCELLED),
        // Fuera del *job* y elevado: Dayana no lo puede parar.
        Err(Halted::Cancelled) => done(
            Outcome::Error,
            format!("[cancelado; no se sabe si el programa llegó a lanzarse]\n{SUDO_LEFT_RUNNING}"),
        ),
        Err(Halted::Failed(e)) => {
            tracing::error!(error = %e, "sudo: se rompió la tarea que elevaba");
            done(
                Outcome::Error,
                "falló la elevación; no se sabe si el programa llegó a hacer algo",
            )
        }
    };
    (out, Some(record))
}

/// El resultado para el modelo: solo el código de salida (A5). 3010 y 1641 son un éxito solo en los
/// instaladores que los usan (`msiexec`, `winget`); en cualquier otro programa son un código de error.
fn report(ended: io::Result<u32>, program: &str) -> ToolOutput {
    match ended {
        Ok(code) => {
            let installer = matches!(program, "msiexec" | "winget");
            let tail = match code {
                REBOOT_REQUIRED if installer => "; hecho, falta reiniciar el equipo",
                REBOOT_INITIATED if installer => "; hecho, el instalador inició un reinicio",
                _ => "",
            };
            let outcome = if code == 0 || !tail.is_empty() {
                Outcome::Ok
            } else {
                Outcome::Error
            };
            let code = code.cast_signed();
            ToolOutput {
                content: format!(
                    "[el programa de administrador acabó con código {code}{tail}; su salida no se captura]"
                ),
                outcome,
                exit_code: Some(code),
            }
        }
        Err(e) if e.raw_os_error() == Some(UAC_CANCELLED) => done(
            Outcome::AuthCancelled,
            "[se canceló la ventana de Windows (UAC); no se ejecutó]",
        ),
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            tracing::warn!(error = %e, "sudo: venció el plazo");
            done(
                Outcome::Error,
                "el programa de administrador no acabó a tiempo y se cerró; puede haber hecho una parte",
            )
        }
        // El contrato de `Elevator::runas`; con código del SO sería un fallo al lanzar.
        Err(e) if e.kind() == io::ErrorKind::ResourceBusy && e.raw_os_error().is_none() => {
            tracing::warn!(error = %e, "sudo: el programa de administrador puede seguir en marcha");
            done(
                Outcome::Error,
                format!("[no se pudo parar ni confirmar que acabara: {e}]\n{SUDO_LEFT_RUNNING}"),
            )
        }
        Err(e) => {
            tracing::warn!(error = %e, "sudo: falló la elevación");
            done(
                Outcome::Error,
                format!(
                    "falló la elevación ({e}); no se sabe si el programa llegó a hacer algo o sigue en marcha"
                ),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::approval::{ApprovalId, Granted};
    use crate::policy::risk::PolicyEnv;
    use crate::policy::windows::elevate::ElevateError::{
        SudoNotAdminDir, SudoNotExe, SudoNotFound, UacConsentOff, UacDisabled, UacUnreadable,
        WingetBadDir,
    };
    use crate::tools::CommandLine;
    use crate::tools::command::left_running;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, mpsc};

    const SYS32: &str = r"C:\Windows\System32";
    const REG: &str = r"C:\Windows\System32\reg.exe";
    const USER_BIN: &str = r"C:\Users\x\bin";
    const PF: &str = r"C:\Program Files";
    const PKG: &str =
        r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_1.0_x64__8wekyb3d8bbwe";
    const SHA: &str = "0f343b0931126a20f133d67c2b018a3b0f343b0931126a20f133d67c2b018a3b";

    /// Cómo acaba el `runas` de mentira.
    #[derive(Debug, Clone, Copy)]
    enum Ends {
        Code(u32),
        Os(i32),
        Kind(io::ErrorKind),
    }

    #[derive(Debug)]
    struct State {
        uac: (Option<u32>, Option<u32>),
        appx: Option<String>,
        admin: bool,
        opens: bool,
        ends: Ends,
    }

    /// Un sistema de mentira: apunta cada lanzamiento; no toca nada.
    #[derive(Debug)]
    struct Fake {
        state: Mutex<State>,
        runs: Mutex<Vec<(String, String)>>,
        released: Arc<AtomicBool>,
        released_while_running: AtomicBool,
        /// Si está, `runas` no vuelve hasta que la prueba lo suelta.
        gate: Mutex<Option<mpsc::Receiver<()>>>,
    }

    /// La guardia del *handle*: avisa al soltarse.
    struct Held(Arc<AtomicBool>);

    impl Drop for Held {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl Fake {
        fn new() -> Arc<Fake> {
            Arc::new(Fake {
                state: Mutex::new(State {
                    uac: (Some(1), Some(5)),
                    appx: Some(PKG.to_owned()),
                    admin: true,
                    opens: true,
                    ends: Ends::Code(0),
                }),
                runs: Mutex::default(),
                released: Arc::default(),
                released_while_running: AtomicBool::new(false),
                gate: Mutex::default(),
            })
        }

        fn set(&self, change: impl FnOnce(&mut State)) {
            change(&mut self.state.lock().expect("cerrojo"));
        }

        fn runs(&self) -> Vec<(String, String)> {
            self.runs.lock().expect("cerrojo").clone()
        }
    }

    impl Elevator for Fake {
        fn uac(&self) -> (Option<u32>, Option<u32>) {
            self.state.lock().expect("cerrojo").uac
        }

        fn system_path(&self) -> io::Result<Vec<String>> {
            // La carpeta del usuario va detrás: solo cuenta para lo que no está en `System32`.
            Ok(vec![SYS32.to_owned(), USER_BIN.to_owned()])
        }

        fn exists(&self, path: &str) -> bool {
            [
                REG,
                r"C:\Windows\System32\sc.exe",
                r"C:\Windows\System32\msiexec.exe",
                r"C:\Windows\System32\winget.exe",
                r"C:\Users\x\bin\tool.exe",
            ]
            .iter()
            .any(|f| f.eq_ignore_ascii_case(path))
        }

        fn admin_only(&self, exe: &str) -> io::Result<bool> {
            Ok(self.state.lock().expect("cerrojo").admin && !exe.starts_with(r"C:\Users"))
        }

        fn appx_dir(&self) -> io::Result<Option<String>> {
            Ok(self.state.lock().expect("cerrojo").appx.clone())
        }

        fn program_files(&self) -> Option<String> {
            Some(PF.to_owned())
        }

        fn open_verified(&self, _exe: &ElevatedExe) -> io::Result<(Box<dyn Send>, String)> {
            if !self.state.lock().expect("cerrojo").opens {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            Ok((Box::new(Held(Arc::clone(&self.released))), SHA.to_owned()))
        }

        fn runas(&self, exe: &ElevatedExe, params: &str, timeout: Duration) -> io::Result<u32> {
            assert_eq!(timeout, APPROVED_TIMEOUT);
            self.released_while_running
                .store(self.released.load(Ordering::SeqCst), Ordering::SeqCst);
            self.runs
                .lock()
                .expect("cerrojo")
                .push((exe.path().to_owned(), params.to_owned()));
            let gate = self.gate.lock().expect("cerrojo").take();
            if let Some(gate) = gate {
                gate.recv_timeout(Duration::from_secs(30))
                    .expect("la prueba lo suelta");
            }
            match self.state.lock().expect("cerrojo").ends {
                Ends::Code(code) => Ok(code),
                Ends::Os(code) => Err(io::Error::from_raw_os_error(code)),
                Ends::Kind(kind) => Err(io::Error::from(kind)),
            }
        }
    }

    fn request(el: &Arc<Fake>, line: &str) -> Result<SudoRequest, String> {
        sudo_request(line, "prueba", Some(&**el))
    }

    fn rejected(el: &Arc<Fake>, line: &str) -> String {
        match request(el, line) {
            Ok(r) => panic!("{line:?} debía rechazarse y dio {:?}", r.argv()),
            Err(why) => why,
        }
    }

    fn authorized(line: &str, clearance: Clearance) -> Authorized {
        let action = Action::Command(CommandLine {
            command: line.to_owned(),
            why: "prueba".to_owned(),
        });
        Authorized::for_tests(
            action,
            clearance,
            PolicyEnv::for_tests("/home/prueba", 4242),
        )
    }

    fn granted(reason: Reason, by: ApprovedBy) -> Clearance {
        let id = ApprovalId::new(1).expect("id");
        Clearance::Approved(reason, Granted::for_tests(id, by))
    }

    fn by_window(line: &str) -> Authorized {
        authorized(line, granted(Reason::Sudo, ApprovedBy::SudoWindow))
    }

    async fn launch(
        el: &Arc<Fake>,
        a: &Authorized,
        shown: &SudoRequest,
    ) -> (ToolOutput, Option<Elevation>) {
        run(
            Some(Arc::clone(el) as Arc<dyn Elevator>),
            a,
            &CancellationToken::new(),
            shown,
        )
        .await
    }

    const LINE: &str = r"sudo reg query HKLM\SOFTWARE";

    #[test]
    fn las_dos_formas_validas_dan_el_exe_resuelto_y_los_argumentos() {
        let el = Fake::new();
        for first in ["sudo", "runas", "gsudo", "SUDO"] {
            let r = request(&el, &format!("{first} reg query  HKLM")).expect("válida");
            assert_eq!(r.argv(), [REG, "query", "HKLM"], "{first}");
            assert_eq!(r.why(), "prueba");
        }
        let winget = format!(r"{PKG}\winget.exe");
        for verb in ["install", "upgrade", "uninstall", "INSTALL"] {
            let r = request(&el, &format!("winget {verb} Git.Git")).expect("válida");
            assert_eq!(r.argv(), [winget.as_str(), verb, "Git.Git"]);
        }
        assert!(el.runs().is_empty());
    }

    #[test]
    fn cualquier_otra_forma_se_rechaza() {
        let el = Fake::new();
        for line in [
            "",
            "sudo",
            "reg query HKLM",
            "psexec -s reg",
            "psexec64 -s reg",
            "sudo -n reg",
            "sudo --inline reg",
            "gsudo -d reg",
            "runas /user:Administrator reg",
            "sudo sudo reg",
            "sudo runas reg",
            "sudo psexec -s reg",
            "sudo PSEXEC64.EXE -s reg",
            "sudo.exe reg",
            r"C:\Windows\System32\sudo.exe reg",
            "winget",
            "winget list",
            "winget source reset",
            "winget --id x install",
            "WINGET.EXE install x",
        ] {
            assert!(
                rejected(&el, line).contains("«sudo programa argumentos»"),
                "{line:?}"
            );
        }
        for line in [
            "winget install --manifest C:\\x.yaml",
            "winget install -m C:\\x.yaml",
            "winget upgrade /manifest C:\\x.yaml",
            "winget uninstall /m C:\\x.yaml",
            "winget INSTALL --MANIFEST C:\\x.yaml",
            "winget install --manifest=C:\\x.yaml",
            "winget install -m=C:\\x.yaml",
            "winget install /manifest=C:\\x.yaml",
        ] {
            assert!(rejected(&el, line).contains(NO_MANIFEST), "{line:?}");
        }
        for line in [
            "sudo reg \"a b\"",
            "sudo reg %TEMP%",
            "sudo reg a\u{a0}b",
            "sudo reg a\nquery",
            "sudo reg a\u{202e}b",
            "sudo reg a\0b",
            "winget install x\u{200b}",
            "sudo reg query \u{05d0}",
            "sudo reg query \u{e000}",
            "sudo reg query \u{100000}",
        ] {
            assert!(rejected(&el, line).contains(BAD_WORD), "{line:?}");
        }
        assert!(el.runs().is_empty());
    }

    /// #107: `sudo winget …` con manifiesto no eleva winget por la rama de programa (RF-05).
    #[test]
    fn sudo_winget_con_manifest_no_pasa_por_elevar_programa() {
        let el = Fake::new();
        for line in [
            "sudo winget install --manifest x.yaml",
            "sudo winget install -m x.yaml",
            "sudo winget upgrade /manifest C:\\x.yaml",
            "sudo WINGET install -m=C:\\x.yaml",
            r"sudo winget install -mC:\x.yaml",
            "sudo winget install -m:x",
            "sudo winget install /m:x",
            "sudo winget install --manifest:x",
            r"winget install -mC:\x.yaml",
            "winget install -m:x",
            "winget install /m:x",
            "winget install --manifest:x",
        ] {
            assert!(rejected(&el, line).contains(NO_MANIFEST), "{line:?}");
        }
        assert!(el.runs().is_empty());
    }

    /// #107: `sudo winget.exe … -m` tampoco se salta el rechazo, con o sin ruta y `.exe`.
    #[test]
    fn sudo_winget_exe_con_manifest_tambien_se_rechaza() {
        let el = Fake::new();
        for line in [
            "sudo winget.exe install -m x.yaml",
            "sudo WINGET.EXE install --manifest=x.yaml",
            r"sudo C:\Windows\System32\winget.exe install /m=x.yaml",
            "sudo winget install /m=x.yaml",
            "winget install /m=C:\\x.yaml",
            "winget install -m=C:\\x.yaml",
        ] {
            assert!(rejected(&el, line).contains(NO_MANIFEST), "{line:?}");
        }
        assert!(el.runs().is_empty());
    }

    /// #107: `sudo winget` solo admite install, upgrade y uninstall; el resto de verbos no se eleva.
    #[test]
    fn sudo_winget_solo_admite_instalar_actualizar_y_desinstalar() {
        let el = Fake::new();
        let text = ElevateError::WingetVerb.text();
        for line in [
            "sudo winget configure -f x.yml",
            "sudo winget import -i x.json",
            "sudo winget export -o x.json",
            "sudo winget settings",
            "sudo winget download Git.Git",
            "sudo winget source add x",
            "sudo winget list",
            "sudo winget",
            "sudo winget -m x",
            "sudo winget.exe configure -f x.yml",
            "sudo WINGET CONFIGURE -f x.yml",
        ] {
            assert!(rejected(&el, line).contains(text), "{line:?}");
        }
        for line in [
            "sudo winget install Git.Git",
            "sudo winget INSTALL Git.Git",
            "sudo winget upgrade Git.Git",
            "sudo winget Uninstall Git.Git",
        ] {
            request(&el, line).unwrap_or_else(|e| panic!("{line:?}: {e}"));
        }
        // El manifiesto sigue rechazándose con su texto en los tres verbos.
        for verb in ["install", "upgrade", "uninstall"] {
            for opt in ["-m x", "--manifest x", "-mx"] {
                let line = format!("sudo winget {verb} {opt}");
                assert!(rejected(&el, &line).contains(NO_MANIFEST), "{line:?}");
            }
        }
        assert!(el.runs().is_empty());
    }

    /// #107: `-m` y `/m=` solo se rechazan con winget; en otros programas son argumentos normales.
    #[test]
    fn m_vale_en_otros_programas() {
        let el = Fake::new();
        for line in [
            "sudo reg query HKLM -m",
            "sudo reg query HKLM /m=x",
            "sudo reg query HKLM -m=x --manifest",
            "sudo sc query -m",
            // Las formas pegadas y la de barra: argumentos normales fuera de winget.
            "sudo reg query HKLM -m=x",
            "sudo reg query HKLM --manifest=x",
            "sudo reg query HKLM -mx",
            "sudo sc query /m",
        ] {
            request(&el, line).unwrap_or_else(|e| panic!("{line:?}: {e}"));
        }
        assert!(el.runs().is_empty());
    }

    /// #107: la forma directa `winget install|upgrade|uninstall` rechaza el manifiesto con su valor.
    #[test]
    fn winget_con_manifiesto_y_valor_se_rechaza_en_los_tres_verbos() {
        let el = Fake::new();
        for verb in ["install", "upgrade", "uninstall"] {
            for opt in ["-m x", "--manifest x", "/m x", "-M x", "--MANIFEST x"] {
                let line = format!("winget {verb} {opt}");
                assert!(rejected(&el, &line).contains(NO_MANIFEST), "{line:?}");
            }
            // La pareja: el mismo verbo sin manifiesto pasa.
            request(&el, &format!("winget {verb} Git.Git")).expect("válida");
        }
        assert!(el.runs().is_empty());
    }

    /// #107: el texto de `BAD_WORD` nombra cada clase que `parse` rechaza, y cada una sale con él.
    #[test]
    fn bad_word_nombra_cada_clase_que_rechaza() {
        let el = Fake::new();
        // (lo que rechaza `parse`, la palabra que el mensaje tiene que nombrar)
        for (bad, named) in [
            ("\"", "comillas"),
            ("%", "%"),
            ("\u{7}", "control"),
            ("\u{00a0}", "espacios"),
            ("\u{05d0}", "derecha a izquierda"),
            ("\u{e000}", "uso privado"),
        ] {
            assert!(BAD_WORD.contains(named), "{named}");
            let got = rejected(&el, &format!("sudo reg query x{bad}"));
            assert_eq!(got, format!("{BAD_WORD}; no se ejecutó"), "{bad:?}");
        }
    }

    /// #107: los ocho rangos RTL y de uso privado, en sus dos extremos y justo fuera.
    #[test]
    fn los_ocho_rangos_rtl_y_de_uso_privado() {
        let ranges = [
            (0x0590, 0x08FF),
            (0xFB1D, 0xFDFF),
            (0xFE70, 0xFEFE),
            (0x10800, 0x10FFF),
            (0x1E800, 0x1EFFF),
            (0xE000, 0xF8FF),
            (0xF0000, 0xFFFFD),
            (0x100000, 0x10FFFD),
        ];
        let el = Fake::new();
        for (from, to) in ranges {
            for cp in [from, to] {
                let c = char::from_u32(cp).expect("escalar válido");
                assert!(is_rtl_or_private_use(c), "{cp:X}");
                let line = format!("sudo reg query {c}");
                assert!(rejected(&el, &line).contains(BAD_WORD), "{cp:X}");
            }
        }
        // Un ejemplo real de cada familia: hebreo, árabe, sirio, árabe de presentación.
        for c in ['\u{05d0}', '\u{0627}', '\u{0710}', '\u{fb50}', '\u{fe80}'] {
            assert!(rejected(&el, &format!("sudo reg query {c}")).contains(BAD_WORD));
        }
        // Justo fuera de cada rango se acepta (armenio, devanágari, latinas de ancho completo…).
        // Uno por cada borde: antes del inicio y después del final (el de antes de 0xE000 es un
        // sustituto, que no es un `char`). Solo se mira este predicado: `is_unsafe_char` rechaza aparte
        // algunos (0xFE00, 0xFEFF) con el mismo texto.
        for cp in [
            0x058F, 0x0900, 0xFB1C, 0xFE00, 0xFE6F, 0xFEFF, 0x107FF, 0x11000, 0x1E7FF, 0x1F000,
            0xF900, 0xEFFFF, 0xFFFFE, 0xFFFFF, 0x10FFFE,
        ] {
            let c = char::from_u32(cp).expect("escalar válido");
            assert!(!is_rtl_or_private_use(c), "{cp:X}");
        }
    }

    /// #107: cirílico, tildes y caracteres CJK siguen válidos.
    #[test]
    fn sudo_acepta_letras_sin_rtl_ni_uso_privado() {
        let el = Fake::new();
        for line in [
            "sudo reg query café",
            "sudo reg query \u{043f}\u{0440}\u{0438}\u{0432}\u{0435}\u{0442}",
            "sudo reg query \u{4f60}\u{597d}",
        ] {
            request(&el, line).unwrap_or_else(|e| panic!("{line:?}: {e}"));
        }
        assert!(el.runs().is_empty());
    }

    #[test]
    fn un_interprete_no_se_eleva() {
        let el = Fake::new();
        for name in [
            "cmd",
            "CMD.EXE",
            "cmd.",
            "powershell",
            "PowerShell.exe",
            "powershell_ise",
            "pwsh",
            "wscript",
            "cscript",
            "mshta",
            "wsl",
            "bash",
            r"C:\Windows\System32\cmd.exe",
            "C:/Windows/System32/wsl.exe",
            "powers~1",
        ] {
            for first in ["sudo", "runas", "gsudo"] {
                let line = format!("{first} {name} x");
                assert!(rejected(&el, &line).contains(SUDO_SHELL), "{line:?}");
            }
        }
        // Como argumento no se mira.
        assert!(request(&el, "sudo reg query cmd").is_ok());
        assert!(el.runs().is_empty());
    }

    #[test]
    fn lo_que_no_es_un_exe_de_administradores_se_rechaza() {
        let el = Fake::new();
        for name in ["x.bat", "x.cmd", "x.ps1", "x.lnk", "x.msi"] {
            assert!(
                rejected(&el, &format!("sudo {name}")).contains(SudoNotExe.text()),
                "{name}"
            );
        }
        assert!(rejected(&el, "sudo nada").contains(SudoNotFound.text()));
        // Un exe del usuario (`%USERPROFILE%`), por nombre y por ruta.
        assert!(rejected(&el, "sudo tool").contains(SudoNotAdminDir.text()));
        assert!(request(&el, r"sudo C:\Users\x\bin\tool.exe").is_err());
        // El paquete de winget que la gente sin privilegios puede escribir: por el camino de `prepare`
        // llega como el rechazo del exe (el mismo texto que en el caso de `sudo tool`).
        el.set(|s| s.admin = false);
        for line in ["winget install x", "sudo reg query HKLM"] {
            assert!(
                rejected(&el, line).contains(SudoNotAdminDir.text()),
                "{line:?}"
            );
        }
        el.set(|s| s.admin = true);
        // El alias de `winget` del usuario, una carpeta cualquiera y sin paquete.
        for dir in [
            Some(r"C:\Users\x\AppData\Local\Microsoft\WindowsApps"),
            Some(r"C:\Users\x\WindowsApps\Microsoft.DesktopAppInstaller_1_x64__8wekyb3d8bbwe"),
            None,
        ] {
            el.set(|s| s.appx = dir.map(str::to_owned));
            assert!(
                rejected(&el, "winget install x").contains(WingetBadDir.text()),
                "{dir:?}"
            );
        }
        assert!(el.runs().is_empty());
    }

    #[test]
    fn con_uac_desactivado_o_ilegible_no_hay_sudo() {
        let el = Fake::new();
        for (uac, why) in [
            ((Some(0), Some(5)), UacDisabled.text()),
            ((Some(1), Some(0)), UacConsentOff.text()),
            ((None, Some(5)), UacUnreadable.text()),
            ((Some(1), None), UacUnreadable.text()),
        ] {
            el.set(|s| s.uac = uac);
            for line in [LINE, "winget install x"] {
                assert!(rejected(&el, line).contains(why), "{uac:?}");
            }
        }
    }

    #[test]
    fn el_tope_de_lo_que_ensena_la_ventana_es_el_de_linux() {
        let el = Fake::new();
        let line = |total: usize| format!("sudo reg {}", "a".repeat(total - REG.len() - 1));
        let r = request(&el, &line(MAX_SUDO_SHOWN_CHARS)).expect("cabe justo");
        assert_eq!(r.argv().join(" ").len(), MAX_SUDO_SHOWN_CHARS);
        assert!(rejected(&el, &line(MAX_SUDO_SHOWN_CHARS + 1)).contains("demasiado largo"));
    }

    #[test]
    fn sin_quien_eleve_no_se_valida_nada() {
        assert_eq!(sudo_request(LINE, "", None), Err(NO_ELEVATOR.to_owned()));
    }

    #[tokio::test]
    async fn aprobado_por_su_ventana_lanza_lo_mostrado_una_vez_con_el_handle_abierto() {
        let el = Fake::new();
        let shown = request(&el, LINE).expect("válida");
        let (out, record) = launch(&el, &by_window(LINE), &shown).await;
        assert_eq!(
            (out.outcome, out.exit_code),
            (Outcome::Ok, Some(0)),
            "{out:?}"
        );
        let params = r"query HKLM\SOFTWARE";
        assert_eq!(el.runs(), [(REG.to_owned(), params.to_owned())]);
        assert_eq!(
            record,
            Some(Elevation {
                exe: REG.to_owned(),
                sha256: SHA.to_owned(),
                params: params.to_owned(),
            })
        );
        assert!(!el.released_while_running.load(Ordering::SeqCst));
        assert!(el.released.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn el_final_del_programa_se_cuenta_sin_su_salida() {
        for (ends, outcome, code) in [
            (Ends::Code(5), Outcome::Error, Some(5)),
            (Ends::Os(UAC_CANCELLED), Outcome::AuthCancelled, None),
            (Ends::Os(5), Outcome::Error, None),
            (Ends::Kind(io::ErrorKind::TimedOut), Outcome::Error, None),
        ] {
            let el = Fake::new();
            let shown = request(&el, LINE).expect("válida");
            el.set(|s| s.ends = ends);
            let (out, record) = launch(&el, &by_window(LINE), &shown).await;
            assert_eq!(
                (out.outcome, out.exit_code),
                (outcome, code),
                "{ends:?}: {out:?}"
            );
            assert!(record.is_some(), "{ends:?}: se apunta igual");
        }
    }

    /// #107: 3010 y 1641 son un éxito solo en `msiexec` y `winget`, con su texto; en otro programa, un error.
    #[test]
    fn los_codigos_3010_y_1641_son_exito_solo_en_instaladores() {
        for program in ["msiexec", "winget"] {
            let out = report(Ok(3010), program);
            assert_eq!(out.outcome, Outcome::Ok, "{program}: {out:?}");
            assert_eq!(out.exit_code, Some(3010), "{program}");
            assert!(
                out.content.contains("falta reiniciar"),
                "{program}: {out:?}"
            );
            let out = report(Ok(1641), program);
            assert_eq!(out.outcome, Outcome::Ok, "{program}: {out:?}");
            assert_eq!(out.exit_code, Some(1641), "{program}");
            assert!(
                out.content.contains("el instalador inició un reinicio"),
                "{program}: {out:?}"
            );
            assert!(
                !out.content.contains("falta reiniciar"),
                "{program}: {out:?}"
            );
        }
        for (program, code) in [
            ("reg", 3010),
            ("reg", 1641),
            ("sc", 3010),
            ("msiexec", 3011),
        ] {
            let out = report(Ok(code), program);
            assert_eq!(out.outcome, Outcome::Error, "{program} {code}: {out:?}");
            assert!(
                !out.content.contains("reinici"),
                "{program} {code}: {out:?}"
            );
        }
        assert_eq!(report(Ok(0), "reg").outcome, Outcome::Ok);
    }

    /// #107: el programa que llega a `report` es el que se lanzó: 3010 y 1641 son un éxito con
    /// `msiexec` y `winget` (también con `sudo winget`) y un error con `reg`.
    #[tokio::test]
    async fn run_pasa_el_programa_lanzado_a_report() {
        // (línea, código, resultado esperado, texto del éxito)
        for (line, code, outcome, tail) in [
            (LINE, 3010, Outcome::Error, ""),
            (
                "sudo msiexec /i x.msi",
                3010,
                Outcome::Ok,
                "falta reiniciar",
            ),
            (
                "sudo msiexec /i x.msi",
                1641,
                Outcome::Ok,
                "inició un reinicio",
            ),
            ("sudo msiexec /i x.msi", 1603, Outcome::Error, ""),
            (
                "winget install Git.Git",
                3010,
                Outcome::Ok,
                "falta reiniciar",
            ),
            (
                "winget upgrade Git.Git",
                1641,
                Outcome::Ok,
                "inició un reinicio",
            ),
            ("winget install Git.Git", 1, Outcome::Error, ""),
            // `sudo winget` y `sudo MSIEXEC.EXE`: el programa se toma del exe resuelto, no del texto.
            (
                "sudo winget install Git.Git",
                3010,
                Outcome::Ok,
                "falta reiniciar",
            ),
            (
                "sudo winget upgrade Git.Git",
                1641,
                Outcome::Ok,
                "inició un reinicio",
            ),
            ("sudo winget install Git.Git", 1, Outcome::Error, ""),
            (
                "sudo MSIEXEC.EXE /i x.msi",
                3010,
                Outcome::Ok,
                "falta reiniciar",
            ),
            ("sudo MSIEXEC.EXE /i x.msi", 1603, Outcome::Error, ""),
        ] {
            let el = Fake::new();
            let shown = request(&el, line).expect("válida");
            el.set(|s| s.ends = Ends::Code(code));
            let (out, record) = launch(&el, &by_window(line), &shown).await;
            assert_eq!(out.outcome, outcome, "{line:?} {code}: {out:?}");
            assert_eq!(out.exit_code, Some(code.cast_signed()), "{line:?} {code}");
            assert_eq!(
                out.content.contains("reinici"),
                !tail.is_empty(),
                "{line:?} {code}: {out:?}"
            );
            assert!(out.content.contains(tail), "{line:?} {code}: {out:?}");
            assert!(record.is_some(), "{line:?}");
            assert_eq!(el.runs().len(), 1, "{line:?}");
        }
    }

    #[tokio::test]
    async fn solo_lo_lanzado_que_no_se_pudo_parar_queda_como_en_marcha() {
        // `EBUSY` / `ERROR_BUSY`: la misma clase, pero con código del SO, es un fallo al lanzar.
        let busy = if cfg!(windows) { 170 } else { 16 };
        for (ends, still) in [
            (Ends::Kind(io::ErrorKind::ResourceBusy), true),
            (Ends::Kind(io::ErrorKind::TimedOut), false),
            (Ends::Kind(io::ErrorKind::InvalidInput), false),
            (Ends::Kind(io::ErrorKind::Other), false),
            (Ends::Os(busy), false),
        ] {
            let el = Fake::new();
            let shown = request(&el, LINE).expect("válida");
            el.set(|s| s.ends = ends);
            let (out, _) = launch(&el, &by_window(LINE), &shown).await;
            assert_eq!(out.outcome, Outcome::Error, "{ends:?}: {out:?}");
            assert_eq!(left_running(&out), still, "{ends:?}: {out:?}");
        }
    }

    #[tokio::test]
    async fn un_para_durante_runas_no_suelta_el_handle_y_dice_que_sigue() {
        let el = Fake::new();
        let shown = request(&el, LINE).expect("válida");
        let (unblock, gate) = mpsc::channel();
        *el.gate.lock().expect("cerrojo") = Some(gate);
        let (a, cancel) = (by_window(LINE), CancellationToken::new());
        let elevator = Some(Arc::clone(&el) as Arc<dyn Elevator>);
        let stop = async {
            while el.runs().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            cancel.cancel();
        };
        let both = async { tokio::join!(run(elevator, &a, &cancel, &shown), stop) };
        let ((out, record), ()) = tokio::time::timeout(Duration::from_secs(10), both)
            .await
            .expect("run vuelve sin esperar a runas");
        assert!(!el.released.load(Ordering::SeqCst));
        assert_eq!(out.outcome, Outcome::Error, "{out:?}");
        assert!(left_running(&out), "{out:?}");
        assert!(out.content.ends_with(SUDO_LEFT_RUNNING), "{out:?}");
        assert_eq!(record.map(|r| r.exe), Some(REG.to_owned()));
        unblock.send(()).expect("runas sigue esperando");
        tokio::time::timeout(Duration::from_secs(10), async {
            while !el.released.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("al volver runas se suelta el handle");
    }

    #[tokio::test]
    async fn sin_la_aprobacion_de_la_ventana_de_sudo_no_se_lanza() {
        let el = Fake::new();
        let shown = request(&el, LINE).expect("válida");
        for clearance in [
            Clearance::Free,
            granted(Reason::Sudo, ApprovedBy::Window),
            granted(Reason::Sudo, ApprovedBy::Island),
            granted(Reason::Sudo, ApprovedBy::Voice),
            granted(Reason::Install, ApprovedBy::SudoWindow),
        ] {
            let (out, record) = launch(&el, &authorized(LINE, clearance), &shown).await;
            assert_eq!(out.outcome, Outcome::NotExecuted, "{out:?}");
            assert_eq!(record, None);
        }
        assert!(el.runs().is_empty());
    }

    #[tokio::test]
    async fn si_algo_cambia_entre_aprobar_y_lanzar_no_se_lanza() {
        type Change = fn(&mut State);
        let changes: [(&str, Change); 4] = [
            ("UAC", |s| s.uac = (Some(0), Some(5))),
            ("admin_only", |s| s.admin = false),
            ("open_verified", |s| s.opens = false),
            ("paquete", |s| s.appx = None),
        ];
        for (what, change) in changes {
            let line = if what == "paquete" {
                "winget install x"
            } else {
                LINE
            };
            let el = Fake::new();
            let shown = request(&el, line).expect("válida");
            el.set(change);
            let (out, record) = launch(&el, &by_window(line), &shown).await;
            assert_eq!(out.outcome, Outcome::NotExecuted, "{what}: {out:?}");
            assert_eq!(record, None, "{what}");
            assert!(el.runs().is_empty(), "{what}");
        }
    }

    #[tokio::test]
    async fn si_lo_mostrado_es_otro_no_se_lanza() {
        let el = Fake::new();
        let shown = request(&el, "sudo reg query HKCU").expect("válida");
        let (out, _) = launch(&el, &by_window(LINE), &shown).await;
        assert_eq!(out.outcome, Outcome::NotExecuted);
        assert_eq!(out.content, SHOWN_DIFFERS);
        // El paquete de winget se actualizó mientras la ventana estaba abierta.
        let shown = request(&el, "winget install x").expect("válida");
        el.set(|s| s.appx = Some(PKG.replace("1.0", "2.0")));
        let (out, _) = launch(&el, &by_window("winget install x"), &shown).await;
        assert_eq!(out.content, SHOWN_DIFFERS);
        assert!(el.runs().is_empty());
    }

    #[tokio::test]
    async fn sin_quien_eleve_o_con_para_no_se_lanza() {
        let el = Fake::new();
        let shown = request(&el, LINE).expect("válida");
        let a = by_window(LINE);
        let (out, _) = run(None, &a, &CancellationToken::new(), &shown).await;
        assert_eq!(out.outcome, Outcome::NotExecuted);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let (out, _) = run(
            Some(Arc::clone(&el) as Arc<dyn Elevator>),
            &a,
            &cancel,
            &shown,
        )
        .await;
        assert_eq!(out.outcome, Outcome::Cancelled);
        assert!(el.runs().is_empty());
    }

    /// RF-05.5, ADR-66: la petición lleva la cadena EXACTA de `lpParameters`, y es la que se ejecuta.
    #[test]
    fn the_request_carries_the_exact_parameters_that_will_run() {
        let el = Fake::new();
        let request =
            sudo_request("sudo reg query HKLM\\SOFTWARE\\", "mirar", Some(&*el)).expect("válido");
        assert_eq!(request.lp_parameters(), Some(r"query HKLM\SOFTWARE\"));
        assert_eq!(request.argv()[0], REG);
        let request = sudo_request("sudo reg", "mirar", Some(&*el)).expect("válido");
        assert_eq!(request.lp_parameters(), Some(""));
    }

    /// RF-05: una ruta con caracteres que la tarjeta quitaría o reordenaría no se pregunta: lo mostrado
    /// no sería lo que se ejecuta.
    #[test]
    fn an_exe_path_that_could_not_be_shown_exactly_is_refused() {
        for odd in ['\u{202E}', '\u{200B}', '\n', '\t', '\u{05D0}', '\u{E000}'] {
            let el = Fake::new();
            el.set(|s| {
                s.appx = Some(format!(
                    r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_1{odd}0_x64__8wekyb3d8bbwe"
                ));
            });
            let err = sudo_request("winget install Git.Git", "x", Some(&*el))
                .expect_err("no se puede mostrar");
            assert!(err.contains(HIDDEN_PATH), "{odd:?}: {err}");
        }
    }
}
