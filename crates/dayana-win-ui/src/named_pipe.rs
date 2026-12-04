//! W-06b, tanda C (#34): la tubería real del cliente, con `tokio::net::windows::named_pipe` (ADR-65).
//! `ClientOptions` con `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, dentro de un hilo con un
//! runtime `current_thread`, detrás del [`Transport`] síncrono (comandos y líneas por canales).

use std::io;
use std::time::Duration;

use crate::client::{Opener, PipeConnector, Transport};

/// Abre `\\.\pipe\dayana-<SID>` (o el nombre que se le dé).
pub struct NamedPipeOpener {
    name: String,
}

/// El extremo abierto: lo respalda un hilo de tokio.
pub struct NamedPipeTransport {
    _private: (),
}

impl PipeConnector<NamedPipeOpener> {
    /// Un conector sobre la tubería `name` (el nombre completo, `\\.\pipe\…`).
    pub fn named(name: &str) -> Self {
        Self::new(NamedPipeOpener {
            name: name.to_owned(),
        })
    }
}

impl Opener for NamedPipeOpener {
    type Transport = NamedPipeTransport;

    fn open(&self) -> io::Result<NamedPipeTransport> {
        todo!(
            "W-06b C: ClientOptions con SQOS identification ({})",
            self.name
        )
    }
}

impl Transport for NamedPipeTransport {
    fn server_pid(&self) -> io::Result<u32> {
        todo!("W-06b C: dayana_win32::pipe_server_pid")
    }

    fn write_line(&mut self, line: &[u8]) -> io::Result<()> {
        todo!("W-06b C: escribir {} bytes", line.len())
    }

    fn read_line(&mut self, timeout: Option<Duration>) -> io::Result<Option<Vec<u8>>> {
        todo!("W-06b C: leer una línea con tope ({timeout:?})")
    }
}
