# Bitácora · Cierre de la fase 4

**Fecha:** 2026-11-15 · **Fase:** 4 · **Commits:** `73bbb60`..`469c43c` (F4-U01 a la revisión de la BD del cierre), con los arreglos de la G2 en `671a65b`, `be8881a`, `bcbc84b` y la limpieza en `3c2d2f7` · **Plan:** `docs/planes/fase-4.md`, §4 «Cierre de la fase 4» (§4.1 la G2). La otra sesión, la de F3, intercala sus commits en `main`.

**Estado:** **cierre técnico.** Las 14 unidades, la G2 de toda la fase con sus cuatro ALTO cerrados y re-revisados, y la limpieza. **La G3 real sigue pendiente en el PC del usuario** (sesiones 1 y 2, guía `docs/guias/sesion-escritorio-F4.md`). Sin ella, no hay medida real de la CPU ni de la RAM de gnome-shell, ni prueba de la isla con el demonio real, ni del RF-05 de punta a punta en el escritorio. El cierre definitivo llega tras esas sesiones.

## Qué se construyó en la fase 4 y por qué

La fase 4 pone la cara de Dayana: una isla flotante en GNOME Shell (RF-06.2, RF-03.4) y una ventana GTK4 con Conversación, Historial, Registro, Notas y Ajustes (RF-06.1). Cubre RF-01.4, RF-02.1, RF-03.4, RF-05.4, RF-05.5, RF-06, RF-07.9, RF-07.12, RF-08.2, RF-08.3, RF-08.4, RNF-03, RNF-04, RNF-05, CC-01, CC-03.5, CC-10.3 y R-22, R-36 y R-37. Sin el RF-05 en el escritorio, la fase no está cerrada en el PC.

Son las 14 unidades de la tabla de §2 del plan, con una bitácora cada una (14 archivos `F4-*.md`). Son dos carriles: la isla (`extension/`, JavaScript de GNOME Shell) y la ventana (`crates/dayana-ui`, Rust).

| Unidad | Commit (merge) | RF / ADR | Qué construye |
|---|---|---|---|
| U01 | `73bbb60` (`07f58fc`) | RF-03.4, RF-06.2, ADR-27, R-2 | Isla mínima: píldora bajo la barra con el estado y «Desconectada». Cliente D-Bus solo con `State`. Estados con texto y color. |
| U02 | `8d97783` (`07f58fc`) | RF-06.2, RF-06.3, RF-06.4, RF-08.2 | Panel desplegable: lo que entendió, proveedor, Silenciar, Detener, abrir la ventana y Ctrl+Alt+Tab. Sin temporizadores en reposo. |
| U03 | `321db69` (`07f58fc`) | RF-05.4, RF-05.5, R-33, R-38 | Tarjeta de aprobación: Aprobar inerte 1 s, Rechazar primero, caducidad. `sudo` sin botones. Sin robar el foco. |
| U01b | `760de28` (`5e6dfe3`) | F4.8 | Doble del demonio `fake_daemon` (no se distribuye): sirve la misma interfaz D-Bus para probar la isla sin la voz real. |
| U04 | `5d04e47` (`55d5eba`) | RF-07.9, ADR-14 | `close_app` desde la isla: el demonio pide a la isla `request_quit()`, sin `kill`. Respuesta `CloseAppDone` con código de resultado. |
| U05a | `25be1b2` (`5e6dfe3`) | RF-06.1, RF-08.4, D-16, R-43 | Datos de la ventana sin GTK: `Db::open_existing` (solo lectura, `NOFOLLOW`, `query_only`), última conversación, turnos y vistas puras. |
| U05b | `fa1a583` (`5e6dfe3`) | RF-06.1, RF-06.3, RF-05.4, R-37, R-39 | Ventana GTK: una instancia, sin `GAction`, hilo D-Bus con épocas, Conversación y aprobación con las reglas de `answer_id`. `.desktop` como plantilla. |
| U06 | `5e9b100` (`a1d777d`) | RF-06.1, RF-08.3 | Historial y Registro en solo lectura, con el interruptor «Solo con aprobación». |
| U07 | `c82d045` (`a1d777d`) | RF-06.1, RF-07.12, CC-07.5 | Notas: crear, cambiar y borrar. «¿Descartar los cambios?». «Sobre ti» con su aviso. |
| U08a | `73afe5b` (`a1d777d`) | RF-01.4, CC-03.5, ADR-30 | `write_atomic` (temporal con `create_new`, `before_rename`, `.bak`), `render` de `config.toml` y `save_key` de `secrets.toml` en 600. |
| U08b | `215cc7b` (`4a36fc5`) | RF-01.4, RF-02.1, RNF-05 | Página de Ajustes: proveedores, Whisper y guardar en cinco pasos. Las claves no se leen ni se muestran. |
| U09 | `6a4f905` (`e98a80a`) | RF-05.4, RNF-04, R-22, R-36, ADR-28 | Quién llama, en positivo: `Island` y `Window` se verifican por inodo y por el dueño de `org.gnome.Shell`. Lo demás es `Terminal`. `--send` ya no aprueba. |
| U10 | `4d9a110` (`1b9d05a`) | D-18, RF-01.4, RNF-05, R-42, ADR-31 | `ReloadConfig` por re-exec con el mismo PID (solo `Window`), `--muted`, `ApprovalId` desde `CLOCK_BOOTTIME`. Para la voz antes del `exec`. |
| U11 | `6c5048d` (`30f0e83`) | RF-03.4, CC-10.3, R-30, O-8, O-10 | Estados `deaf` («Micrófono sin audio») y `voice_off` («Voz no disponible»). Fuera el pitido. |

