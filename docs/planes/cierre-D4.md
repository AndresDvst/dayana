# Plan D4: instalador y herramientas (deuda MEDIO/BAJO)

Cierra: #81, #91, #93, #136, #87 y #109. Si W2 deja cerrado W-10c, también #138. El #145 queda como mejora aparte (T9), con decisiones de Andrés.

## Antes de empezar (T0, la sesión, sin código)
- En las ramas de E9 (`g93-1`, `g136-1`, `g87-1` y `g109-1`) y en `i91`, comprobar con `git branch --merged main` si ya están en `main`. El tablero dice que #87, #93, #109 y #136 «en main». Si alguna rama no está fusionada, se retoma desde su último commit y no se rehace.
- Marcar como hecho, con `- [x]` en cada issue, lo que ya consta como arreglado en sus comentarios:
  - #91: la ronda `i91`;
  - #93: MEDIO 1 y MEDIO 5;
  - #87: los de `g87-1`;
  - #109: `-eol unix` y los MEDIO de `g109-1`;
  - #136: el MEDIO de las tres rutas.
- Convertir el resto de cada issue en subtareas `- [ ]`, con el destino que les da este plan: Tn o «descartado: motivo».

## Tareas en orden

| Id | Issue y puntos | Archivos | Ejecutor | Prueba | Depende de |
|---|---|---|---|---|---|
| D4-T1 | #93 Rust: MEDIO 3 (`create_new` al guardar), MEDIO 4 (`parse_key` → `ApiKey` y `buf.fill(0)`), restos del MEDIO 5 (`contains("TOML válido")`, comentario exacto), pruebas con BOM (comentario del PC), BAJO 10, 11, 14, 15, 16, 26, 28 y 29 | `crates/dayana/src/setup.rs`, `setup_tests.rs`, `main.rs` (l. 62-80), `crates/dayana-common/src/config.rs` (constantes de Vertex) | gan-generator (tdd-guide primero en BOM y `create_new`) | Linux + Wine `-p dayana` | T0 |
| D4-T2 | #93 contrato ps1↔Rust: MEDIO 6 y MEDIO 9, más los MEDIO y BAJO de la tanda del AUMID (`function_body` sin comentarios, una línea con dos tokens, `IconUri` con `Get-InstallDir`, `IcoShaB64` en `Invoke-ElevatedPhase`, `sha256sum` sin comentario, la primera `rm -f`, y AUMID también en Linux con `include_str!` de `tray.rs`) | `crates/dayana/tests/installer_contract.rs`, `tests/setup_cli.rs` | tdd-guide | Linux + Wine | T1 (`is_key_char` y las constantes) |
| D4-T3 | `install.ps1` en un solo lote. #93 (MEDIO 2: aviso de claves a medias; MEDIO 7: Enter vacío = «ahora no, ponla en Ajustes»; MEDIO 8: clave Run y AUMID después de `Save-InstallAnswers`; BAJO 18, 19, 20, 22, 23, 30, 31 (máximo 3 intentos con salida y ayuda del ID de Vertex, comentario de la G3), 33 y 34; comentario del BOM en `Invoke-DayanaStdin`; espacio tras «(código 2).»; borrar `CustomActivator`; `.ico` opcional al desinstalar). #81 (control de caracteres en `Exception.Message`; `.old` y deshacer en `Move-Item`; `-Uninstall` con Dayana abierta: parar antes con un mensaje; borrar `install-error.txt` al principio; enlace colgante con `Get-Item -Force`; `shortcut:` de `PSModulePath`). #136 (devolver la versión anterior si falla el 2.º movimiento; borrar descargas al final y solo avisar; detectar Dayana abierta antes de descargar; el código 18 nombra el zip; avisar de restos `.new`; plazo total de descarga) | `install.ps1` | gan-generator (demasiado grande para Grok) | Sonda PS 5.1 en el PC + `-WhatIf` + instalación con UAC (orquestadora) | T2 (las pruebas de contrato avisan si se rompe algo) |
| D4-T4 | #136, pruebas y longitud: prueba de la longitud del comando elevado (tope 24 000, más la medición real en T3); contrato de sha, tope, HTTPS, zip-slip, URL de modelos y revisión de la voz; `Get-DataRoots`; literal `Dayana-models` | `crates/dayana/tests/installer_contract.rs` | tdd-guide | Linux | T3 |
| D4-T5 | #81 BAJO de `build-windows.sh` (borrar en el `trap`) y #93 BAJO (`[[ -f dayana.ico ]]`); #91 `icon-ico.sh` (hash en una variable, escritura atómica, `--keep-aspect-ratio`, `trap ERR`, `coreutils`, `readonly`, `chmod g-w`) | `scripts/build-windows.sh`, `scripts/icon-ico.sh` | Grok composer-2.5 | `bash -n` + `build-windows.sh` real en la VPS (shellcheck no está instalado) | — (en paralelo con T1) |
| D4-T6 | #91 Rust (lo que siga abierto tras T0): `setup` devuelve un `Result` y se avisa si muere el bucle; `AtomicBool` de cancelado; `JoinHandle` de `run_toasts` vigilado; filtrar U+FFFE y U+FFFF en `toast_xml`; `session_locked` → `session_lock::current_session_lock()` y quitar la copia (comentario de E3), con la regla de fallo cerrado probada en `tray.rs`; `WtsBuffer` con el nulo comprobado; `last_shown` con `shortcut:`; el plazo atiende a `shutdown`; `id` en el `warn!`; vaciar el `MenuEvent` al parar | `crates/dayana/src/main_windows_tray.rs`, `tray.rs`, `crates/dayana-win32/src/notify.rs` | gan-generator | Wine + PC: menú abierto + Ctrl+C, toast hostil, sesión bloqueada con `schtasks /IT` | T0. Comprobar que D3 (#149, menú de la bandeja) no toca `main_windows_tray.rs`; si lo toca, va detrás de D3 |
| D4-T7 | #87 restos: `connect_failure(&[])` → `err_no_wifi_adapter`; separar brazos de `bt_list` con `warn!` (y su prueba ~l.1580); «(código 6)» en `bt.rs`; comentario de `audio.rs`; documentar el contrato de `radio_set`/`Os` y `NotConnected`; `HARDWARE_OFF` como `pub const`; tolerar un fallo de `wifi_list`; `nth`; renombrar la prueba de hardware; `bt_list` saneado y cancelar `BtConnect`; `assert_ok_or_not_found` que acepte servicio parado y `PermissionDenied`; `shortcut:` en `MTA_KEPT_ALIVE` | `crates/dayana/src/platform/windows/tools/net.rs`, `tools.rs` (docs), `crates/dayana/tests/windows_tools.rs`, `crates/dayana-win32/src/{wlan,bt,radio,audio,com}.rs` | gan-generator | Wine + PC (`windows_tools --include-ignored --test-threads=1`; NO abre micro) | T0 |
| D4-T8 | #109 restos: plazo y cancelación en lectura y copia del PDF; carpeta real (no unión) de `Dayana-tmp`; mensajes; fila sin lanzar al cancelar; pruebas (copia que falla tras crear, más de 20 MiB, `CaptureUpTo` real `#[ignore]`, cableado `extract` y `Attached::Pdf`, `Confirm` sin PDF, `windows_stubs_tests`, comentarios «no se lee»); barrera real con control positivo; e2e `#[ignore]` con `pdftotext.exe` y ruta no ASCII | `crates/dayana/src/tools/fs/pdf_windows.rs`, `exec/supervise_win.rs` (solo pruebas), pruebas de `fs` | gan-generator | Wine + PC (pdftotext ya está en `dayana-pruebas\xpdf`) | T0. Mirar si D1 (#107) toca `supervise_win.rs` |
| D4-T9 | #138 (W-10c): recorrer de la raíz a la hoja en `has_reparse_in_path`/`walk_admin_only`; HRESULT del fondo; añadir `pssuspend`, `psshutdown`, `cdb` y `ntsd` a la lista de cierre con aprobación; `WM_CLOSE` antes de `TerminateProcess`; plazo en `process_list`; pruebas listadas; RAM tras la captura (G3) | `crates/dayana/src/platform/windows/elevate.rs` y los archivos de procesos, fondo y captura de W-10c | gan-generator; security-reviewer en la G2 (RF-05) | Wine + PC (la captura, con Andrés) | **Espera a W2: que #45 (`w-10c-a` y T4-T5) esté en `main`** |
| D4-T10 | #145, mejora y no fallo: proveedor → modelo → clave seguidos; el 2.º y el 3.º opcionales; listas numeradas; resumen final para confirmar. Planner primero, porque es un cambio de flujo de `install.ps1` | `install.ps1`, `installer_contract.rs` | planner → gan-generator | PC con UAC | T3 y T4 en `main`, y las decisiones de abajo |

