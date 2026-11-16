# fix-calendar-flaky · Pruebas de red sin carreras (solo pruebas)

**Fecha:** 2026-11-16 · **Tipo:** arreglo de pruebas, sin cambios de producción · **Requisitos:** CC-03 (pruebas deterministas) · **Commits:** `8bf77d6` y `a67b56e` en la rama `fix-calendar-flaky` (worktree `.worktrees/fix-calendar-flaky`).

**Estado:** G2 (R, SF y PT) APTO, sin ALTO. El MEDIO de SF arreglado. **G1 ×3 pendiente al fusionar en `main`.**

## Qué se arregló y por qué

Dos pruebas de `calendar_tests.rs` fallaban a veces con la VPS cargada. El patrón «ligar `127.0.0.1:0`, anotar el puerto y soltarlo» para simular «nadie escucha» dejaba el puerto libre: otra prueba en paralelo (o un proceso ajeno) podía ligarlo para su servidor y robar peticiones. El reloj pausado de tokio no tenía relación.

- **`test_net::closed_port()`** (`crates/dayana/src/test_net.rs`, solo `#[cfg(test)]`): un `TcpSocket` ligado sin `listen` ni `SO_REUSEADDR`, guardado en un `OnceLock` de por vida. Conectar da «conexión rehusada» al momento, y ningún `bind` puede quitarle el puerto.
- **Usado en** `calendar_tests.rs`, `gmail_tests.rs`, `google_tests.rs`, `dbus_mpc_tests.rs` y `tools/desktop/youtube.rs`. El ayudante de YouTube pasa a `closed_base_url()`.
- **Prueba de «nadie escucha»** (`nothing_is_listening_is_an_error_without_the_url_or_the_secrets`): ahora exige `GoogleError::Network(MSG_CONNECT)`, y no solo «algún error».

## Verificación

- Antes, con carga: 2 fallos de 50 (reproducido).
- Después: 0 fallos de 20 seguidas; 0 de 90 con carga; 0 de 1 445 ejecuciones de las dos pruebas solas.
- `cargo fmt --all -- --check` y `cargo clippy --all-targets --all-features -- -D warnings`: ✅.
- La prueba de carga subió la VPS a unos 37 de carga durante unos minutos. Se avisó a las otras sesiones.

## Hallazgos de la revisión

- **MEDIO (SF):** la prueba de «nadie escucha» no comprobaba la variante del error. **Arreglado** en `a67b56e`.
- **BAJO, sin hacer:** `closed_port` es solo IPv4. `test_net` no tiene prueba propia.

## Pendiente

- **La prueba de la caché** (`the_cache_edge_is_sixty_seconds_before_expiry`) no se toca porque era la **víctima**, no la causa: su servidor (`serve()`, `bind(0)`) podía recibir el puerto que otra prueba acababa de soltar como «nadie escucha», y esa otra prueba se llevaba la respuesta con `TOKEN_A`, así que la caché veía `TOKEN_B`. Al quitar los puertos soltados, deja de pasar: con carga, 0 fallos de 1 445 de las dos pruebas solas. El reloj pausado no influye (sin temporizadores pendientes en el cliente y la caducidad se calcula tras la respuesta).
- G1 ×3 al fusionar en `main`.

## Añadido: título vacío en Calendar (BAJO de SF, aviso de c4)

- `calendar.rs::clean_title` recibe `Option<&str>` y, si tras `sanitize_line` no queda nada visible (`""`, solo invisibles como U+200B o solo espacios), devuelve «(sin título)». Antes solo se aplicaba con `None`. Prueba `a_title_with_nothing_visible_is_untitled`; `calendar` 99/99. Es el único cambio de producción de esta rama. El mismo caso en `Meeting::new` (`dbus_api.rs`) lo arregla c4.
