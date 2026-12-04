//! Audio de Windows (W-09a 2b; RF-02, RF-03, RF-05, CC-01, ADR-69): captura WASAPI, reproductor PCM
//! con parada inmediata y vigilante del bloqueo de sesión.
//!
//! Lo puro (la cola de la captura, el troceo del reproductor, el estado del bloqueo) no lleva `cfg`
//! y se prueba también en Linux; lo que toca WASAPI y WTS es `cfg(windows)`. Todo el `unsafe` vive en
//! `dayana-win32` (ADR-72).
//!
//! DESVÍO ACEPTADO: `Source`, `Speaker` y `LockState` de `dayana` viven en `dayana::voice`, que solo
//! compila en Linux. Los `impl` (`impl Source for WasapiSource`, el `Speaker` con Piper y la
//! conversión al `LockState` de `dayana`) y la prueba «al bloquear, el doble deja de leer» van a W-09b.

pub mod capture;
pub mod lock;
pub mod player;
