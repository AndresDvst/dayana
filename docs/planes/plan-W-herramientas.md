# Plan: herramientas de Windows pendientes (#117, #123, #124, #125, #126)

> `planner`, 2026-12-09. Es solo el plan: **sin G0 de Andrés no se implementa nada**. Entorno Rust; G1 según CLAUDE.md §5.2 y §7, y la G1-Wine de **todo** `-p dayana` si cambia cómo se comporta en Windows.

## Resumen

- **#126** ya está hecho.
- **#123, #124 y #125** son herramientas que hoy dan `unavailable()` o se rechazan en Windows.
- **#117** es de la ventana y de la tubería, y es el más grande. Se parte en cinco llamadas de tubería, en serie.

## Qué falta de verdad (comprobado en el código)

### #126 · `taskkill` y similares por `run_command`: hecho

- `policy/windows/command.rs:175-185` manda a `Confirm(UnverifiedCommand)`: `taskkill`, `tskill`, `kill`, `pkill`, `killall`, `pskill(64)`, `spps`, `stop-process`, `reset` y `rwinsta`.
- Lo prueba `cerrar_procesos_por_run_command_pide_aprobacion` (`:2100-2146`), con mayúsculas, extensión, ruta, `wmic` y órdenes encadenadas.
- Mirar procesos sigue libre (`:2148-2154`).
- **Falta solo cerrarlo:** un comentario que cite esas líneas, y la pasada en el PC.

### #123 · Abrir, cerrar y listar aplicaciones: no hay nada en Windows

- `exec.rs:741-743`: `Action::Desktop(_) => unavailable()` en Windows.
- `dayana-win-ui/src/settings.rs:103-104`: un `shortcut:` deja «Abrir y cerrar apps» fuera de `WINDOWS_APPS`.
- `risk.rs:238-240` ya da `Allow` a las tres acciones (RF-07.9).
- **Hueco común de RF-05, también en Linux.** REQUERIMIENTOS:135 dice «cerrar apps **o procesos**», pero hoy solo se cuenta `ProcessKill`: `exec.rs:341-345` no anota `CloseApp`, y la regla de la ráfaga (`risk.rs:257-261`) solo mira `ProcessKill`.
- **Lo que se reutiliza:**
  - `dayana_win32::window_list::visible_windows()` (`window_list.rs:72`);
  - `Os::protected()`, `process_open().image()` y `ancestors()`;
  - `ShellOp::Open` (`tools/shell_windows.rs:129-150`);
  - los textos y topes de Linux (`linux/tools/desktop.rs:51-53`, `92-99`).

### #124 · Firma Authenticode de `claude.exe`: no existe

- `dayana-win32/src/console.rs:84-91` comprueba:
  - la ruta fija;
  - `reject_reparse`;
  - el archivo retenido (`open_deny_write`);
  - una segunda pasada de las comprobaciones.

  No mira la firma. Se engancha tras `_held`, con el mismo *handle*.
- Falta la feature `Win32_Security_WinTrust` de `windows-sys`. No es un crate nuevo.

### #125 · Sesiones de Claude Code y carpeta por nombre: se rechaza

