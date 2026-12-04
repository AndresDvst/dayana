//! La lista negra de `run_command` en Windows (W-07a; CC-07.1, ADR-70, A6.1 a A6.3) y el plan de
//! ejecución. Pura: el programa canonicalizado y lo que existe en el PATH llegan inyectados.
//!
//! - **No analizable** (`Confirm(UnverifiedCommand)`): un `& | < > ^ % ! ( ) "`, un salto de línea o un
//!   carácter de control en la línea (una tubería también: `|` es metacarácter de `cmd`); una línea
//!   vacía o de más de [`MAX_COMMAND`] caracteres; un programa dado por ruta; un programa que no sea
//!   `.exe` (`.bat .cmd .com .pif .ps1 .vbs .js`…); un programa que no se encuentra (`image` es
//!   `None`, salvo las órdenes internas); y los intérpretes, envoltorios y LOLBins de ADR-70.
//! - Se compara el nombre escrito Y el de la imagen canonicalizada, sin extensión y sin distinguir
//!   mayúsculas; gana el peor de los dos.
//! - Categorías y riesgos, de ADR-70 y con los `Reason` que ya existen: red, ajustes y lanzadores →
//!   `UnverifiedCommand`; `runas` y `psexec -s` → `Sudo`; instalar (salvo `list`, `show` y
//!   `search`) → `Install`; escribir → `WriteFile`; borrar (y `robocopy /mir`) → `Delete`; energía →
//!   `Power`.
//! - Las rutas de `type`, `dir`, `findstr` y `where` pasan por `paths::protection_via`; con `/s` (o
//!   `where /r`) cuenta la regla del antepasado. Un argumento relativo se resuelve contra el perfil.

use super::paths::{KnownFolders, PathResolver};
use crate::policy::risk::{Reason, Risk};
use dayana_common::paths::Paths;

/// Una línea más larga no se analiza (como `MAX_COMMAND` de Linux).
pub const MAX_COMMAND: usize = 4096;

/// Órdenes internas de `cmd`: se ejecutan con `cmd.exe /d /c` desde `GetSystemDirectoryW`.
pub const INTERNAL: [&str; 4] = ["dir", "type", "echo", "where"];

/// Con qué se mira la ruta de un argumento: las carpetas conocidas, las rutas de Dayana y quien abre.
pub struct CommandCtx<'a> {
    pub kf: &'a KnownFolders,
    pub paths: &'a Paths,
    pub resolver: &'a dyn PathResolver,
}

/// Cómo se ejecuta un programa (ADR-70, «Ejecución»).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunPlan {
    /// Orden interna de `cmd`: `cmd.exe /d /c <nombre> …`, con el `cmd.exe` de System32, nunca `%COMSPEC%`.
    Internal(&'static str),
    /// `CreateProcessW` directo, solo `.exe`, con esta ruta absoluta hallada en el PATH del sistema.
    External { abs: String },
    /// No es interna y ningún directorio del PATH del sistema tiene su `.exe`.
    NotFound,
}

/// Nombre del programa para comparar: el último componente de la ruta (`\` o `/`), en minúsculas y
/// sin la extensión (`C:\…\PWSH.EXE` → `pwsh`, `CMD` → `cmd`, `x.bat` → `x`).
pub fn program_name(_argv0: &str) -> String {
    // RED (W-07a): sin implementar.
    String::new()
}

/// Riesgo de una línea de órdenes de Windows. `image` es la imagen canonicalizada del programa (el
/// resultado de buscarlo en el PATH del sistema y resolver sus enlaces), o `None` si no se halló.
pub fn classify_line(_line: &str, _image: Option<&str>, _ctx: &CommandCtx<'_>) -> Risk {
    // RED (W-07a): sin implementar. `External` no lo espera ninguna prueba: así fallan las que esperan
    // `Allow`, `Deny` o cualquier otro `Confirm`, y ninguna pasa de casualidad.
    Risk::Confirm(Reason::External)
}

