# Plan D3: deuda MEDIO/BAJO de la isla y la ventana

Cierra: #94, #100, #113, #116, #120, #127, #134, #139 y los puntos 3, 6, 7 y 8 del #149.
Pareja: W2 (#148, la ventana no reabre; #150, isla vertical), que también toca `dayana-win-ui`.
Ejecutores: subagentes `tdd-guide` y `gan-generator`, salvo que se indique Grok `composer-2.5`.
G2: RR + SFH + PTA, y SEC donde se indica.

## 1. Tareas, en orden

| Id | Issue y puntos | Archivos | Ejecutor | Prueba | Depende de |
|---|---|---|---|---|---|
| D3-T1 | #94, tubería del cliente. MEDIO: `fail` suelta la cola de escritura; plazo por cada `Reply` pendiente; no abortar el lector tras un fallo de escritura (`reader.await`); filtrar `text` y `error` con `is_control_or_bidi`, sin quitar `\n`; quitar los métodos por defecto de `Link` y `Transport::try_clone`; pruebas de `take_initial_approval` con `Some`; bordes de `MAX_LINE` en la tubería real. BAJO: `Launch.server_pid` pasa a `NonZeroU32`; la causa en `line_or_error` y `read_nonce` (`Timeout` aparte) | `crates/dayana-win-ui/src/client.rs`, `named_pipe.rs`, `lib.rs`; `tests/client.rs`, `tests/pipe_client.rs` | gan-generator. **G2 + SEC** (IPC) | Linux (las de `client` son comunes) y Wine `-p dayana-win-ui` | Ninguna. No toca `ui.rs` ni `ui_island.rs` |
| D3-T2 | #149.6, rutas con `\\` en la tarjeta (isla, ventana y Narrador). Hoy `Spoken::path` pasa por `unchecked`, que escapa como `{:?}`. Mostrar la ruta tal cual. Si la ruta lleva control o bidi, seguir escapando y marcarla como no pronunciable. | `crates/dayana/src/policy/approval.rs` (`val`, `path`, `unchecked` ~680-700) y sus pruebas | gan-generator. **G2 + SEC** (RF-05: lo que se aprueba) | Linux, Wine `-p dayana` y PC (tarjeta de la papelera) | Avisar a D1, que toca `policy/` (solo `policy/windows`, sin choque de archivo) |
| D3-T3 | #134, nota de sistema: relativas solo en `run_command`; con espacios, usar `fs`; avisar al modelo si una carpeta no se resolvió; prueba que falle si `main_windows.rs` deja de instalar la nota. Los 3 BAJO, descartados (ver §2) | `crates/dayana/src/agent/turn/system.rs`, `crates/dayana/tests/` (prueba de texto con `concat!`) | **Grok composer-2.5** | Linux y Wine | Ninguna |
| D3-T4 | Demonio, isla y ventana: #100-A (matar la isla en las ramas `Err` de `start` y `exited`; `NonceTable::forget`; `JoinSet` + `error!` en `serve_pipe`; «Silenciar avisos» ≠ `Muted`; `Full`/`Closed` en «Abrir isla»). #100-A2 y #127: `ShowWindowAsync` y `SetWindowPos` asíncrono (`SWP_ASYNCWINDOWPOS`), para no bloquear el demonio con el candado tomado. #116 (marca «recolocación pendiente» contra las ráfagas; registrar el fallo de `GetMessageW`; `WM_CLOSE` → 0 como en `session_lock.rs`; `watcher.stop()` si falla el bucle); área vacía → tamaño mínimo (#127) | `crates/dayana/src/island.rs`, `island/tests.rs`, `pipe_server.rs`, `pipe_server/os.rs`, `main_windows.rs`; `crates/dayana-win32/src/window_style.rs`, el vigilante del área de trabajo (`dayana-win32`) | gan-generator. **G2 + SEC** (IPC y *nonce*) | Linux, Wine y PC (`island_real`, `--include-ignored`; sin micrófono) | **Espera a W2-#148** si su arreglo toca `pipe_server/os.rs` o `WindowLauncher`. Preguntarle a W2 antes de empezar |
| D3-T5 | Ventana. #94: el `Reply` rechazado no revive la tarjeta (`reply_action` y `approval_action`, puras y probadas). #113 y #120: `EndMenu` al mostrar la tarjeta (menús nativos y desplegable); los fallos de historial, notas y guardar al registro; la X con tarjeta y nota sin guardar dice por qué; el mensaje de Guardar no se contradice ni promete «al reiniciar» si `ReloadUi` falló; Ajustes ofrece solo la voz fijada (o rotula las demás); el texto de «Contraste alto» se ajusta a lo que hace (ADR-74) | `crates/dayana-win-ui/src/ui.rs`, `ui_pages.rs`, `pages.rs`, `ui_settings.rs`, `settings.rs` | gan-generator | Linux, Wine y PC (clic derecho + tarjeta) | **Espera a que se fusione W2-#148** (`ui.rs` y `main.rs`) y a D3-T1 (`Link`) |
| D3-T6 | Isla Slint. #100-B/C: el stderr de la isla llega al registro del demonio (o al archivo `dayana-ui.log` que ya existe); un estado desconocido o un acento inválido se registran; tarjeta oculta por un `approve`/`reject` fallido → nota visible y la tarjeta se queda; «Aprobar» en gris con su explicación; protocolo erróneo → código ≠ 0; margen en píxeles lógicos (ADR-76). #120: el color del sistema en caché (al arrancar y con `WM_SETTINGCHANGE`), sin hilo nuevo en cada `State`. #139: «No hay memoria para entenderte ahora» desde `dayana_common::ui_text`. #149.8: la isla no tapa la ventana al 150 % (la ventana se coloca bajo la isla, con la posición de W-10d) | `crates/dayana-win-ui/src/ui_island.rs`, `island.rs`, `character.rs`, `card_host.rs`, `look.rs`, `main.rs` | gan-generator | Linux, Wine y PC (`SLINT_SCALE_FACTOR=1.5`, Narrador) | **Espera a que se fusione W2-#150** (isla vertical: los mismos archivos) y a D3-T5 (`main.rs`) |
| D3-T7 | #139 en GNOME: la copia del texto en la extensión, atada con una prueba de texto (AR-21), y mostrarlo en la isla | `extension/dayana@andresdvst.github.io/` (`model.js` o equivalente, `tests/*.test.js`) | **Grok composer-2.5**. G2: **gnome-shell-reviewer** + PTA | `gjs`, el bucle de los 6 archivos | Ninguna. Puede ir en paralelo con T1 |
| D3-T8 | #149.7, menú de la bandeja sin UI Automation: solo una comprobación con el Narrador en el PC (la hace la orquestadora). Si no lo lee, subtarea en el #149 y se mira `tray-icon` 0.26 | Ninguno | Orquestadora | PC | Ninguna |

Orden: T1, T2, T3 y T7 en paralelo (como mucho 2 `cargo` a la vez). Después T4, tras confirmarlo con W2. Después T5, tras #148. Por último T6, tras #150.

## 2. Qué se descarta y qué decide Andrés

**Se descarta, con motivo** (cada punto se marca en su issue):
- #94: `ServerMsg.role` como `enum`, porque el mismo issue dice «solo si aparece un 2.º consumidor». Borrar el *nonce* de memoria, porque ADR-65 no lo promete. `inherited_pipe` de 64 bits, porque Dayana solo es x86_64. Endurecer `inherited_pipe` con stdio, porque solo lo dispara el mismo usuario. Comprobar SQOS y DACL: se cubre en la G3.
- #100: `#[must_use]` en `state_str`; `synthetic_input` detrás de una feature; aviso de `bInheritHandles` (hoy no lo usa nadie); `set_row_data` a 30 Hz; halo y emociones (`Mood`), que son funciones nuevas. Pruebas de «textos exactos» de BAJO: no aportan.
- #113: «Guardada.» visible, editor con bidi, 200 turnos sin virtualizar, «Próximo recordatorio». Se queda igual que en GTK, por paridad.
- #116: los textos «bandeja» / `tray-loop` (solo cosmético) y el instante arriba al arrancar.
- #120: el ojo que revela la clave (lo pidió el usuario, que es su propia clave); guardados simultáneos (también pasa en Linux y es de un solo usuario); el acento fijo en los controles de Slint.
- #127: dos monitores y Aero Snap (unos píxeles).
- #134 BAJO: rutas largas o con espacios raros, la lista de caracteres y el *prompt* congelado de las sesiones viejas. El *prompt* congelado lo exige CLAUDE.md §9.
- #149.3: el Narrador no lee la ventana minimizada, y eso es lo normal (el propio issue lo dice).

**DECIDE ANDRÉS:**
- #127, tarjeta al 200 % en 768 px: (a) un mínimo menor mientras haya tarjeta; (b) no habilitar «Aprobar» si se sale del área; (c) aceptarlo, porque 1366×768 solo admite el 100 %. Propuesta: (b), que falla cerrado.
- #113, SQLite en el hilo de la interfaz: medirlo en el PC y moverlo a un hilo solo si congela la ventana más de ~200 ms. Propuesta: medir primero.

**Otros puntos del #149, a qué plan van:**
- #149.1 (texto del respaldo con un 404 y nombre visible del proveedor): `providers`. No es de ningún plan D; propuesta, W1.
- #149.2 (rechazo con el motivo inventado, `gate.rs::denied_text`): D1.
- #149.4 (MOTW, `Unblock-File` en `install.ps1`): D4.
- #149.5: es una nota, se cierra sin cambio (ADR-18).
- #149.9 (registro «pausados=0»): D2.
- #149.10 (`reg query` como lectura): D1, que mira el ADR de la política de Windows.

## 3. Riesgos y choques

- **W2 (#148 y #150):** T5 y T6 tocan `ui.rs`, `main.rs`, `ui_island.rs` e `island.rs`, los mismos archivos que W2. No empiezan hasta que la orquestadora fusione los de W2, y se crean entonces desde `main`. Si W2 se retrasa, D3 cierra T1-T4 y T7, y deja T5 y T6 para la ronda siguiente.
- **#150 cambia cómo se coloca la isla:** el #149.8 y el margen lógico de T6 se rehacen sobre su diseño, no antes.
- **D1:** T2 toca `policy/approval.rs`, compartido. D1 solo toca `policy/windows`. Avisarle para que no reformatee ese archivo.
- **T2 es de seguridad:** quitar el escape no puede dejar pasar caracteres bidi ni de control a la tarjeta. PTA y SEC lo comprueban con una ruta que lleve U+202E.
- **T4 y T6 necesitan el PC:** las `#[ignore]` de `island_real` y de la ventana real (ventana y primer plano). Ninguna abre micrófono ni altavoz. Al pasarlas en el PC, que Andrés no toque las tarjetas (lección del 06).
- **Cupo de Grok** (42 %): T3 y T7 son pequeños. Si `composer-2.5` no llega, pasan a gan-generator.

Lo que no hice: no compilé nada ni leí `encargos/comun.md`, `tablero.md` ni `sesiones.md`. Tampoco miré qué toca de verdad el arreglo del #148 de W2: la dependencia de T4 hay que confirmarla con W2.


## Decisiones de Andrés (2026-12-09)
Aceptó todas las recomendadas de este plan («DECIDE ANDRÉS»). Quedan anotadas en cada issue.
