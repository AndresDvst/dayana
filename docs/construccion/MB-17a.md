# MB-17a · Ventana: tema, barra lateral y personaje (ADR-47 §1–3)

**Fecha:** 2026-11-16 · **Fase:** Mejoras PC, carril 3 (`proyecto-dayana-c4`) · **Riesgo:** bajo · **Plan:** `docs/planes/mejoras-pc-plan.md`, «MB-17a». **Requisitos:** RF-06.1, RF-06.4, RF-06.8 y CC-11.2; ADR-47 §1–3. **Rama:** `mb-17a` (worktree `.worktrees/MB-17a`). Commits: `14dd06b` (RED), `75f6038` (GREEN) y `f49a840` (arreglos de la G2). La fusión en `main` la hace el orquestador.

**Estado:** terminada en la rama. G1 pasada y G2 cerrada sin ALTO abierto. **G3 en el PC pendiente** (ver «Cómo comprobarlo a mano»).

## Qué se construyó y por qué

- **Ventana GTK4 con el tema del boceto** (`docs/mockup/rediseno-2026-11-15/Ventana.dc.html`: oscuro y violeta `#A78BFA`). El CSS se carga solo sin Contraste alto, con `css_transition` pura (RF-06.1, RF-06.4).
- **Barra lateral de 6 páginas:** Conversación, Historial, Notas, Avisos, Registro y Ajustes. Avisos lleva un marcador hasta MB-17b.
- **Cabecera** con el personaje, «Dayana» y el estado. **Pie** con «Usando <proveedor> · <modelo>» (`provider_line`) y el botón Silenciar (`mute_label`, `Order::SetMuted`, `Event::Muted`), con un plazo de 10 s (RF-06.8).
- **Personaje en dos `gtk::Picture` superpuestas:** la base (cuerpo y ojos) y los acentos (capas `-symbolic`: arcos, puntos, insignia y z). Solo los acentos llevan `dayana-loop`, y solo en escucha, pensando y hablando. Al hablar laten solo los arcos (CC-11.2).
- **Color** solo desde la tabla fija `STATE_COLORS` (`tint_svg` y `compose_layers`).
- **Lógica pura** en `dayana-ui/src/view/sidebar.rs`. Los casos compartidos con la isla están en `extension/dayana@andresdvst.github.io/tests/provider_cases.tsv` y `pose_cases.tsv`; los leen `model.test.js` y `window_view.rs`. Se usa TSV para no añadir una dependencia JSON.
- **Cambios en MB-13:** los `body*.svg` pasan de `<circle>` a `<path>` (el mismo círculo; `body-outline` empieza en otro punto). `model.test.js` deja fuera los avatares, que se validan aparte.
- **Avatares nuevos:** `avatar.svg` y `avatar-alert.svg` en `extension/dayana@andresdvst.github.io/character/`.
- **Se descarta:** fuentes propias, un acento elegible y emociones en la ventana.

## Archivos

- `crates/dayana-ui/src/view.rs`: reglas puras (clase por estado, «Usando …», etiqueta de Silenciar).
- `crates/dayana-ui/src/view/sidebar.rs`: nuevo, lógica de la barra lateral.
- `crates/dayana-ui/src/window/mod.rs`, `dbus.rs`, `character.rs` (nuevo) y `style.css` (nuevo).
- `crates/dayana-ui/tests/window_view.rs`: pruebas.
- `extension/dayana@andresdvst.github.io/character/`: `avatar.svg` y `avatar-alert.svg` (nuevos), `body.svg`, `body-dim.svg` y `body-outline.svg` (cambiados, MB-13).
- `extension/dayana@andresdvst.github.io/tests/`: `model.test.js`, `pose_cases.tsv` y `provider_cases.tsv`.

## Pruebas y verificación

- **G1:** `cargo fmt --all -- --check` y `cargo clippy --all-targets --all-features -- -D warnings`, sin avisos. `reqwest` ausente en `cargo tree -p dayana-ui`. `cargo test --workspace`: 3 459 pasan y 0 fallan. La isla pasa con `gjs`.
- **G2 (R, GS, SF y PT):** GS aprobó los cambios de la isla.

## Hallazgos de la revisión y cómo se resolvieron

**ALTO (3), cerrados y re-revisados:**
- El bucle hacía latir todo el personaje (CC-11.2): se separó en dos capas (R y PT).
- El fallo de Silenciar solo se veía en Conversación: un `ToastOverlay` en toda la ventana, y el botón queda desactivado mientras espera (SF).
- `provider_line` y las posturas no estaban atadas a la isla: casos compartidos (PT).

**MEDIO, arreglados:**
- «Sin proveedores» un instante: ahora se emite `Event::Relinking`.
- Un plazo agotado dice «no se confirmó».
- Una textura que falla se avisa una sola vez.
- `parsing_error` del CSS sale como `warn`.
- La excepción de los avatares, validada.
- `css_transition` pura.

**MEDIO, justificado a la G3:** el cableado GTK de Contraste alto solo se puede comprobar con pantalla.

**BAJO, arreglados:** `is_muted` se lee de `WireState`, y `load_theme` se carga una vez por proceso.

## Atajos (`shortcut:`) y pendientes

- `crates/dayana-ui/src/window/character.rs:19` (`RASTER = 112`): textura fija de 112 px, que se ve borrosa con escala 3 o más. Mejorar leyendo `scale_factor` cuando haga falta.
- `crates/dayana-ui/src/window/mod.rs:312`: marcador de Avisos hasta MB-17b.
- `crates/dayana-ui/src/view.rs:238`: 8 parámetros en una función; agrupar si crece otro.
- **Pendiente:** la G3 en el PC (ver abajo).

## Cómo comprobarlo a mano

**G3 en el PC, pendiente:**
1. Comparar la ventana con `docs/mockup/rediseno-2026-11-15/Ventana.dc.html`, lado a lado.
2. Contraste alto quita y repone el CSS sin reabrir la ventana.
3. Orca lee el estado y el botón Silenciar.
4. El personaje solo se mueve en escucha, pensando y hablando. Al hablar, solo laten los arcos.
5. Con las animaciones apagadas, el personaje queda quieto.
6. La CPU al minimizar en Wayland.
7. `from_bytes` lee el SVG con el cargador de Debian 13.
8. La base y los acentos salen alineados.
9. El fallo de Silenciar se ve desde otra página.