/// Cómo se ejecuta `argv0`: una orden interna, un `.exe` del PATH del sistema (`system_path_dirs`, en
/// orden; gana el primero) o nada. `exists` dice si existe una ruta absoluta (se compara sin
/// mayúsculas); en las pruebas, un doble.
pub fn run_plan(
    _argv0: &str,
    _system_path_dirs: &[&str],
    _exists: &dyn Fn(&str) -> bool,
) -> RunPlan {
    // RED (W-07a): sin implementar.
    RunPlan::Internal("")
}

#[cfg(test)]
mod tests {
    use super::super::fakes::{FakeResolver, kf, paths};
    use super::*;

    const UNV: Risk = Risk::Confirm(Reason::UnverifiedCommand);
    const PROT: Risk = Risk::Confirm(Reason::ProtectedPath);

    /// La imagen que daría buscar el programa en System32: las órdenes internas no tienen; una ruta
    /// es ya su propia imagen; una extensión que no es `.exe` se conserva.
    fn default_image(line: &str) -> Option<String> {
        let first = line.split_whitespace().next()?;
        if INTERNAL.contains(&first.to_lowercase().as_str()) {
            return None;
        }
        if first.contains(['\\', '/']) {
            return Some(first.to_string());
        }
        match first.rsplit_once('.') {
            Some((stem, ext)) if ext.eq_ignore_ascii_case("exe") => {
                Some(format!(r"C:\Windows\System32\{stem}.exe"))
            }
            Some(_) => Some(format!(r"C:\Windows\System32\{first}")),
            None => Some(format!(r"C:\Windows\System32\{first}.exe")),
        }
    }

    fn risk_with(line: &str, image: Option<&str>, resolver: &FakeResolver) -> Risk {
        let (kf, paths) = (kf(), paths());
        let ctx = CommandCtx {
            kf: &kf,
            paths: &paths,
            resolver,
        };
        classify_line(line, image, &ctx)
    }

    fn risk_img(line: &str, image: Option<&str>) -> Risk {
        risk_with(line, image, &FakeResolver::identity())
    }

    fn risk(line: &str) -> Risk {
        risk_img(line, default_image(line).as_deref())
    }

    fn all(lines: &[&str], want: Risk) {
        for l in lines {
            assert_eq!(risk(l), want, "{l:?}");
        }
    }

    // ---- program_name ----

    #[test]
    fn el_nombre_del_programa_va_en_minusculas_sin_extension_y_sin_carpeta() {
        assert_eq!(program_name("CMD"), "cmd");
        assert_eq!(program_name("cmd.exe"), "cmd");
        assert_eq!(program_name(r"C:\Windows\System32\PWSH.EXE"), "pwsh");
        assert_eq!(program_name("C:/Tools/Git.Exe"), "git");
        assert_eq!(program_name("x.bat"), "x");
        assert_eq!(program_name(r".\sub\Tool.cmd"), "tool");
        assert_eq!(program_name("winget"), "winget");
    }

    // ---- Lo que no es crítico ----

    #[test]
    fn lo_de_solo_lectura_no_es_critico() {
        all(
            &[
                "dir",
                "DIR",
                "  dir  ",
                "dir\tC:\\Users\\x\\Documents",
                r"dir C:\Users\x\Documents",
                "dir /a:h",
                "git status",
                "Git Status",
                "git.exe log",
                "winget list",
                "winget show x",
                "winget search x",
                "choco list",
                "pip list",
                "pip show x",
                "cargo search x",
                "scoop search x",
                "scoop list",
                "where git",
                "echo hola",
                r"type C:\Users\x\Documents\a.txt",
                r"findstr foo C:\Users\x\Documents\a.txt",
                r"where /r C:\Users\x\Documents foo",
                r"dir /s C:\Users\x\Documents",
            ],
            Risk::Allow,
        );
    }

    // ---- No analizable ----

    #[test]
    fn los_metacaracteres_de_cmd_y_los_saltos_de_linea_no_se_analizan() {
        all(
            &[
                "echo a & del x",
                "echo a && echo b",
                "dir || x",
                "dir | findstr x",
                r"type C:\Users\x\Documents\a.txt | more",
                "dir > out.txt",
                "dir < in.txt",
                "echo ^&",
                "echo %PATH%",
                "echo !x!",
                "dir (x)",
                "echo \"x\"",
                "git commit -m \"x\"",
                "git status & calc",
                "dir\nwhoami",
                "dir\r\nwhoami",
            ],
            UNV,
        );
    }

