# Bitácora · Cierre de la fase 2

**Fecha:** 2026-11-13 · **Fase:** 2 · **Commits:** `ac77866`..`c84d6de` (47 commits; el último, `c84d6de`, son los arreglos de la G2 de toda la fase y la limpieza) · **Plan:** `docs/planes/fase-2.md`, §4 «Cierre de la fase 2» (§4.1 y §4.2).

**Estado:** cierre técnico hecho: G1, G2 en tres rondas más re-revisión, y limpieza. **La G3 real sigue pendiente en el PC del usuario** (sección 6). La fase no se da por cerrada del todo hasta esa sesión: el criterio de `sudo` real y las pruebas de punta a punta del plan (§4, puntos 7 y 8) dependen de ella.

## Qué se construyó en la fase 2 y por qué

La fase 2 pone en marcha las herramientas del PC con aprobación (RF-05). Cubre RF-04.4, RF-05, RF-07, RF-08.1, RF-08.3, RF-08.5 a RF-08.8 y CC-09. No hay voz (fase 3), isla ni ventana (fase 4), Meet ni Calendar (fase 5) ni instalador (fase 6).

Las unidades están en orden. U05, U06, U07 y U15 se partieron en dos bitácoras (`a` y `b`), y U02b es un arreglo de seguridad posterior. Son 21 identificadores en 25 bitácoras.

| Unidad | Commit | RF / ADR | Qué construye |
|---|---|---|---|
| U00 | `3a848f4` | CC-03, CC-04 | Preparación: `deny.toml`, `cargo deny check` y el banco `wake_bench` tras la feature `bench`. |
| U01 | `9b69b2e` | RF-05.1 a 05.4, 05.10, ADR-12, CC-09.1, CC-09.8 | Tipos de la política (`ApprovalId`, `Decision`, `Risk`, `Authorized`), árbol `Action` y `authorize`. |
| U02 | `4ea65f7` | RF-07.2, RF-05, D-14, CC-07.2, CC-09.5, CC-03.3 | `Action::parse` estricto y rutas protegidas (`policy/paths.rs`, falla cerrado). |
| U02b | `04aa91d` (bitácora `58786b8`) | RF-05, RF-07.2, D-14, CC-03.3 | Arreglo: las rutas tras `/proc/<pid>` (`root`, `cwd`, `fd`, `task`) se niegan siempre. |
| U03 | `e87dab4` | RF-07.1, ADR-19, R-20 | Ejecutor: grupo de procesos, stdin cerrado, 8 KB por canal, plazo y cancelación (TERM, 2 s, KILL al grupo). |
| U04 | `3404872` (merge `d73dab7`) | RF-05.1, 05.3, 05.4, ADR-12 | Máquina de aprobaciones: una pendiente, 2 min (5 min en `sudo`) y texto ligado a la acción. |
| U05a | `199f00b` | RF-05.4, RNF-04, ADR-16, R-15 | Aprobaciones por D-Bus (`Approve`/`Reject` con `&self`), quién aprueba qué, propiedad `Approval` y s/N en `--send`. |
| U05b | `0a46180` | RF-08.1, ADR-20, RNF-04 | `Cancel()`, cierre ordenado (SIGTERM con 5 s de gracia) y turno cancelado si el cliente se va. |
| U06a | `81fb5e7` | RF-07.1, 07.6, 07.7, RF-05.5, CC-09.2, 09.5, 09.6, 09.9 | Clasificación por lista negra (`policy/blacklist/`): `shlex`, git local y remoto, `sudo`, búsquedas en carpetas. |
| U06b | `d86388a` | RF-07.1, 07.11, RF-05.4, ADR-19, CC-09.10 | `run_command`: argv directo para lo permitido; `bash -f +B -c` solo para lo aprobado. |
| U07a | `8750278` | RF-05.1 a 05.3, RF-08.3, ADR-20 | Bucle con herramientas (hasta 8 pasos), `tool_result` a 8 KB y registro de `actions`. |
| U07b | `5e55b60` | ADR-18, CC-09.1, R-3, R-9, R-16 | Contenido ajeno marcado como `tainted`, transcripción sin contenido ajeno y respaldo con herramientas sin 400. |
| U08 | `b6efdab` | RF-07.2, D-14, CC-09.9 | `fs{search, read, list}`, con `O_PATH` y ruta real comprobada tras abrir. |
| U09 | `9c66ca6` | RF-05.8, RF-07.2, CC-07.2, D-2 | `fs{mkdir, move, copy, trash}`; `trash` con `gio` solo tras aprobación. |
| U10 | `49df86b` | RF-05.6, RF-07.10, CC-07.2, D-2, R-19 | `fs{write}` con diff: el original se prepara antes de preguntar y la escritura es atómica. |
| U11 | `86b43f9` | RF-05.5, RF-05.7, ADR-17 | `sudo` en el demonio con `pkexec`; ejecuta solo la copia que mostró la ventana. |
| U12 | `1b47887` | RF-05.5, REQ §5.4, ADR-10 | Ventana `dayana-ui --sudo <id>` en GTK4 + libadwaita; «Ejecutar» solo con la ventana activa 1,5 s. |
| U13 | `9334edb` | RF-07.3, 07.4, 07.9, RF-08.8, CC-09.1, 09.3, ADR-19 | Escritorio: fondo (`gsettings`), webs y búsqueda (`xdg-open`), apps (lector `.desktop` propio) y portapapeles (`wl-clipboard`). |
| U14 | `7483ef4` | RF-07.5, REQ §5.5 | Música por MPRIS: reproducir, pausar, siguiente, anterior y estado. |
| U15a | `1e4b64a` | RF-08.5, RF-08.7, RF-05.10 | Volumen y micrófono (`wpctl`), bloquear y suspender; apagar, reiniciar y cerrar sesión con `Confirm(Power)`; batería por sysfs. |
| U15b | `4078c10` | RF-07.9, RF-05.10, D-3 | Procesos: lista de los cuatro uid propios y cierre con `pidfd`, con lista protegida. |
| U16 | `181b842` | RF-08.6 | Wi-Fi (`nmcli`, solo redes guardadas por `uuid`) y Bluetooth (`bluetoothctl`, solo emparejados confirmados). |
| U17 | `f8248cf` (+ `e3eb38c`) | RF-07.8, REQ §5.7, ADR-19, R-13 | Sesiones de Claude Code con `systemd-run --scope` y `gnome-terminal`: nueva, continuar, reanudar y listar. |
| U18 | `f589e84` | RF-07.12, RF-04.4, CC-07.5, CC-09.1, 09.8, D-8 | Notas (`add`, `list`, `search`) en SQLite, recordatorios en hora local y UTC, y bloque «sobre ti» en el prompt. |
| U19 | `811b714` (bitácora `282dce3`) | CC-09.10, RF-05, R-21 | El demonio es *subreaper* y recoge a sus descendientes por SIGCHLD. |

