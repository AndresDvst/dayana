//! Demonio de Dayana: agente, proveedores, herramientas, política de riesgo, aprobaciones y servidor D-Bus.
pub mod accounts;
pub mod agent;
pub mod alerts;
pub(crate) mod barrier;
pub mod calendar;
pub mod calendar_login;
pub mod daemon;
pub mod dbus;
pub mod drive;
pub mod exec;
pub mod gmail;
pub mod google;
pub mod logging;
pub mod meet;
pub mod policy;
pub mod procfs;
pub mod providers;
pub mod reaper;
pub mod redact;
#[cfg(test)]
pub(crate) mod test_net;
#[cfg(test)]
pub(crate) mod test_pipe;
pub mod tools;
pub mod voice;
pub mod voices;
