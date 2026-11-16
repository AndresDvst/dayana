# Bitácora · Cierre de la fase 5

**Fecha:** 2026-11-16 · **Fase:** 5 · **Commits:** `cee0744` (F5-U01) a `3f9f471` (intermitencias), con los arreglos de cierre en `866b9a6`, `23c1c58`/`d54076e`, la limpieza en `234ab03` y la fusión de `main` · **Plan:** `docs/planes/fase-5.md`, §4 «Cierre de la fase 5» (§4.1 la G2 y las decisiones).

**Estado:** **cierre técnico.** Las 13 unidades están en `main`, la G2 de toda la fase tiene sus dos ALTO cerrados, la limpieza y la evaluación están hechas, y la RAM en reposo está medida. **La G3 real en el PC sigue pendiente** (Meet real, U02 con el demonio real, Calendar a los 3 días y Orca). Sin ella, Meet no está probado con una llamada real.

## Qué se construyó en la fase 5 y por qué

La fase 5 da a Dayana avisos del sistema (batería, disco, pipelines de `gh`/`glab`, recordatorios y reuniones de Google Calendar), la captura «¿qué hay en mi pantalla?» por el portal y Meet: transcribe una reunión a un `.md` en `~/Documentos/Reuniones`, con la isla como único control. Cubre RF-06.2, RF-06.5, RF-07.13, RF-08.10, RF-08.11, RF-08.12, RF-08.13, CC-07.4, RF-01.4 (Ajustes), RNF-03, CC-01, D-8, D-9, D-13, D-20 a D-29, P-28 y P-29. RF-08.9 (resumen de la reunión) pasa a petición (P-30).

Son 13 unidades (U09 eliminada por P-30). Cada una tiene su bitácora `F5-*.md`.

| Unidad | Commit (merge) | RF / ADR | Qué construye |
|---|---|---|---|
| U01 | `cee0744` | RF-08.11, ADR-32, ADR-36 | `AlertStore` (máx. 5), `Alerts` y `DismissAlert` solo para Isla y Ventana; arranque degradado. |
| U05a | `9f0efc7` (`2f1f025`) | RF-08.10, ADR-33 | Núcleo de Google Calendar y `--calendar-login` (PKCE en loopback), sin cablear. |
| U02 | `73db2dd` (`e98c3f5`) | RF-06.2, RF-08.11 | Isla: insignia ámbar con el número de avisos, lista con × por aviso. |
| U03 | `bba967c` | RF-08.13, RF-08.11, D-8 | UPower (cargador, batería al 30 %), disco (90 %) y recordatorios con `IMMEDIATE`. |
| U03b | `7ecbfdd` (`43279f3`) | CC-07.4, D-24, P-28 | Avisos hablados en reposo; en conversación o en Meet, solo se ven. |
| U04 | `c5472af` (`10a08e7`) | RF-08.11, D-9 | Pipelines de `gh` y `glab` y `[alerts] watch_repos` validado al cargar. |
| U05b | `f501621` (`a3f2bfd`) | RF-08.10, D-29 | Herramienta `calendar`, sondeo, aviso «En N minutos (HH:MM)» y `--calendar-login`. |
| U06 | `1bd1abe` (`879ee15`) | RF-08.12, D-13, P-29 | «¿Qué hay en mi pantalla?» por el portal, sin diálogo, con borrado seguro y compactación. |
| U07 | `ccf828d` (merge con U08a) | RF-07.13, R-4, R-47 | Núcleo de Meet sin D-Bus: `edge_serial`, `pw-record --target`, cola de 200 MiB y modo «cortar». |
| U08a | `1e05e39` (`ccf828d`) | RF-07.13, D-21, D-22, ADR-37 | Sesión de Meet: `.md` con `O_NOFOLLOW`, prioridad de la conversación, vigilancia de Edge y nota; una sola ranura del Whisper local. |
| U08b | `d84d65c` | RF-06.5, RF-07.13, D-23, D-28 | `StartMeet` y `StopMeet` solo desde la isla (probado con `busctl`); propiedad `Meet`. |
| U10 | `12a5d62` | RF-06.5, RF-07.13 | Isla: botón de Meet, punto rojo, «Meet · desde HH:MM» y «Terminando · N partes». |
| U11 | `d332759` (`5ddf696`) | RF-08.11, RF-01.4 | Ajustes edita `[alerts] watch_repos` (tope de 10, duplicados rechazados, validación antes de escribir). |