- `platform/windows/tools/claude_code.rs:44-62` (`resolve`) y `:150` (`order`) rechazan `ListSessions` y `FolderRef::Name`.
- Referencia en Linux, `linux/tools/claude_code.rs`: `encode_folder` (:373), `first_user_message` (:387), `age` (:423) y `find_folder` (:126). Son funciones puras, pero el módulo solo compila en Linux.
- **Sin comprobar:** cómo codifica Claude Code en Windows las carpetas de `projects\`. Necesita una sonda.
- Para recorrer sin seguir enlaces: `list_dir`, `open_child_dir` y `open_child_file` (`dayana-win32/src/lib.rs`), y `has_reparse_in_path` (`elevate.rs:392`).

### #117 · Ajustes de Windows (lo que en Linux va por D-Bus)

`CallKind` (`dayana-common/src/pipe.rs:127-151`) solo tiene `SendText`, `Approve`, `Reject`, `Cancel`, `ReloadUi`, `StartMeet` y `StopMeet`. Faltan cinco cosas:

| Qué | Referencia en Linux | Situación en Windows |
|---|---|---|
| `resume` en `send_text` | `dbus.rs:177` | `pages.rs:180` dice «Retomar queda fuera» |
| `reload_config` | `dbus.rs:561` | Hoy avisa «se aplicará al reiniciar» |
| Voces | `dbus.rs:350`, `527-548` | Falta |
| Google | `dbus.rs:592-631` | Falta |
| Estado en vivo y «probar proveedor» | Por localizar (lo busca `code-explorer` antes de T12) | Falta |

Las clases de quién llama ya existen (`dayana-common/src/callers.rs:75-83`, `:145`).

## Unidades

### Carril A · #123

**T0 · #126.**
- Solo un comentario en el issue y la pasada en el PC.
- Riesgo bajo.
- Se cierra con un commit de documentos.

**T1 · Las apps cuentan en la ráfaga (RF-05, CC-12.4).**
- **Archivos:** `exec.rs` (`note_recent`) y `policy/risk.rs`.
- **Hecho cuando:**
  - un `CloseApp` con `Ok` cuenta como cierre;
  - con `kills_last_minute >= KILL_BURST`, `CloseApp` da `Confirm`;
  - `ProcessKill` no cambia.
- **Pruebas:**
  - en `risk.rs`: 3 cierres dan `Allow` y el 4.º, `Confirm`;
  - en `exec.rs`: un `CloseApp` con `Ok` cuenta y con `Error` no.
- **Riesgo:** medio, porque es código común.
- **G2:** RR, SFH, PTA y SEC.

**T2 · Listar y abrir apps (RF-07.9).**
- **Archivos:**
  - `platform/windows/tools/apps.rs`, nuevo;
  - `tools.rs` (`Os::start_menu_apps()`);
  - `dayana-win32` (`KnownFolder` `Programs` y `CommonPrograms`);
  - `tools/shell_windows.rs` (`OpenApp` → `ShellOp::Open` del `.lnk`);
  - `exec.rs:731-743`.
- **Hecho cuando:**
  - `list_apps` da como mucho 100 nombres, ordenados y saneados;
  - `open_app` abre el único candidato;
  - si hay varios, devuelve hasta 5 y no abre ninguno;
  - si no hay ninguno, da `NO_APP`;
  - un `.lnk` fuera de las raíces o con un punto de reanálisis da `NotExecuted`;
  - una búsqueda incompleta nunca se da por completa.
- **Pruebas:**
  - con un `Os` doble;
  - `#[ignore]` en el PC: listar el menú Inicio real.
- **Riesgo:** medio.
- **G2:** RR, SFH, PTA, SEC y TDA.

**T3 · Cerrar apps (RF-07.9, RF-05.10).**
- **Archivos:**
  - `apps.rs`;
  - `dayana-win32/src/window_list.rs`: `post_close(hwnd)` con `PostMessageW(WM_CLOSE)`;
  - `tools.rs`, `exec.rs`;
  - `dayana-win-ui/src/settings.rs:103-104` (`App::Apps`).
- **Hecho cuando:**
  - se cierran las ventanas cuyo nombre de imagen coincide;
  - nunca se cierran las protegidas, ni las de Dayana, ni las de los antepasados del demonio;
  - con el interruptor apagado, da `Deny(APP_OFF)`;
  - el interruptor se ve en los Ajustes.
- **Pruebas:**
  - con dobles, que solo se mande `WM_CLOSE` y nunca `terminate`;
  - `#[ignore]` en el PC con un `notepad.exe` propio.
- **Riesgo:** medio.
- **G2:** RR, SFH, PTA y SEC.

### Carril B · #124 y #125

