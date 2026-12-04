# W-P8 · Posición de la isla elegible en Ajustes (PN-8)

**Fecha:** 2026-12-04 · **Issue:** #23 · **Plan:** `docs/planes/fase-W.md` (W-P8) · **Requisitos:** PN-8, RF-06.12, ADR-76 (`docs/arquitectura-windows.md`), RF-05 · **Riesgo de la unidad:** bajo.

**Estado:** G1 y G2 ✅. `needs real test` (G3 en Linux).

## Qué se construyó y por qué

La posición de la isla se elige en Ajustes: arriba, derecha, abajo o izquierda. La isla siempre es horizontal, va centrada en el borde elegido y queda dentro del área de trabajo (margen de 8 px). Se hizo en tres tandas:

1. Parte común y extensión de GNOME Shell.
2. El demonio publica la propiedad D-Bus `IslandPosition`.
3. El selector de Ajustes en GTK.

## Archivos

- **`dayana-common`:**
  - `island.rs` (nuevo): `Rect`, `Size`, `Point`, `IslandPosition` e `island_origin`, en `i64` con saturación.
  - `config.rs`: `[ui] island_position`. Un texto desconocido es `top` con un aviso que no cita el valor; un tipo que no es texto sigue siendo error. `ConfigDraft.ui: Option`, y `None` conserva lo que hay.
  - `dbus_api.rs`: la propiedad en el proxy.
- **`dayana`:** `Loaded::island_position`, `Service::with_island_position` y `main.rs`. La propiedad es de solo lectura y fija durante la vida del demonio, porque `ReloadConfig` hace `exec`.
- **`dayana-ui`:** grupo «Isla» en la pestaña Avisos, `ISLAND_POSITIONS` e `island_position_to_save` (solo se escribe si el selector cambió). Tras guardar se relee del archivo.
- **Extensión:**
  - `model.js`: `islandOrigin`, `islandPlacement` y `nextIslandPosition`.
  - `island.js`: la píldora queda anclada al borde y el panel crece hacia dentro (encima de la píldora en `bottom`, con pivote abajo y pseudoclase `:bottom`). El actor entero se ajusta al área de trabajo, para que la tarjeta de aprobación de RF-05 no se salga nunca. Recoloca con `workareas-changed` y con `notify::width/height` por un `later` BEFORE_REDRAW, y conserva la posición si el demonio se reinicia.
  - `daemon.js`: la propiedad en el XML. `stylesheet.css`: reglas `:bottom`.
- **Tablas compartidas** en `extension/dayana@andresdvst.github.io/tests/`: `island_origin_cases.tsv` (29 casos) e `island_position_names.tsv`. Las leen Rust y gjs.
- **Pruebas nuevas:** `island_origin.rs`, `settings_island_position.rs`, `dbus_island_tests.rs`, y casos en `settings_write.rs`, `alerts.rs`, `model.test.js`, `shared.test.js` y `st_api.test.js`.

## Decisiones y desvíos respecto al plan

- Se ancla la píldora y no el actor entero. Con el actor entero la píldora saltaba al desplegar el panel en bottom, left y right, con riesgo de bucle de hover (ALTO de GSR).
- El selector va en la pestaña Avisos, sin quinta pestaña.
- `top` queda 8 px más bajo que antes (`workArea.y + 8` frente a `monitor.y + panel.height`).
- El doble `fake_daemon` no sirve la propiedad: la isla con `null` se queda donde está.
- `IslandPosition::parse` devuelve `Option`; la política «desconocido → top» vive solo en `config.rs`.

## Pruebas y verificación (G1 final, con `main` al día)

- `cargo fmt --all -- --check` OK.
- `cargo clippy --all-targets --all-features -- -D warnings` OK.
- `cargo test --workspace`: 4 815 superadas, 0 fallidas, 16 ignoradas.
- `cargo deny check` OK.
- `grep -rn "allow(unsafe_code)" crates`: solo las excepciones de siempre.
- gjs, desde `extension/dayana@andresdvst.github.io/`: las cinco líneas «todo bien».

## Hallazgos de la revisión (G2)

**Parte común y extensión (RR, SFH, PTA, GSR, TDA, SEC):**

- 2 ALTOS de GSR, cerrados en la re-revisión:
  - salto a `top` al reiniciarse el demonio: `nextIslandPosition` conserva la posición;
  - la píldora saltaba al desplegar: anclaje y panel hacia dentro.
- MEDIOS arreglados:
  - `parse -> Option`;
  - desbordes de `i32`;
  - más casos en la tabla (límites, origen negativo, área desplazada en y);
  - aviso único de la isla con un valor desconocido;
  - comentarios de `ConfigDraft`.

**Demonio (RR, SFH, PTA, SEC):** sin ALTOS.

- 2 MEDIOS de PTA arreglados: lectura también con `DayanaProxy` y prueba del cableado de `main.rs`.
- BAJOS: nombres literales, `Set` rechazado y el `shortcut:` del `PropertiesChanged`.

**Ajustes (RR, SFH, PTA, SEC, TDA):**

- 1 ALTO de PTA, cerrado en la re-revisión: la prueba copiaba la llamada de `save.rs`. Ahora hay `island_position_to_save` compartida y una prueba de texto de `save.rs`.
- MEDIOS arreglados: releer el selector tras guardar, quitar una conexión inútil a `refresh` y la nota del archivo ilegible.
- MEDIO justificado: la prueba de `save.rs` es de texto y no vería argumentos invertidos, porque `write_config` necesita GTK. Lo cubre la G3.

## Atajos y pendientes

- `crates/dayana/src/platform/linux/dbus.rs`: la propiedad no emite `PropertiesChanged`, porque `ReloadConfig` hace `exec`. Si algún día se recarga sin `exec`, hay que emitir la señal.
- Los demás `shortcut:` del diff ya existían antes de esta unidad.
- BAJOS estéticos de GSR sin tocar: esquinas en left/right y rebote de la animación en bottom.

## Cómo comprobarlo a mano (G3 en Linux, `needs real test`)

1. Ajustes → Avisos → «Isla»: elegir cada borde y Guardar. La isla se mueve.
2. Con el panel desplegado y una tarjeta de aprobación en bottom, left y right, no se sale del área ni hay parpadeo de hover.
3. Abrir con `[ui] island_position = "left"` muestra «Izquierda». Guardar sin tocar conserva `left`.
4. Volver a «Arriba» y guardar deja el archivo sin `[ui]`.
5. Con `config.toml` ilegible, muestra «Arriba» y Guardar sin tocar conserva el `[ui]` rescatado.
6. Mover un dock recoloca la isla (`workareas-changed`).
7. Reiniciar el demonio (Aplicar) no hace saltar la isla.
8. La isla aparece tras `enable()` (lección ISLA48).
9. Mirar las esquinas en left/right y el rebote de la animación en bottom.