## Desvíos del plan

- **14 unidades, 14 bitácoras** (no hay 16 archivos).
- **U01 y U02 con estados nuevos:** «Conectando…» y «Sin conexión con el bus» (un fallo del bus no se confunde con «Desconectada»). Además, `accessible_role = STATUSBAR` y `tests/a11y.test.js`, que comprueba que los nombres de rol existen en GNOME 48.
- **U03:** los textos «Caducada», «Sin respuesta; mira en la ventana si se aplicó» y «Aprobación ilegible» se añadieron en la G2 (SF y GS). El detalle recortado o vacío no deja Aprobar (ADR-25).
- **U05b:** las épocas rechazan **todas** las órdenes en cola al cambiar el dueño del bus, no solo las `Answer`. Se añadió `ClientError::Unconfirmed` («Dayana no confirmó en N s; revisa si se aplicó»).
- **U06 y U08b:** `lib.rs` y `view.rs` se partieron para no pasar de 600 líneas (`view.rs`, `view/settings.rs`, `window/settings/`). U07 abre la conexión de escritura solo al guardar o al borrar.
- **U08a:** `write_atomic` no crea la carpeta de configuración (la crea el instalador de F6). `sync_all` de la carpeta **no es fatal**: el archivo ya está en su sitio, y `dir_synced = false` avisa.
- **U08b:** los textos de `reload_outcome` son fijos (no se muestra el texto del demonio). El texto que se ve hoy es el de `crates/dayana-ui/src/view/settings.rs`, no el del plan (ver «Alineación de documentos»).
- **U09:** la verificación del dueño de `org.gnome.Shell` compara inodo (`dev`, `ino`), no la ruta. Un proceso sin dueño verificado no es isla ni ventana. La denegación `Unverified` se separa de `Denied` para que un fallo de comprobación no parezca un «no» del usuario.
- **U10:** el plan decía «NO TOCAR `voice/*`», pero la G2 de R obligó a tocar `voice/mod.rs` y `voice/lock.rs` para parar la voz antes del `exec`. La sesión de F3 fue avisada. `tests/voice.rs` y `tests/common/voice_rig.rs` también cambiaron.
- **U11:** el pitido se borró entero (`Command::Beep`, `Speaker::beep`, el tono y sus pruebas). `wav::beep` se quitó en la limpieza.
- **Desvío del plan §4, punto 4 (atajos):** el plan pedía que solo quedaran abiertos dos `shortcut:` (el de GTK en U05b y el del temporal de U08a). En el código quedan **14** de F4 (ver «Atajos»). Todos tienen disparador escrito, pero son más de los que pedía el plan.

## G1 de toda la fase

- `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings` y `cargo deny check`: limpios.
- `cargo test --workspace`, ×3 en `main`: **2 615 pruebas por pasada, 0 fallos**.
- `cargo test -p dayana-voice --features bench`: **201 del banco**, en verde. Son 3 menos que en F3 (204), porque se borraron las del pitido.
- Isla: `gjs -m` sobre `tests/model.test.js` y `tests/a11y.test.js`, en la VPS con gjs 1.82.3: «todo bien». Estas pruebas no las ejecuta `cargo test`; el orquestador las pasa en cada G1 de la isla (plan, §4.1).
- `unsafe` = 3 (las excepciones de ADR-22 y las pruebas con `set_var`).

## G2 de toda la fase

Revisores: **R** (corrección), **SEC** (seguridad), **SF** (fallos silenciosos), **PT** (pruebas), **GS** (isla GNOME Shell), **TD** (diseño de tipos) y **DB** (SQLite), sobre `73bbb60..main`.

**Resultado de la primera pasada:** ningún CRÍTICO. **4 ALTO**, que bloquean:

1. **SEC:** la ventana permitía aprobar un detalle que no se veía entero, porque hacía falta desplazarse. **Arreglo:** `seen_all`, de modo que no se aprueba hasta ver el detalle completo.
2. **PT:** faltaba una prueba de RF-05 de punta a punta, de D-Bus a `Executor`. **Arreglo:** `crates/dayana/src/rf05_e2e_tests.rs`.
3. **PT y R:** `fake_daemon` no cumplía el contrato (`CloseAppDone`, `voice_off`, `ReloadConfig`). **Arreglo:** el doble se puso al día.
4. **TD:** `VoiceLoop::phase()` y `lp.deaf` eran dos fuentes de verdad. **Arreglo:** `idle_phase`, de modo que hay una sola. `VadFailed` queda como aviso puntual, con su prueba.

**MEDIO arreglados en la ronda de cierre** (`671a65b`, `bcbc84b`):
- `WireState` común en `dayana-common`, con `is_rest`, y pruebas que leen `LABELS` y `CLOSE_*` de `model.js`. Así los tres lados (Rust, JS y el demonio) no se separan sin que falle una prueba.
- `set_state` pasa a `pub(crate)`, y `Off` queda terminal.
- Si los archivos de configuración son inválidos, `ReloadConfig` da un error propio (`InvalidArgs`).
- `Cancel` en `speaking` corta la voz y lo dice.
- Textos veraces: la pista de voz, `Unauthorized` y los errores de la isla.
- La ventana relee la vista si falla una lectura (`ReadFailed`).
- En la isla:
  - la tarjeta queda atada al dueño del nombre (`g_name_owner`);
  - la barra de caducidad no se reinicia;
  - el foco del teclado no se pierde;
  - `clean()` filtra lo mismo que `is_unsafe_char`.

