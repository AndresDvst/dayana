# MB-07b · «Escuchar antes de elegir» (`PreviewVoice`, solo para la ventana y en reposo)

**Fecha:** 2026-11-16 · **Fase:** mejora del PC (carril 2, voz) · **Plan:** `docs/planes/mejoras-pc-plan.md`, sección MB-07. **Requisitos:** RF-06.7 y CC-01.3. **Decisiones:** ADR-45 (`PreviewVoice`) en `docs/arquitectura.md`. **Notas de seguridad:** `docs/planes/exploraciones/MA-06-MA-07-MB-07.md`.

**Estado:** commits RED `6304754`, GREEN `8a554d0` y arreglos de la G2 `e92f7a0`, fusionados en `main` con `64c9cf8`. G1 ×3 con `main` dentro: 3 758 ×3, 0 fallos, `cargo deny check` ✅, `unsafe` = 3. G2 completa (R, SEC, SF y PT): APTO tras la re-revisión de PT. El botón ▶ (MB-07c) y la G3 en la VPS y el PC, pendientes.

## Qué se construyó y por qué

Un método D-Bus nuevo, `PreviewVoice(s voz, d length_scale, d noise_scale, d noise_w)`, para que la ventana de ajustes pueda escuchar una voz antes de elegirla (RF-06.7). Dice una frase fija, «Hola. Así sonará mi voz cuando te responda.», sin «Dayana», con la voz y los tres parámetros elegidos. Solo suena en reposo y libera Piper al terminar (CC-01.3). Nunca escribe la configuración: la muestra no se guarda ni en `PiperConfig` ni en `config.toml`, porque eso sería una acción de RF-05.

## Archivos

- **`crates/dayana/src/daemon.rs`:** `VoiceSample` (la muestra validada) y `PreviewBusy`. `VoiceLink` gana `previews` (un `watch`), `request_preview` (un hueco único con `swap` atómico) y `finish_preview`.
- **`crates/dayana/src/dbus.rs`:** `preview_voice`. Comprueba primero quién llama, luego los argumentos y luego el estado.
- **`crates/dayana/src/policy/caller.rs`:** `Method::PreviewVoice`, solo `Window`.
- **`crates/dayana/src/voice/voice_loop/`:** `Event::Preview` entra como un aviso (contadores `announcing` y `previewing`). `Cancel` añade `ReleaseHelpers`.
- **`crates/dayana/src/voice/controller/`:** una rama nueva del `select!`. `Command::Preview` va a `speak_sample`. `finish_preview` se llama solo en la transición o si el bucle rechaza la muestra, y también en `stop_voice`.
- **`crates/dayana/src/voice/tts/speaker.rs`:** `speak_sample` vuelve a comprobar el nombre de la voz y relanza Piper con la voz de la muestra (en `models_dir`) y sus parámetros. El siguiente `speak` vuelve a la configuración.
- **Pruebas:** `crates/dayana/src/dbus_preview_tests.rs`, las del controlador, `tests/voice_loop.rs`, `tests/voice_tts.rs`, `tests/voice.rs` (de punta a punta) y `tests/security_callers.rs`.

## Reglas de disparo

- **Quién llama:** solo la ventana de ajustes. El resto, `AccessDenied`.
- **Argumentos:** `preview_sample` acepta solo un nombre de voz simple que exista como `.onnx` y `.onnx.json` en `models_dir`. Un nombre con `..` se rechaza aunque los archivos existan fuera. Los valores tienen que ser finitos y estar en los `*_RANGE`. Si no, `InvalidArgs`, sin citar el valor.
- **Estado:**
  - voz apagada → `Failed`;
  - conversación, Meet, micrófono caído (`Deaf`) o una muestra en curso → `LimitsExceeded`. El micrófono caído no da un «Ok» que no suena.
- **Mientras suena la muestra:** se descartan los avisos y las otras muestras.
- **Meet que empieza:** corta la muestra.
- **No pausa la música** (MA-06 no se aplica a la muestra).

## Decisiones y desvíos

- **Un hueco único:** `request_preview` lo toma con `swap` atómico. Así dos muestras a la vez no pueden pisarse.
- **Voz siempre en `models_dir`:** `speak_sample` no acepta rutas. Lo probó una prueba.
- **`stop_voice` libera el hueco**, para que una muestra no quede retenida si la voz se apaga.
- **El plan decía `dbus_mpc_tests.rs`;** las pruebas de D-Bus están en `dbus_preview_tests.rs`.

## Pruebas y verificación

- **RED `6304754`:** las pruebas fallaron por la razón correcta antes de implementar.
- **GREEN `8a554d0`:** el argv, el método del `Speaker`, el evento, el controlador y el D-Bus.
- **Arreglos `e92f7a0`:** las pruebas de la G2 (ver hallazgos).
- **G1 ×3 con `main` dentro:** 3 758 ×3, 0 fallos, `cargo deny check` ✅, `unsafe` = 3.

## Hallazgos de la revisión y cómo se resolvieron

Revisores: R, SEC, SF y PT.

- **R, SEC y SF:** APTO.
- **PT, NO APTO con 1 ALTO:** la carrera del `Tick` no estaba probada. Es decir, nada comprobaba que el hueco no se liberara entre la petición y la llegada de la muestra. Cerrado con una prueba que falla con la mutación.
- **MEDIO arreglados en `e92f7a0`:**
  - la rama `previews` probada de punta a punta;
  - una voz con `..` se rechaza aunque los archivos existan fuera;
  - el micrófono caído da `LimitsExceeded` en vez de un «Ok» que no suena;
  - la voz de Piper siempre vive en `models_dir` (probado);
  - `stop_voice` libera el hueco.
- **BAJO arreglados:** el comentario de documentación movido a su función, y Meet corta la muestra.
- **Re-revisión de PT:** APTO, 9 de 9 mutaciones detectadas.
- **BAJO pendientes:**
  - `request_preview_for_test` es `pub` con `#[doc(hidden)]`;
  - la rama «descartada» de `|| sample` no se probó con mutación.

## Atajos (`shortcut:`) y pendientes

- **Ningún `shortcut:` nuevo** en esta unidad.
- **MB-07c:** el botón ▶ de la ventana, en curso.
- **BAJO pendientes:** los dos de la revisión (`request_preview_for_test` y la rama `|| sample`).
- **G3 en la VPS:** tras una muestra, la RAM en reposo y `pgrep piper` vacío.
- **G3 en el PC:** ▶ con Daniela a distintas velocidades.

## Cómo comprobarlo a mano

1. Hasta MB-07c no hay botón. Desde la terminal, `PreviewVoice` da `AccessDenied`, porque solo acepta la ventana de ajustes. Así que la prueba a mano queda para el ▶ de MB-07c.
2. En la VPS, tras una muestra: `pgrep piper` vacío y RSS de reposo sin subir.
3. En el PC, con Daniela: la frase suena a la velocidad elegida, y mientras suena no entra ningún aviso.
4. Con una conversación o una reunión en marcha, la muestra no suena (`LimitsExceeded`).
