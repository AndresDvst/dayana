# AR-10d · Ajustes: aviso junto a los botones, motivo de «Añadir» apagado y proveedor sin modelo (también AR-20; RF-06.1)

**Fecha:** 2026-11-27 · **Requisitos:** RF-06.1 · **Riesgo:** bajo. Decisión P6: explicarlo y marcar la fila.

**Código:** commit `2fcb074`, fusionado en `main` en `b3dfbf1`. Toca `view/settings.rs`, `window/settings/{mod,providers,save}.rs` y `tests/window_view.rs` de `crates/dayana-ui` (+71 −11).

**Estado:** en `main`. G1 y G2 ✅. G3 en el PC pendiente (ver `ENELPC.md`, sección «AR-10d y AR-20 · Ajustes»).

**Quién lo construyó:** `gan-generator`.

## Qué se construyó y por qué

- AR-10d: el aviso de Ajustes sale junto a los botones y «Añadir» apagado explica por qué.
- AR-20: un proveedor sin modelo ya no se guarda en silencio; se dice qué falta y se marca la fila.

## Cambios

- `view/settings.rs`:
  - `add_tooltip(rows)`: «Como mucho 3 proveedores (uno principal y dos de respaldo)» si no se puede añadir; si se puede, ninguno.
  - `missing_model(&[&str])`: la primera fila sin modelo y «Escribe el modelo del proveedor N (por ejemplo, el id que da la página de modelos de NVIDIA)».
- `save.rs`: corta antes de `save_steps`, marca la fila con `error` y no guarda nada.
- `providers.rs`: quita el `error` al editar el modelo; pone el tooltip de «Añadir».
- `window/settings/mod.rs`: la barra de abajo pasa a horizontal, con el mensaje en `caption` a la izquierda de los botones.

## G2

- `security-reviewer` (también R, SF y PT): APTO solo con BAJO.
  - No hay pérdida de datos: corta antes de cualquier escritura.
  - No bloquea nada válido: `config.rs:637` ya rechazaba un modelo vacío.
- 2 BAJO, sin arreglar:
  - el mensaje sigue visible hasta el siguiente guardado;
  - el ejemplo nombra NVIDIA para cualquier tipo de proveedor.

## Pruebas y verificación

- 3 pruebas nuevas en `tests/window_view.rs`.
- G1 ×3 con gjs: 4 777 pruebas ×3, 0 fallos.

## Atajos y pendientes

- G3 en el PC pendiente.

## Cómo comprobarlo a mano

`ENELPC.md`, sección «AR-10d y AR-20 · Ajustes».
