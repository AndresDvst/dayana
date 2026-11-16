# MB-17b · Página Avisos, contadores y datos de resumen (ADR-47 §2, §4 y §5)

**Fecha:** 2026-11-16 · **Fase:** Mejoras PC, carril 3 (`proyecto-dayana-f0`) · **Riesgo:** medio · **Plan:** `docs/planes/mejoras-pc-plan.md`, «MB-17b». **Requisitos:** RF-06.1 y RF-08.11; ADR-47 §2, §4 y §5; D-64 y D-65. **Rama:** `mb-17b` (worktree `.worktrees/MB-17b`). Commits: `45560ea` (RED), `f53bbfb` (GREEN) y `2f0e1c4` (arreglos de la G2). La fusión en `main` la hace el orquestador.

**Estado:** terminada en la rama. G1 pasada y G2 cerrada sin CRÍTICO ni ALTO abiertos. **G3 en el PC pendiente** (ver «Cómo comprobarlo a mano»).

## Qué se construyó y por qué

- **Página Avisos real en la ventana** (`window/alerts.rs`, vista pura en `view/alerts.rs`). Cada aviso tiene su punto de nivel; los `warn` llevan «Importante» en palabras (el color no basta, y con Contraste alto no hay CSS propio). El texto se muestra sin markup. Entendido tiene el nombre accesible «Entendido: <texto>» (Orca no confunde las filas) y manda `Order::Dismiss { id, epoch }` (RF-06.1).
- **Contadores en la barra lateral:** Notas y Avisos. El de Avisos se pone ámbar si hay algún `warn`. Sin leer, muestra «–», no «0» (RF-08.11).
- **Fila de resumen arriba de Conversación** (`window/summary.rs`): avisos sin leer y próximo recordatorio. La BD se lee en `gio::spawn_blocking`, en solo lectura. Cada lectura lleva un número, para descartar las que llegan viejas. Las lecturas van agrupadas: una en curso y, como mucho, una repetición.
- **Datos de la BD** en `dayana-common/src/db/summary.rs`: `count_notes()`, `next_reminder(now_utc)` y el tipo `NextReminder`. `next_reminder` solo cuenta `remind_at > ahora` con `reminded = 0`, el más cercano; salta las filas cuyo `remind_at` no es fecha.
- **Cliente D-Bus:** `alerts` y `dismiss_alert` en el proxy de `dbus_api.rs`, y `window/dbus.rs` sigue la propiedad `Alerts`.
- **Casos compartidos con la isla:** 20 casos en `extension/dayana@andresdvst.github.io/tests/alerts_cases.tsv`, leídos por `window_view.rs` y por `model.test.js`. El TSV exige exactamente 20 casos. Se usa TSV para no añadir una dependencia JSON.
- **Textos del resumen** como funciones puras en `view/alerts.rs`, con pruebas. El título se sanea y se recorta a 80 caracteres.

## Archivos

- `crates/dayana-common/src/db/mod.rs` (un `mod` nuevo) y `db/summary.rs` (nuevo).
- `crates/dayana-common/src/dbus_api.rs`: `alerts` y `dismiss_alert` en el proxy.
- `crates/dayana-common/tests/window_db.rs`: pruebas de `count_notes` y `next_reminder`.
- `crates/dayana-ui/src/view.rs` y `view/alerts.rs` (nuevo): vista de avisos y textos del resumen.
- `crates/dayana-ui/src/window/alerts.rs` (nuevo), `summary.rs` (nuevo), `dbus.rs`, `mod.rs`, `notes.rs` y `style.css`.
- `crates/dayana-ui/tests/window_view.rs`: pruebas.
- `extension/dayana@andresdvst.github.io/tests/alerts_cases.tsv` (nuevo) y `model.test.js`.

## Desvíos respecto al plan

- El plan decía `dayana-common/src/db_summary.rs`. Se puso en `db/summary.rs`, como submódulo de `db`, que es el sitio que ya usa el resto del código.
- `window/summary.rs` va aparte para no engordar `mod.rs`.
- `connect_changed` en `notes.rs` refresca el contador de Notas.
- `timed()` se comparte con `ReloadConfig`, y `cases` y `unescape` pasan de `mb17a_g2` a `pub(super)`.
- El marcador «Avisos hasta MB-17b» de MB-17a queda resuelto: la página ya es real.

