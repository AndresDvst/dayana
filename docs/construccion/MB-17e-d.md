# MB-17e-d · «Con voz» en el demonio (`SendTextAloud` y `SayReply`; nunca aprueba por voz)

**Fecha:** 2026-11-16 · **Fase:** mejora del PC (carril 2, voz) · **Plan:** `docs/planes/mejoras-pc-plan.md`, sección MB-17e. **Requisitos:** RF-06.1, RF-08.4 y RF-05; CC-07.4 y P-28 para los cortes. **Decisiones:** ADR-47 §7, D-62 y ADR-25 en `docs/arquitectura.md`. **Exploración y justificaciones:** `docs/planes/exploraciones/MB-17e.md`.

**Estado:** RED `52cb14f`, GREEN `f353fe1`, arreglos de la G2 `3f8b6c5`, corte al bloquear `7fe9bf6` y fusión en `main` con `aa4103f`. Antes se fusionó `main` (guiño de MB-16, `199611e`) sin conflictos. G1 ×3 con `main` dentro: 3 806 ×3, 0 fallos, banco 221, `cargo deny check` ✅, `unsafe` = 3. G2 completa (R, SEC, SF y PT). La parte de ventana es MB-17e-u. La G3 en el PC, pendiente.

## Qué se construyó y por qué

Un turno de texto que además se dice en voz alta, para que «Con voz» de la ventana funcione (RF-06.1, RF-08.4). Se añade el método D-Bus `SendTextAloud`, solo para la ventana (`Window`). Hace lo mismo que `SendText` y comparten el cuerpo `Service::turn(method, aloud, …)`. Si el turno sale bien y la respuesta no está vacía, la publica en `VoiceLink` como `say_reply`. Si no hay ningún controlador escuchando, no la guarda.

El controlador de voz recoge la respuesta (`take_say_reply`, que vacía el enlace) y antes entrega al bucle los cambios pendientes de bloqueo y aprobación (`catch_up`). Con Meet activo, la descarta. El bucle la dice como un aviso (`Event::SayReply`, con `announcing`, `replying` y `announce_echo`) y no cambia de fase. Solo la dice en `Idle` o `Muted`, sin `Deaf`, con la pantalla desbloqueada (`Unlocked`; con `Unknown` también falla cerrado), sin Meet, sin aprobación pendiente y sin muestra de voz sonando (MB-07b).

## Archivos

- **`crates/dayana/src/dbus.rs`:** `send_text_aloud` y el método privado `Service::turn(method, aloud, …)`, que `send_text` comparte.
- **`crates/dayana/src/daemon.rs`:** `say_reply` en `VoiceLink`, con un `watch<Option<String>>`, que se vacía con `send_replace(None)`.
- **`crates/dayana/src/policy/caller.rs`:** `Method::SendTextAloud`, solo `Window`.
- **`crates/dayana/src/voice/text.rs`:** `spoken_reply(&str) -> Option<String>`, con su `shortcut:`.
- **`crates/dayana/src/voice/voice_loop/mod.rs`:** `Event::SayReply`, con el corte al bloquear.
- **`crates/dayana/src/voice/controller/`:** `take_say_reply`, `catch_up` y el descarte con Meet.
- **Pruebas:** `crates/dayana/src/dbus_aloud_tests.rs`, `tests/voice_loop.rs`, `tests/voice_approval.rs` (RF-05), `tests/security_callers.rs`, `tests/voice.rs` (de punta a punta) y una prueba interna de `voice_loop/mod.rs`.

## Decisiones y desvíos

