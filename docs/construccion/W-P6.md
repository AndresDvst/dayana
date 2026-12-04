# W-P6 · Icono de la carita en Linux

**Fecha:** 2026-12-04 · **Issue:** #6 · **Plan:** `docs/planes/fase-W.md` (W-P6) · **Requisitos:** PN-6, RF-06.10 · ADR-74 · **Riesgo:** bajo.

**Estado:** G1 y G2 ✅ (0 CRÍTICO, 0 ALTO; 1 MEDIO arreglado y 1 justificado). G3 pendiente: `needs real test` en Linux con GNOME.

**Quién lo construyó:** subagentes (`code-explorer`, `tdd-guide` para las pruebas RED, `gan-generator` para la implementación y los arreglos), orquestados por la sesión empleada E3.

## Qué se construyó y por qué

El icono de Dayana en Linux pasa de un micrófono a la carita: en el selector Ctrl+Alt+Tab de la isla y en el `.desktop` de la ventana (PN-6, RF-06.10, ADR-74). Los botones «Silenciar» y «Dictar» siguen con su micrófono.

## Archivos

- Nuevo: `data/icons/dayana.svg`, con los mismos `<path>` que `extension/dayana@andresdvst.github.io/character/avatar.svg` (el cuerpo y los dos ojos, sin boca) y `viewBox="10 12 80 80"`.
- `extension/dayana@andresdvst.github.io/island.js`: `const APP_ICON = 'io.github.andresdvst.Dayana'` y `addGroup` lo usa.
- `data/io.github.andresdvst.Dayana.Window.desktop`: `Icon=io.github.andresdvst.Dayana`.
- `extension/dayana@andresdvst.github.io/tests/model.test.js`: bloque «W-P6».
- Solo comentarios: `model.js` (`MOODS`), las cabeceras de los 10 `.tsv` de `tests/` y un doc-comment de `crates/dayana-common/src/lib.rs` (la ruta de `untyped_notice.tsv`).
- Documentación: `docs/planes/fase-W.md` y `docs/arquitectura.md` (la mención del icono en el apartado del teclado).

## Decisiones

1. **Nombre del tema, no ruta.** En el código de GNOME Shell 48 (`js/ui/ctrlAltTab.js:30-45` y `:178-183`), `addGroup` guarda el icono como `iconName` y lo pinta con `St.Icon({icon_name})`, y `Params.parse` no admite claves extra. Por eso hace falta un nombre del tema.
2. **El nombre es `io.github.andresdvst.Dayana`**, el mismo id que el AUMID de Windows.
3. **Lo instala el instalador de Linux** (F6-U03b, #60): copia el SVG a `hicolor/scalable/apps/`, lanza `gtk-update-icon-cache` y `--uninstall` lo quita. Está anotado en `fase-6.md` y en el #60. Durante el desarrollo ningún agente lo instala (CLAUDE.md §3.7).

## Pruebas y verificación

Bloque «W-P6» de `tests/model.test.js`: el SVG existe, tiene `viewBox` `10 12 80 80` y carga con `GdkPixbuf` a 16, 32 y 256 px; sus `<path>` son los de `avatar.svg`; `APP_ICON` vale el nombre y lo usa `addGroup`; no queda el micrófono en `addGroup`; `Icon=` del `.desktop` es `APP_ICON`. El RED falló por las 5 razones esperadas.

G1, con `main` en `92d3259` (repetida tras traerlo; antes, sobre `8c8c0b6`, 4 828 pasadas):

- `cargo fmt --all -- --check`: OK.
- `cargo clippy --all-targets --all-features -- -D warnings`: sin avisos.
- `cargo deny check`: OK.
- `cargo test --workspace`: **4 842 pasadas, 0 fallos**.
- `grep -rn "allow(unsafe_code)" crates`: solo las excepciones previstas.
- `gjs` de la isla (bucle `for t in tests/*.test.js`): las cinco líneas «todo bien».

## Hallazgos de la revisión (G2: `gnome-shell-reviewer`, `silent-failure-hunter`, `pr-test-analyzer`)

Ningún CRÍTICO ni ALTO.

- **MEDIO (GSR), arreglado:** la cabecera de `untyped_notice.tsv` decía que «solo» una prueba de Rust lo leía. Ahora nombra las dos que lo leen.
- **BAJO (GSR), arreglados:** la ruta inexistente en el doc-comment de `lib.rs`, y las cabeceras de más de 120 caracteres, que se partieron (todos los lectores saltan cualquier línea con `#`).
- **MEDIO (SFH), justificado en el plan:** hasta que el instalador copie el icono, Ctrl+Alt+Tab y el lanzador muestran un icono genérico, sin aviso. Antes salía el micrófono.
- **BAJO (PTA y SFH), sin cambio:** la prueba no comprueba que el tema resuelva el nombre (depende del instalador); la carga solo mira el ancho (la igualdad de `<path>` lo cubre); solo se lee el primer `Icon=` (no hay `[Desktop Action]`).
- **Además**, BAJOS de la G2 de W-06a (GSR) arreglados aquí: los comentarios de `model.js` y de los `.tsv` que citaban `dayana-ui` como fuente.

## Atajos y pendientes

- Atajos (`shortcut:`): ninguno.
- Pendiente: la G3 en Linux con GNOME y el paso del instalador (F6-U03b, #60).

## Cómo comprobarlo a mano

- Desde `extension/dayana@andresdvst.github.io/`: `( for t in tests/*.test.js; do gjs -m "$t" || exit 1; done )`, y comprobar las cinco líneas «todo bien».
- En GNOME, solo en el equipo de prueba y con permiso del mantenedor: copiar `data/icons/dayana.svg` a `~/.local/share/icons/hicolor/scalable/apps/io.github.andresdvst.Dayana.svg`, reiniciar la extensión y pulsar Ctrl+Alt+Tab. Debe verse la carita (isla y, en el lanzador o el dock, la ventana), y los botones de silenciar y dictar siguen con el micrófono.