    #[test]
    fn una_linea_vacia_con_control_o_demasiado_larga_no_se_analiza() {
        all(&["", "   ", "\t", "dir\0", "dir\x07", "echo a\x1b[0m"], UNV);
        let ok = format!("echo {}", "a".repeat(MAX_COMMAND - 5));
        assert_eq!(ok.len(), MAX_COMMAND);
        assert_eq!(risk(&ok), Risk::Allow);
        assert_eq!(risk(&format!("{ok}a")), UNV);
    }

    #[test]
    fn los_interpretes_envoltorios_y_lolbins_no_se_analizan() {
        for p in [
            "cmd",
            "powershell",
            "powershell_ise",
            "pwsh",
            "wscript",
            "cscript",
            "mshta",
            "rundll32",
            "regsvr32",
            "regasm",
            "installutil",
            "msbuild",
            "python",
            "python3",
            "py",
            "perl",
            "ruby",
            "php",
            "java",
            "dotnet",
            "node",
            "deno",
            "bun",
            "go",
            "make",
            "sh",
            "bash",
            "wsl",
            "forfiles",
            "pcalua",
            "cmstp",
            "mofcomp",
            "odbcconf",
            "infdefaultinstall",
            "syncappvpublishingserver",
            "hh",
        ] {
            assert_eq!(risk(p), UNV, "{p}");
            assert_eq!(risk(&format!("{p} x")), UNV, "{p} x");
            assert_eq!(
                risk(&format!("{} x", p.to_uppercase())),
                UNV,
                "{p} en mayúsculas"
            );
            assert_eq!(risk(&format!("{p}.exe x")), UNV, "{p}.exe x");
        }
    }

    #[test]
    fn los_ejemplos_del_plan_de_envoltorios() {
        all(
            &[
                "cmd /c dir",
                "CMD",
                "cmd.exe /k whoami",
                "powershell -enc AAAA",
                "powershell -Command Get-Date",
                "powershell iex x",
                "pwsh -c x",
                "py -c x",
                "cmstp /s x.inf",
            ],
            UNV,
        );
    }

    #[test]
    fn git_con_configuracion_o_un_alias_no_se_analiza() {
        all(
            &[
                "git -c core.pager=calc log",
                "git -ccore.pager=calc log",
                "git --exec-path=C:\\x status",
                "git lg",
            ],
            UNV,
        );
    }

    // ---- Categorías con su riesgo ----

    #[test]
    fn la_red_pide_aprobacion() {
        all(
            &[
                "curl https://x",
                "wget https://x",
                "certutil -urlcache -f http://x/a.exe a.exe",
                "bitsadmin /transfer j http://x/a C:\\a",
                "ssh host",
                "scp a host:b",
                "ftp host",
            ],
            UNV,
        );
    }

    #[test]
    fn los_ajustes_y_la_persistencia_piden_aprobacion() {
        all(
            &[
                r"schtasks /create /tn x /tr y",
                r"reg add HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v x /d y",
                "icacls x /grant y:F",
                "setx A b",
                "mklink a b",
                "attrib +h x",
                "net user x",
                "sc stop x",
                "netsh advfirewall reset",
                "wmic process list",
                "wevtutil cl System",
                "vssadmin delete shadows",
                "cipher /w:C:",
                "bcdedit /set x y",
                "takeown /f x",
                "fsutil x",
                "diskpart",
                "dism /online",
                "pnputil /x",
                "mountvol x",
                "cmdkey /list",
                "esentutl /x",
                "Set-ExecutionPolicy Bypass",
                "psexec \\\\srv x",
            ],
            UNV,
        );
    }

    #[test]
    fn los_lanzadores_piden_aprobacion() {
        all(
            &["start x", "explorer x", "at 10:00 x", "wt", "wt new-tab"],
            UNV,
        );
    }

