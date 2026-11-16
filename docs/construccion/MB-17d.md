# MB-17d · `NextMeeting` en el demonio (próxima reunión de hoy)

**Fecha:** 2026-11-16 · **Fase:** mejora de la fase 5 (Mejoras PC), carril 3 · **Riesgo:** medio · **Plan:** `docs/planes/mejoras-pc-plan.md`, «MB-17d». **Requisitos:** RF-06.1, RF-08.10; ADR-47 §4, D-61 y D-29. **Depende de:** c4 (limpieza de F5), MB-04 y MB-01. **Rama:** `mb-17d` (worktree `.worktrees/MB-17d`). Sin commit: lo hace el orquestador.

**Estado:** RED `627d6b9`, GREEN `467929b`, fusión de `main` (con MB-10b) `8d9f931` y arreglos de la G2 `860b6aa`. G1 pasada. G2 (R, SEC, SF, PT y TD) sin ALTO abierto. La G3 (PC) está pendiente.

## Qué se construyó y por qué

El demonio publica la propiedad D-Bus `NextMeeting` con la próxima reunión de hoy, para que la ventana la enseñe (RF-06.1). Sirve también de base al aviso de «En N minutos» (RF-08.10), con la misma regla de qué reunión cuenta (D-29). La tarjeta de la ventana llega en MB-17b/c.

Piezas:

- **`dayana-common/src/dbus_api.rs`:** el tipo `NextMeeting { Off, Disconnected, Unknown, NoneToday, At(Meeting) }`. `Meeting::new(start, raw)` es el único constructor y sanea el título a 80 caracteres. `state()`, `to_wire()` y `from_wire()` reúnen las 5 cadenas en un solo sitio. Un estado desconocido da `Unknown`.
- **`dayana/src/alerts/calendar.rs`:**
  - `next_meeting` puro, con la regla D-29 compartida con el aviso de −10 min (`is_wanted`);
  - `calendar_ahead`, hasta la medianoche local y con un mínimo de 40 min;
  - `initial_next_meeting`, donde `Off` gana;
  - `CalendarMonitor` con `cache_until`, `revoked`, `fails` y `send_if_modified`. Dos tics iguales no publican dos veces;
  - `Unknown` con 3 fallos seguidos o al cruzar la medianoche, y en ese caso sondea el día nuevo.
- **`dayana-common/src/localtime.rs`:** `next_local_midnight`, con un `warn!` si SQLite falla.
- **`dayana/src/dbus.rs`:** la propiedad `NextMeeting`, `publish_next_meeting` y `with_next_meeting`.
- **`dayana/src/main.rs`:** `calendar_tool = calendar.clone().filter(|_| !calendar_off)`. Con Calendar apagado no hay sondeo, ni avisos de reunión, ni herramienta para el modelo. El cliente compartido de Google se sigue creando, porque lo usan las cuentas y Gmail. `next_tx` sigue vivo hasta el final de `serve`.

## Archivos

- `crates/dayana-common/src/dbus_api.rs`, `crates/dayana-common/src/localtime.rs`.
- `crates/dayana/src/alerts/calendar.rs`, `crates/dayana/src/dbus.rs`, `crates/dayana/src/main.rs`.
- Pruebas: `crates/dayana/src/dbus_next_meeting_tests.rs` y `crates/dayana/tests/next_meeting.rs`.
- Plan: `docs/planes/mejoras-pc-plan.md`, con las decisiones de la G2 de MB-17d.

## Decisiones y desvíos respecto al plan

- **`NoneToday`:** la variante «sin reuniones hoy» se llama así (era `None` en el plan). Lo pidió TD, porque `None` se confunde con «sin enlace».
- **Cable en `dayana-common`:** el tipo y su formato `(ssx)` viven en `dayana-common`, no solo en el demonio (TD, ALTO).
- **`next_meeting` recibe también el fin del día:** el plan lo daba como `next_meeting(cache, ahora)`. Ahora la medianoche entra como parámetro, para poder probarla sin reloj.
- **Calendar apagado sin sondeo:** el plan lo dejaba para más tarde; la G2 (SEC, ALTO) lo exigió ya en esta unidad.
- **Medianoche con `cache_until`:** el monitor no confía en una caché de otro día (R y PT).
- **MEDIO justificado (SEC M2):** la propiedad `NextMeeting` se puede leer desde todo el bus de sesión, como `Alerts`, que ya lleva el mismo título en el aviso. zbus no restringe las propiedades por emisor. Si un día se publican más datos de Calendar, se pasa a un método con `check_caller`.

## Pruebas y verificación

- **RED:** `627d6b9`, pruebas que fallaban por la razón correcta.
- **GREEN:** `467929b`, 3 425 pruebas.
- **G1 tras traer `main`:** `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings` y `cargo deny check` ✅. `cargo test --workspace`: 3 553 pasan y 0 fallan.
- **Zonas horarias:** las pruebas del monitor y de D-Bus pasan en 5 zonas (UTC, Tokio, Eucla, Bogotá y Kiritimati).
- **Atajo:** `maxResults=50` con una sola página (`shortcut:` en `alerts/calendar.rs`).

## Hallazgos de la revisión y cómo se resolvieron

**G2 (R, SEC, SF, PT y TD).**

- **SEC, ALTO, cerrado (`860b6aa`):** con Calendar apagado se seguía sondeando Google y se daba la herramienta al modelo. Ahora se filtra con `calendar.clone().filter(...)`.
- **TD, ALTO, cerrado (`860b6aa`):** el tipo y el cable solo existían en el demonio. Pasan a `dayana-common`.
- **MEDIO, arreglado:** el título solo se construye saneado (TD y SEC).
- **MEDIO, arreglado:** `Disconnected` si el cliente falla (SF, R y PT).
- **MEDIO, arreglado:** la caché rancia da `Unknown` (SF y TD).
- **MEDIO, arreglado:** la medianoche, con `cache_until` (R y PT).
- **MEDIO, arreglado:** el tope de 80 caracteres, exacto (PT).
- **MEDIO, arreglado:** el invariante de `next_tx` queda probado (PT).
- **MEDIO, arreglado:** los nombres `revoked` y `NoneToday` (TD).
- **SEC 4, arreglado:** la salida de la herramienta del calendario ya se marca como `tainted` (`push_result`).
- **MEDIO justificado:** la lectura desde todo el bus de sesión (SEC M2), ver arriba.

## Atajos (`shortcut:`) y pendientes

- **Atajo nuevo:** `maxResults=50` con una sola página.
- **Pendiente, G3 en el PC** (puntos obligatorios de la G3, según el plan):
  1. Con una reunión creada para dentro de 2 h, `busctl --user get-property … NextMeeting` da `("event", título, inicio)`.
  2. Con Calendar apagado, `("off", "", 0)` y no hay sondeos.
  3. El RSS del demonio en reposo igual que en el cierre de F5, ± 1 MB.

## Cómo comprobarlo a mano

Con una reunión creada para dentro de 2 h en la cuenta de Google conectada, ejecutar `busctl --user get-property <servicio-de-dayana> <interfaz> NextMeeting` (servicio e interfaz del `dbus.rs` del demonio). Debe salir `("event", "<título>", <inicio>)`. Con Calendar apagado en Ajustes → Apps, debe salir `("off", "", 0)`, y el registro no debe mostrar sondeos de Google.