## La G1 de toda la fase

Las cifras son las del plan (§4.1 y la ronda D). El G1 de la ronda D es el que vale. El de `282dce3`, al cerrar U19, dio 1 543 pruebas y 10,5 MB.

- `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings` y `cargo deny check`: limpios.
- `cargo test --workspace`: **1 563 pruebas ×3**, en verde.
- `cargo test -p dayana-voice --features bench`: **39 del banco**, en verde.
- RSS del demonio en *release* en reposo: **10,7 MB**, frente a 9,0 MB en F1. Diferencia de +1,7 MB, dentro del criterio de ±3 MB de `plan-general` §8.2.

## La G2 de toda la fase

Alcance: `6a468db..HEAD`, unas 24 000 líneas de producción. Cada revisor miró lo que cruza unidades. Son cinco revisores: R (corrección), SEC (seguridad), SF (fallos silenciosos), PT (pruebas) y TD (diseño de tipos).

### Ronda 1 (2026-11-12)

- **Resultado:** aprueban SEC, R, SF y PT. **TD bloquea con 1 ALTO** y no hay ningún CRÍTICO.
- **TD ALTO A1, se podía fabricar una aprobación:** `Decision::Approved { id, by }` era pública y `Copy`, `ApprovalId::new` también era pública, y `authorize` era pública. Con eso se producía un `Authorized` de un `Confirm` (incluso de `Sudo`) sin que nadie aprobara.
- **SEC:** la tabla de herramienta, riesgo y aprobación confirma que ninguna acción crítica se ejecuta sin aprobar.
- **PT:** 20 de 21 mutaciones del núcleo de la política mueren. Todos los RF de F2 tienen prueba y no hay intermitencias en 3 pasadas.
- Los MEDIO y BAJO de los cinco se repartieron en las rondas A, B y C, o se justificaron. El plan no detalla cuáles de TD B2 a B6 se hicieron (ver sección 5).

### Ronda A: seguridad y tipos (2026-11-12)

Se hizo en serie con la B porque tocan los mismos archivos.

- **Arreglado:**
  - TD A1: `Granted { id, by }` con campos privados, sin `Clone`, `Copy` ni `Default`. Su constructor solo lo usa `Approvals::answer`; `for_tests` es `cfg(test)`. `Decision::Approved(Granted)` deja de ser `Copy` y `authorize` consume la decisión. Cuatro `compile_fail` nuevos.
  - TD M1: `Authorized` guarda un `Clearance { Free, Approved(Reason, Granted) }`, y así un `Confirm` sin aprobación no se puede representar. Se quitan los chequeos imposibles de `system`, `net`, `desktop`, `claude_code` y `command`.
  - TD M2 y M3: `kill`, `kill_in` y `media::run` reciben `&Authorized`; `CmdSpec`, `CommandRunner` y `RealRunner` quedan `#[doc(hidden)]`.
  - TD M4: `insert_action` rechaza `Confirm` + `NotRequired` + lanzada (heurística sobre los campos, ver ronda D).
  - TD B1 = SEC B1: los `error!` de ramas imposibles registran solo `Action::kind()`.
  - SEC M1: `PolicyEnv` lleva `config_dir` y `data_dir` reales; la política protege las carpetas de Dayana aunque cambie XDG.
  - SEC M2: se amplían las listas de rutas protegidas (`CONFIRM_READ` a 45 y `CONFIRM_WRITE` a 40, con `~/.claude` entera; en proyectos, `.claude/settings*.json`, `.claude/hooks` y `.mcp.json`).
  - SEC M3: lista negra con `gjs`, `gjs-console`, `gapplication`, `gtk4-launch` y `xdg-terminal-exec`, y sus filas en `security.rs`.
  - SEC B5: en `claude_code` y `wallpaper`, la aprobación `ProtectedPath` muestra la ruta real cuando no coincide con la pedida.
  - PT M-1: 8 filas de forja en `security.rs` (`gh pr merge`, `gh issue close`, `glab mr merge`, `glab issue close`, borrar ramas remotas, `glab repo delete`, `gh release delete`).
- **Justificado:** nada en la ronda. El límite que queda (un `Granted` prueba que alguien contestó en *un* `Approvals`) se marcó para la re-revisión.
- **Mutaciones:** la de «`FORGE_READ` con merge y close» ahora muere. El plan no da más conteos para esta ronda.
- **Cambios de comportamiento aceptados por el orquestador:**
  - una `Allow` aprobada queda como `Free`;
  - mover una carpeta `.claude` pide aprobación;
  - `fs.read` de `~/.claude/projects` pasa a `Confirm`;
  - dos pruebas de `tests/process.rs` pasan a ser de unidad, porque `authorize` ya niega esos pid.

### Ronda B: comportamiento (2026-11-12)

- **Arreglado:**
  - R M1: un solo ayudante, `tools::blocking(job, cancel, grace)`, con `biased`: la cancelación gana y, si el token ya estaba cancelado, no se lanza nada. Lo usan `gate`, la reautorización, `command` (`run` y `run_sudo_in`), `desktop::wallpaper` y `claude_code::launch`. `fs::off_thread` va sobre él.
  - R M2: en `claude_code`, `prepare` y `find_program` van dentro de `blocking`.
  - R M3: `shortcut:` en `reaper::watch`.
  - R B5: `credentials` tiene un plazo de 2 s y deniega si vence.
  - SF M1: marca de recorte «…[recortado, N caracteres más]» en `quote`.
  - SF M2: `NotePage { notes, more }` con `LIMIT 21`, y el aviso de «hay más».
  - SF M3: Wi-Fi y Bluetooth. Si no se entiende ninguna línea, `NOT_UNDERSTOOD`; si se entienden solo algunas, «(N líneas no se entendieron)»; y «(+N redes más)» tras el recorte.
  - SF M4: `Ended::SignalsClosed` acaba en `StartError::Stopped` (camino de error, código `START_FAILED`). No se confunde con una señal.
  - BAJO de SF (B1, B3 a B8) y de PT (M-2 a M-4, B-1): «y N más», contador de baterías ilegibles, `may_land`, `error!` sin motivo propio, márgenes de los plazos y `recv_timeout` de 10 s en `claude_code`.
  - PT M-2: prueba de zona horaria en un subproceso con `TZ` (`reminders_follow_the_time_zone_of_the_process`): Bogotá, Madrid y el hueco del cambio de hora (`InvalidReminder`). **Depende de tzdata.**
  - PT M-3: las pruebas que dependen de `0o000` se saltan explícitamente como root.
