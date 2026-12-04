//! Código que solo existe en un sistema operativo (ADR-62). Las rutas de siempre
//! (`crate::dbus`, `crate::tools::net`…) se reexportan desde aquí.
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(windows)]
pub mod windows;
