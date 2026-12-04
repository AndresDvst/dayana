//! La RAM del equipo (W-13a, ADR-73, CC-05, CC-01.4): avisos por umbral, el tope de memoria que
//! admite la configuración y si cabe Whisper local.

use std::io;

/// RAM física en MB: la total y la disponible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RamInfo {
    pub total_mb: u64,
    pub avail_mb: u64,
}

/// Lo que los instaladores hacen según la RAM total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RamAdvice {
    Ok,
    /// De 2 a 4 GB: se avisa.
    Warn4G,
    /// Menos de 2 GB: se pide confirmación.
    Confirm2G,
}

impl RamAdvice {
    /// La palabra que leen `install.sh` e `install.ps1`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn4G => "warn4g",
            Self::Confirm2G => "confirm2g",
        }
    }
}

pub const DEFAULT_TOPE_MB: u64 = 1024;
pub const MIN_TOPE_MB: u64 = 512;
/// Lo que pide Whisper local para cargarse.
pub const WHISPER_NEED_MB: u64 = 500;
pub const TOPE_INVALID_NOTE: &str = "tope_mb no válido: se usa 1024";

pub fn ram_advice(total_mb: u64) -> RamAdvice {
    if total_mb < 2048 {
        RamAdvice::Confirm2G
    } else if total_mb < 4096 {
        RamAdvice::Warn4G
    } else {
        RamAdvice::Ok
    }
}

/// `Some(tope)` si cabe entre el mínimo y la RAM física; si no, `None`.
pub fn checked_tope(tope: u64, total: u64) -> Option<u64> {
    (MIN_TOPE_MB..=total).contains(&tope).then_some(tope)
}

pub fn enough_for_whisper(avail_mb: u64) -> bool {
    avail_mb >= WHISPER_NEED_MB
}

/// `MemTotal` y `MemAvailable` de `/proc/meminfo` (kB) a MB; `None` si falta una o no es un número.
pub fn parse_meminfo(text: &str) -> Option<RamInfo> {
    let kb = |key: &str| -> Option<u64> {
        let line = text.lines().find_map(|l| l.strip_prefix(key))?;
        line.trim().strip_suffix("kB")?.trim().parse().ok()
    };
    Some(RamInfo {
        total_mb: kb("MemTotal:")? / 1024,
        avail_mb: kb("MemAvailable:")? / 1024,
    })
}

/// La RAM de esta máquina: `/proc/meminfo` en Linux y `GlobalMemoryStatusEx` en Windows.
pub fn read_ram() -> io::Result<RamInfo> {
    #[cfg(windows)]
    {
        let (total, avail) = dayana_win32::memory_status()?;
        Ok(RamInfo {
            total_mb: total / (1024 * 1024),
            avail_mb: avail / (1024 * 1024),
        })
    }
    #[cfg(not(windows))]
    {
        let text = std::fs::read_to_string("/proc/meminfo")?;
        parse_meminfo(&text)
            .ok_or_else(|| io::Error::other("/proc/meminfo no tiene MemTotal y MemAvailable"))
    }
}