**Re-revisión:** los cuatro ALTO quedaron cerrados, sin ALTO nuevos.

**MEDIO aceptados o aplazados, por escrito** (de §4.1 del plan):
- **`ApprovalWire.kind` como `String`** (TD M2): `CardKind` y `next_step` fallan cerrado con `Unknown`. Una enum común se valora en F5 si aparece otro tipo.
- **`Approvals::new` es `pub` con `#[doc(hidden)]`** (TD M5): lo vigila una prueba que lee `main.rs`. Hacerla `cfg(test)` obligaba a tocar unas 40 pruebas de integración.
- **Contrato D-Bus de `daemon.js` frente a la interfaz real** (PT M3) y **errores de `ReloadConfig` de punta a punta** (PT M4): cubiertos por las pruebas de `WireState` y `CLOSE_*`; el resto, en la G3 de la sesión 2.
- **Las pruebas `gjs` no se ejecutan con `cargo test`** (PT M5): el orquestador las pasa en cada G1 de la isla. Una prueba Rust que lance `gjs` queda para F6, con el instalador.
- **El emisor de la isla se compara solo con el dueño actual del nombre** (GS M4, SEC B5, SF B9): un proceso del mismo usuario que ocupe el nombre o el `APP_ID` no puede aprobar, porque el demonio clasifica por proceso. Es el mismo límite de confianza que el resto de procesos del usuario.
- **SEC M1, la G3 en el PC:** el cierre queda como «cierre técnico» hasta las sesiones 1 y 2. Lo mismo pasó con F2 y F3.
- **DB (SQLite), sin ALTO:**
  - **La ventana abre la BD entera en escritura, sin `set_authorizer`** (MEDIO-1). Se acepta: el proceso es del mismo usuario, y los triggers impiden cambiar o borrar `actions`, `turns` y `sessions`. El autorizador necesitaría la feature `hooks` de rusqlite: se valora en F6 si la ventana pasa a otra caja (Flatpak).
  - La prueba que decía probar al escritor se renombra a lo que de verdad prueba, que son los triggers (MEDIO-2).
  - **Ids de `notes` reutilizados** (MEDIO-3): para F5-U03, el control optimista compara `id`, `created_at` y `updated_at`, y `NoteFailure` distingue «ya no existe» de «cambió».
  - `latest_session` pasa a `ORDER BY id DESC LIMIT 1` (BAJO-1).
  - Quedan como `shortcut:` el filtro crítico de `actions_page` sin índice y `conversation_turns` sin tope (BAJO-2 y BAJO-3).
- **Aplazados a F5 o F6:**
  - `Providers` solo se publica al volver a `Idle` (SF B3);
  - la ventana no muestra un aviso si no hay bus (SF B6);
  - un fallo de dibujo en la isla (SF B7);
  - la ventana carga todas las claves para mirar los nombres (SEC B3);
  - las propiedades del bus son visibles para cualquier cliente (SEC B2), que se documentan para Flatpak en F6.
- **Control optimista de las notas** (SF M6): ya está en F5-U03 (`docs/planes/fase-5.md`).


## La limpieza (`refactor-cleaner`)

- **Código muerto del pitido fuera** (`wav.rs` en `dayana-voice`, y `BEEP_RATE` y `BEEP_MS`). Era el R B5 de la G2 de F3.
- **Pruebas en su propio archivo:** `db.rs` pasa de 2 521 a **1 044 líneas**, con las pruebas en `crates/dayana-common/src/db_tests.rs`. `dbus.rs` pasa de 2 697 a **1 268 líneas**, con las pruebas en `crates/dayana/src/dbus_tests.rs`. Son cambios sin cambio de comportamiento (`3c2d2f7`).
- **Los escritores atómicos no se unifican.** `fsutil::write_atomic` (configuración, con `before_rename` y `dir_synced`) y el de `crates/dayana/src/tools/fs.rs` (el de las herramientas de archivos) dan garantías distintas. Unirlos habría cambiado lo que promete cada uno. Se deja cada uno con su prueba.
- **Las tablas de estados de `model.js` y de `state_view` se quedan separadas** (la duplicación entre JS y Rust que pedía el plan se acepta), con una prueba por lado y el `WireState` común.
- **Tamaño:** el plan pide que ningún archivo nuevo pase de ~600 líneas. Medido al cerrar, los de `crates/dayana-ui/src/` de F4 llegan a 521 líneas como mucho (`window/notes.rs`). `sudo_window.rs` (670) es de F2. En `crates/dayana/`, `dbus_tests.rs` (1 420 líneas, solo pruebas) es lo que más pasa del límite.

## Cifras

- **Pruebas:** 2 615 por pasada (×3), 0 fallos. Banco: 201.
- **Unsafe:** 3 (ADR-22 y las pruebas con `set_var`).
- **Marcas `shortcut:` en el código:** 99 en total; 14 de F4 (ver «Atajos»).
- **Tamaños:** `db.rs` 1 044 líneas; `dbus.rs` 1 268 líneas.
- **RAM en reposo:** **11,9 MB** en la VPS (demonio *release*, bus privado y `XDG_DATA_HOME` temporal, 30 s en reposo; VmHWM 12,1 MB), frente a 12,6 MB al cerrar F3. Sin las piezas de voz, `State` = `voice_off` (G3 de U11 en la VPS ✅). SIGTERM sale con 0.
- **RSS y CPU de gnome-shell con y sin la extensión:** pendientes de la G3 en el PC (plan §4, punto 6).

