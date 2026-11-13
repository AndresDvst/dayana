//! Lecturas de `/proc` para las pruebas de procesos hijos (copiadas de `tests/reaper.rs`).
#![allow(dead_code)] // cada archivo de pruebas usa solo una parte

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

pub const LIMIT: Duration = Duration::from_secs(5);

/// Estado (`S`, `R`, `Z`...) o `None` si el proceso ya no existe.
pub fn stat_state(pid: u32) -> Option<char> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit(") ").next()?.chars().next()
}

/// Campo `nice` de `/proc/<pid>/stat`: el 19.º, es decir, el índice 16 tras el `)` del nombre.
pub fn nice(pid: u32) -> Option<i32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit(") ").next()?.split(' ').nth(16)?.parse().ok()
}

pub fn exists(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

pub fn cmdline(pid: u32) -> Option<Vec<String>> {
    let raw = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(
        raw.split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect(),
    )
}

/// Bytes de `/proc/<pid>/environ` (vacío si el entorno está vacío).
pub fn environ(pid: u32) -> Option<Vec<u8>> {
    fs::read(format!("/proc/{pid}/environ")).ok()
}

/// Pids vivos (no zombis) cuya línea de órdenes contiene `needle` como argumento.
pub fn pids_with_arg(needle: &str) -> Vec<u32> {
    let Ok(dir) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| *pid != std::process::id())
        .filter(|pid| stat_state(*pid).is_some_and(|s| s != 'Z'))
        .filter(|pid| cmdline(*pid).is_some_and(|c| c.iter().any(|a| a == needle)))
        .collect()
}

/// Sondea hasta `LIMIT`, cediendo el hilo a tokio.
pub async fn wait_until(mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + LIMIT;
    while Instant::now() < end {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    cond()
}
