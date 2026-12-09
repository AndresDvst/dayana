//! A quién nunca cierra `process_kill` en Windows (W-10c; RF-05.10, ADR-70 M6). Pura: las carpetas y
//! la ruta de la imagen llegan ya resueltas. Se decide por la ruta COMPLETA, no por el nombre: un
//! `C:\Temp\lsass.exe` no es `lsass`.

use super::paths::{has_drive, norm, text_check};
use crate::tools::validate::clean_field;
use std::io;

/// El proceso `System` del núcleo; el 0 es el inactivo.
const SYSTEM_PID: u32 = 4;

pub const SYSTEM: &str = "es un proceso del sistema; no se cierra";
pub const MYSELF: &str = "no puedo cerrarme a mí misma";
pub const UNKNOWN: &str = "no se pudo comprobar qué proceso es; no se cerró";
pub const ANCESTOR: &str = "Dayana depende de ese proceso; no se cierra";
pub const CHAIN_UNKNOWN: &str = "no se pudo comprobar de qué procesos depende Dayana; no se cerró";

/// Las carpetas cuyos procesos no se cierran, ya normalizadas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Protected {
    /// Todo lo que cuelga de ellas: `System32`, `SysWOW64` y las de Defender.
    trees: Vec<Vec<String>>,
    /// `%windir%\explorer.exe`.
    explorer: Vec<String>,
    /// Donde están los `dayana*.exe`.
    daemon_dir: Vec<String>,
}

impl Protected {
    /// Una carpeta sin unidad (vacía, relativa, UNC) no protegería nada: error.
    pub fn new(
        system32: &str,
        program_files: &str,
        program_data: &str,
        daemon_dir: &str,
    ) -> io::Result<Self> {
        if let Some(bad) = [system32, program_files, program_data, daemon_dir]
            .into_iter()
            .find(|d| !has_drive(d))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("carpeta protegida sin unidad: {bad:?}"),
            ));
        }
        // `Windows` es el padre de `System32`.
        let windows = system32
            .rsplit_once(['\\', '/'])
            .map_or(system32, |(parent, _)| parent);
        let trees = [
            system32.to_owned(),
            format!(r"{windows}\SysWOW64"),
            format!(r"{program_files}\Windows Defender"),
            format!(r"{program_files}\Windows Defender Advanced Threat Protection"),
            format!(r"{program_data}\Microsoft\Windows Defender"),
            format!(r"{program_data}\Microsoft\Windows Defender Advanced Threat Protection"),
        ];
        Ok(Self {
            trees: trees.iter().map(|t| norm(t)).collect(),
            explorer: norm(&format!(r"{windows}\explorer.exe")),
            daemon_dir: norm(daemon_dir),
        })
    }

    /// Por qué no se cierra un proceso con esta imagen, o `None` si se puede.
    pub fn refusal(&self, image: &str) -> Option<String> {
        // UNC, dispositivo, relativa, flujo…: no se puede comparar con las carpetas.
        if text_check(image).is_some() {
            return Some(UNKNOWN.to_owned());
        }
        let comps = norm(image);
        let Some((name, dir)) = comps.split_last() else {
            return Some(UNKNOWN.to_owned());
        };
        if dir == self.daemon_dir && name.starts_with("dayana") && name.ends_with(".exe") {
            return Some(MYSELF.to_owned());
        }
        if comps == self.explorer || self.trees.iter().any(|t| comps.starts_with(t)) {
            return Some(format!(
                "es un proceso del sistema ({}); no se cierra",
                clean_field(name)
            ));
        }
        None
    }
}

/// Por qué un PID no se cierra sin siquiera abrirlo.
pub fn pid_refusal(pid: u32, daemon_pid: u32) -> Option<&'static str> {
    if pid == 0 || pid == SYSTEM_PID {
        Some(SYSTEM)
    } else if pid == daemon_pid {
        Some(MYSELF)
    } else {
        None
    }
}