## Atajos (`shortcut:`)

En el código hay **99** marcas (`git grep -nE '(//|#) ?shortcut:' -- crates extension scripts`), todas con disparador. De F4 son **14**:

| Marca | Qué se simplificó | Cuándo mejorarlo |
|---|---|---|
| `dayana-common/src/fsutil.rs:32` | Si el proceso muere entre el temporal y el `rename`, queda `.<nombre>.<pid>.tmp` en `~/.config/dayana` | Si aparece alguno en el PC: borrarlo al guardar |
| `dayana-ui/examples/fake_daemon.rs:423` | `approval` no caduca solo: anuncia `expires_at` y no vacía la aprobación | Si la isla necesita ver la caducidad: temporizador en el doble |
| `dayana-ui/src/lib.rs:23` | La regla de «texto no vacío» vive en `parse_args` (con `sendable`), y `Command::Send` se puede construir en otro sitio sin ella | Si otro código construye `Send` directamente |
| `dayana-ui/src/lib.rs:147` | `reply_to`: dos `--send` con el mismo texto a la misma sesión a la vez pueden cruzar respuestas | Si pasa en uso real: id por turno en la señal (F4.13 lo descartó) |
| `dayana-ui/src/view.rs:238` | `answer_id` tiene 8 parámetros (con `allow(clippy::too_many_arguments)`) | Agrupar en una estructura si crece otro parámetro |
| `dayana-ui/src/window/conversation.rs:125` | La consulta a la BD va en el hilo de GTK y puede parar la ventana hasta 2 s (`busy_timeout`) | **Abierto del plan (U05b):** pasarla a otro hilo si la G3 lo nota |
| `dayana-ui/src/window/settings/save.rs:38` | `save_config` y `save_key` hacen `fsync` en el hilo de GTK (archivos de menos de 1 KB) | Si la G3 da tirones |
| `dayana-ui/src/window/settings/save.rs:39` | Se guarda sobre lo leído al abrir, sin comprobar la fecha de `config.toml` | Si otra herramienta edita el archivo a la vez |
| `dayana/src/dbus/close.rs:69` | `Outcome::Ok` en `actions` significa «se pidió cerrar», no «cerrada» | Si el registro gana un estado «pedido» |
| `dayana/src/main.rs:125` | Binario sustituido: el `exec` falla, sale con 2, y systemd reinicia con otro PID (ruta con «(deleted)») | Si molesta en la G3 |
| `dayana/src/main.rs:356` | Plazo vencido durante `close_mic`: `pw-record` puede sobrevivir al `exec` | Si la G3 lo ve con `pgrep pw-record` |
| `dayana/src/policy/caller.rs:227` | Sondeo cada 100 ms de la ventana `sudo` (solo con una ventana abierta) | Pasar a pidfd o a `tokio::process` si molesta (R M3 de la G2) |
| `extension/.../daemon.js:74` | Sin reintento si falla el bus de sesión al crear el proxy | Añadir un reintento acotado si se ve en el PC |
| `extension/.../island.js:400` | Sin animaciones del sistema, un mensaje no se pliega solo | Si se echa de menos |

- **Cerrados en F4:** el de `dbus.rs:296` (U04), el de `router.rs:88` (U10: pasa a ser una decisión, F4.13), el de `voice/tts.rs:515` (U11: el pitido ya no existe), el de `voice_state` de F3 (U11) y los dos de `dayana-ui/src/main.rs` (U09: `--send` ya no aprueba).
- **Desvío respecto al plan:** `Command` y `reply_to` de `lib.rs` no se cerraron, sino que se reescribieron con un disparador observable (`lib.rs:23` y `lib.rs:147`).
- **Abiertos fuera de lo que pedía el plan:** el plan §4 punto 4 dejaba abiertos solo dos (U05b y U08a). Hoy están abiertos los dos, más los doce restantes de la tabla. Ninguno tiene un disparador que ya haya pasado, salvo que la G3 los confirme.

## Evaluación

`agent-evaluator`, 2026-11-15. Rúbrica de 1 a 5 del plan, §4 punto 5, con nueve ejes:

| Eje | Nota |
|---|---|
| Corrección | 4 |
| RF de F4 | 4 |
| Seguridad (RF-05) | 5 |
| Ciclo `enable`/`disable` y CPU de la isla | 3 |
| RAM (CC-01) | 3 |
| Accesibilidad | 4 |
| Pruebas | 4 |
| Código | 4 |
| Proceso | 4 |
| **Media** | **3,9** (35/9, redondeado) |

**Puntos fuertes:** seguridad de RF-05 (ninguna acción crítica se ejecuta sin aprobación; la isla no aprueba `sudo`; `Terminal` no aprueba; ninguna `GAction` con efectos; la clave no sale nunca de `secrets.toml` hacia la interfaz ni los logs, y el archivo sigue en 600). Los cuatro ALTO de la G2 se encontraron antes de la G3, y se cerraron con pruebas. `WireState` y `CLOSE_*` atan los contratos entre JS y Rust.

**Por qué 3 en ciclo y CPU, y en RAM:** no hay medida real. La isla se probó con `gjs` y con el doble, pero el `enable`/`disable` ×10, el RSS de gnome-shell con y sin la extensión y la CPU en reposo se miden solo en la G3 del PC.