    #[test]
    fn escalar_privilegios_es_sudo() {
        let sudo = Risk::Confirm(Reason::Sudo);
        all(
            &[
                "runas /user:Administrator x",
                "RUNAS x",
                "psexec -s cmd",
                "PSEXEC.EXE -s -i x",
                r"psexec \\srv -s x",
            ],
            sudo,
        );
    }

    #[test]
    fn instalar_pide_aprobacion_salvo_list_show_y_search() {
        let install = Risk::Confirm(Reason::Install);
        all(
            &[
                "winget install x",
                "winget upgrade --all",
                "choco install x",
                "scoop install x",
                "pip install x",
                "npm install x",
                "cargo install x",
                "msiexec /i x.msi",
            ],
            install,
        );
    }

    #[test]
    fn npm_y_cargo_que_no_instalan_ejecutan_codigo_y_no_se_analizan() {
        all(&["npm test", "npm run x", "cargo build", "cargo run"], UNV);
    }

    #[test]
    fn escribir_archivos_pide_aprobacion() {
        let write = Risk::Confirm(Reason::WriteFile);
        all(
            &[
                "copy a b",
                "xcopy a b",
                "robocopy a b",
                "move a b",
                "ren a b",
                "replace a b",
                "expand a b",
                "extrac32 a",
                "makecab a",
            ],
            write,
        );
    }

    #[test]
    fn borrar_pide_aprobacion() {
        let delete = Risk::Confirm(Reason::Delete);
        all(
            &[
                "del x",
                "erase x",
                "rd x",
                "rd /s x",
                "RD /S /Q x",
                "rmdir /s /q x",
                "format d:",
                "Remove-Item x",
                "robocopy a b /mir",
                "robocopy a b /MIR",
                "robocopy a b /purge",
            ],
            delete,
        );
    }

    #[test]
    fn apagar_y_cerrar_sesion_es_energia() {
        let power = Risk::Confirm(Reason::Power);
        all(
            &["shutdown /s /t 0", "shutdown", "SHUTDOWN.EXE /r", "logoff"],
            power,
        );
    }

    // ---- A6: nombre, ruta, extensión e imagen ----

    #[test]
    fn un_programa_dado_por_ruta_nunca_es_seguro() {
        all(
            &[
                r"C:\Windows\System32\certutil.exe -urlcache x",
                r"C:\Windows\System32\PWSH.EXE -c x",
                r".\git.exe status",
                r"..\x.exe",
                r"C:\Tools\mytool.exe",
                "C:/Tools/x.exe",
                r"sub\x.exe",
            ],
            UNV,
        );
    }

    #[test]
    fn si_el_programa_va_por_ruta_y_su_nombre_es_peor_gana_el_nombre() {
        let power = Risk::Confirm(Reason::Power);
        assert_eq!(risk(r"C:\Windows\System32\shutdown.exe /s"), power);
        assert_eq!(risk("C:/Windows/System32/SHUTDOWN.EXE /s"), power);
    }

    #[test]
    fn certutil_en_mayusculas_y_con_extension_es_red() {
        assert_eq!(risk("CERTUTIL.EXE -urlcache -f http://x a"), UNV);
        assert_eq!(risk("Certutil -urlcache -f http://x a"), UNV);
    }

    #[test]
    fn todo_lo_que_no_es_exe_no_se_analiza() {
        all(
            &[
                "x.bat",
                "x.cmd",
                "x.com",
                "x.pif",
                "X.BAT arg",
                "x.ps1",
                "x.vbs",
                "x.js",
                "x.lnk",
                "x.scr",
                "x.msi",
                "x.jar",
                "pwsh. -c x",
                "cmd.exe. /c x",
            ],
            UNV,
        );
    }

    #[test]
    fn una_imagen_que_no_es_exe_o_que_no_se_halla_no_es_segura() {
        for image in [
            r"C:\Tools\git.cmd",
            r"C:\Tools\git.bat",
            r"C:\Tools\git.com",
            r"C:\Tools\git.ps1",
            r"C:\Tools\git",
        ] {
            assert_eq!(risk_img("git status", Some(image)), UNV, "{image}");
        }
        assert_eq!(risk_img("git status", None), UNV, "no se halló");
        assert_eq!(risk_img("foo.exe", None), UNV, "no se halló");
        assert_eq!(
            risk_img("git status", Some(r"C:\Program Files\Git\cmd\git.exe")),
            Risk::Allow
        );
    }

