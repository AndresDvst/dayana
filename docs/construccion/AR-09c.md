# AR-09c · Negrita y código en las respuestas de Dayana (RF-06.1)

**Fecha:** 2026-11-27 · **Requisitos:** RF-06.1 (decisión de Andrés P2: interpretar la negrita y el código) · **Riesgo:** medio.

**Código:** commit `d404581`, fusionado en `main` en `82e20d5`. Cambia `crates/dayana-ui/src/view/conversation.rs` (+101) y `crates/dayana-ui/src/window/turns.rs` (+19 −3).

**Estado:** en `main`. G1 y G2 ✅. G3 en el PC pendiente (ver `ENELPC.md`, sección «AR-09c · Negrita y código»).

**Quién lo construyó:** `gan-generator`.

## Qué se construyó y por qué

Las respuestas de Dayana mostraban los signos `**` y `` ` `` tal cual. Ahora la negrita y el código se ven con formato, sin los signos, y Orca ya no los lee.

## Cambios

- `markdown_markup(raw)` en `conversation.rs`:
  - escapa todo con `glib::markup_escape_text`;
  - después, línea a línea, convierte `` `x` `` en `<tt>` (sin interpretar lo que hay dentro) y `**x**` en `<b>` (de forma recursiva);
  - un signo sin pareja o una pareja vacía se quedan tal cual.
- `turns.rs`, solo en las burbujas de Dayana: `set_markup` si `pango::parse_markup` lo acepta; si no, texto plano y aviso con `eprintln!` (`dayana-ui` no usa `tracing`).
- 7 pruebas.

## G2

- `security-reviewer` (también R, SF y PT): APTO, solo con BAJO.
  - No se puede colar ninguna etiqueta salvo `<b>` y `<tt>`; `<a href>`, `<span>` y las entidades salen literales.
  - Las etiquetas siempre quedan balanceadas.
  - Las burbujas del usuario y el Historial siguen en texto plano.
  - Las mutaciones (quitar el escape, invertir el orden, interpretar `**` dentro de `` ` ``) hacen fallar las pruebas.
- BAJO, sin arreglar: la negrita puede imitar un aviso, pero no una tarjeta.

## Pruebas y verificación

- G1 ×3 con gjs: 4 771 pruebas ×3, 0 fallos.

## Atajos y pendientes

- G3 en el PC pendiente.

## Cómo comprobarlo a mano

`ENELPC.md`, sección «AR-09c · Negrita y código».
