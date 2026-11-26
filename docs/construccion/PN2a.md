# PN2a · Retomar una conversación dentro de la sesión vieja y el método `Send` (PN-2, RF-01, RF-05, CC-09.1, CC-13.7, CC-13.8)

**Fecha:** 2026-11-26 · **Fase:** petición nueva PN-2 (plan `docs/planes/peticiones-nuevas.md`, PN2a) · **Requisitos:** RF-01, RF-05, CC-09.1, CC-13.7 (G0-1 = B y G0-2) y CC-13.8 (G0-6) · **Diseño:** ADR-59 rehecho en `docs/arquitectura.md`, sección PN.5 · **Exploración:** `docs/planes/exploraciones/PN2a-C8.md`.

**Código:** de `4157ffb` a `1a972f6` (`645e155` es el último arreglo), fusionado en `main` en `9129f3d`.

**Estado:** en `main`. G1 ✅ (×3) y G2 completa ✅ tras dos rondas y un ajuste. G3 en el PC pendiente: necesita PN2b (el botón «Retomar» de la ventana). Riesgo alto (historial, RF-05 y `tainted`): no se da por buena hasta la G3.

**Quién lo construyó:** opencode (sesión `ses_deb950b2fffe5TLbDQ1s3frPR8`; GLM 5.2 y, desde el 2026-11-26, DeepSeek V4.1 Flash), encargado por Claude (sesión aa, CLAUDE.md §12). El ajuste final de la voz lo hizo `gan-generator`. La unidad estaba asignada al carril ef, pero el usuario la pasó a opencode el 2026-11-26. Su revisión interna no contó como puerta: las puertas G1 y G2 las pasó Claude.

## Qué se construyó y por qué

Petición del usuario (PN-2): poder retomar una conversación anterior y seguir el hilo, en vez de empezar de cero.

Decisiones de G0 (CC-13.7):
- **Se sigue dentro de la sesión vieja** (G0-1 = B), no se crea una sesión nueva.
- **La sesión retomada es siempre `tainted`** (G0-2). Tras retomar, las acciones piden aprobación (ver la comprobación a mano).

CC-13.8 (G0-6): también se pueden retomar las conversaciones de voz.

## Qué hace

- **Método D-Bus** `Send(s text, b new_session, t resume, s path, b aloud) -> t`, solo para la ventana. Sustituye a `SendTextAloud`, que se borra. Devuelve el id de la sesión, como `SendText`.
- **`Db::resume_target`:** la cabeza de la cadena `compacted_from`. Las sesiones de Meet y las de compactación no se retoman.
- **`Db::resume_bytes` y `Db::session_for_resume`:** tope de 1 MiB en bytes (`LENGTH(CAST(… AS BLOB))`), comprobado en SQL antes de leer los turnos.
- **`Session::load` valida antes de aceptar:** turnos, nativos con `role = assistant`, `tools_json` con `valid_tool_name`, llamadas sin resultado intermedias y canal. Un turno cortado se cierra añadiendo `cancelado` y `[respuesta cancelada]`, también si acaba en `user` o en `tool`. El cierre va en una **transacción**: si falla, rollback y error `Internal`. Una `seq` desbordada se rechaza antes de escribir.
- **`next_seq = MAX(seq)+1`**, en lugar de contar los turnos.
- **Orden en el trabajador:** resuelve la cabeza, **carga** la sesión y solo entonces suelta la voz, si la tenía. `Input.resume` es la `Session` ya cargada.
- **Nota `RESUME_OPEN`** con la fecha de hoy, solo en el primer `user` normal tras retomar. La rotación por día usa `resumed_at`.
- **`check_caller`** se evalúa antes que los `InvalidArgs` de `Send`.
- **Ninguna llamada guardada se ejecuta** al retomar.

## Archivos

- `crates/dayana-common/src/lib.rs`, `config.rs`, `db/record.rs`, `db/types.rs`, `db/mod.rs`, `db/tests.rs` y `dbus_api.rs`.
- `crates/dayana/src/agent/session.rs`; `agent/turn/conversation.rs`, `finish.rs`, `mod.rs`, `steps.rs` y `resume_tests.rs` (nuevo, con el trabajador de extremo a extremo).
- `crates/dayana/src/daemon.rs`, `dbus.rs`, `dbus_aloud_tests.rs`, `policy/caller.rs` y `voice/controller/exec.rs` (solo un comentario).
- `crates/dayana/tests/daemon.rs`, `security_callers.rs`, `turn.rs`, `voice.rs` (solo un comentario) y `voice_channel.rs`.
- `crates/dayana-ui/src/window/dbus.rs`: solo la llamada, que pasa a `Send` para que `main` compile.