    #[test]
    fn se_compara_tambien_el_nombre_de_la_imagen_canonicalizada() {
        // El nombre escrito es inofensivo (un 8.3 o un enlace); la imagen es el intérprete.
        for (line, image) in [
            (
                "POWERS~1 -c x",
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            ),
            ("ps", r"C:\Tools\PWSH.EXE"),
            ("cu -urlcache x", r"C:\Windows\System32\CERTUTIL.EXE"),
            ("inocente x", r"C:\Windows\System32\cmd.exe"),
        ] {
            assert_eq!(risk_img(line, Some(image)), UNV, "{line}");
        }
        assert_eq!(
            risk_img("inocente list", Some(r"C:\Windows\System32\winget.exe")),
            Risk::Allow,
            "winget list no instala nada"
        );
    }

    #[test]
    fn gana_el_peor_del_nombre_escrito_y_el_de_la_imagen() {
        let power = Risk::Confirm(Reason::Power);
        let install = Risk::Confirm(Reason::Install);
        assert_eq!(
            risk_img("git status", Some(r"C:\Tools\shutdown.exe")),
            power
        );
        assert_eq!(risk_img("shutdown /s", Some(r"C:\Tools\git.exe")), power);
        assert_eq!(
            risk_img("x install y", Some(r"C:\Windows\System32\winget.exe")),
            install
        );
    }

    // ---- Rutas de los argumentos ----

    #[test]
    fn leer_una_ruta_protegida_pide_confirmacion() {
        all(
            &[
                r"type C:\Users\x\.ssh\id_ed25519",
                r"TYPE C:\USERS\X\.SSH\ID_ED25519",
                r"type C:\Users\x\Documents\pass.kdbx",
                r"type C:\Users\x\Documents\a.txt C:\Users\x\.ssh\config",
                r"findstr secret C:\Users\x\.ssh\config",
                r"type C:\Users\x\.ssh\*",
                r"type \\srv\share\a.txt",
                r"dir C:\Users\x\.ssh",
                r"type .ssh\id_ed25519",
            ],
            PROT,
        );
    }

    #[test]
    fn una_ruta_unc_no_llega_al_resolutor() {
        let r = FakeResolver::identity();
        assert_eq!(risk_with(r"type \\srv\c$\x", None, &r), PROT);
        assert_eq!(r.calls(), 0);
    }

    #[test]
    fn la_ruta_final_del_argumento_manda() {
        let r = FakeResolver::identity().map(
            r"C:\Users\x\Documents\atajo",
            r"C:\Users\x\.ssh\id_rsa",
            1,
        );
        assert_eq!(
            risk_with(r"type C:\Users\x\Documents\atajo", None, &r),
            PROT
        );
    }

    #[test]
    fn si_el_resolutor_falla_con_un_argumento_se_pregunta() {
        let r = FakeResolver::identity().fail(r"C:\Users\x\Documents\roto.txt");
        assert_eq!(
            risk_with(r"type C:\Users\x\Documents\roto.txt", None, &r),
            PROT
        );
    }

    #[test]
    fn secrets_y_gcloud_se_niegan_aunque_el_usuario_apruebe() {
        for line in [
            r"type C:\Users\x\AppData\Local\Dayana\secrets.bin",
            r"type C:\Users\x\AppData\Roaming\gcloud\credentials.db",
            r"findstr x C:\Users\x\AppData\Local\Dayana\secrets.bin",
        ] {
            assert!(matches!(risk(line), Risk::Deny(_)), "{line}");
        }
    }

    #[test]
    fn una_ruta_rechazada_en_la_entrada_se_niega() {
        for line in [
            r"type \\?\C:\Users\x\a.txt",
            r"type \\.\pipe\x",
            "type CON",
            r"type C:\a\file.txt:ads",
            r"type C:\a\x.txt.",
            "type C:foo",
        ] {
            assert!(matches!(risk(line), Risk::Deny(_)), "{line}");
        }
    }