## Descartar (con motivo)
- **#81, `PSModulePath`:** no tiene otra vía, porque `-Verb RunAs` no admite `-Environment`. Queda solo el `shortcut:` de T3.
- **#81, orden canónico de `Add-AclEntries`:** con carpetas nuevas no pasa. Se anota como `shortcut:`.
- **#81, `detect.rs:141`:** el SID ya lo cubre `install.ps1` en el PC.
- **#81, `SHA256SUMS`:** el límite ya está decidido.
- **#93, BAJO 12** (`read_limited` sin plazo): desde el instalador no pasa.
- **#93, BAJO 13** (`dir_synced`): el `shortcut:` ya está escrito.
- **#93, BAJO 17:** lo cubre la prueba del MEDIO 5.
- **#93, BAJO 21:** el `shortcut:` ya está escrito, y solo afecta al mismo usuario.
- **#93, BAJO 24:** los `SecureString` siguen cifrados y el proceso termina enseguida.
- **#93, BAJO 25:** es de Linux; va a la fase 6 (#57).
- **#93, BAJO 27:** poco valor.
- **#93, BAJO 32 y 35:** son de diseño; pasan a T10 si Andrés los quiere.
- **#93, la sonda vieja `w13b1`:** no se reutiliza.
- **#93, `IconUri` sin comprobar que el archivo existe:** la fase 2 ya lo verificó.
- **#93, el corte de `function_body` dentro de un here-string:** solo da falsos negativos.
- **#136, copiar los zip a una carpeta solo para SYSTEM:** la integridad no se ve afectada y el paquete sigue el mismo patrón. Pasa a `shortcut:`.
- **#136, la DACL de `Dayana-models`:** basta con mirar el dueño; es la misma carpeta del usuario.
- **#91, el pin de `tray-icon =0.26.0`:** subir de versión necesita `security-reviewer`. Fuera de la deuda.
- **#91, `WTS_SESSIONSTATE` invertido en Windows 7:** el objetivo es Windows 11.
- **#91, las rutas sin escapar en el `.rc`:** no hay vía de ataque.
- **#91, el tope de longitud del aviso:** Windows ya lo recorta.
- **#91, el `.rsrc` y la cabecera del `.ico`:** ya los cubre la G1-W.
- **#91, `WM_COMMAND` de otro proceso:** no tiene impacto en RF-05.
- **#87, enum `RadioPower`:** basta con la documentación; el enum sería un cambio de la parte 1.
- **#87, funciones por acción en `net::run`:** el único llamador es `system.rs`. Se deja un `shortcut:`.
- **#109, la prueba redundante de `.PDF` en mayúsculas:** se quita una de las dos en T8.
- **#138, releer el fondo después de cambiarlo:** basta con el HRESULT.
- **#138, esperar al proceso tras cerrarlo:** queda resuelto con `WM_CLOSE` y la gracia.