**T4a · Sonda en el PC (#124).**
- `Get-AuthenticodeSignature` del `claude.exe` real, sin elevar.

**T4b · Comprobar la firma (#124, RF-05).**
- **Archivos:**
  - `dayana-win32/Cargo.toml` (la feature);
  - `console.rs` (`verify_signer` tras `_held`);
  - `claude_code.rs` (el texto de `report`).
- **Hecho cuando:**
  - un `claude.exe` sin firma, con firma no válida o de otro firmante **pide aprobación** (tarjeta con el motivo) y solo se lanza si se aprueba; queda en el registro (decisión de Andrés, 2026-12-09);
  - se valida con `WinVerifyTrust` sobre el *handle* retenido.
- **Sondas en el PC:** el firmante, y `WTD_REVOKE_NONE`.
- **Pruebas:**
  - de unidad, pasando el verificador como parámetro;
  - `#[ignore]` en el PC con el `claude.exe` real y con un `notepad.exe` renombrado.
- **Riesgo:** alto.
- **G2:** completa.

**T5a · Sonda en el PC (#125).**
- Los nombres de las carpetas de `%USERPROFILE%\.claude\projects`, **sin abrir ningún `.jsonl`**.

**T5b · Módulo común de sesiones.**
- Mover `encode_folder`, `first_user_message`, `user_text`, `age` y `session_of` a `tools/claude_sessions.rs`, sin cambiar su comportamiento.
- Añadir el caso de Windows, según lo que salga de T5a.
- **Riesgo:** bajo.
- **G2:** RR, SFH y PTA.

**T6 · Listar sesiones en Windows (RF-07.8).**
- **Hecho cuando:**
  - salen las 10 más recientes, con el primer mensaje saneado y su antigüedad;
  - se lee como mucho 64 KiB por archivo y 1 000 entradas;
  - un enlace o una unión en el camino da `SESSIONS_NOT_DIR`;
  - una lectura incompleta nunca dice «no hay sesiones».
- **Pruebas:** con carpetas temporales; la de la unión, `#[ignore]` en el PC.
- **Riesgo:** medio.
- **G2:** RR, SFH, PTA y SEC.

**T7 · `find_folder` en Windows.**
- Recorre a lo ancho bajo el perfil, con estos topes:
  - profundidad 4;
  - 10 000 entradas;
  - 2 s.
- Sin carpetas ocultas ni puntos de reanálisis, y solo lo que la política da como `Free`.
- Mismos textos y reglas que Linux (`linux/tools/claude_code.rs:126-201`).
- **Riesgo:** medio.
- **G2:** RR, SFH, PTA y SEC.

### Carril C · #117

Va en serie: todas las unidades tocan `pipe.rs`, `pipe_server.rs`, `callers.rs` y `dayana-win-ui`.

**T8 · Retomar desde el Historial.**
- `SendText{text, resume: Option<i64>}`, con `serde(default)`.
- Solo la ventana puede pedir `resume`. Usa `db/record.rs:77-112`.
- **Riesgo:** medio.
- **G2:** RR, SFH, PTA y TDA.

**T9 · `ReloadConfig`.**
- «Guardar» recarga en caliente lo mismo que Linux.
- Se quita el aviso «se aplicará al reiniciar».
- **Riesgo:** medio.
- **G2:** RR, SFH, PTA y SEC.

**T10 · Voces.**
- Catálogo, descargar, borrar y probar.
- La descarga reutiliza la verificación con sha256 que ya existe.
- **Probar la voz suena por el altavoz: solo con Andrés.**
- **Riesgo:** medio.
- **G2:** RR, SFH, PTA y SEC.

**T11 · Google.**
- Paridad con `dbus.rs:592-631`.
- Los secretos van con DPAPI y nunca por la tubería.
- **Riesgo:** alto.
- **G2:** completa.

**T12 · Estado y prueba de los proveedores.**
- Antes, una pasada de `code-explorer`.
- «Probar proveedor» no muestra la clave ni la registra.
- **Riesgo:** medio.
- **G2:** RR, SFH, PTA y SEC.

## Orden y paralelo

1. **Primero, a la vez:** T0, las sondas T4a y T5a (las hace la orquestadora en el PC), y T1.
2. **Carril A:** T1 → T2 → T3. T2 y T3 chocan en `apps.rs`, `tools.rs` y `exec.rs`.
3. **Carril B:** T4a → T4b, y T5a → T5b → T6 → T7. T6 y T7 chocan entre sí.
4. **Carril C:** T8 → T12, en paralelo con A y B. T3 se fusiona antes que T9, porque los dos tocan `settings.rs`.

## Decisiones de Andrés

| # | Pregunta | Recomendación |
|---|---|---|
| D1 | ¿Las apps salen solo de los `.lnk` del menú Inicio, o también de las de la Tienda (`shell:AppsFolder`, por COM)? | Solo los `.lnk`; la Tienda, aparte y si las echa en falta |
| D2 | ¿Cerrar una app es `WM_CLOSE` (como la X) o terminar el proceso? | `WM_CLOSE`: no pierde trabajo; matar procesos ya lo hace `process_kill` |
| D3 | Si `claude.exe` no tiene la firma esperada: ¿no se lanza o se pide aprobación? ¿Se comprueba la revocación por red? | No se lanza. Sin revocación por red. Se ratifica la ruta fija de ADR-70 |
| D4 | ¿Qué parte del #117 entra antes de cerrar Windows? | T8 y T9; T10-T12, después |
| D5 | Con T1, el 4.º cierre de apps en 60 s también pregunta en Linux, que hoy no lo hace | Aplicarlo a los dos |

## En el PC con Andrés delante

- **T3:** cerrar una app suya, y comprobar la ráfaga de 4 cierres.
- **T2:** abrir una app.
- **T4b:** lanzar Claude Code (`new`, `continue` y `resume`).
- **T6 y T7:** las sesiones reales. Salen sus datos, así que sin capturas.
- **T9-T12:** Ajustes. **T10 hace sonar el altavoz.**

## Fuera del plan

- Las apps de la Tienda (salvo que se elija en D1).
- Esperar a que la app termine de cerrarse.
- Comprobar que una sesión existe antes de `--resume`.
- Comprobar la firma de `claude` en Linux.

## Decidido por Andrés (2026-12-09)

- D1: solo los `.lnk` del menú Inicio.
- D2: `WM_CLOSE`, como la X.
- D3: **pedir aprobación** (no la recomendación). La revocación por red, sin decidir: se propone no comprobarla.
- D4: T8 y T9 antes de cerrar Windows; T10-T12 después (subtareas en el #117).
- D5: aceptado, el 4.º cierre en 60 s pregunta también en Linux.
- **G0 aprobado (2026-12-09).** Se implementa en sesiones nuevas que da Andrés.