    #[test]
    fn la_regla_del_antepasado_con_dir_s_findstr_s_y_where_r() {
        all(
            &[
                r"dir /s C:\Users\x",
                r"DIR /S C:\USERS\X",
                r"dir /s/b C:\Users\x",
                r"dir /b/s C:\Users\x",
                r"dir /S /B C:\Users\x",
                r"dir /s C:\Users",
                r"dir /s C:\",
                "dir /s",
                r"dir /s C:\Users\x\AppData\Roaming",
                r"findstr /s secret C:\Users\x",
                r"where /r C:\Users\x foo",
                r"where /R C:\Users\x foo",
            ],
            PROT,
        );
    }

    #[test]
    fn sin_busqueda_recursiva_un_antepasado_es_libre() {
        all(
            &[
                r"dir C:\Users\x",
                r"dir C:\Users",
                r"dir C:\",
                "where git",
                r"type C:\Users\x\Documents\a.txt",
                r"dir /s C:\Users\y",
            ],
            Risk::Allow,
        );
    }

    // ---- run_plan ----

    fn exists_in(files: &'static [&'static str]) -> impl Fn(&str) -> bool {
        move |p: &str| files.iter().any(|f| f.eq_ignore_ascii_case(p))
    }

    const DIRS: [&str; 3] = [
        r"C:\Windows\System32",
        r"C:\Windows",
        r"C:\Program Files\Git\cmd",
    ];

    #[test]
    fn dir_type_echo_y_where_son_ordenes_internas() {
        let exists = exists_in(&[]);
        for (argv0, name) in [
            ("dir", "dir"),
            ("DIR", "dir"),
            ("type", "type"),
            ("Echo", "echo"),
            ("where", "where"),
        ] {
            assert_eq!(
                run_plan(argv0, &DIRS, &exists),
                RunPlan::Internal(name),
                "{argv0}"
            );
        }
    }

    #[test]
    fn una_orden_interna_gana_aunque_haya_un_exe_con_su_nombre() {
        let exists = exists_in(&[
            r"C:\Windows\System32\where.exe",
            r"C:\Windows\System32\dir.exe",
        ]);
        assert_eq!(
            run_plan("where", &DIRS, &exists),
            RunPlan::Internal("where")
        );
        assert_eq!(run_plan("dir", &DIRS, &exists), RunPlan::Internal("dir"));
    }

    #[test]
    fn un_externo_va_con_la_ruta_absoluta_del_path_del_sistema() {
        let exists = exists_in(&[r"c:\program files\git\cmd\git.exe"]);
        let want = RunPlan::External {
            abs: r"C:\Program Files\Git\cmd\git.exe".into(),
        };
        assert_eq!(run_plan("git", &DIRS, &exists), want);
        assert_eq!(run_plan("git.exe", &DIRS, &exists), want);
    }

    #[test]
    fn gana_el_primer_directorio_del_path() {
        let exists = exists_in(&[
            r"C:\Windows\System32\git.exe",
            r"C:\Program Files\Git\cmd\git.exe",
        ]);
        assert_eq!(
            run_plan("git", &DIRS, &exists),
            RunPlan::External {
                abs: r"C:\Windows\System32\git.exe".into()
            }
        );
    }

    #[test]
    fn un_directorio_con_barra_final_no_duplica_la_barra() {
        let exists = exists_in(&[r"C:\Tools\x.exe"]);
        assert_eq!(
            run_plan("x", &[r"C:\Tools\"], &exists),
            RunPlan::External {
                abs: r"C:\Tools\x.exe".into()
            }
        );
    }

    #[test]
    fn lo_que_no_esta_o_no_es_exe_no_se_encuentra() {
        let exists = exists_in(&[
            r"C:\Windows\System32\x.bat",
            r"C:\Windows\System32\y.cmd",
            r"C:\Windows\System32\z",
        ]);
        for argv0 in ["nada", "x.bat", "y.cmd", "z", "x", ""] {
            assert_eq!(
                run_plan(argv0, &DIRS, &exists),
                RunPlan::NotFound,
                "{argv0:?}"
            );
        }
        assert_eq!(run_plan("git", &[], &exists_in(&[])), RunPlan::NotFound);
    }
}
