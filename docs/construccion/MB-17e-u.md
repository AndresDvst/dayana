# MB-17e-u · Botón «Con voz» en la Conversación de la ventana

**Fecha:** 2026-11-16 · **Fase:** mejora del PC (carril 2, voz) · **Plan:** `docs/planes/mejoras-pc-plan.md`, sección MB-17e. **Requisitos:** RF-06.1 y RF-08.4. **Parte del demonio:** MB-17e-d (`docs/construccion/MB-17e-d.md`). **Exploración:** `docs/planes/exploraciones/MB-17e.md`.

**Estado:** commits `0b847a1` (RED comprobado antes de implementar: no compilaba sin `aloud_visible`), `eaa8555` (la prueba de todos los estados, MEDIO de la G2) y fusión en `main` con `a0e9b42`. G1 ×3 con `main` dentro: 3 809 ×3, 0 fallos, `cargo deny check` ✅, `unsafe` = 3. G2 (R, SF y PT): APTO. G3 pendiente en el PC.

## Qué se construyó y por qué

MB-17e-d dejó al demonio decir las respuestas con `SendTextAloud`. Esta parte pone el botón que lo pide desde la ventana (RF-06.1, RF-08.4).

- En la pestaña Conversación (crate `dayana-ui`), el `ToggleButton` «Con voz», que estaba oculto y sin función, pasa a ser un campo de `Conversation`.
- `submit()` manda `Order::Send { aloud }`. `call` usa `send_text_aloud` si el botón está activo y `send_text` si no.
- El botón se ve en todos los estados, salvo con la voz apagada o desconocida (`aloud_visible`). Al ocultarse se desactiva. Al abrir la ventana empieza apagado.
- Es un interruptor: se queda activo entre mensajes, hasta que se cierra la ventana.
- Tooltip: «Dayana dice la respuesta en voz alta (no con la pantalla bloqueada ni en una reunión)».
- La ventana no avisa de «no lo dije». Es decisión del plan (ver MB-17e-d).

## Archivos

- `crates/dayana-ui/src/view/conversation.rs`: `aloud_visible`.
- `crates/dayana-ui/src/window/dbus.rs`: `Order::Send` gana `aloud`.
- `crates/dayana-ui/src/window/conversation.rs`: el botón, `submit`, `call` y `refresh_aloud`.
- `crates/dayana-ui/tests/send_aloud.rs`: pruebas nuevas.

## Decisiones y desvíos respecto al plan

- **Interruptor persistente:** queda activo tras enviar, a propósito.
- **Sin aviso «no lo dije»:** igual que en el demonio.

## Pruebas y verificación

- **RED `0b847a1`:** las pruebas no compilaban sin `aloud_visible`.
- **G1 ×3 con `main` dentro:** 3 809 pruebas, ×3, 0 fallos. `cargo deny check` ✅ y `unsafe` = 3.
- **Visibilidad:** `eaa8555` prueba las 9 variantes de `WireState` (comprobado con una mutación).

## Hallazgos de la revisión y cómo se resolvieron

Revisor: R, SF y PT, en una sola pasada. APTO.

- **MEDIO, arreglado (`eaa8555`):** la visibilidad no estaba probada en todos los estados.
- **MEDIO, justificado:** no se prueba que `submit` pase `aloud` ni que `call` use `send_text_aloud`, porque es GTK y D-Bus. Se comprueba en la G3.
- **BAJO, no arreglado:** el interruptor queda activo tras enviar. Es intencionado.

## Atajos (`shortcut:`) y pendientes

- **Ninguno nuevo.**
- **Pendiente en el PC:** la G3 de MB-17e-u (ver abajo).

## Cómo comprobarlo a mano

1. Con la voz encendida, aparece «Con voz». Actívalo, escribe una pregunta y Dayana dice la respuesta.
2. Con la voz apagada, el botón no aparece.
3. Con la pantalla bloqueada o con Meet en marcha, la respuesta solo sale escrita.