## Decisiones y desvíos

- **Sin `ResumeInput`.** La ronda 2 lo quitó: `Input.resume` es la `Session` cargada.
- **Desvío del plan en el orden de la voz.** El plan decía soltar la voz antes de cargar. Se cambió a soltarla solo tras cargar con éxito, para que un fallo al cargar no suelte la voz. Hay una prueba que falla con el orden antiguo.
- **`path ≠ ""`** da `InvalidArgs` hasta PN4a (adjuntos), con su `// shortcut:` en `dbus.rs`.
- **`SendTextAloud` se borra.** La prueba `send_text_aloud_is_gone` comprueba que D-Bus responde `UnknownMethod`.

## Pruebas y verificación

- **G1 de Claude en la rama:** `cargo fmt --all -- --check` ✅, `cargo clippy --all-targets --all-features -- -D warnings` ✅, `cargo deny check` ✅ y `cargo test --workspace` con **4 537 pruebas ×3 sin fallos**.
- **Incidencia:** en una entrega `cargo fmt` fallaba, aunque opencode decía que pasaba. La G1 de Claude lo detectó.
- **Pruebas del plan:** el plan pedía unas 30. En la ronda 0 había 5; en la ronda 1 casi todas. Las mutaciones de `tainted` y de `next_seq` no morían hasta la ronda 1.

## G2 completa (R, SF, PT, SEC y TD), 2 rondas más un ajuste

- **Ronda 0** (primera entrega completa, `473a0ad`): R y TD APTO. SF **NO APTO**: ALTO de cierre sin transacción, ALTO de fallo de BD tratado como «historial no válido», y el tope contaba caracteres y se miraba tras cargar. SEC **NO APTO**: faltaban las pruebas de RF-05. PT **NO APTO**: solo 5 de unas 30 pruebas del plan, y las mutaciones de `tainted` y `next_seq` sobrevivían.
- **Ronda 1** (`4c24487`): transacción, tope en bytes antes de cargar, `check_caller` primero, registros y casi todas las pruebas del plan. SF APTO. SEC y PT encontraron que el camino real (`ResumeInput::Loaded`) no tenía prueba de `tainted` (**CRÍTICO** de PT) y que no había prueba del `rollback` (ALTO).
- **Ronda 2** (`3d6ea45`): se quitó `ResumeInput`; prueba de extremo a extremo por el trabajador; trigger que aborta a mitad del cierre; marcador tras `user`; el `rollback` ya no traga su error.
- **Ajuste** (`645e155`, `gan-generator`): la voz se suelta solo tras cargar con éxito, con su prueba.
- **Re-revisión final:** SEC y PT APTO. PT repitió las mutaciones M1b, M5, M3a y M6, y todas mueren.

## MEDIO justificado sin arreglar

Un `Request` con texto vacío y `resume` a la vez cargaría la sesión y soltaría la voz antes de que `send` lo rechace. Por D-Bus no puede llegar, porque `enqueue_with` ya rechaza el texto vacío. Sin riesgo de seguridad.

## BAJO pendientes

- La rama de `commit_tx` fallido no tiene prueba.
- `closed_calls` es redundante en `need_marker || closed_calls`.

## Incidencias de proceso

- Entregas parciales y turnos de opencode cortados sin informe. Quedaron como commits `wip` en la rama: `4157ffb` (base de `dayana-common`), `43b8092` (ronda 1 a medias), `962aaab` (segundo tramo, interrumpido desde la ventana de opencode del usuario) y `f6bfc2e` (ronda 2 a medias). Lo que contienen está incluido en el código final.

## Atajos (`shortcut:`) y pendientes

- `crates/dayana/src/dbus.rs:227`: `path` solo lo usa PN4a. Se quita en PN4a.
- Pendiente de G3 en el PC, con PN2b: la prueba de «Retomar» (ver abajo) y los pasos de `ENELPC.md`, sección «PN2a».

## Cómo comprobarlo a mano

G3 en el PC, con PN2b (cuando la ventana tenga «Retomar»):

1. Retomar una conversación de ayer: la respuesta sigue el hilo.
2. Retomar una conversación larga: la continuación sigue el contexto.
3. Tras retomar, «abre una web» pide aprobación.
4. Retomar una conversación de voz y después decir «Dayana»: debe abrir otra escucha de voz.
5. RSS en reposo tras retomar una sesión grande y conversar: **≤ 100 MB** (CC-01) y dentro de ±5 MB del valor de reposo de antes.
