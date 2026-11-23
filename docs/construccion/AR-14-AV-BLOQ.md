# AR-14 y AV-BLOQ · Con los proveedores caídos la voz avisa, y un aviso termina al bloquear la pantalla · 2026-11-23

**Fecha:** 2026-11-23 · **Fase:** arreglo de la G3 en el PC (carril 2, voz) · **Requisitos:** RF-01.3, CC-07.4, D-6. **Exploración:** `docs/planes/exploraciones/AR-14-AV-BLOQ.md`.

**Estado:** commit `d558976`, ronda `78d3a76` y fusión `6404e8f`, en `main`. G1 ✅ (4 443 pruebas). G2 (R, SF y PT): APTO. G3 en el PC, pendiente.

## Qué se construyó y por qué

1. **AR-14, parte de voz:** si fallan los tres proveedores, la voz dice «Ningún proveedor de IA me contesta; inténtalo en un rato» (`NO_PROVIDERS`). El detalle técnico va a `warn!`. La frase sale solo con `RouterError::NoneAvailable`. `Router(Cancelled)` se queda en silencio. Los demás errores siguen con su texto. La ventana y `--send` siguen con el texto del router (carril ef).
2. **AV-BLOQ, decisión de Andrés:** con un aviso sonando al bloquear la pantalla, `on_lock` no suelta Piper (`retain` de `ReleaseHelpers` si `announcing > 0 && !replying && !previewing`). El micrófono se cierra igual (D-6) y el estado pasa a `PausedLocked`. El aviso termina y el último `SpeechDone` o `SpeechFailed` suelta Piper. Con la pantalla bloqueada se ignora cualquier `Wake`. Las respuestas de «Con voz» y la muestra de voz siguen cortándose.

## Archivos

- **`crates/dayana/src/voice/controller/exec.rs`:** `NoneAvailable` → `NO_PROVIDERS`.
- **`crates/dayana/src/voice/text.rs`:** la frase nueva.
- **`crates/dayana/src/voice/voice_loop/handlers.rs`:** `on_lock` con el `retain`.
- **Pruebas:** `crates/dayana/src/voice/controller/tests.rs` y `crates/dayana/tests/voice_loop.rs`.

## Decisiones y desvíos

- **Brazo acotado a `NoneAvailable`** (pedido por la G2).
- **Se reescribe** `cancel_lock_or_a_resolved_approval_at_rest_forget_the_announcement`: era la única prueba que contradecía la decisión de AV-BLOQ.
- **Silencio del 17-11:** probablemente era de STT (Groq agotaba su plazo), no de los proveedores. Lo cierra AR-06. Confirmarlo en el registro del PC buscando `la voz no pudo transcribir`.

## Pruebas y verificación

- **Mapeo de `reply()`:** `NoneAvailable` da `NO_PROVIDERS`. La frase no dice «Dayana» y mide 80 caracteres o menos. Controles para `Cancelled` y `TimedOut`.
- **`(Idle, Locked)` con aviso:** hay `CloseMic` y no hay `StopSpeaking` ni `ReleaseHelpers`. Pruebas de dos avisos encadenados, de `Wake` ignorado, de `SpeechFailed`, del desbloqueo y de la aprobación pendiente.
- **G1:** 4 443 pruebas. G1 conjunta de las dos unidades con `main`: 4 454 ×3, banco 227, `cargo deny` ✅.

## Hallazgos de la revisión y cómo se resolvieron

- **G2 (R, SF y PT):** APTO. Los MEDIO se cerraron: el brazo acotado a `NoneAvailable`, el router cancelado que se calla, y las pruebas de la muestra, del desbloqueo y de la aprobación pendiente.
- **MEDIO 2** (el `warn!` no filtra nada sensible): lo comprobó el orquestador leyendo el `Display` de `SlotState`.

## Atajos (`shortcut:`) y pendientes

- **`Internal`, `StillTooLong` e `Invalid`:** siguen con su texto técnico. Se mejoran si aparecen en el registro del PC.
- **Pendiente, G3 en el PC:**
  - con los tres proveedores sin red, que se oiga la frase corta;
  - con la pantalla bloqueada durante un aviso, que el aviso termine y el micrófono se cierre.

## Cómo comprobarlo a mano

1. `cargo test -p dayana --test voice_loop` debe pasar.
2. Sin red, y con los tres proveedores caídos, di una orden. Dayana debe decir «Ningún proveedor de IA me contesta; inténtalo en un rato».
3. Con un aviso sonando, bloquea la pantalla. El aviso debe terminar y el micrófono debe cerrarse.
