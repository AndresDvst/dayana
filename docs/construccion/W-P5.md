# W-P5 · Color de acento (PN-5)

**Fecha:** 2026-12-04 · **Issue:** #5 · **Plan:** `docs/planes/fase-W.md` (W-P5) · **Requisitos:** PN-5, RF-06.9, RF-06.4, RF-05, D-60, ADR-74 (`docs/arquitectura-windows.md`) · **Riesgo de la unidad:** medio.

**Estado:** G1 y G2 ✅ en las tres tandas; G1 final con `main` fusionado ✅ (6a15b44: 4926 superadas, 0 fallidas, 17 ignoradas). `needs real test` (G3 en Linux con GNOME 48).

## Qué se construyó y por qué

El usuario elige un color de acento que tiñe la ventana, el personaje y la isla (RF-06.9). Opciones: «Del sistema», Violeta, Azul, Verde, Naranja y Rosa. Con Contraste alto (RF-06.4, D-60) se ignora el acento y se usan los colores del sistema. La tarjeta «Aprobar» (RF-05) no cambia nunca de color. Se hizo en tres tandas, cada una con su commit:

1. **`0e91243` · común y demonio.**
   - `dayana_common::accent`: `Rgb`, `contrast` (WCAG 2), `accent_for` (sube hasta 4,5:1 mezclando hacia blanco o negro en pasos del 5 %) y `Accent { System, Color }`.
   - Valor por defecto según la plataforma: `#A78BFA` en Linux y `system` en Windows.
   - `[ui] accent` es tolerante: un texto inválido da el valor por defecto con un aviso que no cita el valor.
   - Al guardar queda una sola cabecera `[ui]`, y con el archivo ilegible cada clave se rescata por separado.
   - `ConfigDraft.ui` pasa a llamarse `island_position` y gana `accent`.
   - Propiedad D-Bus `Accent`, de solo lectura.
   - Tabla compartida `accent_cases.tsv`.
   - De paso arregla la prueba de texto de W-P8 en `main.rs`, que siempre pasaba (#23).
2. **Fusión de `main` (`565a815`)**, con un solo conflicto, en los `use` de `config.rs`.
3. **`eadf7aa` · ventana GTK y Ajustes.**
   - `Event::Accent(Accent)`, validado al leer.
   - Un segundo `CssProvider` (`accent_css`, prioridad APPLICATION + 1).
   - `accent_to_apply` da «sin acento» con Contraste alto o con el violeta de serie, así `style.css` queda tal cual (texto de acento `#C4B5FD`).
   - «Del sistema» sigue en vivo el acento de GNOME (`accent_color_rgba` de libadwaita; sin soporte, violeta).
   - El personaje se tiñe con el acento (`character_color`; `tint_svg` admite cualquier `#RRGGBB` y nada más).
   - Ajustes: fila «Color de acento» en el grupo «Apariencia» (antes «Isla»), con el subtítulo «Con Contraste alto se usan los colores del sistema». `accent_choice` y `accent_to_save`.
   - «Aprobar» no cambia: una prueba comprueba que el CSS generado no toca sus variables.
4. **`479cee1` · la isla.**
   - `daemon.js` lee `Accent`. `island.js` lee `accent-color` y `high-contrast` de GNOME con `Gio.Settings`, solo si el esquema y la clave existen, y las desconecta en `disable()`.
   - `model.js`: `accentFor`, `accentToApply`, `GNOME_ACCENTS`, `glowStyle`.
   - El personaje y su brillo siguen el acento; cambiarlo no corta una emoción. Un valor desconocido conserva el anterior y avisa sin citarlo, otra vez si cambia.
   - Paridad Rust/isla con tres tablas: `accent_cases.tsv`, `accent_apply_cases.tsv` (12 filas) y `gnome_accents.tsv` (9 filas).

Después hubo una segunda fusión de `main` (W-04a #63, #65 y otros), sin conflictos.

## Archivos

Solo lo propio de la unidad (el resto del diff contra `8c8c0b6` viene de `main`).

- **`dayana-common`:** `src/accent.rs` (nuevo), `config.rs`, `dbus_api.rs`, `lib.rs`; pruebas `tests/accent.rs` (nuevo), `settings_write.rs`, `alerts_config.rs`.
- **`dayana`:** `daemon.rs`, `main.rs`, `platform/linux/dbus.rs`, `platform/linux/dbus_accent_tests.rs` (nuevo), `dbus_f5_tests.rs`, `tests/alerts.rs`.
- **`dayana-ui`:**
  - Nuevos: `view/accent.rs`, `window/accent.rs`.
  - Cambiados: `view.rs`, `view/settings.rs`, `view/sidebar.rs`, `window/character.rs`, `window/dbus.rs`, `window/mod.rs`, `window/settings/{alerts,mod,save}.rs`.
  - Pruebas: `tests/accent_view.rs`, `settings_accent_wiring.rs` (nuevos), `settings_apps_unreadable.rs`, `settings_island_position.rs`, `window_view.rs`.
- **Extensión (`extension/dayana@andresdvst.github.io/`):** `character.js`, `daemon.js`, `island.js`, `model.js`; pruebas `tests/accent.test.js` (nuevo), `accent_cases.tsv`, `accent_apply_cases.tsv` y `gnome_accents.tsv` (nuevos).

## Decisiones y desvíos respecto al plan

- El acento se aplica con un segundo `CssProvider` encima de `style.css`, en vez de reescribir `style.css`: con el violeta de serie la ventana queda idéntica a la de antes.
- Con Contraste alto el acento se ignora (D-60), también para el personaje.
- La isla lee el acento de GNOME directamente con `Gio.Settings`, solo si existe el esquema y la clave, para no fallar en versiones sin acento.
- El aviso por un valor desconocido nunca cita el valor (regla del proyecto).
- La prueba de la paleta contra libadwaita lleva `#[ignore]`, porque necesita pantalla.

## Pruebas y verificación

- Tanda 1: 4 853 superadas, 0 fallidas. Tanda 2: 4 902 superadas, 0 fallidas.
- En cada tanda: `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo deny check`, `grep -rn "allow(unsafe_code)" crates` y gjs, en verde.
- **gjs: ahora salen seis líneas «todo bien» y no cinco** (se suma `accent.test.js`). CLAUDE.md §7 dice «cinco»: la orquestadora debe actualizarlo.
- `cargo test -p dayana-ui --test accent_view -- --include-ignored` (paridad de la paleta con libadwaita) queda para la G3 de Linux, con pantalla.
- G1 final, con `main` fusionado (6a15b44): `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo deny check` y `unsafe` en orden; `cargo test --workspace` con 4926 superadas, 0 fallidas y 17 ignoradas (una más: la paridad de la paleta con libadwaita, que necesita pantalla); gjs con seis «todo bien».
- Windows con Wine (`CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine cargo test --target x86_64-pc-windows-gnu --target-dir target/win -p dayana-common --test accent --lib`): 11 + 107 superadas, 0 fallidas; el valor por defecto en Windows es `system`.

## Hallazgos de la revisión (G2)

**Tanda 1 (RR, SFH, PTA, TDA, SEC y GSR):** ningún ALTO.
- MEDIOS arreglados: rescate de `[ui]` clave a clave (SEC y SFH), `platform_default` probado en las dos ramas (TDA) y pruebas de guardado (PTA).
- BAJOS arreglados: el cambio de nombre, el caso de empate en la tabla y la comprobación del aviso con el valor vacío.

**Tanda 2 (RR, SFH, PTA, TDA y SEC):**
- 1 ALTO de PTA, cerrado en la re-revisión: faltaba probar que el alto contraste ignora el acento. Se arregló con `accent_to_apply`.
- MEDIOS arreglados:
  - el personaje con Contraste alto (SEC, SFH y RR);
  - `Event::Accent` validado (TDA);
  - el aviso de `AccentFailed` (SFH);
  - la prueba de «Aprobar», `accent_choice` y que las pruebas de texto no se satisfagan con un comentario (PTA);
  - conservar `#C4B5FD` con el violeta (RR).

**Tanda 3 (GSR, PTA, SFH y SEC):**
- 1 ALTO de PTA, cerrado en la re-revisión: no había tabla compartida para `accentToApply`. Se arregló con `accent_apply_cases.tsv`.
- MEDIOS arreglados:
  - la paleta de GNOME con su tabla (PTA);
  - la emoción que se cortaba al cambiar el acento (GSR y PTA, comprobado por la orquestadora en `character.js`);
  - la caché de iconos, que ahora se vacía (SEC);
  - el texto del aviso (SFH), sin citar el valor.
- MEDIO justificado: «Aprobar» solo está protegido por el CSS (PTA). El acento llega solo por `Character.setAccent` y no toca la tarjeta, y `a11y.test.js` fija su contraste de 7:1.

## Atajos y pendientes

- `shortcut:` la propiedad `Accent` no emite `PropertiesChanged`, porque `ReloadConfig` hace `exec` (`crates/dayana/src/platform/linux/dbus.rs`). Si algún día se recarga sin `exec`, hay que emitir la señal.
- `shortcut:` las dos pruebas de texto de `main.rs` no construyen `Service`, porque eso necesita el bus.
- `shortcut:` en Ajustes, un `#RRGGBB` escrito a mano no tiene fila «Personalizado» y se conserva al guardar (`crates/dayana-ui/src/window/settings/alerts.rs`).

## Cómo comprobarlo a mano (G3 en Linux con GNOME 48, `needs real test`)

1. Con el violeta de serie, la ventana se ve igual que antes.
2. Elegir Azul en Ajustes y guardar: cambian la ventana (losetas, burbuja, puntos, personaje) y la isla (personaje y brillo). «Aprobar» sigue violeta.
3. Elegir «Del sistema» y ejecutar `gsettings set org.gnome.desktop.interface accent-color 'red'`: cambian la ventana y la isla sin reiniciar.
4. `gsettings set org.gnome.desktop.a11y.interface high-contrast true`: las dos vuelven al violeta y a los colores del sistema. Al desactivarlo, vuelve el acento.
5. Poner `accent = "#112233"` a mano en `config.toml`, abrir Ajustes y guardar sin tocar: el archivo no cambia.
6. Cambiar el acento durante una emoción del personaje: no se corta.
7. `gnome-extensions disable` y `enable` varias veces, cambiando el acento: sin errores en `journalctl`.
8. `cargo test -p dayana-ui --test accent_view -- --include-ignored` con pantalla (paridad de la paleta con libadwaita).