**Riesgos abiertos:**
- **La G3 real, sin hacer:** las sesiones 1 y 2 de `docs/guias/sesion-escritorio-F4.md`. Hasta entonces, la isla y la ventana están probadas con dobles y con pruebas, no con el escritorio.
- **Contratos JS y Rust:** mitigados con `WireState` y `CLOSE_*`, pero el contrato de `daemon.js` frente a la interfaz real (PT M3) se comprueba solo en la G3.
- **Disco lleno:** ver «Incidentes».

**Mejoras para F5:**
1. G3 real cada una o dos unidades de isla, no solo al final.
2. Medir la CPU y la RAM de gnome-shell con un script fijo (`scripts/measure-ram.sh` más la medida de `utime + stime`), no a mano.
3. Mirar `df -h / .` antes de cada G1 ×3 (los dos discos: el del proyecto y el del sistema). Si pasa del 70 %, `cargo clean` antes (regla del usuario de 2026-11-15).

## Incidentes

- **El disco se llenó dos veces** por los `target/` de los *worktrees*. Cada *worktree* tiene su propio `target/` (el primero incluye la compilación de whisper.cpp).
- **Estado de los discos al cerrar (2026-11-15), medido con `df`:**
  - el proyecto está en `/dev/sdb` (98 GB, 28 % usado, 72 GB libres). Su `target/` ocupa 21 GB, y `.worktrees/` 2,4 GB;
  - el sistema, `/` (`/dev/sda1`, 9,7 GB), está al **97 %**, con 364 MB libres. Lo ocupan sobre todo `/usr` (4,5 GB), `/home` sin `Documentos` (3,9 GB: `~/.local` 1,3 GB, `~/.rustup` 617 MB, `~/.cargo` 522 MB) y `/var` (439 MB).
  - **`cargo clean` libera espacio en `/dev/sdb`, no en `/`.** El riesgo de hoy es el disco del sistema. No se ha hecho ninguna limpieza en este cierre: el encargo no lo pedía y no se compiló nada.
- **Regla del usuario (2026-11-15):**
  - `push` directo, sin pedir aprobación (`24336a0`);
  - los *worktrees* se borran al fusionar;
  - `cargo clean` si el disco pasa del 70 %.

## Coordinación con la sesión de F3

La sesión de F3 (`proyecto-dayana-aa`) intercalaba sus commits en `main` mientras F4 avanzaba. El orden de fusión de las unidades que tocan los mismos archivos fue este (el de `git log --first-parent`):
- **F3-U04a** (`dcd45d6`) → **F4-U10** (`1b9d05a`) → **F3-U04b** (`b26a9f5`) → **F4-U11** (`30f0e83`).
- U10 tocó `voice/mod.rs` y `voice/lock.rs`, que son de F3. Su bitácora dice que se avisó a la sesión de F3.
- El plan preveía conflictos de pocas líneas en `main.rs` y en `config.rs` (`wake_threshold`).

## Alineación de documentos

Al cerrar se corrigieron los textos que el código ya no tiene:

- **Sudo en la isla:** el texto de la tarjeta `sudo` es **«Te abrí una ventana para que lo revises»** (`extension/…/model.js:186`). Antes decía «Abrí una ventana…». Corregido en `docs/arquitectura.md` (en la tabla de la isla y en la sección de la tarjeta), en `docs/construccion/F4-U03.md` y en `docs/planes/fase-4.md`. El texto de **voz** es otro: «Te abrí una ventana para revisarlo» (`crates/dayana/src/voice/text.rs:9`), y no cambia.
- **`--send`** (plan y arquitectura): el texto real es «Apruébalo en la isla, en la ventana o di «sí» / «no» si la voz está activa», y con `sudo`, «Revisa la ventana de administrador» (`crates/dayana-ui/src/lib.rs:187-188`).
- **`ReloadConfig` en la ventana** (plan, sección de U08b): los textos que se ven en la página de Ajustes son los de `crates/dayana-ui/src/view/settings.rs`: «Reiniciando Dayana…» (`Ok`), «Guardado; se aplicará al arrancar Dayana» (`UnknownMethod`, `ServiceUnknown`, `NameHasNoOwner`), «Guardado. Dayana está ocupada» (`LimitsExceeded`, con Aplicar), «Guardado. Para aplicarlo, abre la ventana desde la isla» (`AccessDenied`). Los errores `Failed` no muestran el texto del demonio. El plan decía «Aplicado. La conversación en curso se reinició»: no existe en el código.
- **`AccessDenied` en la ventana:** el texto real es «Esta ventana no se abrió desde la isla: ciérrala y vuelve a abrirla desde la isla» (`ClientError::Unauthorized`). El plan decía «No autorizado: abre la ventana desde la isla o desde Aplicaciones». La isla sigue diciendo «No autorizado» (`extension/…/model.js:99`).

Los textos viejos en el plan se han anotado con la versión nueva, sin borrar la historia.

## Pendiente en el PC del usuario

Es la G3 real (plan §4, puntos 6 y 7, y §6). Son pasos, no resultados. La guía con los pasos es `docs/guias/sesion-escritorio-F4.md`.

- [ ] **Sesión 1, anidada** (unos 30 min):
  - enlazar la extensión (⚠ pide aprobación);
  - los 9 estados con el doble;
  - «Desconectada»;
  - `enable`/`disable` ×10 sin errores en el registro;
  - RSS y CPU de gnome-shell con la extensión y sin ella;
  - Ctrl+Alt+Tab y Orca;
  - tarjeta `normal` (Aprobar a 1 s, barra) y tarjeta `sudo` sin botones;
  - `closeapp` con el doble.