/// Los antecesores de `of` según la instantánea `(pid, padre)`. `None` si `of` no está en ella: no se
/// sabe de quién depende.
// shortcut: Windows no cambia el padre de un huérfano: la cadena acaba en el primero que ya terminó
// (`userinit`, casi siempre), y un PID reutilizado solo hace que se niegue de más.
pub fn ancestors(of: u32, table: &[(u32, u32)]) -> Option<Vec<u32>> {
    let parent = |pid| table.iter().find(|(p, _)| *p == pid).map(|(_, up)| *up);
    let mut next = Some(parent(of)?);
    let mut chain = Vec::new();
    while let Some(pid) = next {
        if pid == 0 || pid == of || chain.contains(&pid) {
            break;
        }
        chain.push(pid);
        next = parent(pid);
    }
    Some(chain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protected() -> Protected {
        Protected::new(
            r"C:\Windows\System32",
            r"C:\Program Files",
            r"C:\ProgramData",
            r"C:\Program Files\Dayana",
        )
        .unwrap_or_else(|e| panic!("carpetas de prueba: {e}"))
    }

    #[track_caller]
    fn system(image: &str) {
        let why = protected().refusal(image);
        assert!(
            why.as_deref()
                .is_some_and(|w| w.starts_with("es un proceso del sistema")),
            "{image}: {why:?}"
        );
    }

    #[test]
    fn cada_nombre_protegido_en_su_sitio_tambien_con_mayusculas() {
        for name in [
            "lsass",
            "csrss",
            "wininit",
            "winlogon",
            "services",
            "smss",
            "dwm",
            "svchost",
            "sihost",
            "consent",
            "SecurityHealthService",
            "SecurityHealthSystray",
        ] {
            system(&format!(r"C:\Windows\System32\{name}.exe"));
            system(&format!(r"c:\windows\system32\{}.EXE", name.to_uppercase()));
            system(&format!(r"C:\WINDOWS\SysWOW64\{name}.exe"));
        }
        for image in [
            r"C:\Windows\explorer.exe",
            r"c:\WINDOWS\Explorer.EXE",
            "C:/Windows/explorer.exe",
            r"C:\Windows\SysWOW64\explorer.exe",
            r"C:\Windows\System32\SecurityHealth\10.0\SecurityHealthHost.exe",
            r"C:\Windows\System32\wbem\WmiPrvSE.exe",
            r"C:\Windows\System32\..\System32\lsass.exe",
            r"C:\Program Files\Windows Defender\MsMpEng.exe",
            r"C:\PROGRAM FILES\windows defender\NisSrv.exe",
            r"C:\Program Files\Windows Defender Advanced Threat Protection\MsSense.exe",
            r"C:\ProgramData\Microsoft\Windows Defender\Platform\4.18.1-0\MsMpEng.exe",
            r"c:\programdata\microsoft\WINDOWS DEFENDER\platform\x\msmpeng.EXE",
            r"C:\ProgramData\Microsoft\Windows Defender Advanced Threat Protection\x\SenseNdr.exe",
        ] {
            system(image);
        }
    }

    #[test]
    fn el_mismo_nombre_en_otra_carpeta_no_esta_protegido() {
        for image in [
            r"C:\Temp\lsass.exe",
            r"C:\Temp\LSASS.EXE",
            r"C:\Temp\explorer.exe",
            r"C:\Temp\MsMpEng.exe",
            r"C:\Temp\SecurityHealthService.exe",
            r"C:\Temp\dayana.exe",
            r"C:\Windows\Temp\svchost.exe",
            r"C:\Windows\explorer.exe\x.exe",
            r"C:\Windows\System32x\lsass.exe",
            r"D:\Windows\System32\lsass.exe",
            r"C:\Users\x\Windows\System32\lsass.exe",
            r"C:\Program Files\Windows Defender2\MsMpEng.exe",
            r"C:\Program Files\Mozilla Firefox\firefox.exe",
            r"C:\Program Files\Dayana\whisper-cli.exe",
            r"C:\Program Files\Dayana\sub\dayana.exe",
            r"C:\Program Files\Dayana\midayana.exe",
        ] {
            assert_eq!(protected().refusal(image), None, "{image}");
        }
    }

    #[test]
    fn los_exe_de_dayana_en_la_carpeta_del_demonio_son_ella_misma() {
        for image in [
            r"C:\Program Files\Dayana\dayana.exe",
            r"c:\program files\DAYANA\Dayana-Win-UI.EXE",
            "C:/Program Files/Dayana/dayana-stt.exe",
        ] {
            assert_eq!(
                protected().refusal(image).as_deref(),
                Some(MYSELF),
                "{image}"
            );
        }
    }

    #[test]
    fn una_ruta_que_no_se_puede_comparar_no_se_cierra() {
        for image in [
            "",
            "lsass.exe",
            r"Windows\System32\lsass.exe",
            r"\Windows\System32\lsass.exe",
            r"C:lsass.exe",
            r"\\localhost\c$\Windows\System32\lsass.exe",
            r"\\srv\share\x.exe",
            r"\\?\C:\Temp\x.exe",
            r"\Device\HarddiskVolume3\Temp\x.exe",
            r"C:\Windows\System32 \lsass.exe",
            r"C:\Windows\System32.\lsass.exe",
            r"C:\Temp\x.exe:flujo",
        ] {
            assert_eq!(
                protected().refusal(image).as_deref(),
                Some(UNKNOWN),
                "{image:?}"
            );
        }
    }

    #[test]
    fn una_carpeta_sin_unidad_no_protege_nada_y_es_un_error() {
        let good = [
            r"C:\Windows\System32",
            r"C:\Program Files",
            r"C:\ProgramData",
            r"C:\Dayana",
        ];
        for i in 0..4 {
            for bad in ["", "Windows", r"\\srv\x"] {
                let mut d = good;
                d[i] = bad;
                assert!(
                    Protected::new(d[0], d[1], d[2], d[3]).is_err(),
                    "{i} {bad:?}"
                );
            }
        }
    }

    #[test]
    fn ni_el_0_ni_el_4_ni_el_propio_demonio_se_abren() {
        assert_eq!(pid_refusal(0, 100), Some(SYSTEM));
        assert_eq!(pid_refusal(4, 100), Some(SYSTEM));
        assert_eq!(pid_refusal(100, 100), Some(MYSELF));
        assert_eq!(pid_refusal(104, 100), None);
    }

    #[test]
    fn los_antecesores_suben_hasta_donde_haya_padre() {
        // 100 (demonio) → 200 → 300 → 999 (ya no existe); 400 es ajeno.
        let table = [(100, 200), (200, 300), (300, 999), (400, 200), (0, 0)];
        assert_eq!(ancestors(100, &table), Some(vec![200, 300, 999]));
    }

    #[test]
    fn los_antecesores_no_giran_en_un_ciclo() {
        let table = [(100, 200), (200, 300), (300, 100)];
        assert_eq!(ancestors(100, &table), Some(vec![200, 300]));
    }

    #[test]
    fn sin_el_demonio_en_la_instantanea_no_se_sabe() {
        assert_eq!(ancestors(100, &[(200, 300)]), None);
        assert_eq!(ancestors(100, &[]), None);
    }
}