- **Nombre `SayReply`,** y no `Reply`, porque `Event::Reply { turn, result }` ya existía para la respuesta de un turno de voz.
- **Canal `watch`,** en lugar del «capacidad 1 con `try_send`» del plan, con el mismo patrón que MB-07b. Si llegan dos respuestas, gana la última.
- **Sin cambio de fase:** no pasa a `Speaking`. Si lo hiciera, el `SpeechDone` abriría `FollowUp` (escucha) y saldría del reposo. Tampoco pausa la música (MA-06), igual que un aviso.
- **RF-05 / ADR-25:** `SayReply` no toca `asking` ni `asked`. Un «sí» después no aprueba nada, y lo fijan las pruebas de `voice_approval.rs`.
- **Texto cortado:** `spoken_reply` toma frases enteras hasta 800 caracteres y, si sobra algo, añade «El resto está en la ventana». Si no queda ninguna frase, no habla. El texto nunca va al registro.
- **Sin receptor no se guarda la respuesta** (arreglo de la G2).

## Pruebas y verificación

- **RED `52cb14f`:** pruebas que fallan por la razón correcta antes de implementar. Cubren los estados en que se dice o no, el corte a 800 caracteres, que un «sí» no aprueba y que `SendText` no publica nada.
- **GREEN `f353fe1`:** el método D-Bus, el evento, el bucle y el controlador.
- **Arreglos `3f8b6c5` y `7fe9bf6`:** las pruebas de la G2 (ver hallazgos).
- **G1 ×3 con `main` dentro:** 3 806 ×3, 0 fallos, banco 221, `cargo deny check` ✅, `unsafe` = 3.

## Hallazgos de la revisión y cómo se resolvieron

Revisores: R, SEC, SF y PT.

- **R, SEC y PT:** APTO. PT detectó 25 de 29 mutaciones; las 4 restantes eran código redundante.
- **ALTO de SF: «`SendTextAloud` devuelve `Ok` aunque la respuesta no se diga»:** JUSTIFICADO por la decisión del plan aprobada en G0 (sin aviso «no lo dije»). «Con voz» es de mejor esfuerzo y la respuesta siempre aparece escrita en la ventana. Su parte de privacidad sí se arregló: sin receptor no se guarda nada. Si el usuario quisiera el aviso, sería un cambio de contrato (`VoiceSkipped`, solo para el emisor).
- **MEDIO arreglados en `3f8b6c5`:**
  - sin receptor no se guarda la respuesta;
  - la carrera con el bloqueo y la aprobación: se entregan antes al bucle;
  - bloquear con la voz silenciada corta la respuesta;
  - Meet corta lo que suene.
- **Regresión encontrada por el orquestador y corregida en `7fe9bf6`:** la primera versión del corte al bloquear cortaba también los avisos. Ahora solo corta la respuesta de «Con voz» (CC-07.4, P-28).

## Atajos (`shortcut:`) y pendientes

- **Un `shortcut:` nuevo** en `spoken_reply` (`voice/text.rs`): los bloques de código se leen en voz alta, porque `sentences` solo quita los marcadores de markdown. Mejorar si molesta en el PC.
- **Límite conocido (no es `shortcut:`):** `announcing` es común a avisos y respuestas. Si se encadenan, el bloqueo corta los dos.
- **Pendiente para decidir por el usuario:** en reposo normal, bloquear con un aviso sonando lo corta al entrar en pausa. Ya pasaba antes de esta unidad.
- **G3 en el PC, pendiente:**
  - escribir con «Con voz» y que lo diga;
  - bloquear a mitad y que se corte;
  - «Dayana, para» y que calle;
  - con Meet, que no hable;
  - una respuesta que contenga «Dayana» y «sí» no aprueba nada;
  - `pgrep piper` vacío y RSS de reposo ± 1 MB.

## Cómo comprobarlo a mano

1. Desde la terminal, `SendTextAloud` da `AccessDenied` (solo acepta la ventana). La prueba a mano queda para MB-17e-u, con el botón «Con voz».
2. Con la voz activa y la pantalla desbloqueada, un turno de texto con «Con voz» se oye, y la respuesta aparece escrita.
3. Con una aprobación pendiente, Meet en marcha o la pantalla bloqueada, la respuesta no suena.
4. Tras la respuesta, `pgrep piper` vacío y RSS de reposo sin subir.