- [ ] **Sesión 1b (opcional):** la G3 de U02 y U03 con el doble. Va incluida en la sesión 1 de la guía.
- [ ] **Sesión 2, real** (⚠ cerrar sesión pide aprobación):
  - copiar el `.desktop` (⚠) y volver a entrar;
  - la isla con el demonio real;
  - **RF-05 de punta a punta:** borrar a la papelera (sin respuesta, Rechazar, Aprobar) y un `sudo` con su ventana;
  - la ventana: aprobar con desplazamiento hasta el final, Historial, Registro, Notas, Ajustes sobre `~/.config/dayana` real (con `.bak`, 600, clave mala y buena, `ReloadConfig`, mismo PID);
  - U09: `--send` no aprueba; `systemd-run --user` da «Esta ventana no se abrió desde la isla»;
  - U04: cerrar el editor con un documento sin guardar, nombre ambiguo, sin isla;
  - U11: PipeWire parado 10 s (⚠) → «Micrófono sin audio»; «Dayana» sin pitido;
  - R-22 y C3 (`ps -o ppid=`), C11 (`busctl --user status org.gnome.Shell`) y la prueba de subreaper.
- [x] **RAM en reposo en la VPS:** 11,9 MB (ver «Cifras»). Queda la medida en el PC con la voz real (CC-01).
- [ ] **Medidas del plan §4, punto 6:** RSS con 5 medidas y CPU de 5 min, con la extensión y sin ella, en el PC.
- [ ] **`pgrep -f 'dayana-ui$'` vacío** al cerrar la ventana.

**Junto a las pendientes de F2 y F3:** la sesión 2 se puede juntar con `docs/guias/sesion-escritorio-F2.md` y con la lista de voz de `docs/construccion/F3-cierre.md`. La de F3 incluye P-20 (umbral de la activación), P-18 (voz), la RAM tras conversaciones y R-6.

## Pasa a fases siguientes

- **F5:**
  - control optimista de notas (F5-U03, con `id`, `created_at` y `updated_at`);
  - `ApprovalWire.kind` como enum común, si aparece otro tipo;
  - `Providers` publicado en cada cambio y no solo al volver a `Idle`;
  - aviso «no pude transcribir» cuando el STT local falla (SF M2 de U11, aplazado);
  - la tabla de atajos de la ventana.
- **F6:**
  - `set_authorizer` de SQLite si la ventana pasa a otra caja (Flatpak);
  - `KillMode=control-group` y `Restart=` (SF M2 de F3);
  - validar el sha256 de Silero en `check_pieces` (SF M3 de F3);
  - partir los archivos que pasan de 600 líneas por código de producción (ver «La limpieza»);
  - `write_atomic`: revisar el temporal que queda si el proceso muere (ver `fsutil.rs:32`);
  - documentar las propiedades visibles del bus para Flatpak (SEC B2).
- **F3, lo que la fase 4 no tocó:** `voice_loop.rs` (1 089 líneas), `tts.rs` (841) y `capture.rs`, `vad.rs` y `wake.rs` por encima de 600 líneas en total (con pruebas). Quedan para la limpieza de F6, como dice F3-cierre.

## Cómo comprobarlo a mano

1. Pruebas automáticas: `cargo test --workspace` (2 615 en verde, ×3) y `cargo test -p dayana-voice --features bench` (201). Además `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings` y `cargo deny check`.
2. Isla con `gjs` (en la VPS o en el PC): `cd extension/dayana@andresdvst.github.io && gjs -m tests/model.test.js && gjs -m tests/a11y.test.js`. Deben decir «todo bien».
3. Marcas abiertas: `git grep -nE '(//|#) ?shortcut:' -- crates extension scripts | wc -l` (99 en total; las de F4 son las 14 de la tabla).
4. Textos de la isla: `git grep -n "Te abrí una ventana para que lo revises" -- extension` (tres líneas: el código de la tarjeta `sudo` y dos de sus pruebas).
5. Tamaño de `db.rs` y `dbus.rs`: `wc -l crates/dayana-common/src/db.rs crates/dayana/src/dbus.rs` (1 044 y 1 268). Tamaño de los archivos nuevos de la ventana: `wc -l crates/dayana-ui/src/window/*.rs crates/dayana-ui/src/view*.rs`.
6. Ventana cerrada: `pgrep -f 'dayana-ui$'` debe quedar vacío (en el PC, con la ventana abierta y después cerrada).

## G3 · Sesión 1 (anidada) en el PC del usuario (2026-11-15)

GNOME Shell 48.7, Wayland, con `gnome-shell --nested --wayland` en un `dbus-run-session` y el doble `fake_daemon` de `faabe7f`. El orquestador manejó el doble y midió; el usuario miró la isla e hizo los clics.

