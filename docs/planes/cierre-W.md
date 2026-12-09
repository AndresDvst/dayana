# Plan W: terminar Windows (W1 voz y ejecución · W2 isla, ventana y archivos)

**Reparto (una línea):** dejo el reparto como está, con dos cambios. El botón «Grabar "Dayana"» de Ajustes (#110) pasa a W2, porque toca `dayana-win-ui`, igual que el #150. El punto de `pipe_server.rs` del #110 (`warn!` con límite de ritmo) espera a W2-T1 (#148), que toca el mismo módulo.

---

## Parte 1 · W1, voz y ejecución
Cierra: #151, #147, #133, #128, #85, #135 y #110 (sin el botón).

| id | issue y puntos | archivos | ejecutor | prueba | depende de |
|---|---|---|---|---|---|
| W1-T1 | **#133** Descripción de `run_command` en Windows. Quitar «En ~ … fs write»; añadir «Como administrador: `sudo programa argumentos` (ventana de Dayana y UAC)» y «rutas con espacios: entre comillas, o decir que no se admiten», según lo que acepte hoy `command_windows.rs`. La prueba de la descripción comprueba la frase en Windows y que Linux no cambia | `crates/dayana/src/tools/specs.rs` (l.136) y su prueba | Grok `composer-2.5` | Linux + Wine | — (va primero: desbloquea `sudo` y S11 de la G3) |
| W1-T2 | **#151, diagnóstico.** Prueba `#[ignore]` que pasa Silero por un WAV de referencia (16 kHz, mono) y da la probabilidad máxima y cuántas tramas pasan de 0,5. `debug!` con la probabilidad máxima de cada escucha. No abre el micro | `crates/dayana-voice/src/vad/mod.rs` y `crates/dayana-voice/tests/` (archivo nuevo de la prueba) | `tdd-guide` | Linux (pasa con el modelo, si está) → **PC** con una referencia de Andrés | — |
| W1-T3 | **#151, arreglo** según T2: escala de las muestras (±1,0 o ±32768), contexto de 64 muestras de Silero v5, estado entre tramas o `sr`. Si en el PC Silero da alto con el WAV, el fallo está en la entrega de tramas en `Listen`: arreglarlo en `thread.rs` (`switch`/`feed`). Prueba pura con tramas fabricadas que llegan al VAD tras la activación | `crates/dayana-voice/src/vad/mod.rs` **o** `crates/dayana/src/voice/capture/thread.rs` | `gan-generator` | Linux + Wine + PC (T2 de nuevo, y una orden dicha **con Andrés delante**) | W1-T2 |
| W1-T4 | **#147** Falsas activaciones. Con lo de T2, medir offline la puntuación de «Dayana» sobre un WAV de música y otro de voz sin «Dayana». Aplicar la opción que elija Andrés (ver abajo). Además, el punto 3: que la isla diga «micrófono apagado o sin permiso» ante 0x80070005 y que se reintente con espera creciente, no en bucle | `crates/dayana-voice/src/wake.rs`, `crates/dayana/src/voice/capture/watchdog.rs` (permiso) | `tdd-guide` → `gan-generator` | Linux + PC (`#[ignore]` sobre WAV; en vivo, solo con Andrés) | W1-T3 y **DECIDE ANDRÉS** |
| W1-T5 | **#128** `gpupdate /boot`, `gpupdate /logoff` y `tsdiscon` piden aprobación como críticos (RF-05.10, apagar/reiniciar/cerrar sesión). Hoy no aparecen en ninguna regla: van a la tabla de órdenes críticas, con sus pruebas | `crates/dayana/src/policy/windows/command.rs` + pruebas | Grok `composer-2.5` | Linux + Wine | — (**choca con D1** en `command.rs`: coordinar el orden con D1) |
| W1-T6 | **#85** Integridad Baja para las órdenes sin aprobación. Retomar `.worktrees/i85` (ver su último commit: la sonda del PC ya se hizo el 05 y salió que VM_WRITE hacia Media se deniega). Faltan en la sonda: `git status`, `winget list` y `user32` a integridad Baja | `crates/dayana-win32/src/` (`restricted_token`, `BarrierSpec`), ejecutor de T2 y conexión de T3 en `crates/dayana/src/exec.rs` / `tools/command_windows.rs` | `tdd-guide` → `gan-generator` | Wine + **PC** (`#[ignore]` de la barrera a integridad Baja) | W1-T5 (mismo carril de la barrera) |
| W1-T7 | **#135** `install.ps1`: comprobar el VC++ Redistributable x64; si falta, avisar, descargarlo de Microsoft, comprobar la firma Authenticode e instalarlo tras el UAC. Antes, sonda de solo lectura en PS 5.1 (clave del registro y `Get-AuthenticodeSignature`) | `install.ps1` (o la ruta del instalador de Windows) | `gan-generator` | PC (sonda, `-WhatIf` y la instalación real con UAC en la G3) | — (**choca con D4** #145/#91 en `install.ps1`: después de D4 o en una ventana acordada) |
| W1-T8 | **#110** (a) Lanzador `dayana.com` de consola que espera y reenvía los argumentos al exe GUI. (b) MEDIO: candado en la rotación de `log_file.rs`, y que un `rename` fallido no corte el registro para siempre. (c) `install.ps1`: stderr con el código 4 y el separador. (d) Las pruebas del subsistema dejan de usar `contains`. El BAJO se descarta (abajo) | `crates/dayana-common/src/log_file.rs`, binario nuevo en `crates/dayana/` (o `src/bin/`), `install.ps1` | `gan-generator` | Linux + Wine + PC (`dayana.com --text` en PowerShell espera) | W1-T7 (`install.ps1`) |
| W1-T9 | **#110** `pipe_server.rs`: `warn!` con límite de ritmo por cliente rechazado, reutilizando `should_log_failure` | `crates/dayana/src/pipe_server.rs` | Grok `composer-2.5` | Linux + Wine | **espera a W2-T1** |

**Orden (2 compilaciones a la vez):** T1 ∥ T2 → T3 ∥ T5 → T4 ∥ T6 → T7 → T8 ∥ T9.

**Descartar (con motivo):**
- #110 BAJO, «fallos sin rastro» del proceso elevado (C8): lo es a propósito.
- #110 BAJO, `impl Clone for Sink` a mano: cosmético.
- #110 BAJO, TOCTOU del enlace en `log_file`: la carpeta ya lleva su DACL (#78).
- Los demás BAJO del #110, uno por uno, como subtareas que se descartan, salvo el README de rutas en el registro (una línea, va en T8).

**DECIDE ANDRÉS (#147):**
- (a) **El mínimo:** aceptar «Dayana» solo si Silero marca voz en esa misma ventana de audio, y subir el umbral a ~0,62 con 2 aciertos seguidos. Se calibra con los WAV de T4.
- (b) Adelantar el #146: un detector que no dependa de las referencias. Es más grande y no cabe en esta entrega.
- Recomendación: (a); si los WAV no separan lo real de lo falso, (b).

**Riesgos y choques:**
- **Con D2 en voz** (#80, #86, #89, #112, #118, #121, #140): `vad/mod.rs`, `wake.rs` y `capture/thread.rs`. W1-T2/T3/T4 van primero; D2 no toca esos tres archivos hasta que se fusione W1-T3 (avisar a D2).
- **Con D1** en `policy/windows/command.rs` (T5) y en la barrera de `dayana-win32` (T6): D1 #84/#107 si tocan `restricted_token`.
- **Con D4** en `install.ps1` (T7, T8).
- T3 puede descubrir que el fallo es la captura WASAPI y no Silero: entonces T3 crece y T4 espera.
- La prueba en vivo de la voz abre el micrófono: **solo con Andrés delante** (lección del 2026-12-05).

---

## Parte 2 · W2, isla, ventana y archivos
Cierra: #148, #150, #45, #131, #129 y #137. El #114 espera a Andrés. Recibe de W1 el botón del #110.

| id | issue y puntos | archivos | ejecutor | prueba | depende de |
|---|---|---|---|---|---|
| W2-T1 | **#148** En `WindowLauncher::open`, si el hijo guardado sigue vivo pero `bring_window_to_front` no encuentra su ventana, hoy devuelve `Ok` sin hacer nada. Arreglo: si no hay ventana, olvidar ese hijo y relanzar (o devolver error), con una línea en el registro. Mirar qué hijo deja en la ranura una conexión `--sudo` sin *nonce* (la ruta `Opening` de `pipe_server.rs`). Hay que cambiar la prueba existente `open_with_a_live_child_that_has_no_window_is_ok_and_does_not_relaunch`, que fija justo el fallo | `crates/dayana/src/pipe_server/os.rs` (l.224-258, prueba l.953), `crates/dayana/src/pipe_server.rs` | `tdd-guide` → `gan-generator` | Linux + Wine + **PC** (`#[ignore]`: `--sudo 1` ×3 y después `--window` abre la ventana) | — (va primero) |
| W2-T2 | **#150** Isla vertical en `left`/`right`: columna estrecha, centrada en vertical en el área de trabajo, personaje arriba y botones debajo; el texto del estado, en la descripción emergente y en el nombre accesible. Con una tarjeta, se abre en horizontal hacia el centro con el ancho de hoy. `top`/`bottom` sin cambios. Pruebas puras de la geometría (4 bordes, 1366×768, 125 y 150 %) y `#[ignore]` en el PC | `crates/dayana-win-ui/src/ui_island.rs`, `crates/dayana-win-ui/src/island.rs`, el `.slint` de la isla | `tdd-guide` → `gan-generator` | Linux + Wine + **PC** (UIA de la posición y el tamaño en los 4 bordes) | — (**choca con D3** #149/#100/#134 en la isla: D3 no toca `ui_island.rs` ni `island.rs` hasta que se fusione T2) |
| W2-T3 | **#110 (botón):** «Grabar "Dayana"» en Ajustes, que lanza `--record-wake` y muestra el resultado | pantalla de Ajustes de `crates/dayana-win-ui/src/` | `gan-generator` | Wine + PC (con Andrés: abre el micrófono) | W2-T2 y W1-T3 |
| W2-T4 | **#45 W-10c.** Retomar `.worktrees/w-10c-a` (311789c + `main`, conflictos a medias) como base. Traer de `w-10c` T4-T5 (wip 161e253). Terminar T4-T5 según `docs/planes/fase-W.md` §W-10c. D3 ratificada: solo `%USERPROFILE%\.local\bin\claude.exe`. Después, borrar `w-10c` | lo que fije el worktree (fondo, captura, cerrar procesos, `wt`) | `gan-generator` (primero `code-explorer` sobre los dos worktrees) | Linux + Wine + PC | — (**choca con D4** #138: D4 espera a T4) |
| W2-T5 | **#129** Retomar `.worktrees/i129` (estaba en la G1 final): cerrar la G1 y la G2. De sus MEDIO hay que hacer antes de habilitar la escritura: los destinos que ejecutan algo (npm `.cmd`, Claude Desktop, Windows Terminal y VS Code) y `PowerShell\Modules` con OneDrive. El resto, como subtareas en el #129 | `crates/dayana/src/policy/windows/paths.rs` + pruebas | `gan-generator` | Linux + Wine | — (**choca con D1** en `policy/windows`) |
| W2-T6 | **#137** Igualar la lista de lectura sensible de Windows con la de Linux (`.claude.json`, `.cargo\credentials.toml`, `.config\git\credentials`, `.vault-token`, `.password-store`, `.terraformrc`, `.gem\credentials`, rclone e historiales de shell). Cambia ADR-68: **DECIDE ANDRÉS** (recomendado: sí, la misma lista que Linux) | `crates/dayana/src/policy/windows/paths.rs`, `docs/arquitectura-windows.md` (ADR-68) | Grok `composer-2.5` | Linux + Wine | W2-T5 y el visto bueno de Andrés |
| W2-T7 | **#131 tanda 3** (`mkdir`, `move`, `copy`, `write`). Retomar `.worktrees/i131c`, rebasar sobre `main` con T5 y T6, aplicando la sonda del 05: `FILE_OPEN_REPARSE_POINT` obligatoria en toda creación, `NtSetInformationFile` para renombrar y `Zone.Identifier` en la copia. Quitar la prueba «no se ejecutan en Windows» del #129. Borrar `.worktrees/i131` y `sonda131` si ya no sirven | `crates/dayana/src/exec.rs` (l.~743), módulo `fs` de Windows, `crates/dayana-win32/src/` | `tdd-guide` → `gan-generator` | Linux + Wine + **PC** (`#[ignore]`: escribir y mover en una carpeta temporal, unión colgante) | W2-T5 y W2-T6 (el #129 bloquea habilitar la escritura) |

**Orden:** T1 ∥ T4 → T2 ∥ T5 → T6 → T7 → T3.

**Descartar / DECIDE ANDRÉS:**
- **#114:** ya está decidido que las notas «sobre ti» piden aprobación siempre, pero **no se implementa hasta que Andrés añada lo que dijo**. Se queda en `status: waiting`, sin tarea.
- **#137:** decisión de Andrés (ver T6).
- **#131, MEDIO aplazado** «enlace duro hacia "nunca" da confirmación»: se descarta y queda como está, porque la tarjeta ya pide aprobación (ADR-68 lo acepta). Los demás MEDIO del #131 son de D1/#144.

**Riesgos y choques:**
- **Con D3** en la isla (T2, T3).
- **Con D1** en `policy/windows/paths.rs` (T5-T7): D1 #144 no toca `paths.rs` hasta que se fusione T7, o se acuerda el orden.
- **Con D4** en W-10c (T4).
- `w-10c-a` tiene conflictos a medias: si no se resuelven con poco trabajo, rehacer T4-T5 desde `main`.
- T7 es la tarea más grande y RF-05 (archivos): G2 completa, con SEC.

---

## Pruebas en el PC para que la orquestadora cierre #105, #43 y #46
- **Voz (W1-T3/T4, con Andrés delante):** «Dayana, ¿qué hora es?» de un tirón y en dos tiempos; 2 min con música sin aceptaciones falsas; RSS en reposo ≤ 100 MB y vuelta al reposo tras la orden.
- **`sudo` + UAC (W1-T1):** «ejecuta sudo reg query HKLM\SOFTWARE» → la ventana de Dayana, el UAC y el resultado; S11; y después, que la ventana se siga abriendo desde la isla (W2-T1).
- **#148:** `--sudo 1` ×3 → la ventana se abre desde la isla y con `--window`; con un `sudo` real aprobado y otro cancelado, lo mismo.
- **#43 (isla, W-10a) y #150:** UIA de la posición y el tamaño en los 4 bordes, al 100 % (y al 125/150 % simulado), con una tarjeta en `left`/`right`, y los mismos nombres accesibles.
- **#46 (W-11a, notas):** crear, editar y borrar una nota en la ventana; el aviso salta a su hora.
- **#85:** `git status`, `dir`, `findstr`, `where` y `winget list` con la barrera a integridad Baja; `OpenProcess` VM_WRITE denegado.
- **#131/#45:** las `#[ignore]` de `fs` (escribir y mover en una carpeta temporal) y las de W-10c (fondo, captura, cerrar un proceso y `wt`/Claude Code).
- **#135:** `-WhatIf` y la instalación real del VC++ con UAC.

No he leído los commits de `i85`, `i129`, `i131c`, `w-10c` ni `w-10c-a` (no tengo Bash). Los puntos de partida salen de `sesiones.md` y hay que confirmarlos con `git log` antes de encargar. Tampoco he comprobado dónde está `install.ps1` ni el archivo `.slint` de la isla.

## Decisiones de Andrés (2026-12-09)
Aceptó todas las recomendadas de este plan («DECIDE ANDRÉS»). Quedan anotadas en cada issue.
