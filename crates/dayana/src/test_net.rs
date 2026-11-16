//! Solo pruebas: un puerto de `127.0.0.1` en el que no escucha nadie, de forma determinista.
// Un fallo al preparar el socket debe abortar la prueba con su mensaje.
#![allow(clippy::expect_used)]

use std::sync::OnceLock;

use tokio::net::TcpSocket;

/// Un puerto ligado y sin `listen`, el mismo para todo el proceso: conectar da «conexión
/// rehusada», y mientras el socket viva ningún `bind(0)` ni puerto de origen lo reutiliza. Ligar y
/// soltar el puerto dejaba que otra prueba en paralelo lo cogiera para su servidor y se quedara
/// con la petición ajena.
pub(crate) fn closed_port() -> u16 {
    static HELD: OnceLock<(TcpSocket, u16)> = OnceLock::new();
    HELD.get_or_init(|| {
        // Sin `SO_REUSEADDR` (`TcpSocket` no lo pone): nadie puede ligarse a este puerto.
        let sock = TcpSocket::new_v4().expect("socket");
        sock.bind("127.0.0.1:0".parse().expect("addr"))
            .expect("bind");
        let port = sock.local_addr().expect("addr").port();
        (sock, port)
    })
    .1
}
