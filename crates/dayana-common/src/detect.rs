//! La salida de `dayana --detect` (W-13a, CC-05, D-88): líneas `clave=valor` que leen los instaladores.

use std::ffi::OsStr;
use std::io;

use crate::ram::{RamInfo, ram_advice, read_ram};

/// El escritorio. `XDG_CURRENT_DESKTOP` es una frontera de confianza: la salida es `clave=valor` por
/// líneas, así que un `\n` o un `=` colaría claves; solo pasa lo llano, si no, «unknown».
pub fn desktop_value(os: &str, xdg: Option<&OsStr>) -> String {
    if os == "windows" {
        return "windows".to_owned();
    }
    xdg.and_then(OsStr::to_str)
        .filter(|v| {
            !v.is_empty()
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'.' | b'-'))
        })
        .unwrap_or("unknown")
        .to_owned()
}

/// El texto de salida, en orden fijo; con SID (marcador y usuario), dos líneas más.
pub fn render(os: &str, desktop: &str, ram: RamInfo, sids: Option<(&str, &str)>) -> String {
    let mut out = format!(
        "os={os}\ndesktop={desktop}\nram_total_mb={}\nram_avail_mb={}\nram_advice={}\n",
        ram.total_mb,
        ram.avail_mb,
        ram_advice(ram.total_mb).as_str()
    );
    if let Some((marker, user)) = sids {
        out.push_str(&format!("marker_sid={marker}\nuser_sid={user}\n"));
    }
    out
}

/// Lo real de este equipo.
pub fn run() -> io::Result<String> {
    let os = std::env::consts::OS;
    let xdg = std::env::var_os("XDG_CURRENT_DESKTOP");
    let desktop = desktop_value(os, xdg.as_deref());
    let ram = read_ram()?;
    #[cfg(windows)]
    {
        let user = dayana_win32::current_user_sid()?;
        Ok(render(
            os,
            &desktop,
            ram,
            Some((dayana_win32::MARKER_SID, &user)),
        ))
    }
    #[cfg(not(windows))]
    Ok(render(os, &desktop, ram, None))
}