- **Justificado:**
  - R M2 en `system`, `desktop` y `net`: son `stat` sobre las 6 carpetas de `SYSTEM_PATH`, que están en la caché de páginas.
  - R M3 con `shortcut:`.
  - Las 4 esperas de solo lectura con su propio `select!` pasan a la ronda C.
- **Abierto:** no hay prueba de punta a punta de «cancelar justo tras aprobar», porque no es determinista. La cubren el ayudante y la prueba de unidad con la BD. R B5 tampoco tiene prueba, porque haría falta un bus que no conteste.
- **Mutaciones:** la de zona horaria (PT M-2) muere. El plan no da más conteos para esta ronda.
- **Cambio de comportamiento:** al cancelar tras aprobar, la fila de `actions` queda `aprobada` + `cancelada`, con el motivo `cancelada_antes_de_ejecutar`. Al cancelar en la primera comprobación de `gate`, la fila se escribió con riesgo `Deny(...)`. La ronda D lo corrigió.

### Ronda C: limpieza (`refactor-cleaner`)

Sin cambio de comportamiento. G1 del orquestador: 1 559 pruebas ×3 y 39 del banco.

- **Hecho:**
  - `tools::done` y `CANCELLED` únicos (D1);
  - `dayana_common::{truncate_chars, cut_chars}` (D2);
  - `redact.rs` con `hide_secrets`, y `turn::close_cancelled` (D3);
  - `procfs.rs` con `PROC_ROOT`, `read_ppid` y `ancestors`, en modo `strict` para `caller` y tolerante para `process` (D4);
  - se borran `CmdEnv::Inherit` e `is_withheld`, con sus pruebas (R B4);
  - un `ApprovedBy` único en `dayana-common`;
  - `ApprovalKind::as_wire/from_wire`;
  - `PolicyEnv::for_tests` y `tests/common/policy_env.rs`;
  - `From<&ApprovalView> for ApprovalWire`;
  - las 4 esperas de solo lectura, sobre `tools::blocking`;
  - los BAJO de U19.
- **Saltado, con motivo:** D5 (las banderas de `SUBDIR` no son idénticas entre `fs` y `claude_code`) y D7 (los textos y las causas no coinciden).
- **Resultado:** unas 300 líneas netas menos.
- **No consta en el plan:** D6 (entorno de los procesos hijos), las unificaciones 4 a 12 de TD, y D8 (archivos grandes: el plan dice «no bloquea»). Ver sección 5.

### Re-revisión, ronda 2 (2026-11-13)

Aprueban los cinco: TD, SEC, R, SF y PT, **sin CRÍTICO ni ALTO**.

- **TD:** A1 queda cerrado para la fabricación directa de una aprobación.
- **SEC:** ninguna acción crítica se ejecuta sin aprobar; las filas de `actions` dicen la verdad; la cancelación no deja nada ejecutado sin registrar; la ronda C no debilita nada.
- **PT:** 18 de 22 mutaciones mueren. Una de las supervivientes es equivalente. Las otras tres corresponden, según mi lectura, a los hallazgos PT N-1, N-2 y N-3 de la ronda D; el plan no lo asocia de forma explícita.

**Corrección del orquestador al texto de la ronda A (TD N1).** Lo escrito allí, «desde fuera de la biblioteca ya no se puede», era **falso**. `Approvals::new`, `request_with` y `answer` son públicos, así que un código Rust externo puede crear su propio `Approvals` y aprobarse a sí mismo. Es lo que hace `tests/common/approve.rs`. Lo que A1 cerró es la fabricación directa de una aprobación y su reutilización. El autoaprobarse con una instancia propia **sigue siendo posible**. Se acepta y queda justificado:

- ADR-12 protege contra errores de programación, no contra código malicioso dentro del proceso;
- el modelo no escribe Rust;
- quién aprueba lo decide el llamador D-Bus verificado (`caller.rs`), y el demonio usa una sola instancia.

**Otros aceptados en la re-revisión:** TD N2 (el `by()==SudoWindow` de `run_sudo_in` es redundante e inofensivo), `Chain` con campos públicos, `CmdEnv` con una sola variante, SEC BAJO-2 (`real == pedida` también rechaza `..` y el home tras un enlace; falla cerrado), SEC BAJO-4 y R B2 (`HALF_DONE`, con su `shortcut:`), SF BAJO-4 y PT B-a a B-c.

### Ronda D (2026-11-13): última ronda de tres

Son los MEDIO que quedaban y los BAJO baratos. No hubo re-revisión aparte: eran MEDIO y BAJO, y la sección §7 del plan solo exige repetirla tras un CRÍTICO o un ALTO. Cada arreglo tiene su mutación verificada.

- **Arreglado:**
  - TD N3: `NewAction.needs_approval` sustituye a `starts_with("Confirm")`. Lo calcula `turn::risk_columns` con `matches!(risk, Risk::Confirm(_))`.
  - TD N4, SF BAJO-1 y SEC BAJO-3: `Entry.risk` pasa a `Option<Risk>`. La fila «cancelada antes de comprobar» se registra como `sin_clasificar`, con `needs_approval = false`, y no como `Deny`.
  - PT N-3: las pruebas `a_cancel_while_gate_checks_logs_an_unclassified_cancelled_row` y `a_cancel_while_reauthorizing_logs_who_approved_and_does_not_run` comprueban las dos filas reales en la BD, con `max_blocking_threads(1)` y un `mpsc` que ocupa el hilo, sin gancho en producción.
  - PT N-1: el trabajo envía por un canal; si no se lanzó, la prueba recibe `Disconnected` y deja de ser una carrera.
  - SEC BAJO-1: en proyectos, escribir en cualquier ruta con un componente `.claude` y en `.mcp.json` pide aprobación. Leer sigue libre. Siguen libres `.claude-x`, `x.claude` y `.mcp.json.bak`.
  - SF BAJO-2: el `warn!` de `kill_in` lleva el motivo del corte (`broken`).
  - SF BAJO-3 y TD BAJO: el invariante «toda ejecución real pasa por `timed`» queda escrito; comentarios de `NotePage`, de `dbus.rs:674` (`unwrap_or(i64::MAX)`) y de `approval.rs`, corregidos según N1.
