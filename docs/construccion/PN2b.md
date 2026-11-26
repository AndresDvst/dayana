# PN2b · Retomar en la ventana: botón, cadena y marcos (PN-2, RF-06.1)

**Fecha:** 2026-11-26 · **Fase:** petición nueva PN-2 (plan `docs/planes/peticiones-nuevas.md`, PN2b) · **Requisitos:** RF-06.1 y, para la voz, CC-13.8 (G0-6) · **Diseño:** ADR-59 de PN.5, punto 11, en `docs/arquitectura.md` · **Depende de:** PN2a (`9129f3d`).

**Código:** commits `ac2db73` (la unidad), `3f94249` (wip, ronda 1 a medias) y `80d6ab9` (ronda 1 completa), fusionados en `main` en `38f83ee`.

**Estado:** en `main`. G1 ✅ (×3) y G2 completa ✅ tras una ronda de arreglos y una re-revisión. G3 en el PC pendiente, junto con PN2a: el cableado de GTK no tiene prueba automática.

**Quién lo construyó:** opencode (sesión `ses_deb950b2fffe5TLbDQ1s3frPR8`, DeepSeek V4.1 Flash), encargado por Claude (sesión aa, CLAUDE.md §12). El turno de opencode se cortó por una llamada a herramienta mal formada, y la ronda 1 de arreglos la terminó `gan-generator`. Antes, opencode había dejado restos de sus herramientas en `history.rs`, que él mismo limpió. Su revisión interna no contó como puerta: las puertas G1 y G2 las pasó Claude.

## Qué se construyó y por qué

Petición del usuario (PN-2): poder retomar una conversación de Historial y seguir el hilo desde la ventana. PN2a dejó el método D-Bus `Send` con `resume`, pero la ventana aún no tenía el botón.

Decisiones (ADR-59, punto 11):
- Se retoman las conversaciones `text` y `voice`.
- La Conversación pinta la **cadena de la sesión retomada**, no la última sesión, mientras haya `pending_resume`.
- Lo que escribe el usuario continúa esa conversación, con una nota visible.

## Qué hace

- **Historial:** el botón «Retomar esta conversación» en las sesiones `text` y `voice`.
- **Conversación:** `painted_session` (`view/conversation.rs`) elige qué pintar: primero `New` (nueva conversación), luego `Chain(id)` (la sesión retomada) y, si no, `Latest`. Mientras hay `pending_resume` se muestra la nota «Lo que escribas continúa esta conversación».
- **Envío:** la primera vez lleva `resume` en el `Send`. «Nueva conversación» anula `pending_resume`.
- **Envío fallido:** el texto y `resume` vuelven a la ventana sin pisar una elección nueva del usuario (`restore_failed` con `chose_meanwhile`).
- **`latest_session`:** es la sesión del último turno. Las sesiones de Meet y las de compactación no cuentan.
- **`conversation_chain`:** lee la cadena de la más nueva a la más vieja, con guarda de ciclos y tope de 129 sesiones (`// shortcut:` en `history.rs`).
- **Marcos internos fuera de la vista:** el marco del resumen (`SUMMARY_OPEN`) se recorta solo en el primer `user` de una continuación y solo si empieza por `SUMMARY_OPEN`. La nota `RESUME_OPEN` se oculta solo como parte 0 de un `user` con 2 o más partes.

## Archivos

- `crates/dayana-common/src/db/history.rs`: `latest_session`, `conversation_chain` y el recorte de marcos.
- `crates/dayana-common/src/lib.rs`: constantes `RESUME_OPEN` y `RESUME_OPEN_PREFIX`.
- `crates/dayana-common/src/db/tests.rs`: pruebas de la cadena y de los marcos.
- `crates/dayana-common/tests/window_db.rs`: 2 pruebas adaptadas a «el último turno».
- `crates/dayana-ui/src/view/conversation.rs`: `painted_session` y la nota.
- `crates/dayana-ui/src/window/conversation.rs`, `dbus.rs`, `history.rs` y `mod.rs`: el botón, `read`/`reload` usando `painted_session`, `chose` en `sent()` y el envío con `resume`.
- `crates/dayana-ui/tests/resume.rs` (nuevo): 21 pruebas.

