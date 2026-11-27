# AR-09b · Cada herramienta usada sale como una línea con el icono de su app (RF-06.1, MA-01)

**Fecha:** 2026-11-27 · **Plan:** `docs/planes/arreglos-c4.md` (AR-09b y «Decisiones de Andrés», P1: el icono de la app y la acción exacta) · **Requisitos:** RF-06.1, MA-01 · **Riesgo:** medio (texto del modelo en la ventana).

**Código:** commits `67ebab2` (implementación) y `fe56d11` (ronda 1 de G2), fusionados en `main` en `4986e44`. Cambia `dayana-common/src/db/history.rs`, `dayana-ui/src/view/conversation.rs` y `turns.rs`.

**Estado:** en `main`. G1 y G2 ✅. G3 en el PC pendiente (ver `ENELPC.md`, sección «AR-09b · Líneas de herramientas»).

**Quién lo construyó:** `gan-generator` (implementación y ronda 1).

## Qué se construyó y por qué

Las llamadas a herramientas salían como burbujas con el nombre de la herramienta («gmail»). Ahora cada llamada es una línea discreta con el icono de su app y lo que se hizo, sin el contenido.

## Cambios

**`67ebab2`**
- El SQL de `history.rs` (macros `tool_arg!` y `tool_args!`) lee 13 argumentos de `tool_call` y **nunca** `body`, `content`, `command` ni `subject`.
- Tipo nuevo `ShownTool`.
- `tool_line` y `app_icon` en `view/conversation.rs`.
- `turns.rs` pinta una línea `caption dim-label` por llamada, con el icono decorativo, y sin burbuja vacía.

**`fe56d11` (ronda 1)**
- `tool_outcome!` (columna 19) cruza con el `tool_result` del mismo `call_id` y guarda `ShownTool.ok`: pasado si salió bien, «No llegó a …» si falló o se rechazó, «Pidió …» si no hubo resultado. La tabla `VERBS` pasa a infinitivo y la prueba `every_line_has_its_infinitive` la vigila.
- `url_host` deja solo `esquema://host`.
- `ShownTurn::tools()` pasa a método (se quita el campo duplicado).
- Guarda `->> '$.type' = 'tool_call'` en el SQL.
- Prueba de los 13 campos y de `target_name`.
- `bubble_visible`, como función pura.
- Argumentos entre «»; «40.0» sale como «40».

## G2

- `security-reviewer`: APTO, con 1 MEDIO: `open_url` enseñaba la URL entera.
- `rust-reviewer`: APTO, con 3 MEDIO: `tools` y `calls` duplicados, la guarda del SQL y las columnas mágicas.
- `pr-test-analyzer`: APTO, con 3 MEDIO. El más importante, M-3: la línea decía «Envió…» aunque la llamada hubiera fallado o se hubiera rechazado.
- Todos cerrados en la ronda 1. Mutaciones muertas.

## Pruebas y verificación

- G1 ×3: 4 758 pruebas ×3, 0 fallos.

## Atajos y pendientes

- `shortcut:` para un `call_id` repetido en el cruce con `tool_result`.
- G3 en el PC pendiente.

## Cómo comprobarlo a mano

`ENELPC.md`, sección «AR-09b · Líneas de herramientas».