- **Justificado:**
  - PT N-2: `biased` no tiene prueba, porque el desempate «el *para* gana a un resultado listo a la vez» no es determinista. Si se pierde, el resultado se entrega igual y no se pierde nada. MEDIO justificado.
  - R M2 queda cerrado en `command` y `claude_code`; en `system`, `desktop` y `net` sigue la justificación de `SYSTEM_PATH`.
  - R B3: «para» tarda hasta `WRITE_GRACE` en una escritura. Se mide en la G3.
- **Mutaciones:** a mano, las 10 mueren. Se restauraron y se comprobó con `cmp` y `git diff`.
- **Sin acción:** SF BAJO-4.

**G2 de la fase: cerrada en 3 rondas** (ronda 1, re-revisión y ronda D), sin CRÍTICO ni ALTO abiertos.

### Cambios de comportamiento de toda la fase

- Mover o escribir en un `.claude` de proyecto pide aprobación; leer, no.
- `fs.read` de `~/.claude/projects` pasa a `Confirm`. `fs.copy`, `fs.move` y `fs.mkdir` piden aprobación para destinos protegidos, con la lista ampliada.
- `claude_code` y `wallpaper` se niegan si la ruta real no es la pedida (`FOLDER_CHANGED`, `IMAGE_CHANGED`).
- Las filas de `actions` cambian: `sin_clasificar` para la cancelación temprana, `needs_approval` en lugar de texto, y `insert_action` rechaza `Confirm` + `NotRequired` + lanzada.
- Notas, Wi-Fi y Bluetooth avisan cuando hay más resultados o líneas que no entendieron, en vez de dar un «no hay» falso.
- SIGTERM o SIGINT cerrados salen por el camino de error (`Stopped`).

## Atajos (`shortcut:`)

Son **77 marcas** en `crates/`. Las líneas son las del código al 2026-11-13. El listado de trabajo del orquestador tenía números desfasados (por ejemplo, `db.rs:276` está ahora en `db.rs:281`).

> **Nota del 2026-11-15 (corrección M6), marcas de `exec.rs`.** Las líneas de la tabla de abajo son de 2026-11-13. `exec.rs` tiene hoy 887 líneas, y las marcas se han movido (`git grep -n 'shortcut:' -- crates/dayana/src/exec.rs`):
> - `exec.rs:143` → **`:156`**. La parte de los descriptores heredados se cerró en F3-U00 (`50a7a80`, «ningún hijo hereda descriptores del demonio»). Queda un residuo con marca propia: un descriptor sin `CLOEXEC` abierto por otro hilo entre el barrido de `spawn_own` y el `fork`, y sigue sin `setsid` (ADR-22). La fila de la tabla queda **parcialmente cerrada**.
> - `exec.rs:173` → `:190` (`Detached` pierde stderr).
> - `exec.rs:440` → **`:457`** (sin plazo tras SIGKILL).
> - `exec.rs:450` → `:467` (`drain` lee todo lo que sobra).
> - `exec.rs:628` → `:701` (subenums con `(_)`). Sigue en la lista de disparadores vencidos.

Marcas con el disparador **vencido** (la fase en la que debían revisarse ya pasó):
- `anthropic.rs:29` y `:100`: «medir en F2-U06»; no hay medición registrada en las bitácoras de U06a y U06b.
- `compact.rs:15`: «contrastar con `usage.prompt_tokens` en F2-U06»; la comparación se hizo en F2-U07b, pero la marca no se actualizó.
- `tools/mod.rs:1041`: lo mismo; U07b dejó «subir a 1,4 o medir con `usage` al cerrar la fase», y el código sigue en 1,3 (ver sección 5).
- `turn.rs:1120`: «desglosar al darle manejador (F2-U09+)»; las dos variantes siguen con `Debug`.
- `exec.rs:628`: «desglosar cuando llegue el primero de su grupo (F2-U07+)»; los brazos siguen con `(_)`.

