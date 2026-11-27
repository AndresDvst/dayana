# AR-10a · Los proveedores y el modelo con su nombre visible (RF-06.1, RF-06.2)

**Fecha:** 2026-11-27 · **Plan:** `docs/planes/arreglos-c4.md` (AR-10a y «Decisiones de Andrés», P4) · **Requisitos:** RF-06.1, RF-06.2 · **Riesgo:** bajo.

**Código:** commits `c740fc0` (implementación) y `a479cf2` (ronda 1 de G2), fusionados en `main` en `faf903b`. Cambia `dayana-ui/src/view/sidebar.rs`, Ajustes (`providers.rs`), `model.js` de la isla y `provider_cases.tsv`.

**Estado:** en `main`. G1 y G2 ✅. G3 en el PC pendiente (ver `ENELPC.md`, sección «AR-10a · Nombres visibles»).

**Quién lo construyó:** `gan-generator` (implementación y ronda 1).

## Qué se construyó y por qué

El pie y Ajustes enseñaban ids internos (`vertex`, `deepseek-ai/deepseek-v4.1-flash-maas`). Ahora salen con un nombre legible y lo guardado no cambia.

## Cambios

**`c740fc0`**
- `provider_label` (los 7 tipos más el alias defensivo `aistudio`) y `model_label` en `view/sidebar.rs`. `model_label` usa una tabla con DeepSeek V4.1 Flash, Nemotron 3.5 Lightning y Gemini 3.6 Flash; un id desconocido sale con su último tramo (P4). Los dos llevan `shortcut:`: la tabla se actualiza cuando se retira un modelo.
- El pie dice «Usando Vertex AI · DeepSeek V4.1 Flash», con el id completo en el *tooltip*.
- El desplegable «Tipo» enseña la etiqueta y guarda `ProviderKind::name` por índice.
- La isla tiene `PROVIDER_LABELS` en `model.js`.
- `provider_cases.tsv` lo comparten Rust y JS, para que no se separen.

**`a479cf2` (ronda 1)**
- `kind_labels()` y `kind_at(i)`, con la prueba `kind_combo_index_maps_to_all_and_labels`.
- 4 filas más en el TSV (ahora están los 7 tipos) y prueba de «raro-1».
- `model_label("a/")` devuelve el id entero.
- *Tooltip* recortado a 200 caracteres.
- Los errores de Ajustes salen con el nombre visible.

## G2

- `gnome-shell-reviewer`: APTO, con 2 BAJO.
- `rust-reviewer` (también SF y PT): APTO con 3 MEDIO: el desplegable sin prueba, el TSV sin 4 tipos y `provider_line` sin un id desconocido con `/`. Cerrados en la ronda 1. Mutaciones muertas.

## Pruebas y verificación

- G1 ×3: 4 751 pruebas ×3, 0 fallos.

## Atajos y pendientes

- `shortcut:` en la tabla de `model_label`. G3 en el PC pendiente.

## Cómo comprobarlo a mano

`ENELPC.md`, sección «AR-10a · Nombres visibles».
