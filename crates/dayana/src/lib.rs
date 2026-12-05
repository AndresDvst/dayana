//! Demonio de Dayana: agente, proveedores, herramientas, política de riesgo, aprobaciones y servidor D-Bus.
pub mod accounts;
pub mod agent;
pub mod alerts;
pub mod calendar;
#[cfg(target_os = "linux")]
pub mod calendar_login;
pub mod daemon;
pub mod drive;
pub mod exec;
pub mod gmail;
pub mod google;
#[cfg(any(windows, test))]
pub mod island;
pub mod logging;
#[cfg(any(target_os = "linux", windows))]
pub mod meet;
#[cfg(any(target_os = "linux", windows))]
pub mod meet_win;
#[cfg(any(windows, test))]
pub mod pipe_server;
pub mod platform;
pub mod policy;
pub mod providers;
pub mod redact;
pub mod setup;
#[cfg(test)]
pub(crate) mod test_net;
#[cfg(all(test, target_os = "linux"))]
pub(crate) mod test_pipe;
pub mod tools;
#[cfg(any(windows, test))]
pub mod tray;
#[cfg(any(target_os = "linux", windows))]
pub mod voice;
#[cfg(target_os = "linux")]
pub mod voices;
#[cfg(all(test, windows))]
mod windows_stubs_tests;

#[cfg(not(any(target_os = "linux", windows)))]
compile_error!("Dayana solo se compila para Linux y Windows; macOS llegará más adelante.");

// Las rutas de siempre siguen valiendo: el código común y las pruebas no cambian sus `use`.
#[cfg(target_os = "linux")]
pub(crate) use platform::linux::barrier;
#[cfg(target_os = "linux")]
pub use platform::linux::{dbus, procfs, reaper};
