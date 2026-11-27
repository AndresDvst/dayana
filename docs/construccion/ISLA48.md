# ISLA48 · La isla no arrancaba en GNOME Shell 48 (RF-06.2, RF-05.4)

**Fecha:** 2026-11-27 · **Requisitos:** RF-06.2 y RF-05.4 (la barrera no cambia) · **Riesgo:** alto (G2 completa).

**Código:** rama `isla48`, worktree `.worktrees/ISLA48`, sobre `main` en `1cc131e`. Cambia la extensión de la isla, sin Rust.

**Estado:** G1 y G2 ✅ (2 rondas). G3 en el PC pendiente (ver `ENELPC.md`, PN3).

**Quién lo construyó:** `gan-generator`, en 2 rondas.

## Qué se construyó y por qué

Un CRÍTICO de la G3 en el PC: la isla no arrancaba en GNOME Shell 48 (Wayland). La extensión salía `ACTIVE` pero no se veía, y `journalctl` decía «Dayana: no se pudo activar la isla: Object is of type St.Label - cannot convert to StScrollable». La causa estaba en `card.js:61`, `this._scroll.set_child(this._detailLabel)`, de PN3 (ADR-60): el hijo de un `St.ScrollView` tiene que ser desplazable (`St.BoxLayout` o `St.Viewport`), no una `St.Label`.

**Por qué las pruebas no lo vieron:** en la VPS no hay typelibs de St, Clutter ni Meta, así que las pruebas `gjs` son puras y no crean widgets.

## Archivos creados o cambiados

- `extension/dayana@andresdvst.github.io/card.js`: la etiqueta, con `x_expand: true`, va dentro de un `St.BoxLayout` (`dayana-card-scroll-box`, orientación vertical), y esa caja es la que recibe `set_child`.
- `extension.js`: el `catch` de `enable()` escribe el mensaje y el stack, y relanza (`throw e`). GNOME marca la extensión en ERROR en vez de dejarla en ACTIVE sin isla.
- `tests/a11y.test.js:161`: exigía al pie de la letra la línea rota; se actualiza.
- `tests/st_api.test.js` (nuevo): prueba estática.
  - Lista los `*.js` con Gio; exige al menos un `new St.ScrollView` y algún `set_child` o `add_child` comprobado.
  - El hijo de un ScrollView solo puede venir de `new St.BoxLayout` o `new St.Viewport`.
  - Prohíbe `add_actor(`, `Clutter.Color` y `Clutter.Image`.
  - Comprueba que el `catch` de `enable()` relanza.
- `ENELPC.md` (PN3) y `docs/planes/tablero.md` (fila ISLA48).

## Decisiones

Se comprobó en el código fuente de GNOME Shell 48.0 (`src/st/st-scroll-view.c`): `vadjustment` es una propiedad de solo lectura del ScrollView (879-882) y `set_child` se la pasa al hijo con `st_scrollable_set_adjustments` (962); el hijo tiene que ser `ST_IS_SCROLLABLE` (1097); `St.BoxLayout` hereda de `ST_TYPE_VIEWPORT` (`st-box-layout.c:75`); `vertical` lleva `G_PARAM_DEPRECATED` (200-202). Con esto se descartó el segundo «CRÍTICO» de la auditoría de gnome-shell (que `St.ScrollView` no tuviera `vadjustment`).

## Pruebas y verificación

- G1: `gjs -m tests/*.test.js`, las 5 pruebas pasan (a11y, character, model, shared y st_api). No toca Rust.
- RED comprobado por el orquestador:
  - con el `card.js` de `main`: «FALLA: card.js: this._scroll.set_child(this._detailLabel) con St.Label; hace falta St.BoxLayout o St.Viewport»;
  - con el `extension.js` de `main`: «FALLA: extension.js: el catch de enable() no vuelve a lanzar el error».

## Hallazgos de la revisión

**Ronda 1**
- `gnome-shell-reviewer` (auditoría de toda la extensión): CRÍTICO 1 (`set_child`) cerrado; CRÍTICO 2 (`vadjustment`) falso según el código fuente; MEDIO (el `catch` que traga el error) cerrado. El resto se usa bien en 48 (`global.compositor.get_laters`, `addChrome`, `ease`…); no hay `add_actor`, `Clutter.Color`, `Clutter.Image` ni `Meta.get_window_actors`.
- `security-reviewer`: APTO. RF-05.4 se mantiene: `seenEnd` lee el mismo `vadjustment` y el «sí» pasa por `answerFor`; un `sudo` sigue sin botones. Deja un MEDIO que solo se comprueba en el PC: con un detalle largo, Aprobar debe estar apagado al abrir y el texto no debe cortarse por la derecha.
- `silent-failure-hunter`: ALTO, el `catch` de `enable()` se tragaba el error; MEDIO, el registro iba sin stack; MEDIO, la prueba daba falsos verdes.
- `pr-test-analyzer`: 3 MEDIO de falso verde (cero ScrollView, un argumento que no es un identificador, mapa sin ámbitos) y BAJO (lista fija de archivos, estilo). Todo arreglado.

**Ronda 2 (re-revisión):** SF cierra el ALTO y los MEDIO; gnome-shell cierra los CRÍTICO, «APROBADO CON CAMBIOS». Queda un MEDIO: comprobar en el PC la maqueta (envuelto, `max-height` de 200 px, `seenEnd` medido con la caja). Se justifica porque en la VPS no hay St; está en `ENELPC.md`, PN3, pasos 2, 3 y 6. Si falla, falla del lado seguro: Aprobar no se enciende y avisa «No se pudo medir».

## Atajos y pendientes

- `shortcut:` en `st_api.test.js`: el mapa por nombre de variable no tiene ámbitos; mejorarlo si dos funciones reutilizan el nombre.
- BAJO aceptados:
  - quedan 5 `vertical: true` (`island.js:102`, `128` y `155`; `card.js:35` y `67`), solo obsoletos, sin cambiar ahora;
  - la prueba usa expresiones regulares: solo ve llamadas de una línea y la sangría del `catch`;
  - `island.js:92` registra solo `e2.message`.
- G3 en el PC pendiente.

## Cómo comprobarlo a mano

En el PC: cerrar sesión y volver a entrar; `journalctl --user -b | grep -i dayana` no debe mostrar «no se pudo activar la isla»; `gnome-extensions info dayana@andresdvst.github.io` debe dar `State: ACTIVE`; luego, los pasos de PN3 en `ENELPC.md` (el texto largo envuelve).
