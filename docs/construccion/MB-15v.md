# MB-15v · La pista de voz sabe si la aprobación admite voz

**Fecha:** 2026-11-16 · **Fase:** Mejoras PC, carril 3 (sesión `proyecto-dayana-f0`, con `ef` y `c4`) · **Riesgo:** alto (aprobación) · **Plan:** `docs/planes/mejoras-pc-plan.md`, «MB-15v» (unidad nueva, acordada entre `c4` y `ef` el 2026-11-16). **Diseño:** `docs/arquitectura.md`, ADR-47 §6 y la tabla de `Approval`. **Requisitos:** RF-05.4, CC-11.10 (un correo nunca se aprueba por voz) y CC-11.13 (Drive sí, decisión del usuario en MC-03). **Rama:** `mb-15v` (worktree `.worktrees/MB-15v`). Commits: `c802805` (RED), `4e6fc33` (GREEN) y `27ba8c4` (arreglos de la G2).

**Estado:** código y pruebas listos. G1 de isla (`gjs` de `model.test.js`, `a11y.test.js` y `character.test.js`) y G1 de Rust (`fmt`, `clippy` sin avisos, 4 005 pruebas) pasados. G2 (R, GS, SEC, SF y PT): 0 CRÍTICO y 0 ALTO; todos aprueban tras los arreglos. G3 en el PC pendiente.

## Qué se construyó y por qué

MC-02 añadió `ApprovalView.voice_ok`, pero ese campo no viajaba por D-Bus: la ventana y la isla no sabían si una aprobación admite voz. Así, en un `gmail.send` la pista seguía diciendo «también vale sí / no». Esta unidad lo lleva hasta la pantalla (CC-11.10, RF-05.4).

- **Demonio (`crates/dayana`):**
  - `ApprovalWire` pasa de `(tsssx)` a `(tsssxb)`, con `voice_ok` al final. El valor por defecto es `false`, es decir, sin aprobación por voz.
  - El demonio copia `voice_ok` desde `ApprovalView` (`From<&ApprovalView>`). Ese valor sale de `voice_approvable`, que es `false` para Gmail.
- **Ventana (`crates/dayana-ui`):**
  - `voice_hint_visible(heard, meet, kind, voice_ok)`; `refresh_voice_hint` toma `voice_ok` de la propiedad D-Bus.
  - Si la ventana no puede leer `Approval` (versión distinta del demonio), `Event::ApprovalFailed` limpia la tarjeta y muestra «No pude leer la aprobación pendiente: abre Dayana actualizada».
- **Isla (`extension/`):**
  - `daemon.js` declara `(tsssxb)` en el XML y en `_prop`.
  - `model.js`: `approvalView` y `approvalMalformed` con 6 campos. El sexto es el booleano; con 5 campos la aprobación se considera ilegible.
  - `voiceHint` exige `voiceOk === true` (falla cerrado).
  - `card.js` expone el getter `voiceOk` e `island.js` lo pasa a la pista.
- **Casos compartidos:** `tests/voice_hint_cases.tsv` tiene la columna `voice_ok`, y la leen la isla y la ventana.
- **Demo:** `crates/dayana-ui/examples/fake_daemon.rs` acepta `approval mail [segundos]` (correo, `voice_ok` falso) para la G3.
- **Documentación:** `docs/arquitectura.md` pasa a la firma `(tsssxb)`.

`voice_ok` solo decide si se muestra la pista. Quién puede contestar lo decide `may_answer` en el demonio, con el `voice_ok` de `Pending`. SEC lo ha comprobado: la pista es cosmética, la seguridad no depende de ella.

## Archivos

