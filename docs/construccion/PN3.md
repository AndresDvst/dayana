# PN3 · La isla enseña el detalle entero y Aprobar se activa al llegar al final (RF-05.4, RF-05.11, RF-06.2)

**Fecha:** 2026-11-25 · **Fase:** petición nueva PN-3 (carril c4, isla) · **Requisitos:** RF-05.4, RF-05.11, RF-06.2, CC-13.7 y ADR-60 (`docs/arquitectura.md`). **Plan:** `docs/planes/peticiones-nuevas.md`, PN3. **Código:** `55aed0b`, `f7b1d33` y `9a4649f`, fusionados en `main` en `a03987f`. Sin cambios en `crates/`.

**Estado:** RED, GREEN y tres rondas de G2 ✅ en `main`; G1 de la isla ✅ en `main`. Comprobación C4 y G3 en el PC pendientes. Riesgo alto (RF-05): no se da por buena hasta la C4 y la G3.

**Quién lo construyó:** opencode (sesión `ses_deb950b2fffe5TLbDQ1s3frPR8`, modelo GLM 5.2), encargado por Claude (sesión aa, CLAUDE.md §12). Su revisión interna no contó como puerta; las puertas G1 y G2 las pasó Claude.

## Qué se construyó y por qué

Petición del usuario: en la tarjeta de aprobación de la isla, el detalle de lo que se va a aprobar (por ejemplo, un `fs write` con un diff largo) tenía que verse entero. Antes se recortaba y el «sí» se activaba sin haberlo leído. Ahora:

- **Detalle entero:** se muestra completo hasta `DETAIL_MAX` = 16 384 unidades UTF-16. Por encima, la aprobación no es posible y la tarjeta avisa.
- **Área de scroll de alto fijo:** un `St.ScrollView` de `max-height: 200px` (unas 10 líneas, CC-13.7), creado una vez en el constructor. Dentro, una `St.Label` que envuelve (`clutter_text.line_wrap`, `WORD_CHAR`, sin elipsis). Los botones no se mueven.
- **Aprobar solo al final:** el botón se activa únicamente cuando el usuario ha llegado al final del detalle (`seenAll(value, page, upper)`, con `page > 0`). El «sí» exige además el segundo de espera de R-38 y la aprobación viva: `answerFor` recibe `seenEnd === true` como 7.º argumento, el temporizador usa `yesArmed(...)` y `_answer` vuelve a comprobar `seenEnd` en ese momento.
- **Medición tras cada tarjeta:** `_measured` se invalida al cambiar de tarjeta. Tras `show()` siempre se programa un idle, y solo cuenta la medida si `measured(page_size, mapped)` (`page > 0 && mapped`). Con la isla plegada, espera a `notify::mapped`. Con el actor mapeado y `page_size` 0, reintenta 3 veces y después avisa «No se pudo medir el detalle: ábrela en la ventana».
- **Casos límite:** detalle vacío o en blanco: no aprobable, con el aviso «Sin detalle que revisar: ábrela en la ventana». `sudo` nunca es aprobable desde la isla. El botón «no» no mira `seenEnd`.
- **Accesibilidad:** el área tiene `accessible_name` «Detalle de la aprobación» y rol `Atk.Role.SCROLL_PANE`. Teclas ↑ ↓ RePág AvPág Inicio Fin. Orden de foco: detalle → Rechazar → Aprobar → «ver en la ventana».
- **Aviso de desplazamiento:** mientras no se llega al final, Aprobar queda apagado con `SCROLL_HINT` («Desplázate hasta el final para poder aprobar»), igual que en la ventana (`crates/dayana-ui/src/view.rs`).

## Archivos

- `extension/dayana@andresdvst.github.io/model.js`: `DETAIL_MAX`, `detailText`, `seenAll`, `measured`, `yesArmed`, `answerFor` y `SCROLL_HINT`.
- `extension/dayana@andresdvst.github.io/card.js`: el `St.ScrollView`, la `St.Label`, la medición, el foco y las teclas.
- `extension/dayana@andresdvst.github.io/island.js`: las llamadas a `answerFor` pasan `this._card?.seenEnd === true`.
- `extension/dayana@andresdvst.github.io/stylesheet.css`: `.dayana-card-scroll { max-height: 200px; }`.
- `extension/dayana@andresdvst.github.io/tests/model.test.js` y `tests/a11y.test.js`: pruebas nuevas y reescritas.

## Decisiones y desvíos

- **Caso «aprobable» con 200 líneas × 80 caracteres**, en vez de 200 × 300 que indicaba el plan: 200 × 300 pasa de 16 KiB y daría `approvable: false`. Con 200 × 80 el caso sigue probando un detalle largo que sí se puede aprobar.
- **Las pruebas de `card.js` son estáticas** (expresiones regulares sobre el código), porque en la VPS no hay `St`. La lógica pura está en `model.js` y se prueba con `gjs -m`.