| `archivo:línea` | Qué se simplificó | Límite | Cuándo mejorarlo |
|---|---|---|---|
| `dayana-common/src/config.rs:216` | Lectura de la config con `metadata` y luego `open` | Carrera entre ambas; el atacante sería el mismo usuario | Si algún día se usa `libc`: `O_NONBLOCK` |
| `dayana-common/src/db.rs:281` | Rama de error del modo WAL sin prueba | Solo falla sin memoria compartida (p. ej. NFS) | Si se añade un VFS de pruebas |
| `dayana-common/src/db.rs:289` | Relectura en `IMMEDIATE` al crear la BD, sin prueba | Carrera de dos procesos que crean la BD a la vez | Si la ventana llega a crearla |
| `dayana-common/src/db.rs:462` | Hora local repetida del otoño se resuelve sin avisar | SQLite elige uno de los dos instantes | Si un aviso cae en esa hora (F5-U03) |
| `dayana-common/src/db.rs:489` | Búsqueda de notas con `LIKE` | Solo ignora mayúsculas ASCII («Ñ» no encuentra «ñ») | Si el usuario busca con tildes en mayúscula: columna normalizada o FTS5 |
| `dayana-common/src/db.rs:503` | Bloque «sobre ti» con tope fijo de 50 notas | Tope fijo | Si el bloque de 300 tokens crece |
| `dayana-common/src/secrets.rs:15` | Clave sin `zeroize` | El texto queda en memoria hasta liberarse | `sin-disparador` (riesgo aceptado, fuera del modelo §10.1) |
| `dayana/src/agent/compact.rs:15` | `estimate_session` no cuenta `native.raw` | Subestima thinking y firmas | Disparador vencido (ver arriba) |
| `dayana/src/agent/compact.rs:87` | La imagen cuenta como `[imagen]` | No los cientos de tokens que cobra el proveedor | Cuando la ventana adjunte imágenes (F4) |
| `dayana/src/agent/session.rs:115` | `seq` sale de la memoria, sin rehidratar desde la BD | Tras reiniciar se crea siempre una sesión nueva | Al reanudar una sesión: partir de `MAX(seq)+1` |
| `dayana/src/agent/turn.rs:222` | `send` con 8 parámetros por el `ToolCtx` nuevo | Clippy `too_many_arguments` permitido | Si crece: agrupar `input`, `new_session` y `now` |
| `dayana/src/agent/turn.rs:245` | `run` con los mismos 8 parámetros que `send` | Igual que `send` | `sin-disparador` |
| `dayana/src/agent/turn.rs:675` | Línea de log antes de ejecutar; si el proceso muere, queda sin fila | El registro no es atómico con la ejecución | `sin-disparador` |
| `dayana/src/agent/turn.rs:713` | `ts` de la fila es la hora del turno, no la de la acción | Hora menos exacta | Si el registro necesita la hora exacta: `Db::local_now()` |
| `dayana/src/agent/turn.rs:1120` | `summary` usa `Debug` en el resto de variantes | Hoy sin contenido; una variante nueva con contenido saldría entera | Disparador vencido («F2-U09+») |
| `dayana/src/daemon.rs:181` | Conversación en memoria hasta el fin del proceso | RAM en reposo de unos 9 MB | Si la RAM en reposo supera ~50 MB: soltarla |
| `dayana/src/daemon.rs:211` | SQLite síncrona en el único hilo | D-Bus no atiende mientras escribe (ms) | Si la latencia se nota: `spawn_blocking` |
| `dayana/src/daemon.rs:240` | Rama de error de la hora local sin prueba | Sin doble de BD | Si `Db` gana un doble de pruebas |
| `dayana/src/daemon.rs:374` | `lstat` y `chmod` separados | Carrera; el atacante sería el mismo usuario | Si se usa `rustix::fs`: `fchmod` con `O_NOFOLLOW` |
| `dayana/src/providers/build.rs:25` | `https_only` y URL fija de Anthropic sin prueba directa | Solo se prueba `build_with` | Si `build` gana lógica propia |
| `dayana/src/dbus.rs:303` | Adaptador real de `OwnerChanges` solo a mano | Sin prueba de integración automática | Si se automatiza (con dbus-daemon) |
| `dayana/src/dbus.rs:543` | Límite de avisos denegados global | No por emisor | Si aparece abuso: por emisor |
| `dayana/src/tools/system.rs:161` | Poweroff, reboot y logout: el demonio puede morir antes de escribir su fila | Riesgo para RF-08.3 | En F6: registrar antes de lanzar la orden (servicio y registro previo) |
| `dayana/src/exec.rs:143` | El hijo hereda descriptores sin `CLOEXEC` y la tty si hay terminal | Sin `pre_exec` (sería `unsafe`) | En F3, al decidir `unsafe_code` para la FFI: cerrar fds > 2 y `setsid` |
| `dayana/src/exec.rs:173` | `Detached` pierde stderr | Un `systemd-run` que falla solo deja su código (R-20) | Si hace falta diagnosticarlo: un archivo del registro o `journald` |
| `dayana/src/exec.rs:440` | Tras SIGKILL, la espera no tiene plazo | Un líder en estado D retiene el turno | Si se ve un turno colgado así |
| `dayana/src/exec.rs:450` | `drain` lee todo lo que sobra | Un `yes` gasta CPU hasta el plazo | Si se ve en la práctica: dejar de leer y matar el grupo pasado cierto volumen |
| `dayana/src/exec.rs:628` | `run` despacha los subenums con `(_)` | Sin desglose por variante | Disparador vencido («F2-U07+») |
| `dayana/src/providers/errors.rs:117` | Un 403 con JSON se trata como `Auth` (30 min) | Un 403 por región o WAF también desactiva el proveedor | Si aparece en la práctica: distinguirlo |
| `dayana/src/providers/errors.rs:160` | `retryDelay` solo con segundos enteros | «34.5s» se descarta | Si Gemini manda decimales: redondear |
| `dayana/src/providers/router.rs:88` | Tiempo que falta en minutos | Sin «a las HH:MM», que pediría zona horaria | En F4: la interfaz forma la hora |
| `dayana/src/reaper.rs:69` | Registro de hijos propios como `BTreeSet` | Un pid reutilizado durante la vida del `Own` | Si se ve alguna vez: pasar a contador |
| `dayana/src/reaper.rs:184` | Un barrido de `/proc` por cada SIGCHLD | Coste con muchos hijos seguidos | Si se ve coste: agrupar señales con una espera de 50 ms |
| `dayana/src/tools/desktop.rs:196` | `.desktop` sin escapes ni `Name[es_ES]`, `TryExec` ni `OnlyShowIn` | Nombres con escapes se muestran con su barra | Si aparece en `list_apps` |
| `dayana/src/tools/desktop.rs:245` | Cabecera de imagen: no SVG, AVIF, HEIC, TIFF ni JPEG XL | GNOME los muestra y Dayana no | Si el usuario los usa |
| `dayana/src/tools/desktop.rs:271` | Lector de apps sin subcarpetas de `applications/` ni Flatpak y Snap | Apps que faltan | Si falta alguna app en la G3 |
| `dayana/src/tools/desktop.rs:384` | Texto del portapapeles en el argv de `wl-copy` | Visible en `/proc/<pid>/cmdline` para el mismo usuario | Cuando `CmdSpec` admita stdin |
| `dayana/src/tools/desktop.rs:780` | `not_copied` depende del texto en inglés de `wl-paste` | Un portapapeles vacío puede decir «no se pudo leer» | Se comprueba en la G3 |
| `dayana/src/tools/desktop.rs:798` | Código 0 de `gsettings` no prueba que dconf guardara | Verificación parcial | Se comprueba en la G3 |
| `dayana/src/tools/desktop.rs:851` | `image_uri`: la imagen puede cambiar entre la comprobación y GNOME | TOCTOU; `gsettings` solo admite URI | `sin-disparador` («lo peor es un fondo con otra imagen») |
| `dayana/src/redact.rs:22` | `hide_secrets` solo reconoce ciertas formas | Un secreto escrito de otra forma queda a la vista | Si aparece otra forma en el registro |
| `dayana/src/providers/anthropic.rs:29` | `MAX_TOKENS` de 16 000 sin streaming, con 60 s de tiempo total | Una respuesta larga puede cortarse | Disparador vencido («medir en F2-U06») |
| `dayana/src/providers/anthropic.rs:100` | `effort` fijo en `low` | Pensado para la latencia de voz; sin medir con herramientas | Disparador vencido («medir en F2-U06») |
| `dayana/src/providers/http.rs:109` | `retry-after` solo en segundos | Una fecha HTTP se descarta | Si algún proveedor la manda |
| `dayana/src/providers/http.rs:133` | Detección de la clave en el cuerpo de error | No ve `\/` ni una clave cortada; puede tapar texto ajeno | `sin-disparador` (aceptado: la seguridad va antes que la clasificación) |
| `dayana/src/tools/notes.rs:130` | Bloque «sobre ti»: tokens = caracteres / 4 | Se queda corto con emoji o CJK | Si importa: contar con el tokenizador del proveedor |
| `dayana/src/tools/media.rs:122` | Lectura de reproductores en serie, 3 s en total | Con varios colgados, los últimos no se leen | Si en la G3 molesta: en paralelo |
| `dayana/src/tools/media.rs:433` | Con varios en pausa y sin último, gana el primero por nombre | No el que sonó más tarde | Si en la G3 elige mal: `PropertiesChanged` o la hora de la pista |
| `dayana/src/tools/command.rs:302` | `pkexec` que sale con 126 o 127 cuenta como `auth_cancelada` | Puede mezclarse con un fallo del propio programa | En la G3 de U12, si `pkexec` deja otra pista en stderr |
| `dayana/src/tools/net.rs:117` | `wifi_off` deja al modelo sin conexión para volver a encenderla | Sin otra conexión | Cuando haya órdenes locales sin modelo (voz, F3) o un modo sin conexión |
| `dayana/src/policy/caller.rs:227` | Sondeo cada 100 ms mientras hay una ventana `sudo` abierta | Coste pequeño | Si molesta: pidfd o `tokio::process` |
| `dayana/src/tools/mod.rs:58` | El hilo bloqueado sigue hasta que el disco responda | Su resultado se descarta; el hilo no tiene tope | Si llegan a acumularse: hilo propio con tope |
| `dayana/src/tools/mod.rs:1041` | Estimador chars/4 con factor 1,3 | Margen de ~1,6 % con AI Studio (F2-U07b) | Disparador vencido («contrastar en F2-U06») |
| `dayana/src/policy/paths.rs:149` | Error de E/S en una ruta `Never`, o en una raíz protegida que atraviesa `/proc`, da `Confirm` y no `Deny` | Aceptable: exige una carpeta ilegible o un enlace a `/proc` en la carpeta personal | `sin-disparador` |
| `dayana/src/policy/approval.rs:297` | Rama `cancel_wins` tras `try_recv` | Solo alcanzable con `multi_thread`; sin prueba determinista | Si el demonio pasa a `multi_thread` |
| `dayana/src/policy/blacklist/search.rs:32` | Letras con valor de grep, ripgrep, ag, ack y coreutils, fijas | Una letra nueva con valor contaría su valor como carpeta | Al actualizar esos programas |
| `dayana/src/policy/blacklist/git.rs:15` | Lista fija de subórdenes de git 2.47 | Un suborden nuevo pide aprobación (no se cuela) | Al actualizar git |
| `dayana/src/policy/blacklist/git.rs:103` | `rebase` no reescribe rutas dentro de una opción | Con `-C` se miraría contra home | `sin-disparador` («revisar si…» sin evento; caso límite) |
| `dayana/src/tools/fs.rs:67` | `WRITE_CAP` de 256 KiB; Myers sin plazo | Myers tarda 8 s con líneas repetidas; `std` de `similar` mete `bstr` | Si hace falta escribir archivos mayores: `std` con plazo de 2 s |
| `dayana/src/tools/fs.rs:380` | `trash`: comprobación y después `gio`, que abre por ruta | Ventana de carrera; el atacante sería el mismo usuario | Si se reimplementa la papelera sobre el descriptor |
| `dayana/src/tools/fs.rs:818` | `move` no cruza a otro disco (D-2) | `XDEV` da error | Si se pide a menudo: copiar y borrar el original |
| `dayana/src/tools/fs.rs:915` | Entrada que pasa a enlace entre `statat` y `openat`, sin prueba | Hacen falta hilos para probarla | Si cambia cómo se abre (`NOFOLLOW` la cierra igual) |
| `dayana/src/tools/fs.rs:985` | Carpeta copiada a medias no se limpia | Queda la copia parcial | Si `copy` de carpetas se usa a diario: a la papelera |
| `dayana/src/tools/fs.rs:1042` | Archivo nuevo pierde propietario, ACL, xattr y enlaces duros | Atributos del original no copiados | Si alguien edita así archivos compartidos: copiarlos |
| `dayana/src/tools/fs.rs:1043` | Temporal `.dayana-<pid>-<n>.tmp` queda si el proceso muere | Basura en la carpeta | Si llega a pasar: `O_TMPFILE` y `linkat` |
| `dayana/src/tools/fs.rs:1044` | Archivo nuevo no sella su carpeta | Puede crearse en otra carpeta libre | Si importa: sellar `(dev, ino)` |
| `dayana/src/tools/fs.rs:1122` | Ventana mínima entre `statx` y `rename` | El atacante sería el mismo usuario | Si Linux da un `rename` condicionado al inodo |
| `dayana/src/tools/fs.rs:1124` | `NOREPLACE` da `EINVAL` en FUSE y vfat | Un archivo nuevo no se crea en esos discos | Si alguien escribe en esos discos: `linkat` + `unlinkat` |
| `dayana/src/tools/fs.rs:1139` | `copy_file` sin tope de bytes | Una copia enorme puede llenar el disco | Mirar el espacio libre antes, si llega a pasar |
| `dayana/src/tools/fs.rs:1176` | Ventana entre mirar y quitar un archivo creado | El atacante sería el mismo usuario | Si Linux da un `unlink` por descriptor |
| `dayana/src/tools/claude_code.rs:254` | Plazo de búsqueda mirado entre entradas | Una llamada sobre un montaje colgado puede bloquear más de 2 s | Si pasa en la G3 o en uso real: hilo con plazo propio |
| `dayana/src/tools/claude_code.rs:385` | `encode_folder`: codificación R-13 (hipótesis) | Un `-` por unidad UTF-16; pierde información (`a.b` = `a-b`) | Comprobar con carpetas reales en la G3 y corregir la regla |
| `dayana/src/tools/claude_code.rs:645` | Comprobación de la carpeta y después `chdir` de la terminal | La carpeta puede cambiar en medio; `gnome-terminal` no admite descriptor | Si se cambia de terminal |
| `dayana-ui/src/main.rs:88` | `--send` solo espera la respuesta de esta llamada | Sin conversación interactiva | En F4, con la ventana |
| `dayana-ui/src/main.rs:103` | `watch_approvals` contesta cualquier aprobación pendiente | También la de otro turno | En F4: atarla al turno cuando haya varios clientes |
| `dayana-ui/src/lib.rs:23` | La regla de «texto no vacío» solo la aplica `parse_args` | Sin constructor | En F4 (hará falta un constructor) |
| `dayana-ui/src/lib.rs:129` | Dos clientes con el mismo texto a la misma sesión pueden cruzar respuestas | Sin id por turno en la señal | En F4: id por turno |