- `crates/dayana-common/src/dbus_api.rs`, `crates/dayana/src/dbus.rs`, `crates/dayana/src/dbus_tests.rs`, `crates/dayana/src/policy/approval.rs`, `crates/dayana/src/rf05_e2e_tests.rs`, `crates/dayana/tests/dbus.rs`;
- `crates/dayana-ui/src/view/conversation.rs`, `src/window/conversation.rs`, `src/window/dbus.rs`, `src/window/mod.rs`, `examples/fake_daemon.rs`, `tests/cli.rs`, `tests/window_view.rs`;
- `extension/dayana@andresdvst.github.io/daemon.js`, `model.js`, `card.js`, `island.js`, `tests/a11y.test.js`, `tests/model.test.js`, `tests/voice_hint_cases.tsv`;
- `docs/arquitectura.md`.

## Decisiones y desvíos respecto al plan

- **Demonio:** `voice_ok` viaja como `false` por defecto. Un demonio antiguo no envía el campo y ninguna aprobación admite voz por error.
- **Ventana con versión distinta:** en vez de mostrar una aprobación a medias, limpia la tarjeta y lo dice. La prueba comprueba que `(tsssx)` ya no se deserializa.
- **Isla:** con 5 campos la aprobación se trata como ilegible, no como «sin voz».
- **Pruebas existentes:** la misma regla de la isla y de la ventana se prueba con los mismos casos `.tsv`, así que no pueden divergir.

## Pruebas y verificación

- **RED (`c802805`):** `ApprovalWire` `(tsssxb)` con `voice_ok`; la pista de la ventana y de la isla exige `voice_ok`.
- **G1 (isla):** `gjs -m tests/model.test.js`, `gjs -m tests/a11y.test.js` y `gjs -m tests/character.test.js` en verde.
- **G1 (Rust):** `cargo fmt --all -- --check` y `cargo clippy --all-targets --all-features -- -D warnings` sin avisos; `cargo test --workspace` con 4 005 pruebas en verde.

## Hallazgos de la revisión y cómo se resolvieron

**G2 (R, GS, SEC, SF y PT), solo informe.** 0 CRÍTICO y 0 ALTO. Todos aprueban tras la ronda de arreglos.

- **MEDIO arreglados (`27ba8c4`):**
  - R y SF: la ventana con versión distinta no limpiaba la tarjeta. Ahora la limpia y lo dice, y hay una prueba de que `(tsssx)` no se deserializa.
  - PT y SF: faltaba el caso de un correo en el doble. Añadido.
  - R y PT: una aserción estaba duplicada. Quitada.
- **BAJO:** comentarios y documentación actualizados a la firma `(tsssxb)`.
- **MEDIO pendiente de verificar en la G3 (GS):** con versiones mezcladas, `GDBusProxy` podría descartar la propiedad, y la isla no mostraría la aprobación. Es un fallo cerrado (no se aprueba nada), pero hay que comprobarlo en el PC. La isla y el demonio se instalan juntos.

## Atajos (`shortcut:`) y pendientes

- **Cerrado:** el atajo de MB-15 («`voice_ok` no viaja por D-Bus») queda resuelto aquí.
- **Límite heredado:** silenciar durante una aprobación, desde la isla o por voz, no oculta la pista hasta que termina la aprobación.
- **Cuenta atrás de ADR-46:** fuera de esta unidad.
- **Pendiente G3:** confirmar el riesgo de versiones mezcladas (GS) con la isla y el demonio antiguos.

## Cómo comprobarlo a mano

```
cd extension/dayana@andresdvst.github.io && gjs -m tests/model.test.js
cd extension/dayana@andresdvst.github.io && gjs -m tests/a11y.test.js
cargo test -p dayana-ui --test window_view
```

Dentro del repositorio, porque las pruebas leen los `.tsv` compartidos.

**G3 en el PC (pendiente):**
1. Con `fake_daemon` en `approval mail 30` y con un correo real: ni la ventana ni la isla muestran «también vale sí / no», y la voz no la pregunta.
2. Con un comando: ambas la muestran.
3. Demonio antiguo frente a la ventana nueva: sale el aviso «abre Dayana actualizada» y no hay tarjeta.
4. Isla con demonio antiguo: mirar el journal de GNOME Shell (`journalctl --user`), y comprobar el riesgo de GS sobre versiones mezcladas.