## Desvíos del plan

- **U09 eliminada (P-30).** El resumen de la reunión no se hace solo: el modelo lee el `.md` si el usuario lo pide.
- **Decisiones del usuario en el cierre** (REQUERIMIENTOS v0.24):
  1. Durante Meet, las aprobaciones solo se dan desde la isla o la ventana, nunca por voz. La voz sigue aceptando órdenes.
  2. Los avisos sin leer sobreviven a `ReloadConfig`: se pasan por un archivo 0600 en `XDG_RUNTIME_DIR`.
  3. Aviso de batería crítica al 10 % (Warn, una vez por descarga), además del del 29 %.
- **Decisiones del orquestador en el cierre:** un aviso repetido se vuelve a poner con id nuevo y se vuelve a decir; al llenarse el almacén se expulsa primero un Info y cada expulsión de un aviso sin leer deja un `warn!`; los fallos seguidos de un pipeline avisan como Calendar (un Warn tras 3); la isla muestra los avisos enteros, hasta 300 caracteres.
- **Límites aceptados:** el eco de un aviso con texto de terceros solo corta el aviso; la base de pipelines se vuelve a fijar en el primer sondeo tras un reinicio.

## G1 de toda la fase

- `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings` y `cargo deny check`: limpios.
- `cargo test --workspace`, ×3 en `main`, tras la última limpieza y el arreglo de intermitencias: **3 309 pruebas por pasada, 0 fallos**.
- El banco (`cargo test -p dayana-voice --features bench`) y la isla con `gjs` se pasaron en la G1 de cada unidad y en la de la fase; las cifras de cada una están en sus bitácoras.

## G2 de toda la fase

Revisores: **R** (corrección), **GS** (isla), **SEC** (seguridad), **SF** (fallos silenciosos), **PT** (pruebas) y **TD** (diseño de tipos).

- **Resultado:** aprueban R, SEC, PT, TD y GS. **SF encuentra 2 ALTO**, los dos en `AlertStore`:
  1. Los avisos repetidos se descartaban sin rastro (la segunda batería baja, el segundo fallo de un pipeline, la segunda captura y los recordatorios, que se perdían para siempre).
  2. Al llegar a 5 avisos se expulsaba el más viejo sin mirar el nivel y sin dejar registro.
- **Causa del «Reiniciando Dayana…» de la G3:** nada cambiaba la ventana al volver el demonio a `Up`.
- **Arreglos:** `866b9a6` (ventana, Ajustes e isla) y `23c1c58` / `d54076e` (demonio). Entre ellos: Meet sin carreras (`Listening` antes de `Session::start`), el aviso de «ocupado» antes de decirlo, que un Info no expulse a un Warn, `O_NONBLOCK` y pruebas de FIFO, enlace y archivo viejo, las aprobaciones fuera de la voz durante Meet (con su guarda en `Command::Answer`), y `pin_dispatchers()` en los registros de prueba.
- **MEDIO:** unos 20. Su detalle y su estado están en `docs/planes/fase-5.md`, §4.1.

## La limpieza (`refactor-cleaner`)