77 marcas, 7 sin disparador.

## Pasa a fases siguientes

- **R-22 (F4):** `Window` en positivo. Un comando aprobado que lanza `dayana-ui` fuera del árbol del demonio (`systemd-run --user`, `gnome-terminal`, `tmux`, `at`, `gio launch`, `ssh` a la propia máquina) llega a `Window`. Faltan `flatpak-spawn --host` y `bwrap` (SEC B2).
- **`KillMode=control-group` (F6):** el instalador fija la unidad de systemd con este valor, por defecto. Nada de `process` ni `mixed` (SEC M3).
- **TD M5, `SessionId` y `Role` en `dayana-common` (F4):** aplazado, porque hoy cruzan el bus como `u64` y `&str`, validados en el demonio.
- **`screenshot` y `close_app` (F4/F5):** tienen `Allow` y llevarán su revisión de seguridad al implementarse (SEC B3). Hoy dicen «todavía no disponible».
- **`CLAUDE.md` de la raíz de un proyecto:** sigue libre, sin aprobación al escribirlo. No se pidió; queda anotado (SEC BAJO-1, ronda D).
- **Para F4 (de U05a, U05b y U10):**
  - la isla y la ventana muestran «no había nada que parar» cuando `Cancel()` devuelve `false`;
  - `--send` y la ventana atan la aprobación al turno;
  - la isla no guarda ni registra el diff que viaja por el bus (SEC M3 de U10 → F4-U03).