## Decide Andrés
1. **#93 MEDIO 7, claves vacías:** (a) Enter vacío = «ahora no» y se pone en Ajustes (propuesta); (b) solo un mensaje de ayuda. Si T10 sale adelante, se une a su punto 2.
2. **#145 punto 4, lista de modelos:** (a) lista fija en el instalador, regenerada en cada versión desde models.dev (propuesta: sin red al instalar, CC-05); (b) consultarla al instalar, con red y verificación.
3. **#145 punto 5, «volver atrás»:** (a) solo el resumen final con «corregir» (propuesta: lo más pequeño); (b) volver atrás paso a paso.
4. **#145:** ¿entra antes de cerrar Windows o después? El issue dice «no es prioridad». Propuesta: después.
5. **#93 BAJO 32, desinstalación no interactiva** (`-RemoveData`/`-KeepData`): ¿hace falta?

## Riesgos y choques
- **W2 (#45, #138):** T9 no empieza hasta que W-10c esté en `main`, porque `w-10c-a` tiene conflictos abiertos.
- **D3 (#149, menú de la bandeja sin UIA):** puede tocar `main_windows_tray.rs`. Antes de T6 se coordina por el issue, y T6 va detrás de D3 si coinciden.
- **D1 (#107 y la barrera):** puede tocar `supervise_win.rs` o la barrera. T8 solo añade pruebas ahí, y lo comprueba antes.
- **W1 (#135, VC++ del instalador):** toca `install.ps1`, igual que T3 y T10. **Hay que serializar:** primero #135 o primero T3, nunca los dos a la vez. Propuesta: T3 primero, porque es más grande y ya está planificado, y #135 se rebasa encima. Lo acuerda la orquestadora.
- **`install.ps1` en PowerShell 5.1:** cada suposición nueva (`Get-Item -Force` con un enlace colgante, el plazo de `Invoke-WebRequest`, la longitud del comando elevado) va con una sonda de una línea en el PC antes de la RED (lecciones del 2026-12-04). Las lecturas, sin cmdlets que respeten `-WhatIf`.
- **Pruebas `#[ignore]` en el PC:**
  - T6: toast y bandeja;
  - T7: Wi-Fi y BT reales (sin micro);
  - T8: `pdftotext` real.
  
  Ninguna abre el micrófono, la cámara ni el altavoz. Lo de la captura de T9 va con Andrés delante.
- **Grok:** solo T5 (cupo al 42 %, se reinicia el 12-12).
- **Mi aviso, por si la orquestadora quiere un plan más corto:** T3 junta unos 25 puntos en `install.ps1`. Es el riesgo más alto del plan (lleva G2 completa con `shell-reviewer` y `security-reviewer`). Si la G2 bloquea, se parte en tres: #93, #81 y #136.

---
No he leído `install.ps1` ni el código de Rust línea a línea, ni he comprobado qué ramas de E9 están ya fusionadas (lo hace T0). Riesgo: algunas líneas citadas en los issues pueden haber cambiado desde que se abrieron. El choque de `install.ps1` con #135 (W1) hay que acordarlo antes de lanzar T3.

## Decisiones de Andrés (2026-12-09)
Aceptó todas las recomendadas de este plan («DECIDE ANDRÉS»). Quedan anotadas en cada issue.
