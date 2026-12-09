# PV-T3 · #111: sin `no_speech` no se aprueba por voz, «Apruébalo en la isla»

**Fecha:** 2026-12-09 · **Rama:** `p1-t3` (commits wip: RED d8eca3cb, GREEN 1303bff2, arreglo 0970fd6e) · **Implementó:** un `gan-generator` de Claude.
**Requisitos:** RF-05 (RF-05.4: la aprobación por voz exige `no_speech`) y CC-03 (pruebas). Plan: `docs/planes/plan-voz-111-146.md`, T3.

## Qué se construyó y por qué

En Windows, el STT local (`whisper-cli`) no da `no_speech`. Sin ese dato, un «sí» hablado no puede aprobar una acción crítica con garantías. Por eso, cuando el STT no lo da, la voz ya no pregunta «Di sí o no»: anuncia una sola vez «Apruébalo en la isla» (`text::IN_ISLAND`). Un «sí» o un «no» nunca aprueba, y «para» cancela.

Mecanismo:
- `VoiceLoop::set_stt_gives_no_speech(bool)`, con valor por defecto `true`.
- Primera versión: `cfg!(target_os = "linux")`. Rompió en Wine 2 pruebas de `voice_win` que usan un STT doble con `no_speech`.
- Arreglo tras la G1: el valor sale del STT. El trait `Transcriber` tiene `gives_no_speech()` (por defecto `false`, falla cerrado). Vale `true` en el `LocalTranscriber` de whisper-rs, y `false` en whisper-cli, openai y riva. `Fallback::local_gives_no_speech()` lo consulta sobre `local`, porque el «sí/no» siempre lo oye `local` (`local_only`). `stt_loop` lo pasa al bucle.

## Archivos cambiados

- `crates/dayana/src/voice/text.rs`
- `crates/dayana/src/voice/voice_loop/mod.rs`
- `crates/dayana/src/voice/voice_loop/handlers.rs`
- `crates/dayana/src/voice/controller/exec.rs`
- `crates/dayana/src/voice/stt/mod.rs`
- `crates/dayana/src/voice/stt/local.rs`
- `crates/dayana/src/voice/stt/fallback.rs`
- `crates/dayana/tests/common/fake_voice.rs`

## Decisiones

- Falla cerrado: un transcriptor que no declara `gives_no_speech` se trata como que no lo da.
- El dato lo da el transcriptor y no el SO, para no acoplar la política al `cfg!`.

## Pruebas y verificación

- G1 completa (`scripts/g1.sh`). Primera vuelta: 2 pasos con fallo (2 pruebas de `voice_win` por el `cfg!` y 3 de tiempo por la carga: `supervise_win` ×2 y `redact`). Segunda vuelta: 0 fallos en 15 pasos (1147 s; test-L, banco 295, Wine `dayana` 2747/0).

## Hallazgos de la revisión

G2 con `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y `security-reviewer`: sin CRÍTICO ni ALTO. La re-revisión de seguridad del arreglo tampoco encontró CRÍTICO ni ALTO. MEDIO y BAJO como subtareas en el #111:
- El valor por defecto `true` de `VoiceLoop::new` es fallo abierto en teoría (el único constructor de producción, `stt_loop`, lo fija).
- Faltan pruebas que aten `gives_no_speech` a cada transcriptor.
- El `FakeTranscriber` común da `true` también en Windows.

## Atajos y pendientes

Ningún `shortcut:` nuevo. Pendiente: probarlo en el PC (`needs real test`).

## Cómo comprobarlo a mano

Con Andrés delante, en Windows: pedir una acción crítica por voz. Dayana dice «Apruébalo en la isla» una vez, un «sí» no aprueba, «para» cancela y aprobar con clic en la isla funciona. Hay una prueba `#[ignore]` con micrófono real, que solo se pasa con Andrés delante y con filtro de módulo exacto.