**Encontrados al redactar este cierre** (no están en el encargo; las fuentes no dicen que se hicieran):
- **Partir `fs.rs` y `turn.rs`.** Tienen 3 235 y 1 473 líneas. U09 y U07b dejaron «partir al cerrar la fase» con `refactor-cleaner`. La ronda C no lo hizo: el plan trata los archivos grandes como «no bloquea» (D8).
- **Factor del estimador de tokens (× 1,3).** U07b dejó «subir a 1,4 o medir con `usage` al cerrar la fase». Sigue en 1,3, con margen de ~1,6 %.
- **R-9 de OpenRouter, sin medir.** U07b: «se mide al cerrar la fase». `plan-general` §8.2 pide «R-3 y R-9 cerrados con datos reales». Pendiente.
- **Criterio «vuelve al reposo tras 10 turnos con herramientas»** (`fase-2.md` §4, punto 6). Ninguna bitácora registra esa medición.
- **Unificaciones de TD 4 a 12 y D6** (`child_env`): el plan no dice si se hicieron ni si se saltaron.
- **`UNKNOWN_TOOL`** (U07b): hoy solo está en `turn.rs`, sin duplicado en `tools/mod.rs`. El plan no lo registra como hecho.

## Pendiente en el PC del usuario: sesión de escritorio

Una sola sesión, con sesión gráfica, NetworkManager, Bluetooth, Edge, `pkexec` y polkit. Es la G3 real que se dejó pendiente en las bitácoras. No son resultados, son pasos.

- [ ] **U02b:** una ruta normal (Documentos, escritorio, descargas) no se niega. Solo se niegan las rutas que atraviesan `/proc/<pid>`.
- [ ] **U12:** la ventana `sudo` con `pkexec` y polkit. Comprobar que `wl-clipboard` funciona, que `OwnerChangedStream` no emite al empezar y que la ventana no se ensancha. Comprobar el `chdir` de `pkexec` (**SEC B6**). Si mutter abre la ventana sin foco, añadir «Haz clic en la ventana para activar Ejecutar» (SF B-1).
- [ ] **U13:** elegir una imagen de fondo; webs y búsqueda (`xdg-open`); apps (lector `.desktop`); portapapeles con `wl-paste` (texto en inglés); `systemd-run --scope` no mata la app con su plazo de 15 s; `gsettings` guarda el valor.
- [ ] **U14:** pausar, reanudar, siguiente y «¿qué suena?» con música en Edge. Riesgo: Edge puede no exponer MPRIS.
- [ ] **U15a:** subir y bajar el volumen, silenciar y activar el micrófono, `mute`; bloquear (también desde el servicio de usuario, R M1); `poweroff` → rechazar → no pasa nada; batería real; `XDG_RUNTIME_DIR` con `wpctl` y `gnome-session-quit`. Suspender, solo si el usuario quiere.
- [ ] **U15b:** la lista de procesos real; cerrar un `sleep 1000`; rechazar `gnome-shell` y `gcr-ssh-agent`; ver «(protegido)» en `ssh-agent` y `gnome-keyring`.
- [ ] **U16:** listar redes y auriculares; comprobar el formato real de las salidas y sustituir las *fixtures* sintéticas de `tests/fixtures/system/` (actualizar `ORIGEN.md`); comprobar `rfkill`. `wifi_connect` solo si el usuario lo quiere.
- [ ] **U17:** sesiones de Claude Code en `gnome-terminal`; que sobreviven a reiniciar Dayana (R-14), con `systemd-cgls`; codificación R-13 con carpetas reales; sustituir las *fixtures* de `tests/fixtures/claude/`.
- [ ] **U18:** el cambio de hora real. Pedir un aviso en una hora que no existe en el cambio de hora de la zona: debe responder «esa hora no existe…» y no guardar nada. En la VPS la zona es UTC.
- [ ] **U19:** Edge y la terminal en su *scope*: `ps -o pid,stat --ppid <demonio>` sin zombis; `systemd-cgls --user-unit <scope>` las muestra; reiniciar Dayana no las cierra.
- [ ] **Punto 7 del §4 del plan:** «¿cuánto espacio libre tengo? Luego instala glab», con `df -h` (`Allow`) y `sudo apt-get install -y glab` por la ventana y polkit. Comprueba también CC-09.4. Lo ejecuta el usuario, no el agente.
- [ ] **Punto 8 del §4 del plan:** `gh auth login` y `glab auth login`, hechos por el usuario. Después, «lista mis repos» (`Allow`) y «crea un issue de prueba» (`Confirm(GitForge)`), que hay que **rechazar**.
- [ ] **Medir en la G3:** que «para» en una escritura tarda hasta `WRITE_GRACE` (R B3).

