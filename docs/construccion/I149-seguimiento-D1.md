# Bitácora · #149 Seguimiento de D1 (NoApprover y textos del router)

**Fecha:** 2026-12-09 · **Issue:** #149 («Seguimiento de D1») · **Requisitos:** RF-05, RF-08.3 · **Commit:** `956c9e2e` (rama `d1-t149b`)

## Qué se construyó y por qué

Subtareas MEDIO/BAJO que dejó la G2 de D1. Sin cambio de comportamiento salvo los textos nuevos.

- **Prueba gemela** `the_gate_with_an_approver_that_says_no_says_the_user_rejected`: fija que un aprobador que dice «no» da el mismo mensaje de rechazo que el resto.
- **`NoApprover` unificado en `gate.rs`:** el parche pasa por el mismo camino `rejected` (sin cambio de comportamiento).
- **Registro (RF-08.3):** la fila de `NoApprover` lleva `motive = sin_aprobador`. No hay restricción en `schema.sql`, así que no hizo falta migración.
- **Texto al modelo:** «…no se ejecutó y no lo intentes por otro camino».
- **Tipos:** `rejecting: bool` pasa a un `enum Mode { Asking, Rejecting }` privado, y `has_approver()` es `pub(crate)`.
- **Pruebas BAJO:** tabla `cancelled_after_answer`; sudo con `rejecting` (solo Linux); `denied_rows_follow_the_answer`.
- **`dayana-ui/src/window/dbus.rs`:** se quita el `assert_eq!(said(NoMemory), NO_MEMORY)` redundante.
- **Router:** `DisableReason::hint()` con textos para Payment («revisa el saldo del proveedor») y ModelNotFound («revisa el nombre del modelo en Ajustes», un paso más de lo pedido), y `SlotState::Failed` («fallo interno; revisa el registro»).

## Archivos cambiados

- `crates/dayana/src/agent/turn/gate.rs`
- `crates/dayana/src/agent/turn/tests.rs`
- `crates/dayana/src/policy/approval.rs`
- `crates/dayana/src/providers/router.rs`
- `crates/dayana/tests/it/dbus.rs`
- `crates/dayana-ui/src/window/dbus.rs`

## Pruebas y verificación

- **RED por mutación temporal:** con `has_approver` siempre `false`, fallan 3 pruebas.
- `agent::turn policy providers::router`: 582/0 en Linux y 96/0 en Wine.
- `it dbus`: 58/0.
- `clippy` limpio en Linux y en Windows.
- G1: ver la LISTA de la unidad.

## Hallazgos de la revisión

G2 con SEC, PTA, SFH y RR: sin CRÍTICO ni ALTO. Los MEDIO y BAJO están como subtareas en el #149.

## Atajos y pendientes

No hecho (aplazado): `#[non_exhaustive]` en `Denied`, `Decision::Unavailable`, `is_error: false` y `provider_label`.

## Cómo comprobarlo a mano

Con `cargo test -p dayana agent::turn policy providers::router` y `cargo test -p dayana --test it dbus`. En un turno sin aprobador, una acción crítica se rechaza con el texto nuevo y deja en el registro de acciones la fila con `sin_aprobador`.
