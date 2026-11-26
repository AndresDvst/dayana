//! PN2a: los tests de integración de retomar sesión están dentro del crate, en
//! `src/agent/turn/resume_tests.rs`, porque `SessionId` es `pub(crate)` y `Input.resume`
//! lo necesita. Los tests de validación pura de `Session::load`/`can_resume` están en
//! `src/agent/session.rs` (`mod tests`), y los de D-Bus en `dbus_aloud_tests.rs`.
//!
//! Este archivo se conserva como punto de entrada documental.

#[test]
fn resume_tests_are_inside_the_crate() {
    // Los tests están en `crate::agent::turn::resume_tests`.
}