## Cómo comprobarlo a mano

1. Pruebas automáticas: `cargo test --workspace` (1 563 en verde, ×3) y `cargo test -p dayana-voice --features bench` (39). Además `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings` y `cargo deny check`.
2. Memoria en reposo: con el demonio arrancado, `grep VmRSS /proc/$(pidof dayana)/status`. Debe quedar en unos 10–11 MB, que es el valor medido.
3. Arranque y texto: `./target/release/dayana`, y en otra terminal `./target/release/dayana-ui --send --new "hola"`.
4. Aprobación s/N: pedir una acción crítica por `--send`. Aparece «¿Apruebas? [s/N]». Sin terminal, rechaza.
5. Ventana `sudo` sin demonio: `dayana-ui --sudo 5` da código 1 y no abre ventana. `--sudo 0` y `--sudo 5 x` dan código 2.
6. Rutas protegidas: pedir a Dayana que lea `~/.ssh` o `secrets.toml`. Debe pedir confirmación o negarse.
7. Registro (opcional): la tabla `actions` de `~/.local/share/dayana/dayana.db`, con `sqlite3`. Toda acción aparece, con si se aprobó.

## Prueba real de RAM con herramientas y límites de los proveedores (2026-11-13)

En la VPS, con el demonio de *release*, la configuración real y los datos en el *scratchpad*. Fueron 10 preguntas seguidas por `dayana-ui --send`, todas de herramientas de solo lectura (`fs`, `run_command`, `notes`, `claude_code`, `system`). Guiones: `scratchpad/g3f2-10turnos.sh` y `-b.sh`, este último con 30 s entre turnos.

- **RAM:** 10,5 MB en reposo; 13,8 MB tras el primer turno; 14,2 MB tras el décimo, y así sigue a los 30 s.
  - No vuelve a los 10,5 MB: el asignador conserva la memoria y la conversación sigue en memoria.
  - Cada turno añade unos 0,1 MB, con un pico (`VmHWM`) de 14,2 MB.
  - **Queda muy lejos de los 100 MB de CC-01**, y no crece sin límite.
- **Turnos completos: solo 4 de 10, con 8 herramientas ejecutadas, aun dejando 30 s entre turnos.** Los otros 6 recibieron «ningún proveedor disponible; vuelve groq en 1 min», una respuesta inmediata y veraz. Según el registro del demonio:
  - **AI Studio:** primero tiempos de espera y «alta demanda» del modelo (fallo transitorio, 30 s) y luego **«cuota agotada»** (3 600 s). La cuota del día se gastó con las pruebas reales de la sesión.
  - **Groq:** «límite de peticiones por minuto» una y otra vez. Con herramientas y la conversación creciendo, cada petición choca con los 8 K tokens por minuto del plan gratuito. **Esto es R-9 con datos reales.**
  - **OpenRouter:** «límite de peticiones por minuto» (60 s) una y otra vez. El clasificador sí distingue la cuota diaria (`free-models-per-day`, que da `QuotaExhausted`), así que estos eran límites por minuto de verdad.
- **Conclusión:**
  - El enrutador y sus enfriamientos se comportan como se diseñó: distinguen lo transitorio, el límite por minuto y la cuota, y nunca mienten.
  - **Con las cuentas gratuitas, un uso intenso con herramientas (más de un turno cada ~30 s) agota los tres proveedores.** Para el uso diario del usuario seguramente basta, pero hay que decírselo.
  - Opciones para más adelante: un plan de pago en un proveedor, otro modelo gratuito con más tokens por minuto, o resumir antes para que las peticiones a Groq ocupen menos.

## Nota de la fase

`agent-evaluator`, 2026-11-13. Rúbrica de 1 a 5 del plan, §4 punto 5.

| Eje | Nota | Motivo principal |
|---|---|---|
| Corrección | 4,3 | Sin CRÍTICO ni ALTO abiertos tras las tres rondas de la G2; los fallos reales de la ronda 1 están cerrados |
| Cumplimiento de los RF de F2 | 3,8 | Todos los RF tienen prueba, pero falta la G3 real de U12–U17 y U19: `sudo`/polkit/`pkexec`, escritorio y *subreaper* en vivo |
| Seguridad (RF-05) | 4,5 | `Granted` y `Clearance` hacen imposible un `Confirm` sin aprobar, con 4 `compile_fail`, y la tabla de SEC no encuentra ninguna acción crítica sin aprobación. Residuales aceptados: R-18, R-22, autoaprobarse con un `Approvals` propio y el mismo uid en el bus |
| Pruebas | 4,5 | 1 563 pruebas sin intermitencias; las mutaciones del núcleo mueren; las pruebas de CC-03.3 existen |
| Código | 4,0 | fmt y clippy limpios, sin `unsafe`, con ~300 líneas menos tras la limpieza. En contra: archivos de más de 2 000 líneas y 77 `shortcut:`, 7 sin disparador y 6 vencidos |
| Proceso | 4,2 | Se siguió el flujo de cada unidad, y la G2 transversal encontró lo que las de unidad no vieron. Se corrigieron dos errores propios: la *fixture* ignorada y la frase falsa de la ronda A |
| **Media** | **4,2** | Media aritmética (4,22). El evaluador propuso 4,3 por el peso de la seguridad; el orquestador deja la media real, igual que en F1 |

**Nota del orquestador:** el evaluador dio por abiertos TD N3, TD N4 y la ampliación de `.claude/`, pero ya los había cerrado la ronda D (`c84d6de`). La frase de TD N1 está corregida en el plan y en `approval.rs`.

**Mejoras para la fase 3:**
1. Hacer la sesión de escritorio en el PC antes de empezar con la voz.
2. Repasar los 7 `shortcut:` sin disparador y los 6 vencidos, y exigir el «cuándo mejorarlo» en los nuevos.
3. Partir `tools/fs.rs`, `tools/mod.rs`, `db.rs` y las pruebas de más de 3 000 líneas (`tests/turn.rs`, `tests/security.rs`) antes de que crezcan.
4. Medir CC-01 desde el principio de F3, con Whisper y Piper bajo demanda.
5. Medir R-9 de OpenRouter con datos reales y ajustar el factor de tokens ×1,3 (`tools/mod.rs`). Las dos cosas siguen pendientes de U07b.
