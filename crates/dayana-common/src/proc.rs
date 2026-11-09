//! Utilidades de procesos compartidas por el demonio y el cliente (RNF-04).

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

/// Lee la línea `Pid:` de `/proc/self/fdinfo/<fd>`.
pub fn pidfd_pid(fd: BorrowedFd<'_>) -> io::Result<i32> {
    let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd()))?;
    // `NSpid:` no empieza por `Pid:`, así que no se confunde.
    match info
        .lines()
        .find_map(|line| line.strip_prefix("Pid:"))
        .map(|value| value.trim().parse::<i32>())
    {
        Some(Ok(pid)) => Ok(pid),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "el descriptor no es un pidfd con una línea Pid válida",
        )),
    }
}