## Pruebas y verificación

- **RED** (`45560ea`): pruebas de `alerts_view`, de los contadores con `count_notes` y `next_reminder`, de `DismissAlert` y de `AccessDenied`, antes de la implementación.
- **G1:** `cargo fmt --all -- --check` sin diferencias; `cargo clippy --all-targets --all-features -- -D warnings` sin avisos; `cargo test --workspace`: 3 478 pasan y 0 fallan (3 475 en el GREEN, y las 3 nuevas tras la ronda de la G2). La isla pasa con `gjs` (modelo y a11y). `reqwest` no aparece en `dayana-ui`.
- **Comprobación de dependencias:** ninguna dependencia nueva.

## Hallazgos de la revisión y cómo se resolvieron

Revisores de la G2: R, SF, PT, SEC y TD. **0 CRÍTICO y 0 ALTO.** Todos aprueban.

**MEDIO, arreglados en `2f0e1c4`:**
- «Sin leer» se mostraba como «Sin avisos». Ahora `AlertsView` es un enum `Unavailable | Malformed | List`: sin leer se ve «Avisos no disponibles» y el contador «–» (SF M2 y TD M2).
- `Event::AlertsFailed` propio, que no toca el estado de Dayana (SF M1).
- Entendido: si el envío falla, se emite `warn` y un toast fijo, y el botón se reactiva. Todo lo que no sea `Ok(true)` vuelve a dibujar la lista (SF M3, B2 y SEC).
- Función pura `admit()`, con una prueba de que un `Dismiss` de una época vieja no sale (PT 1).
- Textos del resumen como funciones puras, con pruebas; título saneado y recortado a 80 (PT 4).
- Lecturas del resumen agrupadas (R 1).

**BAJO, arreglados en `2f0e1c4`:** el `warn` de los fallos va saneado y con tope de 200 caracteres; `next_reminder` salta filas con `remind_at` que no es fecha; se quitó `AlertOrder`; el TSV exige exactamente 20 casos.

**MEDIO y BAJO sin arreglar, justificados en el plan:**
- **Época e id como `u64` intercambiables, y el id validado solo en `alerts_view` (TD M3 y M4):** `Order::Answer` ya tenía el mismo defecto. Tipar `Epoch` y `AlertId` va en una unidad aparte. Hoy hay un único punto de entrega (`deliverable`), probado.
- **`AlertLevel` duplica `Level` del demonio (TD M1):** `dayana-ui` no depende de `dayana`. Un nivel desconocido se ve como `info`, y la misma regla está en la isla (`alerts_cases.tsv`).
- **`dismiss_error_text` recibe `zbus::Error` dentro de `view/` (TD B3):** es el mismo patrón que `reloaded_event`, sin efecto en el comportamiento.
- **`count_notes` y `next_reminder` sin transacción (R BAJO 3):** el desfase posible se corrige en la siguiente lectura.
- **El foco se pierde al redibujar la lista (R BAJO 4):** son pocos avisos; se mira en la G3 con Orca.

## Atajos (`shortcut:`) y pendientes

- **Ninguno nuevo:** `git diff 45560ea~1..HEAD` no añade ninguna línea con `shortcut:`.
- **Riesgo conocido:** los caracteres de formato Unicode (`\p{Cf}`) los quita la isla y la ventana no, igual que en `provider_line`. Se revisa junto con ese caso.
- **Pendiente:** la G3 en el PC.
- **Siguiente:** MB-17c da forma de tarjeta a la fila de resumen.

## Cómo comprobarlo a mano

**G3 en el PC, pendiente:**
1. Un aviso del cargador sale en la isla y en la ventana, con su contador.
2. Entendido en la ventana lo quita de las dos.
3. Los contadores y el recordatorio se actualizan sin reabrir la ventana.
4. Orca lee el contador y cada Entendido.
5. «Importante» se ve con Contraste alto.
6. Mirar si el «–» como contador sin leer se entiende.