## Decisiones y desvíos

- **`latest_session` por el último turno.** La Conversación pintaba `latest_session` y no la sesión retomada, así que se veía Y y se continuaba X. Se corrigió en la ronda 1.
- **Cadena de más nueva a más vieja.** Se usa `WITH RECURSIVE` con `depth < 128`, que deja 129 sesiones como tope (`shortcut:`).

## Pruebas y verificación

- **G1 de Claude:** `cargo fmt --all -- --check` ✅, `cargo clippy --all-targets --all-features -- -D warnings` ✅, `cargo deny check` ✅ y `cargo test --workspace` con **4 606 pruebas ×3 sin fallos**.
- **Pruebas nuevas:** 21 en `dayana-ui/tests/resume.rs`, más las de `db/tests.rs` y `window_db.rs`.

## G2 (riesgo medio: R, PT y SF)

- **Ronda 0:**
  - R **NO APTO**: ALTO. La Conversación pintaba `latest_session` y no la sesión retomada.
  - PT **APTO con reservas**.
  - SF **APTO**, con MEDIO: el recorte del resumen se aplicaba en todos los `user`, la nota oculta podía estar en cualquier parte, la cadena se cargaba entera, y había pruebas que faltaban o no distinguían.
- **Ronda 1** (`gan-generator`, `80d6ab9`): todo arreglado. El recorte solo en el primer `user` de una continuación, la nota solo como parte 0 de un `user` con 2 o más partes, la cadena se lee de la más nueva a la más vieja, y las pruebas que faltaban.
- **Re-revisión:** R **APTO**. PT **APTO**: 13 de 14 mutaciones mueren.

## MEDIO justificado sin arreglar

El cableado GTK (`read` y `reload` usando `painted_session`, y `chose` en `sent()`) no tiene prueba automática, porque la ventana no se prueba sin pantalla. Se cubre en la G3 manual (ver «Cómo comprobarlo a mano»).

## BAJO pendientes

- Tras el primer envío, la vista pasa de la cadena entera a la sesión actual (salto visual).
- Si un envío falla tras «Retomar» otra conversación, el texto vuelve a la conversación nueva.
- Si la sesión retomada ya no existe, los mensajes pueden contradecirse.
- La guarda `users == 1` no se prueba por sí sola.
- La profundidad 128 no se prueba directamente.

## Incidencias de proceso

- El turno de opencode se cortó por una llamada a herramienta mal formada. Quedó el commit `3f94249` (wip) con la ronda 1 a medias, y la ronda terminó `gan-generator` en `80d6ab9`.

## Atajos (`shortcut:`) y pendientes

- `crates/dayana-common/src/db/history.rs:90`: el tope de 129 sesiones de la cadena. Más allá no se lee, y no se avisa «hay más» si caben en el tope.
- `crates/dayana-ui/src/window/conversation.rs:158`: la consulta de `conversation_chain` va en el hilo de GTK y podría parar la ventana hasta 2 s (ya anotado antes).
- Pendiente de G3 en el PC, junto con PN2a: los pasos de `ENELPC.md`, sección «PN2a y PN2b».

## Cómo comprobarlo a mano

G3 en el PC, junto con PN2a:

1. En Historial, elegir una conversación de ayer (X) con otra más reciente (Y) y pulsar «Retomar». La Conversación debe enseñar X con la nota «Lo que escribas continúa esta conversación».
2. Escribir y comprobar que la respuesta sigue el hilo de X.
3. Probar con una sesión de voz.
4. «Nueva conversación» tras «Retomar»: debe empezar de cero.
5. Con el demonio parado, enviar tras «Retomar»: deben volver el texto y la nota.
6. RSS en reposo tras retomar: **≤ 100 MB** (CC-01).