## Pruebas y verificación

- **RED → GREEN de opencode** en cada ronda (`55aed0b`, `f7b1d33`, `9a4649f`).
- **G1 de Claude** en cada ronda y en `main` tras fusionar:
  - los 4 `gjs -m tests/*.test.js` en verde;
  - los 3 `grep` de seguridad vacíos;
  - ninguna prueba de Rust: el cambio no toca `crates/`.

## G2 de Claude (completa: GS, SEC, SF y PT), 3 rondas

- **Ronda 0 (`55aed0b`): NO APTO con 4 ALTO.**
  - Aprobar nunca se activaba con un detalle largo: `_armYes` fijaba `_yesWanted` con el `seenEnd` del momento (GS, SF y SEC).
  - `St.Label` con propiedades que no tiene: `line_wrap`, etc., iban a `clutter_text` (SEC).
  - `add_actor` retirado (GS).
  - Dos mutaciones que sobrevivían: la llamada de `_armYes` sin `seenEnd` y `seenAll` sin `page > 0` (PT).
  - MEDIO: medida heredada de la tarjeta anterior, accesibilidad del área, corte UTF-16, borde de `DETAIL_MAX`, detalle vacío, aviso de «no medible» y pruebas estáticas laxas.
- **Ronda 1 (`f7b1d33`): los 4 ALTO cerrados** (re-revisión de GS, SEC, SF y PT; PT repitió las mutaciones). Pero la nueva `_measured` abrió un ALTO (GS y SF): sin señal del `vadjustment` (misma medida o isla plegada) se quedaba en `false` y Aprobar inerte para siempre. MEDIO: aviso y `console.warn` falsos en cada tarjeta, y la guarda `_measured` sin prueba (PT).
- **Ronda 2 (`9a4649f`): cerrado.** Re-revisión de GS y SF: APTO. La medida se comprueba siempre tras mostrar la tarjeta y solo cuenta con alto real; con la isla plegada espera a `notify::mapped`.

## MEDIO justificado sin arreglar (GS y SF, ronda 2)

La medición confía en que el idle (`PRIORITY_DEFAULT_IDLE`) corra después del layout del frame, y Mutter no lo garantiza. Dos efectos posibles:

- **(a)** Con el `page_size` de la tarjeta anterior, `seenEnd` podría dar `true` unos milisegundos antes del primer `changed`. No se puede aprobar en ese lapso: Aprobar exige además el segundo de espera, y `_answer` relee `seenEnd` en vivo.
- **(b)** Los 3 reintentos pueden agotarse antes del layout y dar un aviso y un `warn` falsos, que se corrigen solos con el siguiente `changed`.

Falla cerrado en ambos casos. Se comprueba en la G3 del PC con una sesión anidada. Si se reproduce, se cambia el idle por `Meta.later_add(Meta.LaterType.BEFORE_REDRAW, …)` o se mide con `get_preferred_height`.

## BAJO sin arreglar

- Pruebas de `card.js` estáticas (ver arriba).
- `?? 0` redundante en `_measureTries`.
- `tooLong` cuenta unidades UTF-16: es más estricto con los emoji.

## Atajos (`shortcut:`) y pendientes

- Ninguno.
- Pendiente de G3 en el PC: la comprobación C4 (`St.ScrollView` en GNOME 48), que es obligatoria antes de dar PN3 por buena, y los 8 pasos de ENELPC.md.

## Cómo comprobarlo a mano

La comprobación C4 es obligatoria antes de dar PN3 por buena. Los pasos completos están en `ENELPC.md`, sección «PN3».

1. **C4:** en Looking Glass (`Alt+F2`, `lg`), `new St.ScrollView().vadjustment` debe dar un `St.Adjustment` con `value`, `page_size` y `upper`, y `new St.ScrollView().set_child` debe existir.
2. La isla arranca sin errores: `journalctl --user -b | grep -i dayana` tras `gnome-extensions disable/enable dayana@andresdvst.github.io` ×10.
3. Un `fs write` con un diff de 100 líneas: Aprobar apagado con «Desplázate hasta el final para poder aprobar». Bajando con la rueda, con ↓ y con Fin, se activa. Al subir, se apaga. Los botones no se mueven. Una aprobación nueva vuelve arriba.
4. Un detalle de una línea: Aprobar se activa solo al pasar el segundo, sin desplazar. La misma orden dos veces seguidas: se activa las dos veces.
5. Con la isla plegada cuando llega la aprobación: al desplegarla, Aprobar se activa.
6. Durante 3 y 4, `journalctl --user -f | grep dayana` no debe mostrar «no se pudo medir» (el MEDIO justificado). Si sale, anotarlo.
7. Orca lee «Detalle de la aprobación» y el texto.
8. RAM de gnome-shell, como en MB.5 (`docs/arquitectura.md`): ≤ +5 MB, y el reposo no cambia.
