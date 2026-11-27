# AR-10c · Barra lateral: losetas alineadas, «Escuchando» en reposo y contador de Notas (RF-06.1)

**Fecha:** 2026-11-27 · **Requisitos:** RF-06.1 · **Riesgo:** bajo. Decisión P5: «Escuchando» en reposo.

**Código:** commit `d6fccb8` en la rama `ar-10c`; fusión en `main`: `2878bec`. Toca `view/sidebar.rs`, `window/mod.rs`, `window/summary.rs` y `tests/window_view.rs` de `crates/dayana-ui` (+65 −8).

**Estado:** G1 ×3 ✅ (4 778 ×3 con gjs). G2 ✅. G3 en el PC pendiente (ver `ENELPC.md`, sección «AR-10c · Barra lateral»).

**Quién lo construyó:** `gan-generator`.

## Qué se construyó y por qué

La barra lateral se acerca al boceto (`Ventana.dc.html`, líneas 30-35): losetas en una columna, estado bajo «Dayana» y contadores solo cuando hay algo que contar.

## Cambios

- `view/sidebar.rs`:
  - `sidebar_state_label(state)`: en reposo «Escuchando»; el resto, como `state_view`.
  - `notes_badge_text(n)`: `None` con 0, como el de Avisos.
- `window/mod.rs`: la loseta con `halign(Start)` y `hexpand(false)` (sin eso, el `hexpand` del icono la ensanchaba); el texto con `hexpand(true)` y `xalign(0)`; el contador al final.
- `window/summary.rs`: el contador de Notas solo se ve con más de 0.
- `style.css` no cambió: ya tenía la fila de 44 px y el radio de 14.
- La isla sigue diciendo «Dayana» en reposo (`model.js:4`, `idle: 'Dayana'`); no se tocó.

## G2

- `rust-reviewer` (también SF y PT): APTO con 3 MEDIO, justificados en `docs/planes/arreglos-c4.md`, sección «MEDIO justificados»:
  - «Escuchando» coincide en `idle` y `listening`, por P5; se pregunta en la G3 si `listening` pasa a «Te escucho»;
  - con 0 notas no se anuncia «0 notas», igual que Avisos;
  - el enlace GTK no tiene prueba automática; se ve en la G3.

## Pruebas y verificación

- 4 pruebas nuevas en `tests/window_view.rs`.
- G1 ×3: 4 778 ×3, 0 fallos; gjs ✅.

## Atajos y pendientes

- Fusión: `2878bec`.
- G3 en el PC: decidir si `listening` pasa a «Te escucho» y si la isla también dice «Escuchando» en reposo.

## Cómo comprobarlo a mano

`ENELPC.md`, sección «AR-10c · Barra lateral».
