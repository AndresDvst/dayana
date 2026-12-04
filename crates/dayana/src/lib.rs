//! Demonio de Dayana: agente, proveedores, herramientas, política de riesgo, aprobaciones y servidor D-Bus.
pub mod accounts;
pub mod agent;
pub mod alerts;
pub mod calendar;
pub mod calendar_login;
pub mod daemon;
pub mod drive;
pub mod exec;
pub mod gmail;
pub mod google;
pub mod logging;
pub mod meet;
pub mod platform;
pub mod policy;
pub mod providers;
pub mod redact;
#[cfg(test)]
pub(crate) mod test_net;
#[cfg(test)]
pub(crate) mod test_pipe;
pub mod tools;
pub mod voice;
pub mod voices;

#[cfg(not(any(target_os = "linux", windows)))]
compile_error!("Dayana solo se compila para Linux y Windows; macOS llegará más adelante.");

// Las rutas de siempre siguen valiendo: el código común y las pruebas no cambian sus `use`.
#[cfg(target_os = "linux")]
pub(crate) use platform::linux::barrier;
#[cfg(target_os = "linux")]
pub use platform::linux::{dbus, procfs, reaper};