- **`alerts.rs` (1 334 líneas) partido** en `alerts/`: `mod` 253, `unread` 163, `battery` 204, `tick` 183, `pipelines` 404 y `calendar` 173. La API pública no cambia y las reexportaciones son explícitas.
- **Cuatro funciones salen de `main.rs::serve`:** `build_executor`, `log_ended`, `warn_late_closes` y `finish_alerts`.
- **Sin cambio de comportamiento:** las pruebas son las mismas antes y después (3 143). G2 de la limpieza (R, SF y PT) sin ALTO. Commits `be88838` y `a92c2d1`, fusionados en `234ab03`.
- **No se unifica el saneado** de los avisos y de `VoiceLink::set_transcript`: tratan `\t` y `\r` de forma distinta, y una prueba lo fija.
- **`CmdMode`:** tres variantes claras.
- **No se parten** `meet/session.rs` (914 líneas) ni `meet/mod.rs` (864).

## Pruebas intermitentes

Las carreras de `reaper.rs` («// 7») y de cuatro pruebas de `meet.rs`, con carga media de 24, se arreglaron en su causa (`fix-pruebas-intermitentes.md`, fusionado en `3f9f471`). Tras el arreglo, la G1 ×3 dio 3 309 por pasada, sin fallos.

## Cifras

- **Pruebas:** 3 309 por pasada (×3), 0 fallos.
- **RAM en reposo (CC-01):** **11,3 MB** de VmRSS (VmHWM 11,3 MB), medido el 2026-11-16 en la VPS. Igual a los 30 s y a los 60 s. Demonio *release*, bus privado (`dbus-run-session`) y `XDG_*` temporales; SIGTERM sale con 0. El commit medido es `0773d26`. En F4 fue 11,9 MB, dentro de ±3 MB. Condiciones: arranque degradado (sin `config.toml`), voz apagada (sin `dayana-stt` junto al *release*) y sin UPower (bus privado), como en F4.
- **Marcas `shortcut:`:** 124 en el código (`git grep -nE '(//|#) ?shortcut:' -- crates extension scripts`), todas con disparador. `/ponytail-debt` dio 16 en las zonas de F5 (`alerts/`, `meet/`, `calendar`, ventana y extensión). Una búsqueda de esas zonas al redactar esta bitácora da 14 líneas; la diferencia es de criterio al contar.
- **Tamaños:** `alerts/*` entre 163 y 404 líneas. `meet/session.rs` 914 (no partido).

## Evaluación

`agent-evaluator`, con la rúbrica de §4, punto 5 del plan:

| Eje | Nota |
|---|---|
| Corrección | 4,0 |
| RF de F5 | 4,0 |
| Seguridad (RF-05) | 4,5 |
| RAM (CC-01) | 3,0 (sin medir en ese momento) |
| Pruebas | 4,5 |
| Código | 3,5 (`alerts.rs` sin partir en ese momento) |
| Proceso | 4,5 |
| **Nota global** | **4,1 / 5** |

La media simple de los siete ejes da 4,0; la nota global del evaluador es 4,1. La RAM se midió después (11,3 MB) y el código ya está partido, pero la nota no se recalculó.

**Puntos fuertes:** una G2 seria; las decisiones de seguridad del usuario, llevadas al diseño (aprobaciones desde la isla o la ventana durante Meet; `StartMeet`/`StopMeet` solo desde la isla); las intermitencias resueltas en su causa.

**Puntos débiles:** la RAM sin medir (ya medida), el tamaño de `alerts.rs` (ya partido) y la G3 de Meet real, pendiente.

**Recomendaciones para F6:**
1. Medir el RSS (hecho en `scripts/measure-ram.sh`).
2. Una sola jornada de escritorio para la G3 de F2 a F5.
3. Un helper común con `pin_dispatchers()`.
4. Un script que falle si un `shortcut:` no trae disparador.
5. Probar `KillMode=control-group` con `StopMeet`.

## Atajos (`shortcut:`) abiertos de F5

Los dos que pedía el plan, y el más flojo. Todos tienen disparador en el código.

| Marca | Qué se simplificó | Cuándo mejorarlo |
|---|---|---|
| `meet/session.rs:257` | `write_all` y `sync_data` en el hilo de tokio (unos ms por línea) | Si la latencia de D-Bus se nota en una reunión: `spawn_blocking` |
| `calendar.rs:266` | Sin `timeZone` si `/etc/localtime` no es un enlace legible (R-51); las horas salen en la zona del calendario | Si el usuario lo ve: leer `TZ` del entorno |
| `alerts/calendar.rs:41` | Los avisos de Calendar solo están en memoria: un reinicio o un `ReloadConfig` en los 11 min previos repite el aviso | Si molesta: persistirlo |
| `alerts/tick.rs:84` | `statvfs` corre en el único hilo del runtime, sin plazo | Si `/` o `/home` pasan a ser de red (NFS, SMB) |
| `alerts/tick.rs:158` | `take_due_reminders` bloquea el único hilo del runtime hasta 2 s (`busy_timeout`) si la ventana tiene la BD | Si la isla se nota congelada en ese rato: `spawn_blocking` con su propia conexión |
| `alerts/pipelines.rs:227` | Una `home` que no es UTF-8 llega cambiada a `gh`, que no hallará su sesión | **El más flojo:** si alguna vez hace falta |

Los de `meet/session.rs:230` (`watch` y la voz «ocupado») y `:316` (`Vad::load` al arrancar) siguen con su disparador, igual que los de la ventana y la extensión heredados de F4. El de `timeZone` aparecía en el plan con la línea 533; en el código actual está en la 266.

## Pendiente en el PC del usuario

Es la G3 real (plan, §4, punto 6). Son pasos, no resultados:

- [ ] **U02, sesión 2:** la isla con el demonio real (la parte con el doble ya está hecha).
- [ ] **U03, U04 y U08a:** pendientes de la G3 en el PC, con la sesión 2 de F4.
- [ ] **U08b y U10:** una llamada de Meet de unos 10 minutos. Comprobar: `pw-dump` sin `HOME`, `pgrep -c dayana-stt` ≤ 1, el RSS durante la llamada y que vuelve a reposo al terminar. Y el botón de Meet con el demonio real.
- [ ] **U05b:** la renovación del token a los 3 días (R-46).
- [ ] **U11:** Orca (lector de pantalla) sobre los Ajustes.
- [x] **Hecho en el PC:** U02 con el doble, U03 y U03b (el aviso del cargador se dice en reposo), U05b (el login con cliente «Externo»; cambia P-27), U06 (la pantalla, sin PNG nuevo) y U11 (el repo se añade en Ajustes).

**Junto a las pendientes de F2, F3 y F4:** la sesión de escritorio puede hacerse de una vez con `docs/guias/sesion-escritorio-F4.md`.

## Pasa a fases siguientes

- **F6:**
  - `KillMode=control-group` y `Restart=` (R-22; ver también la recomendación 5 de la evaluación);
  - el cliente OAuth de Google en «Producción» (lo hace el usuario; ver `docs/guias/`);
  - la G3 de Meet real;
  - los atajos de F5 de la tabla de arriba, si sus disparadores se cumplen.
- **Diagnóstico abierto de F4:** un `Clutter-WARNING` al desactivar la extensión y la subida de CPU de la isla (88 frente a 38 ticks en 5 min), que hay que confirmar con el gnome-shell real.

## Cómo comprobarlo a mano

1. Pruebas automáticas: `cargo test --workspace` (3 309 en verde, ×3). Además `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings` y `cargo deny check`.
2. Banco: `cargo test -p dayana-voice --features bench`.
3. Isla con `gjs`: `cd extension/dayana@andresdvst.github.io && gjs -m tests/model.test.js && gjs -m tests/a11y.test.js`. Deben decir «todo bien».
4. Tamaño de `alerts/`: `wc -l crates/dayana/src/alerts/*.rs`.
5. Marcas abiertas: `git grep -nE '(//|#) ?shortcut:' -- crates extension scripts | wc -l` (124).
6. RAM en reposo: `scripts/measure-ram.sh` (VPS, bus privado); la cifra de referencia es 11,3 MB.