| Paso | Resultado |
|---|---|
| 2.1 `--nested` | ✅ existe en 48.7 (R-41) |
| 2.5 Activar en la anidada | ✅ `ACTIVE`, con el bus de la anidada. Con Alt+F2, la terminal se abre en la sesión **real**, que no conoce la extensión y dice «no existe». No es un fallo |
| 2.6 Los 9 estados | ✅ los 9, con texto y color |
| 2.7 Desconectada | ✅ «Desconectada» al salir el doble, y vuelve sola a «Dayana» al relanzarlo |
| 2.8 `disable` / `enable` ×10 | ✅ sin errores de JS. Solo un `Clutter-WARNING … unnamed [StBoxLayout] … needs an allocation` (BAJO: dar nombre al actor o no tocarlo antes de su asignación) |
| 2.9 RAM | ✅ medianas de 216 012 KB con la extensión y 215 980 KB sin ella: **+32 KB** (≤ 5 MB) |
| 2.9 CPU (5 min en reposo) | ⚠ **88 ticks con la extensión frente a 38 sin ella** (0,29 % frente a 0,13 % de un núcleo). Es poco, pero más del doble: hay que confirmarlo en la sesión 2 con el gnome-shell real (§3.10) y, si se repite, buscar algo periódico en la isla |
| 2.10 Ctrl+Alt+Tab y Orca | ⏭ **no se puede probar en la anidada**: el escritorio real captura Ctrl+Alt+Tab y Alt+F2. Orca no está instalado. Pasa a la sesión 2 |
| 2.11 Tarjeta normal | ✅ sale con Rechazar y Aprobar, con barra de caducidad y **sin robar el foco** (el usuario siguió escribiendo en un editor). Aprobar → `Approve 1 -> true`. El usuario no llegó a fijarse en que Aprobar va apagado durante 1 s |
| 2.11 Caducidad (5 s) | ✅ «Caducada» a los 5 s, y luego solo queda Rechazar, inerte. Escape no la pliega con el foco en otra app: la isla solo recibe Escape si tiene el foco del teclado, que se alcanza con Ctrl+Alt+Tab → sesión 2. Con `approval none` desaparece |
| 2.11 Tarjeta `sudo` | ✅ sin botones y ningún `Approve` en el doble |
| 2.12 `closeapp` | ✅ `calculadora` → `outcome 1` (no encontrada); `editor` → `outcome 0` `["Editor de texto"]` y la ventana se cierra. Editor de texto **no pregunta**, porque guarda un borrador. Esto depende de cada app. Un segundo `closeapp` sobre la app que se está cerrando da 1 |

**F5-U02 con el doble:** ✅ `alert warn Batería al 29 %` y `alert info …` → la insignia y la lista con los dos textos. La × de cada uno → `DismissAlert 1` y `DismissAlert 2`.

## G3 · Sesión 2 (real) en el PC del usuario (2026-11-15), primera parte

El demonio real de `faabe7f` corre en la sesión real con `DAYANA_DEBUG=1`. La extensión está activa tras cerrar e iniciar sesión y el `.desktop` está copiado (✅ `desktop-file-validate`).

- **Arranque:** primero hay que dejar `target/release` y sus binarios en **755**. Con `umask 002` salen en 775 y `check_pieces` rechaza `dayana-stt` («no es seguro (el programa)» / «(su carpeta)»). El instalador de F6 tiene que dejarlos en 755. Después: «detector de "Dayana" con 4 referencias y umbral 0.7» y **15,5 MB de RSS en reposo**.
- **3.5 La isla con el demonio real:** ✅ `--send "hola"` → Pensando → Hablando (Piper) → Dayana. ✅ El panel «Usando …». ✅ **Ctrl+Alt+Tab** despliega el panel al recibir el foco, Intro abre la ventana y Escape lo pliega. (La guía decía «el panel se abre con Intro»: hay que corregirla.) ✅ Silenciar / Activar escucha. ✅ Detener: un turno de la ventana queda como `[respuesta cancelada]`. ✅ Desconectada y reconexión sola. ✅ El respaldo de proveedores en real: NVIDIA agota los 60 s → `posición enfriada` → responde el siguiente.
- **3.6 RF-05 de punta a punta:** ✅
  - A: la tarjeta caduca a los 2 min → `caducada` / `no_ejecutada`. **Observación:** el modelo **vuelve a pedirlo solo** en el mismo turno y sale una segunda tarjeta. El usuario la aprobó en la isla → `aprobada` / `island` / `ok` (esto vale como caso C, archivo en la papelera ✅). Mejora pendiente: tras una caducidad, que el modelo no repita la petición sin que el usuario lo pida.
  - B: se rechazó la tarjeta (una búsqueda en `~`, `Confirm(ProtectedPath)`) → `rechazada` / `no_ejecutada`, y el archivo sigue.
  - D: «instala el paquete cowsay» → «Revisa la ventana de administrador», `Confirm(Sudo)` → cancelada en la ventana → `rechazada` / `no_ejecutada`, y `cowsay` no se instala.
- **Voz:** bloqueada por el micrófono del PC (voz/ruido de 1-8 dB). Pasado a la sesión de F3, que lo arregla con un filtro de PipeWire y vuelve a grabar las referencias de P-20.
- **Pendiente de la sesión 2:** 3.7 la ventana, 3.8 Ajustes, 3.10 `measure-ram.sh` y la CPU (confirmar la subida de la sesión 1), y Orca, que no está instalado.

**F5 en real:** ✅ **U03 y U03b**: al desenchufar el cargador, el aviso **se dice en voz alta** en reposo (`marca="primera frase"`). Hay un BAJO en el registro: `evento de voz fuera de su estado event="SentenceStarted"` mientras se dice el aviso.

## G3 · Sesión 2 en el PC (2026-11-15), segunda parte

