# AR-15v · El control del umbral se entiende (RF-03.2)

**Fecha:** 2026-11-26 · **Plan:** `docs/planes/arreglos-c4.md` (AR-15v y «Decisiones de Andrés», P3 = b) · **Requisitos:** RF-03.2 · **Riesgo:** bajo.

**Código:** commits `4dc852d` (implementación) y `6a6fa64` (ronda 1 de G2), fusionados en `main` en `6e3264f`. Cambia `crates/dayana-ui/src/view/voice.rs`, `window/settings/voice.rs` y `crates/dayana-ui/tests/window_view.rs`.

**Estado:** en `main`. G1 y G2 ✅. G3 en el PC pendiente (ver `ENELPC.md`, sección «AR-15v · Sensibilidad»).

**Quién lo construyó:** `gan-generator` (implementación y ronda 1).

## Qué se construyó y por qué

Decisión de Andrés (P3 = b): invertir la escala y seguir llamándola «Sensibilidad». Más alto = te oye más, como se espera; `config.toml` sigue guardando el umbral.

## Cambios

**`4dc852d`**
- El control enseña `1 − wake_threshold`; de serie, 0,45.
- `SENSITIVITY_SPIN` va de 0,05 a 0,70, el espejo de 0,30–0,95.
- `sensitivity_shown`, `sensitivity_note` (nota por debajo de 0,35) y `threshold_to_save`, que guarda el umbral con 2 decimales y no escribe nada si no se toca.
- Subtítulo nuevo y etiqueta de la nota, que se actualiza al cargar con `notify("value")`.
- 5 pruebas en el módulo `ar15v` (`inverted_roundtrip_keeps_stored_value`, `inverted_untouched_saves_nothing`, `sensitivity_low_note_below_035`, `sensitivity_no_note_at_default`, `sensitivity_spin_extremes_mirror_the_threshold_range`) y 6 de `mb06` adaptadas al nuevo sentido.

**`6a6fa64` (ronda 1)**
- Prueba `sensitivity_note(0.35 - 1e-9) == None`, comprobación del paso del control y el «0,45» del subtítulo marcado como `shortcut:`.

## Decisiones y desvíos

- Se prefirió invertir la escala a cambiar el nombre o lo guardado.

## G2

- `rust-reviewer` (también SF y SEC): APTO, 3 BAJO. La ida y vuelta es exacta y no se puede escribir un valor fuera de rango.
- `pr-test-analyzer`: APTO, 1 MEDIO (la tolerancia en 0,35 no tenía prueba). Cerrado en `6a6fa64`.

## Pruebas y verificación

- G1 ×3 en `main` (con AR-13): 4 703 pruebas ×3, 0 fallos.

## Atajos y pendientes

- `shortcut:` el «0,45» del subtítulo va fijo; mejorarlo si cambia el umbral de serie.
- G3 en el PC pendiente.

## Cómo comprobarlo a mano

`ENELPC.md`, sección «AR-15v · Sensibilidad».
