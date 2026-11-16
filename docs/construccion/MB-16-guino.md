# MB-16 (guiño) · «¿estás ahí?» → «Aquí estoy» con guiño de la isla

**Fecha:** 2026-11-16 · **Fase:** Mejoras PC, carril 3 (rama `mb-16w`, worktree `.worktrees/MB-16w`) · **Riesgo:** medio · **Plan:** `docs/planes/mejoras-pc-plan.md`, «MB-16». **Requisitos:** RF-06.8; decisión D-38 (el guiño es «¿estás ahí?»); ADR-46. **Commits:** `162449d` (RED), `976bc28` (GREEN) y `2e7ce4a` (arreglos de la G2).

**Estado:** la parte de la voz está terminada. G1 pasada y G2 con el MEDIO y los ALTO de PT arreglados. La re-revisión de PT: CERRADO. La animación del guiño en la isla espera a MB-14, y la G3 real queda en el PC del usuario. Complementa a `docs/construccion/MB-16.md` (la señal `Mood` del demonio).

## Qué se construyó y por qué

Cuando el usuario dice «Dayana, ¿estás ahí?», Dayana responde «Aquí estoy» y la isla guiña (`WireMood::Wink`, señal `Mood` con `"wink"`). Es el único sitio que emite el guiño (D-38: solo si la respuesta sale bien).

- **`voice/voice_loop/mod.rs`:** nuevo `Command::Wink`, parte de la máquina pura de voz.
- **`voice/voice_loop/handlers.rs`:** la rama `Phrase::AreYouThere` devuelve `[Speak(HERE), PublishState(Speaking), Wink]`. Ninguna otra rama emite `Wink`; «Busy» y «Reply» en reposo no guiñan.
- **`voice/controller/exec.rs`:**
  - el `Controller` gana `mood: mpsc::Sender<WireMood>`, un clon del `mood_tx` que ya crea `main.rs`;
  - nuevo método `say()`, que devuelve `bool` según si Piper pudo empezar a decir la frase;
  - en el bucle de la tanda, `Command::Wink` solo manda el guiño si el «Aquí estoy» salió.
- **`daemon.rs`:** `send_mood` pasa a `pub(crate)`. Con el canal lleno avisa con `warn`; cerrado, con `debug`. Nunca bloquea la voz.
- **`main.rs`:** el canal de emociones se crea antes del controlador de voz. Su comentario está al día.

El demonio sigue cerrando limpio: `publish_mood` termina solo cuando se sueltan los dos emisores (el del trabajador y el del controlador de voz).

## Archivos

- `crates/dayana/src/voice/voice_loop/mod.rs`, `handlers.rs`;
- `crates/dayana/src/voice/controller/exec.rs`, `tests.rs`;
- `crates/dayana/src/voice/mod.rs` (canal del controlador);
- `crates/dayana/src/daemon.rs` (`send_mood` pub(crate));
- `crates/dayana/src/main.rs` (crea el canal antes del controlador);
- `crates/dayana/tests/common/voice_rig.rs`, `tests/voice.rs`, `tests/voice_loop.rs`.

## Decisiones y desvíos respecto al plan

- **El guiño es un `Command` aparte, no parte del «Aquí estoy».** Así la máquina pura lo decide, y el controlador lo manda solo si la frase pudo sonar.
- **Si «Aquí estoy» no puede empezar a sonar** (Piper falla, hablante sin voz, pantalla bloqueada o voz silenciada), no hay guiño. Lo decide el controlador, no la máquina pura.
- **Canal lleno o cerrado:** el guiño se pierde (`warn` o `debug`) y la voz sigue.

## Pruebas y verificación

- **RED (`162449d`):** las pruebas fallan porque falta `Command::Wink` y el controlador no manda `WireMood::Wink`.
- **G1:** `cargo fmt --all -- --check` ✅, `cargo clippy --all-targets --all-features -- -D warnings` sin avisos, 3 764 pruebas en verde con `cargo test --workspace`.
- **`cargo test -p dayana --test voice` ×3:** sin fallos.
- **Pruebas nuevas:**
  - `are_you_there_sends_exactly_one_wink` y `are_you_there_without_voice_sends_no_wink` (`voice_loop.rs`);
  - `a_wink_with_the_mood_channel_closed_or_full_does_not_block_the_voice` (`controller/tests.rs`);
  - `solo_estas_ahi_guina`, `silenciada_la_voz_no_contesta_aqui_estoy_ni_guina` y `bloqueada_la_pantalla_no_contesta_aqui_estoy_ni_guina` (`tests/voice.rs`).

## Hallazgos de la revisión y cómo se resolvieron

**G2 (rust-reviewer, silent-failure-hunter, pr-test-analyzer), solo informe. Sin security-reviewer: no hay superficie D-Bus nueva (la señal `Mood` ya existía y la revisó SEC en la parte del demonio).**

- **R:** aprobado, solo BAJO.
- **SF, MEDIO (arreglado en `2e7ce4a`):** el guiño salía aunque el «Aquí estoy» fallara. **Arreglo:** `say()` devuelve `bool` y `Wink` solo se manda si `spoke` es `true`.
- **PT, ALTO (arreglado en `2e7ce4a`):** faltaba la prueba con la pantalla bloqueada. **Arreglo:** `bloqueada_la_pantalla_no_contesta_aqui_estoy_ni_guina`.
- **PT, MEDIO (arreglados en `2e7ce4a`):**
  - otras ramas que hablan (Busy, Reply en Idle) no guiñan: pruebas nuevas;
  - la prueba espera a Idle en vez de 150 ms fijos;
  - canal lleno o cerrado no bloquea la voz: prueba nueva;
  - hablante que falla, sin guiño: prueba nueva.
- **BAJO (arreglado):** comentario de `main.rs` al día.
- **Re-revisión de PT:** CERRADO, también sus MEDIO. Queda un BAJO opcional: una prueba de integración en el `Controller` con la pantalla bloqueada (hoy lo cubren la máquina de estados y el guard `!spoke`).

## Atajos (`shortcut:`) y pendientes

- **Límite conocido:** si Piper falla a mitad de la frase, el guiño ya salió. Es aceptado: la frase ya empezó a sonar, así que el guiño sigue a una respuesta que se oyó.
- **Pendiente, isla:** la animación del guiño, tras MB-14.
- **Pendiente, G3 real:** en el PC del usuario, «Dayana, ¿estás ahí?» → «Aquí estoy» y la isla guiña (cuando exista MB-14).

## Cómo comprobarlo a mano

Con el demonio arrancado, en otra terminal:

```
busctl --user monitor io.github.andresdvst.Dayana
```

Después, decir «Dayana, ¿estás ahí?». Debe sonar «Aquí estoy» y salir una señal `Mood` con `"wink"`. Con la voz silenciada o la pantalla bloqueada no debe salir ni la respuesta ni el guiño.