- **Voz de punta a punta** (después de que la sesión de F3 pusiera el micrófono limpio de WebRTC y volviera a calibrar P-20 con 5 referencias y umbral 0,6): ✅ «Dayana» → fin de frase → **Whisper de Groq en 1,3 s** → respuesta → Piper. ✅ El silencio por voz. ✅ `voz dentro de la guarda de eco: se ignora`. ⚠ La primera frase se guardó como «también», posiblemente mal transcrita: se lo paso a la sesión de F3.
- **3.8 Ajustes:** ✅ guardar → `ReloadConfig` → re-exec con **el mismo PID** (423640) y 16 → 15 descriptores. ✅ `config.toml.bak` creado y `secrets.toml` en 600. ✅ Se conserva `[voice] wake_threshold = 0.6`; los comentarios del archivo se pierden (`render`). ❌ **MEDIO: la ventana se queda en «Reiniciando Dayana…»** aunque el demonio ya ha vuelto. Solo se arregla cerrándola y abriéndola. Tiene que reconectarse sola o pasar a «Dayana no confirmó…».

**F5 en real:**
- **U06** ✅ «¿qué hay en mi pantalla?» por voz → `desktop screenshot` → **el portal dio `response=0` sin diálogo** (R-11 cerrado en GNOME 48.7) → describe la pantalla → el aviso «Capturé la pantalla» se ve sin decirse, porque la voz no estaba en reposo (P-28 ✅) → en la orden siguiente **se compacta** (`se compacta la sesión… tokens=1012`) y queda `[imagen]` → **ningún PNG nuevo en `~/Imágenes`**.
- **U05b** ✅ `dayana --calendar-login`: con el cliente «Interno» de un proyecto ajeno dio `org_internal`. Con un cliente «Externo» nuevo (proyecto `dayana-514816`) → `rc=0`, y en `secrets.toml` (600) están `gcal_client_id`, `gcal_secret` y `gcal_refresh`. «¿qué reuniones tengo hoy?» → «No tienes reuniones hoy», y con un evento → «12:15–13:15 · Prueba Dayana». **El aviso «En 10 minutos (12:15): Prueba Dayana» se dice en reposo.** BAJO: que diga «Reunión en …». **Cambia P-27:** el calendario está en una cuenta de Gmail personal con un cliente «Externo»; hay que comprobar si está en Producción, porque en Testing caduca a los 7 días (R-46). BAJO: el mensaje final del login dice `systemctl --user restart dayana` y aún no hay servicio (F6).
- **U11** ✅ en Ajustes se añadió `github:AndresDvst/Dayana-Agent` → `[alerts] watch_repos` escrito y el demonio recargado (con el fallo de «Reiniciando…» de arriba).
- **U04** ⚠ sin `warn!` de `gh` tras la recarga, pero un sondeo que va bien no deja ninguna línea en el registro, así que no se puede confirmar que se ejecutó. BAJO: un `debug!` por sondeo.
- **R-01.2 en real:** NVIDIA da «content safety screening is temporarily unavailable» y agota los 60 s → `posición enfriada` → contesta el siguiente proveedor.

## G3 · Sesión 2 en el PC (2026-11-15), tercera parte

- **3.7 La ventana:** ✅
  - Se conversa desde la ventana y **Detener** deja `[respuesta cancelada]`.
  - **Aprobar desde la ventana** → `approved_by: window`, y el archivo va a la papelera.
  - Funcionan el Historial, el Registro («Solo con aprobación», quién aprobó) y las Notas (Intro y Escape no borran; «¿Descartar los cambios?»).
  - Al cerrar no queda ningún proceso `dayana-ui`.
  - **R-39:** `org.gtk.Actions.List` → `[]`.
  - **RLIMIT_CORE** a 0.
  - La segunda instancia sale sola (158 ms). BAJO: en Wayland, sin token de activación, GNOME no sube la ventana y muestra una notificación.
  - No se probó: editar una nota mientras Dayana crea otra.
- **3.8 Las claves en Ajustes:** ✅ una clave con espacio no se deja guardar. Una de 7 caracteres sin espacio se guarda (es válida) y sustituyó a la de NVIDIA. Se restauró a mano desde la VPS, solo esa línea, y `config.toml` se recuperó del `.bak`. **«Clave buena → configurada ✓» queda pendiente.**
- **Cambio de proveedores en Ajustes:** al pasar Vertex al primer puesto, **la fila de Vertex se quedó con el modelo de NVIDIA**. Puede que las flechas muevan el tipo pero no el modelo, o que se cambiara el desplegable del tipo: **hay que comprobarlo en la VPS** (MEDIO si es el orden). Vertex con un modelo que no existe → «modelo no encontrado» → desactivado 30 min.
- **Proveedores (decisión del usuario):** Vertex `deepseek-ai/deepseek-v4.1-flash-maas` → NVIDIA `deepseek-ai/deepseek-v4.1-flash` → AI Studio. Vertex contesta en **1,1-2,5 s**. NVIDIA (minimax y deepseek) agota hoy los 60 s, y además da «content safety screening is temporarily unavailable».
- **Hallazgos para la VPS:**
  - **MEDIO:** un **plazo de 60 s** antes de pasar al siguiente proveedor es demasiado para una conversación; mejor 20-25 s o el primer byte.
  - **MEDIO:** **el modelo dice ser «Claude, de Anthropic»** con DeepSeek. El sistema debe indicar que no invente su modelo y remitir a «Usando …» de la isla.
  - **MEDIO:** la ventana se queda en «Reiniciando Dayana…» tras `ReloadConfig`.
  - **ALTO (voz, F3, M11):** tras Silenciar y Activar escucha, la voz no vuelve a detectar hasta reiniciar el demonio. Al silenciar nace un `pw-record` nuevo que no recibe audio. Se reproduce siempre.
  - **BAJO:** el detector salta dos veces con un mismo «Dayana» (`Wake` fuera de su estado).
  - **BAJO:** el texto del aviso de Calendar no dice «Reunión».
