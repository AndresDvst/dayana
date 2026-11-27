# AR-10b · Cabeceras sin título y un solo título grande por página (RF-06.1)

**Fecha:** 2026-11-27 · **Requisitos:** RF-06.1 (también el punto 4 de AR-09) · **Riesgo:** bajo.

**Código:** commit `fdcf31b`, fusionado en `main` en `7078814`. Cambia solo `crates/dayana-ui/src/window/mod.rs` (+17 −3).

**Estado:** en `main`. G1 y G2 ✅. G3 en el PC pendiente (ver `ENELPC.md`, sección «AR-10b · Títulos de página»).

**Quién lo construyó:** `gan-generator`.

## Qué se construyó y por qué

Cada página mostraba su título dos veces o en la cabecera. Ahora las cabeceras no llevan título y cada página tiene un único título grande.

## Cambios

- Las dos `adw::HeaderBar` con `show_title(false)`.
- En `shell()`, cada página que no sea Conversación va en una caja con `text(title, &["title-1"])`, márgenes 28/32 y la página con `vexpand`.
- Conversación conserva su título (`conversation.rs:110`).
- `turn_list` no se tocó (ya tenía 12 de margen).

## G2

- `rust-reviewer` (también SF y PT): APTO. Comprobó que no hay títulos dobles ni perdidos, que la ventana mantiene `.title("Dayana")` y que el desplazamiento funciona.
- 3 BAJO, sin arreglar:
  - el margen del título (32) frente al del contenido (18) puede desentonar; se ve en la G3;
  - el título no es un encabezado accesible (en Conversación pasa igual desde antes);
  - la comparación con `"conversation"` es por texto.

## Pruebas y verificación

- G1 ×3 con gjs: 4 764 pruebas ×3, 0 fallos.

## Atajos y pendientes

- G3 en el PC pendiente. Si el margen del título no casa con el contenido, se ajusta.

## Cómo comprobarlo a mano

`ENELPC.md`, sección «AR-10b · Títulos de página».
