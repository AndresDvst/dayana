#![cfg(target_os = "linux")]
// En pruebas, un fallo de preparación debe abortar con mensaje.
#![allow(clippy::expect_used)]
//! F3-U00 (ADR-22): el borde del umbral del barrido de `CLOEXEC` de `spawn_own`. Un descriptor
//! exactamente en el 3 se marca. Va en un binario propio con una sola prueba porque necesita el 3
//! libre: en uno con más pruebas lo puede tener otra (por ejemplo, el `epoll` de un runtime de
//! tokio que espera su turno).

use std::os::fd::AsRawFd;
use std::process::Command;

use dayana::reaper::spawn_own;
use rustix::io::{FdFlags, fcntl_getfd, fcntl_setfd};

#[test]
// El único `Command::spawn` va dentro de `spawn_own`, como pide `clippy.toml`.
#[allow(clippy::disallowed_methods)]
fn spawn_own_marks_a_descriptor_exactly_at_3() {
    // El primer número libre: en este proceso, el 3.
    let file = tempfile::tempfile().expect("crear archivo");
    assert_eq!(
        file.as_raw_fd(),
        3,
        "el 3 ya estaba ocupado (¿lo heredó el proceso de quien lanzó la prueba?): no se puede \
         probar el borde del umbral"
    );
    fcntl_setfd(&file, FdFlags::empty()).expect("quitar CLOEXEC");

    let (mut child, _own) =
        spawn_own(|| Command::new("true").spawn(), |c| Some(c.id())).expect("lanzar true");
    child.wait().expect("esperar al hijo");

    assert!(
        fcntl_getfd(&file)
            .expect("leer los indicadores")
            .contains(FdFlags::CLOEXEC),
        "el descriptor 3 quedó sin CLOEXEC: el umbral no incluye el 3"
    );
}
