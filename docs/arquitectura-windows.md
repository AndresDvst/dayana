# Dayana para Windows · arquitectura (W-ARQ, issue #2)

**Fecha:** 2026-12-04 (dos rondas de arreglos de seguridad y decisiones del G0) · **Autor:** `architect` · **Estado:** ✅ **aprobada en el G0 (#4) el 2026-12-04** · **Base:** `docs/planes/version-windows.md`, `docs/arquitectura.md` §1-§5, §8, §10, §F2.3, ADR-01 a 61.
**Numeración:** ADR-62 a ADR-76 · riesgos R-132 a R-154 · dudas D-77 a D-85 y D-90 a D-94, todas resueltas en el G0 del 2026-12-04 (§15). D-86 a D-89 y D-95 son del plan (`fase-W.md`), también resueltas.
**Cifras:** todas las cifras de RAM de Windows son **estimaciones** (anécdotas públicas más la analogía con lo medido en Linux). No hay ninguna medida en el PC.
**Marca `[planner]`:** lo que el planner convierte en criterio de una unidad concreta.

---

## 0. Resumen

1. El núcleo (proveedores, sesión, política, aprobaciones, SQLite, detector, VAD, Google) se comparte sin cambios. Lo propio de cada SO va en `platform/{linux,windows}`, detrás de los traits que ya existen (ADR-62).
2. Linux no cambia de comportamiento: cada unidad pasa la G1 completa de Linux más `clippy` para Windows (ADR-71).
3. Ventana, isla y `--sudo` con **Slint** (renderizado por CPU, estilo Fluent, Mica) en `dayana-win-ui`, siempre como hijo del demonio. **La isla está siempre visible, como en Linux.** La ventana y `--sudo` se cierran al terminar (ADR-63 y ADR-64). La posición de la isla se elige en Ajustes (ADR-76).
4. IPC por una tubería con nombre: DACL mínima, comprobación mutua (cliente y servidor), un *nonce* por hijo y aprobación con *digest* de lo que se mostró (ADR-65).
5. `sudo` → la ventana de Dayana y después UAC, solo para un `.exe` con ruta absoluta y sin capturar la salida (ADR-66).
6. Barrera de `run_command`: un *job object* con límites de interfaz, un token restringido con un SID marcador al que se le niegan los datos, los procesos y las claves de Dayana, un escritorio privado y fallo cerrado. **No contiene código malicioso aprobado:** la defensa real es la aprobación (ADR-67).
7. Secretos con DPAPI en `%LOCALAPPDATA%\Dayana\secrets.bin`. DACL explícita al crear el archivo. Binarios en `%ProgramFiles%\Dayana` (ADR-68).
8. Voz con WASAPI en el demonio. Whisper y Piper son hijos bajo demanda y con barrera. `onnxruntime.dll` se carga por ruta absoluta (ADR-69).
9. La lista negra de Linux (CC-07.1) pasa a Windows con las mismas categorías (ADR-70).
10. Se compila con `x86_64-pc-windows-gnu` en la VPS, enlazado estático. Wine valida la lógica y el protocolo, **no la seguridad**. El `unsafe` va solo en `dayana-win32` (ADR-75 y ADR-72).

```
 ┌──────────── Sesión de usuario de Windows ──────────────────────────────┐
 │ Bandeja (carita) · Toast (sin acciones) · UAC (escritorio seguro)       │
 └───────▲─────────────────────────────────────────────▲─────────────────┘
         │ Shell_NotifyIcon                             │ consent.exe
 ┌───────┴──────────────────────────────────────────────┴───────────────┐
 │ dayana.exe (demonio; clave Run de HKCU; DACL de proceso: niega marcador)│
 │  voz: WASAPI→anillo→VAD(ort)→Wake ─(Dayana)→ dayana-stt* → agente      │
 │  agente: Session → Router[3] → Providers(HTTP) → Tools → Policy/Appr.  │
 │  IPC: \\.\pipe\dayana-<SID>  (DACL mínima + exe + nonce + digest)      │
 │  SQLite (escritura)                                * = bajo demanda    │
 └──┬───────────┬────────────────┬──────────────────┬──────────────────┘
    │hijo* ⛓    │hijo (siempre)  │hijo* (nonce)     │hijo* ⛓ (job + token restringido
 piper.exe     dayana-win-ui    dayana-win-ui       + escritorio privado)
 dayana-stt    --island (nonce) --window / --sudo   comando aprobado · pdftotext
 pdftotext      └──tubería──► Hello{nonce}; Approve(id, digest)…
                                 └──lee──► SQLite (WAL)
 ⛓ = barrera ADR-67      runas (UAC): .exe absoluto, fuera del job, sin salida
```

---

## 1. Estructura multi-SO

### ADR-62 · Plataforma por módulos `cfg`, no por crates nuevos

- **Contexto.**
  - Hoy nada compila en Windows. El 15-20 % del código es solo de Linux y el 25 % es mixto.
  - Ya hay costuras: `CommandRunner`, `Dayana`, `Source`, `Speaker`, `ScreenSaver`, `MediaPauser`, `Players`, `UPower`, `ScreenshotPortal`, `Sink` y `Transcriber`.
- **Decisión.**
  - Lo propio de cada SO va en `src/platform/{linux,windows}/…`, con `#[cfg(target_os = "…")]` en su `mod`.
  - Lo que hoy es solo de Linux **se mueve sin cambiarlo** a `platform/linux`: `dbus.rs`, `procfs.rs`, `reaper.rs`, `barrier.rs`, `policy/caller.rs` (salvo `classify`), `tools/{system,net,desktop,media,claude_code}`, `alerts/battery`, `voice/capture` y `voice/lock`.
  - **Los traits se extraen solo cuando Windows necesita un segundo implementador:**
    - `RealRunner` pasa a ser por SO;
    - el transporte de `Dayana`, por SO;
    - `Source` sin `AsFd` en el límite;
    - `Speaker`, `ScreenSaver`, `MediaPauser`, `Players`, `PowerSource` (hoy `UPower`), `Screenshot`, `Sink` y `Transcriber`;
    - además, la función `protected_roots(&Paths)` por SO, más las tablas de comandos por SO de `blacklist`.
  - **Común sin cambios:** `providers/*`, `agent/*`, `policy/risk`, `approval`, `recipients`, `db`, `config`, `tools/{mod,specs,parse,actions,notes,mail,drive}`, los detectores y los tipos de `dbus_api.rs`.
  - **Sitios reservados, sin diseñar:**
    - `platform/linux/desktop/gnome/` (`gsettings`, el portal y `gnome-terminal`); KDE y los demás serán carpetas hermanas que se elijan con `XDG_CURRENT_DESKTOP`;
    - `platform/macos`: no existe. Un `compile_error!` para cualquier otro SO.
  - **Dependencias por SO:**
    - `rustix`, `zbus`, `landlock`, `gtk4` y `libadwaita` en `cfg(target_os = "linux")`;
    - las de §11 en `cfg(windows)`.
- **Descartado:** un crate por SO y capa, porque duplica límites. La única excepción es `unsafe` (ADR-72).
- **Consecuencias:** el movimiento es mecánico y se revisa con `git diff -M`. El demonio no enlaza Slint.

### ADR-71 · Cómo se garantiza que Linux no cambia

- **Decisión.** Cada unidad de Windows pasa:
  1. la G1 completa de Linux, con el mismo número de pruebas o más;
  2. `cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu --target-dir target/win -- -D warnings`.
  - Una unidad que mueve código solo puede cambiar los `use` de las pruebas de Linux (`git diff -M --stat`).
  - La RAM de Linux en reposo se vuelve a medir en las unidades que muevan el demonio.
- **Descartado:** una rama aparte para Windows.

---

## 2. Ventana e isla

### ADR-63 · Interfaz con Slint (renderizado por software, estilo `fluent`)

| Opción | RAM estimada con la ventana abierta | Fluent | Accesibilidad | Madurez | Veredicto |
|---|---|---|---|---|---|
| **Slint** (CPU) | ~30-50 MB (un informe da ~30 MB) | Fluent 2 incluido | AccessKit → UIA | 1.x estable | **elegida** |
| WinUI 3 (Reactor) | sin cifras; WinAppSDK suele pasar de 50 MB | nativo | nativa | mayo de 2026, sin probar | descartada por ahora (D-78) |
| Win32 + D2D/DComp | ~10-20 MB | a mano | UIA a mano, mucho `unsafe` | — | descartada |
| egui | ~100-135 MB con GPU | no | parcial | estable | descartada |

- **Decisión.**
  - `dayana-win-ui` (crate solo de Windows, depende de `dayana-common`) con tres modos: `--window`, `--sudo <id>` e `--island`.
  - Slint con `renderer-software` y `backend-winit`, sin GPU.
  - El personaje: los SVG de ADR-46 se cargan con resvg, el *tint* con `colorize` y las capas con `Image`. Animaciones solo al escuchar, pensar y hablar; en reposo, solo el parpadeo.
  - Mica con `window-vibrancy::apply_mica`. Si falla, un color sólido. Sin Acrylic.
  - Esquinas con `DWMWA_WINDOW_CORNER_PREFERENCE`. El tema según `AppsUseLightTheme`, que se vuelve a leer con `WM_SETTINGCHANGE`. El acento, según ADR-74.
- **Consecuencias:**
  - hay que portar las vistas a `.slint`;
  - los textos y las tablas se comparten en `dayana-common::ui_text` (lección de AR-21);
  - RAM en reposo: 0 MB.
- **Nota (W-10a, 2026-12-05):** `slint` va fijado en `=1.19.1` porque la isla usa la *feature* `unstable-winit-030` (para crearse sin robar el foco), que está fuera de semver: una versión menor podría romperla. Subir de versión exige repetir las pruebas de la isla en el PC.

### ADR-64 · La isla: un hijo del demonio, siempre encima y sin foco

- **Decisión (G0, D-79 = no: la isla está siempre visible, como en Linux).**
  - `--island`: ventana sin marco con `WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`, que se aplican en `dayana-win32`. Se coloca según ADR-76.
  - **Ciclo de vida:**
    - el demonio la lanza al arrancar la sesión, con su *nonce* (ADR-65), y la mantiene viva mientras él viva;
    - **si muere, la vuelve a lanzar**, con una espera creciente (1, 2, 4, 8 y 16 s);
    - **como mucho 5 reintentos en 10 min.** Pasado ese límite, deja de lanzarla, lo registra y avisa en la bandeja: «La isla no arranca; Dayana sigue escuchando». Se vuelve a intentar desde «Abrir isla» en la bandeja o al reiniciar la sesión;
    - cada caída se registra con su código de salida.
  - En reposo muestra «Dayana» y solo anima el parpadeo (ADR-46). El dibujo sale del estado de la tubería.
  - **Bandeja** (la registra el demonio, con `tray-icon`). Solo tiene acciones **no críticas**: «abrir ventana», «abrir isla» (si se agotaron los reintentos) y «silenciar». **Iniciar Meet sale de la bandeja (M10):** se hace solo desde la isla (RF-06.5 y RF-07.13).
  - **Ventana desde Inicio o desde la bandeja (M1):** el acceso directo ejecuta `dayana-win-ui --window`. Ese proceso no habla con el demonio: le pide «abrir ventana» por la tubería (el único método que admite un proceso no lanzado por el demonio) y termina. **La ventana de verdad la lanza el demonio**, con su *nonce*.
  - **Aprobar desde la isla o la ventana (M10):**
    - el botón «Aprobar» se activa 1,5 s después de mostrarse, y el foco empieza en «Cancelar» en todas las aprobaciones críticas;
    - se rechazan los clics inyectados, con un *hook* de bajo nivel de ratón y teclado en `dayana-win32` que descarta `LLMHF_INJECTED` / `LLKHF_INJECTED` mientras hay una aprobación en pantalla;
    - se comprueba con `WindowFromPoint` que el clic cae en la ventana propia `[planner]`.
  - **Toast (M10):**
    - XML escapado;
    - **sin botones de acción**;
    - con un AUMID propio (`io.github.andresdvst.Dayana`);
    - sin detalle en la pantalla de bloqueo (solo «Dayana tiene un aviso»).

    Un *toast* nunca aprueba.

    **(Ajustado en W-08b, 2026-12-04):**
    - el *toast* se hace con el crate `windows` 0.62 (WinRT: `XmlDocument` y `ToastNotificationManager`), en lugar de `tauri-winrt-notification`, porque no añade ningún crate al `Cargo.lock`;
    - el XML lo genera la función pura `dayana::tray::toast_xml`;
    - con la sesión bloqueada, según `WTSQuerySessionInformationW`, o si la consulta falla, el texto es «Dayana tiene un aviso»;
    - el AUMID `dayana::tray::AUMID` lo registra el instalador (W-13b-1) en `HKCU\Software\Classes\AppUserModelId\io.github.andresdvst.Dayana`, con `DisplayName` e `IconUri`.
  - **Narrador:** AccessKit da los nombres, y la isla anuncia los cambios de estado con una región *live*.
- **Descartado:**
  - la isla bajo demanda (el mantenedor quiere la isla siempre visible, D-79);
  - la isla dentro de Explorer (no se puede).
- **Consecuencias:**
  - RF-06.2 y RF-03.4 no cambian;
  - la isla cuenta en el reposo (ADR-73): se mide en el PC (M-RAM, R-153).

---

## 3. IPC y RNF-04

### ADR-77 · Ejecutables sin ventana de consola (#104)

- **Contexto.** `dayana.exe` y `dayana-win-ui.exe` se compilaban como programas de consola (CUI). La clave `Run` arranca el demonio al iniciar sesión, y Windows le abría una ventana de consola negra. Los modos `--text`, `--detect`, `--set-key` e `--init-config`, que usa `install.ps1`, sí necesitan consola.
- **Decisión (mantenedor, 2026-12-05): un solo exe sin consola.**
  - `dayana.exe` y `dayana-win-ui.exe` pasan al subsistema GUI (`windows_subsystem = "windows"`, solo en Windows).
  - En los modos de consola, `dayana.exe` se engancha a la consola de quien lo lanzó (`AttachConsole(ATTACH_PARENT_PROCESS)`). Si stdin o stdout llegan redirigidos (como en `install.ps1`), se usan esos y no se toca la consola.
  - El demonio (`--pipe`) no abre ni engancha ninguna consola; lo que antes iba a stderr va al registro.
- **Riesgos que se prueban en el PC:** PowerShell no siempre espera a un programa GUI. `install.ps1` tiene que seguir leyendo la salida y `$LASTEXITCODE` de `--detect`, `--set-key` e `--init-config`, y `dayana.exe --text` tiene que funcionar en una terminal.
- **Descartadas:** dos exe (`dayana-daemon.exe`), y soltar la consola al arrancar, que deja un parpadeo negro.

### ADR-65 · Una tubería con nombre: DACL mínima, comprobación mutua, *nonce* y *digest*

- **Contexto.**
  - D-Bus no existe en Windows. En Linux, `verify_caller` usa `/proc/<pid>/exe` y la isla está anclada a `org.gnome.Shell` (ADR-28).
  - SEC encontró dos problemas en la primera versión:
    - `GA` incluye `FILE_CREATE_PIPE_INSTANCE`, así que un proceso del usuario podía crear instancias y hacer de intermediario;
    - nadie comprobaba al servidor.
- **Decisión.**
  - **Contrato:**
    - el trait `Dayana` y sus tipos se quedan en `dayana-common`;
    - en Windows, el transporte son mensajes JSON por línea sobre `tokio::net::windows::named_pipe`, y las propiedades se envían por la misma conexión;
    - la tabla `Method` / `allowed` / `approver` de `policy/caller.rs` pasa a `dayana-common` y la comparten los dos servidores.
  - **Nombre:**
    - `\\.\pipe\dayana-<SID>`;
    - el SID **sale del token del proceso** (`GetTokenInformation(TokenUser)`), nunca del entorno (M1);
    - se crea con `first_pipe_instance(true)` y `reject_remote_clients(true)`.
  - **DACL (A1):**

    `D:P(D;;GA;;;<marcador>)(A;;0x00120083;;;<SID-usuario>)(A;;;;;OW)`
    - el usuario solo tiene `FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE` (`0x00120083`), **sin** `FILE_WRITE_ATTRIBUTES` ni `FILE_CREATE_PIPE_INSTANCE`;
    - `OW` sin derechos quita los derechos implícitos del dueño (`READ_CONTROL` y `WRITE_DAC`), así que `READ_CONTROL` del usuario va explícito (lo pide tokio al abrir y la comprobación de la DACL);
    - sin SYSTEM;
    - el marcador de ADR-67 tiene el acceso denegado.

    Solo el demonio crea instancias, porque tiene el *handle* de la primera.
  - **El cliente comprueba al servidor (A1):**
    - el demonio pasa su PID al lanzar cada hijo;
    - el cliente abre la tubería con `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, para que el servidor no pueda suplantarlo con más que identificación;
    - exige `GetNamedPipeServerProcessId == PID del demonio`. Si no coincide, se cierra y no muestra nada.
  - **El servidor comprueba al cliente**, en cada conexión:
    1. `GetNamedPipeClientProcessId`;
    2. `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE)`, con el *handle* abierto durante toda la conexión; además, se comprueba que sigue vivo y que su hora de creación (`GetProcessTimes`) coincide con la del hijo lanzado (M1);
    3. `QueryFullProcessImageNameW` comparado con `CompareStringOrdinal(…, TRUE)` contra `<carpeta de binarios>\dayana-win-ui.exe`. La carpeta de binarios sale de `GetModuleFileNameW` del propio demonio, y al arrancar se comprueba que su ACL no da escritura a usuarios que no sean administradores (A8);
    4. **el *nonce* (M1):** al lanzar cada hijo, el demonio crea 32 bytes aleatorios (`BCryptGenRandom`) y se los pasa por una tubería anónima heredada **solo por ese *handle*** (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, M11). El hijo lo envía en el primer mensaje. El *nonce* fija el rol (isla, ventana o `sudo <id>`) y es de un solo uso por conexión;
    5. sin *nonce* válido, el único método permitido es `OpenWindow` (ADR-64). **No existe un rol con PID desconocido que pueda aprobar (D-92).**
  - **Aprobar con *digest* (A1):**
    - **(ajustado en W-05, 2026-12-04)** el *nonce* va **una vez**, en el primer mensaje de la conexión (`Hello{nonce}`), y queda atado a ella (el PID del cliente es el del hijo lanzado con ese *nonce*; un `Approve` sin `Hello` válido se rechaza). Después, `Approve(id, digest)`, con `digest = shown_digest(...)` = SHA-256(**título ‖ 0x00 ‖ detalle**), es decir, exactamente lo que mostró la tarjeta (W-06b);
    - el demonio lo compara con el de la acción pendiente, y si no coincide, la rechaza y lo registra;
    - el SHA-256 es el de `dayana-common` (código propio y probado, el mismo del VAD), sin crate nuevo; el aleatorio del *nonce* sigue siendo `BCryptGenRandom`;
    - **solo en el transporte de Windows:** el contrato común y Linux no cambian. En Linux, la ventana `--sudo` y ADR-28 ya cubren ese riesgo.
  - **Límites del protocolo (M1):**
    - una línea de 1 MB como mucho;
    - 8 conexiones a la vez;
    - 5 min de inactividad, salvo la isla y la ventana, que reciben las propiedades;
    - `serde(deny_unknown_fields)` en todos los mensajes.
  - La función pura `classify` (`caller.rs:440`) se reutiliza con (ruta del exe, rol del *nonce*).
  - **Sustituto del anclaje a `org.gnome.Shell`:** ser hijo lanzado por el demonio (*handle*, hora de creación y *nonce*) más el exe en una carpeta que solo escriben los administradores.
  - **Conjunto fijo de 8 instancias creadas al arrancar (ajustado en W-05, 2026-12-04).**
    - Motivo, visto en el PC: con la DACL de arriba (sin `FILE_CREATE_PIPE_INSTANCE`, y con `(A;;;;;OW)` quitando los derechos implícitos del dueño), Windows real **deniega crear una 2.ª instancia también al propio demonio**. Wine no lo comprueba.
    - Secuencia:
      1. la primera instancia, con `FIRST_PIPE_INSTANCE`, `WRITE_DAC`, `reject_remote_clients` y una DACL de arranque `D:P(D;;GA;;;<marcador>)(A;;GA;;;<SID>)`;
      2. las otras 7;
      3. `SetSecurityInfo` (DACL | PROTECTED) con la DACL de este ADR.
    - Si algo falla, el demonio no arranca. Las instancias se reutilizan con `disconnect` + `connect`, y el 9.º cliente recibe `ERROR_PIPE_BUSY`.
    - La ventana del arranque (antes de la DACL final) la cubre el cliente de W-06b, que comprueba `GetNamedPipeServerProcessId`.
    - Comprobado en el PC: 18/18 pruebas de `pipe_tests`, incluidas «tras el cierre nadie crea otra instancia» (error 5) y la DACL protegida `D:P`.
  - **El *nonce* se emite después de lanzar el hijo (ajustado en W-05, 2026-12-04),** porque va atado a su PID y a su hora de creación. Orden:
    1. `nonce_pipe()` da el extremo de lectura (heredable, solo en la `HANDLE_LIST`) y el de escritura;
    2. `spawn_child`;
    3. emitir el *nonce*;
    4. escribirlo;
    5. cerrar la escritura.

    El hijo recibe `--window --nonce-handle <n>`. El *nonce* nunca va en argv.
  - **Un solo hijo de ventana vivo (ajustado en W-05):** un `OpenWindow` con la ventana abierta no lanza otra. `shortcut:` hasta W-06b, no la trae al frente.
  - **Imagen exigida al cliente (ajustado en W-05):** `final_path(carpeta del demonio)\dayana-win-ui.exe`, la misma ruta con la que se lanza (ADR-68).
  - **Formato en el cable (para W-06b), JSON por línea:**
    - del cliente: `{"hello":{"nonce":"<64 hex>"}}`, `"open_window"`, `{"id":N,"call":{"send_text":{"text":".."}}}`, `{"id":N,"call":{"approve":{"approval":3,"digest":"<64 hex>"}}}`, `{"id":N,"call":{"reject":{"approval":3}}}` y `{"id":N,"call":"cancel"}`;
    - del servidor: `{"reply":{"id":N,"ok":true|false,"error":null|".."}}`, `{"prop":{"approval":null|{…}}}` y `{"message":{"role":"assistant"|"error","text":".."}}`;
    - líneas de 1 MiB como mucho y campos desconocidos = error;
    - el rol `"error"` lleva los fallos del turno, salvo `Cancelled`.
- **Descartado:**
  - TCP en localhost (sin un PID fiable);
  - COM o RPC (demasiado `unsafe`);
  - AF_UNIX (no da la identidad del otro extremo);
  - el *digest* en el contrato común (cambiaría Linux sin necesidad).
- **Consecuencias:** el servidor de Linux no cambia. Los riesgos R-132 y R-144 siguen ahí.

---

## 4. `sudo` en Windows

### ADR-66 · La ventana propia de Dayana, después UAC

- **Decisión.**
  1. El agente pide una acción de administrador.
  2. El demonio valida (A4):
     - **solo un `.exe`**. Se rechazan `.bat`, `.cmd`, `.ps1`, `.lnk`, `.vbs`, `.js`, `.hta`, `.msi` y cualquier otra extensión;
     - la ruta es absoluta, resuelta con `SearchPathW` sobre el **PATH del sistema** (`HKLM\…\Session Manager\Environment`), nunca el del usuario;
     - el exe tiene que estar en una carpeta que solo escriben los administradores (se comprueba la DACL);
     - los argumentos se citan con el algoritmo documentado de `CommandLineToArgvW`, con una prueba de ida y vuelta. Se rechazan `"`, `%`, `\0` y los saltos de línea dentro de un argumento.
  3. El demonio lanza `dayana-win-ui --sudo <id>`. La ventana muestra **la cadena exacta** que se pasará a `lpParameters` y la ruta del exe.
  4. El usuario aprueba con el *nonce* y el *digest* (ADR-65).
  5. `ShellExecuteExW` con `lpVerb = "runas"`, `lpDirectory = System32`, `SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC` y un tiempo límite.
  6. UAC en el escritorio seguro: la contraseña o el consentimiento los gestiona `consent.exe`, nunca Dayana ni el modelo.
  - **Sin captura de salida (A5):** solo el código de salida del *handle*. No hay archivo temporal.
  - **El registro de acciones** guarda la ruta del exe, su **SHA-256**, los argumentos, el resultado y la aprobación.
  - **UAC desactivado (M7):** si `EnableLUA = 0` o `ConsentPromptBehaviorAdmin = 0`, `sudo` se rechaza y se registra (D-93).
- **Descartado:**
  - un servicio con privilegios (SYSTEM siempre vivo);
  - capturar la salida (elevación con enlaces o uniones, A5).
- **Consecuencias:**
  - el proceso elevado queda fuera del *job*: se guarda su *handle* y se termina al vencer el tiempo (R-133);
  - un `sudo` que necesite `cmd` o PowerShell no es posible: el agente tiene que usar el `.exe` del sistema (`reg.exe`, `sc.exe`…).

---

## 5. La barrera de `run_command`
- **`winget install` por esta vía (decisión del mantenedor, 2026-12-04):** con la barrera de ADR-67, `winget` no puede actualizar sus fuentes (0x80090305), y ningún SID extra lo arregla (#37). Como instalar ya es crítico (RF-05), **`winget install`/`upgrade`/`uninstall` se lanzan por UAC, fuera del *job***, con la misma ventana `--sudo` (programa, argumentos exactos y qué hace) y sin capturar la salida (solo el código).
  - **El exe** es el `winget.exe` real del paquete `Microsoft.DesktopAppInstaller` en `%ProgramFiles%\WindowsApps\…`, una carpeta que solo escriben TrustedInstaller y los administradores. Nunca el alias de `%LOCALAPPDATA%\Microsoft\WindowsApps`, que puede escribir el usuario.
  - **Lo de solo lectura** (`winget list`/`search`/`show`) sigue por `run_command` con la barrera; si falla porque no puede actualizar las fuentes, se dice así.

### ADR-67 · *Job object* + token restringido con marcador + escritorio privado; fallo cerrado

- **Contexto.**
  - En Linux, Landlock deja la configuración en solo lectura (ADR-43b) y el *subreaper* recoge a los nietos.
  - En Windows, un *job* no aísla los archivos, y AppContainer rompe los comandos normales.
- **Decisión.**
  - **El SID marcador (resuelve D-87):** es una constante de la arquitectura, `S-1-5-21-<tres subautoridades fijas, elegidas al azar una vez y escritas en `dayana-win32::MARKER_SID`>-1000`.
    - No necesita ser secreto: solo tiene que ser único y estable.
    - El instalador no lo duplica: lo obtiene con `dayana.exe --detect` (el mismo subcomando de D-88).
    - No hay que guardarlo en el equipo, porque vive en el binario.
  - **Token (A2):**
    - `CreateRestrictedToken` con `DISABLE_MAX_PRIVILEGE`;
    - lista de SID restringidos: el usuario, el SID de inicio de sesión (`TokenLogonSid`), Everyone, BUILTIN\Users, Authenticated Users, RESTRICTED y **el marcador**. Así pasan las ACL normales de System32 y del perfil.
    - **se mantienen los 7 SID:** quitar el SID de inicio de sesión rompe `user32` (los hijos mueren con 0xC0000142), así que esa vía no sirve y el cierre de `WinSta0` se hace con la denegación al marcador;
    - **`TokenDefaultDacl` propia** (usuario, SYSTEM e inicio de sesión, **sin el marcador**). Si no, el hijo heredaba la de Dayana, con la denegación al marcador, y `user32` fallaba con `STATUS_DLL_INIT_FAILED` (0xC0000142).
  - **Integridad según la aprobación (#85):**
    - las órdenes de `run_command` **sin aprobación** corren en **integridad Baja**; las **aprobadas** siguen en Media. Los demás hijos con barrera (voz, `pdftotext`, etc.) no cambian;
    - el modo viaja de la autorización al lanzamiento (`CmdMode::Unapproved` → `barrier_spawn_low`); ante la duda, Baja, y si no se puede bajar el token, **la orden no se ejecuta**;
    - la **estación sin nombre** lleva **siempre** la etiqueta Baja `S:(ML;;NW;;;LW)`, la cree quien la cree: se comparte por sesión y conserva la de su creador, y sin ella `user32` muere con 0xC0000142 en un hijo Bajo. No da más derechos (la DACL no cambia y dentro solo hay escritorios de la barrera);
    - el **escritorio**, que es de cada hijo, solo se etiqueta Baja si el hijo es Bajo: un hijo Bajo no puede escribir en el de uno aprobado;
    - un hijo Bajo **no puede escribir** en nada Medio, tampoco en `TEMP` (`Dayana-tmp`). A propósito no se abre ninguna carpeta; una orden sin aprobación que necesite escribir falla (por ejemplo, `sort` de un archivo grande, que vuelca a `TEMP`);
    - sonda en el PC: `whoami`, `git status`, `dir`, `type`, `findstr` y `where` funcionan igual a Baja; `OpenProcess(PROCESS_VM_WRITE)` sobre un proceso Medio da acceso denegado; `winget list` ya fallaba dentro de la barrera en Media.
  - **La denegación del marcador, en los datos de Dayana (C1).** El marcador tiene una ACE `D` (`GA`, más `DELETE`, `FILE_DELETE_CHILD`, `WRITE_DAC` y `WRITE_OWNER`) **explícita y primera**:
    - en cada archivo que escribe `write_atomic(Private)`: `D:P(D;;FA;;;<marcador>)(A;;FA;;;<usuario>)(A;;FA;;;SY)(A;;;;;OW)`, puesta **al crear el archivo** con `SECURITY_ATTRIBUTES`, nunca después; `FA` y no `GA` (un bit genérico puede quedar sin traducir), y la ACE de OWNER RIGHTS sin derechos (`OW`) quita al dueño el READ_CONTROL y el WRITE_DAC implícitos (MS-DTYP 2.5.3.2), como en la tubería (W-03, SEC, 2026-12-04);
    - en `%APPDATA%\Dayana` y `%LOCALAPPDATA%\Dayana`: `(D;OICI;FA;;;<marcador>)`, que heredan `dayana.db`, `-wal`, `-shm` y los registros. La ACE de OWNER RIGHTS que deben heredar los archivos se decide y se prueba en W-08c y en la G3 de W-07s;
    - ese es el motivo: la ACE de la carpeta no se hereda a archivos con DACL protegida, y `SeChangeNotifyPrivilege` se salta la comprobación de recorrido.
  - **Modelos: el marcador lee, pero no escribe (N1).**
    - Los modelos van en una carpeta **hermana**, `LocalAppData\Dayana-models`, fuera de las dos carpetas denegadas. Así no heredan su ACE.
    - Esa carpeta lleva `(D;OICI;0x000D0156;;;<marcador>)`, que niega **solo la escritura**: `FILE_WRITE_DATA`, `FILE_APPEND_DATA`, `FILE_WRITE_EA`, `FILE_WRITE_ATTRIBUTES`, `DELETE`, `FILE_DELETE_CHILD`, `WRITE_DAC` y `WRITE_OWNER`.
    - Los hijos con barrera (ADR-69) leen sus modelos y no pueden cambiarlos. El usuario y el demonio siguen escribiendo en ella (las voces de Ajustes, ADR-45).
    - Lo que se descarga hereda la ACE.
    - La pone el instalador, en la fase sin elevar.
  - **Entradas temporales de los hijos (N1):**
    - `LocalAppData\Dayana-tmp\<aleatorio>\` es una carpeta hermana, también fuera de las denegadas;
    - cada copia se crea con `CREATE_NEW` y `D:P(D;;0x000D0156;;;<marcador>)(A;;FR;;;<marcador>)(A;;FA;;;<usuario>)(A;;;;;OW)`. El marcador solo puede leerla, porque la denegación de escritura va primero; sin ella, el SID del usuario de la lista restringida le dejaría escribir (nota MEDIA de la re-revisión 2);
    - **se borra al terminar el hijo**, también si falla o vence su tiempo;
    - al arrancar, el demonio borra lo que quede de una ejecución anterior.
  - **Procesos de Dayana (A3):** el demonio y cada `dayana-win-ui` que lanza ponen su DACL de proceso (`SetSecurityInfo`) con `(D;;GA;;;<marcador>)`. El comando no puede leer la memoria del demonio ni inyectarse en la interfaz.
    - **Hilos (A2, W-07b T1):** `protect_own_process` pone la misma denegación en la `TokenDefaultDacl` del proceso, para los objetos nuevos, y en los hilos que ya existen. Los hilos del demonio no quedan abiertos al hijo.
  - **Claves de registro (A8):** el marcador tiene denegada la escritura en `HKCU\Environment` y en la clave Run de Dayana. Es un refuerzo; lo pone el instalador.
  - **Job (A3):**
    - `KILL_ON_JOB_CLOSE`, sin `BREAKAWAY_OK`;
    - 512 MB de memoria y 32 procesos;
    - `JOB_OBJECT_BASIC_UI_RESTRICTIONS` con `HANDLES`, `READCLIPBOARD`, `WRITECLIPBOARD`, `SYSTEMPARAMETERS`, `DESKTOP`, `EXITWINDOWS`, `GLOBALATOMS` y `DISPLAYSETTINGS`;
    - el tiempo límite mata el *job* entero.
  - **Escritorio privado (A3, D-90), dentro de una estación propia (A1, W-07b T1):**
    - `CreateDesktopW` + `STARTUPINFO.lpDesktop`, para que el comando no pueda mandar `SendInput` a «Aprobar» ni ver las ventanas;
    - el escritorio vive **dentro de una estación de ventanas propia y sin nombre** (`CreateWindowStationW(NULL…)`, como Chromium; el sistema le pone `Service-0x0-<luid>$` y se comparte por sesión). Un usuario normal no puede crearla con nombre (acceso denegado en el PC). Se pide el acceso mínimo para poder reabrirla;
    - **además, el marcador tiene `(D;;<todo>;;;MARKER)` la primera en la DACL de `WinSta0` y de `Default`** (`protect_interactive_desktop()`). Sin eso, el hijo volvía a `WinSta0` con `OpenWindowStationW` + `SetProcessWindowStation`, gracias al SID de inicio de sesión. Es idempotente, de fallo cerrado y dura lo que la sesión de inicio. La llama el demonio al arrancar (T3), junto con `protect_own_process`.
  - **Arranque:** `CREATE_SUSPENDED`, se asigna al *job* y después se reanuda. Sin heredar *handles* salvo la lista explícita (`HANDLE_LIST`), con un entorno mínimo y el PATH del sistema (M11). stdin cerrado y salida recortada (`CmdSpec`).
  - **Fallo cerrado (A2):** si falla crear el token, el *job*, la asignación, la DACL o el escritorio, **el comando no se ejecuta** y se registra el error. Vale para cada hijo con barrera (ADR-69).
- **Qué protege, con honestidad (A3, D-91).** La barrera evita que **un hijo no malicioso**, por error o porque lo manipulan:
  - lea o escriba los secretos, la configuración o la base de datos;
  - cambie los modelos que carga el demonio;
  - toque los procesos de Dayana;
  - apruebe con clics simulados;
  - use el portapapeles;
  - o sobreviva al tiempo límite.

  **No contiene código malicioso aprobado:**
  - puede persistir con el Programador de tareas o WMI por COM, con claves Run o con servicios (si es administrador);
  - lee todo el perfil del usuario;
  - y, **si está aprobado**, puede inyectarse en otros procesos del usuario de integridad media (`PROCESS_VM_WRITE` sobre `explorer`, el navegador o una PowerShell abierta) y salir de la barrera con el token completo. Pasa porque el SID del usuario es uno de los SID restrictivos (sin él no se podría leer el perfil) y porque el hijo aprobado sigue en integridad media. Es la misma clase de riesgo que el Programador de tareas o WMI. Las órdenes **sin aprobación** ya no pueden: corren en integridad Baja (#85; A4 de la re-revisión de SEC de W-07b T1, 2026-12-04).

  **La defensa real es la aprobación (RF-05) y la lista negra (ADR-70).**
- **Descartado:**
  - AppContainer o LPAC (rompe los comandos normales; D-80);
  - solo el *job* (no protege los datos);
  - quitar la restricción si algo falla (R-135: se arregla la lista de SID);
  - los modelos dentro de `%LOCALAPPDATA%\Dayana` (heredan la denegación total y los hijos no podrían leerlos).
- **Revisado el 2026-12-04 tras las pruebas reales de W-07b T1** (5 rondas en el PC):
  - **R1:** la denegación al marcador pasa también a la `TokenDefaultDacl` y a los hilos existentes (A2).
  - **R2:** los hijos con `user32` morían con 0xC0000142; el token restringido recibe su `TokenDefaultDacl` propia.
  - **R3:** se confirmó A1 (el hijo abría el escritorio del usuario). Una estación con nombre dio acceso denegado.
  - **R4:** estación sin nombre; el hijo ya no abre `Default`, pero volvía a `WinSta0` por el SID de inicio de sesión, y quitarlo rompe `user32`.
  - **R5** (aprobada por el mantenedor tras el límite de 3 rondas): `protect_interactive_desktop()`. En el PC, `user32`, los objetos con nombre, `cmd` y `powershell` funcionan; `winsta_escape` y `desktop_escape` dan acceso denegado; la DACL se restauró idéntica. **A1 cerrado.**
- **Estación compartida de la sesión (#85, 2026-12-09).**
  - **Problema:** Chromium (Cursor, Edge) crea la estación sin nombre de la sesión (`Service-0x0-<luid>$`) copiando la DACL de `WinSta0`, con la Deny al marcador. `CreateWindowStationW(NULL)` devolvía esa misma estación y los hijos con el marcador no inicializaban user32 (0xC0000142).
  - **Arreglo:** tras crearla, `sanitize_window_station` quita de su DACL solo las ACE del marcador (idempotente; falla cerrado si es `WinSta0` o si la DACL quedaría vacía; se relee para verificar). Una estación con nombre propio no vale: sin admin da error 5.
  - **Limitación (SEC, aceptada por el mantenedor):** esa DACL es de la sesión, así que cualquier hijo con barrera puede modificarla (quitar nuestras Deny al marcador) mientras viva la estación, y la Deny de `WinSta0` se copia a objetos de otras aplicaciones.
- **Consecuencias:**
  - todo va en `dayana-win32`;
  - las pruebas de seguridad son manuales en el PC (§17).

---

## 6. Secretos y rutas

### ADR-68 · DPAPI, carpetas conocidas, `%ProgramFiles%` y rutas protegidas

- **Decisión.**
  - **Secretos (B1):**
    - van en `%LOCALAPPDATA%\Dayana\secrets.bin` (no viajan con el perfil);
    - se cifran con `CryptProtectData` en el ámbito del usuario, con `CRYPTPROTECT_UI_FORBIDDEN` y una entropía fija;
    - **la entropía fija no protege frente a un proceso del mismo usuario:** la protección real es la DACL con el marcador (ADR-67);
    - `ApiKey` y `Secrets::load` no cambian.
  - **Rutas (A8):** salen **siempre de `SHGetKnownFolderPath`** (`RoamingAppData`, `LocalAppData` y `Documents`), nunca de variables de entorno. Los binarios, de `GetModuleFileNameW`, comprobando la ACL.

| Qué | Linux | Windows | Marcador (ADR-67) |
|---|---|---|---|
| `config.toml` | `~/.config/dayana/` | `RoamingAppData\Dayana\` | todo denegado |
| `secrets.bin` | `~/.config/dayana/secrets.toml` | `LocalAppData\Dayana\` | todo denegado |
| `dayana.db` y registros | `~/.local/share/dayana/` | `LocalAppData\Dayana\` | todo denegado |
| modelos (VAD, Whisper y voces de Piper) | `~/.local/share/dayana/models` | `LocalAppData\Dayana-models\` (N1) | lee; escritura denegada |
| entradas temporales de los hijos | — | `LocalAppData\Dayana-tmp\<aleatorio>\` (N1) | solo lectura del archivo; se borra al terminar |
| binarios | `/opt/dayana/` (ADR-53) | `%ProgramFiles%\Dayana\` (solo administradores) | lee y ejecuta |
| reuniones | `~/Documentos/Reuniones` | `Documents\Reuniones`. Si está redirigido a OneDrive, se avisa una vez de que las reuniones se suben a la nube (B2) | — |

  - **`write_atomic(path, bytes, FileAccess)` (C1, M2):**
    - en Linux, `Private` = 0600, sin cambio;
    - en Windows, el `.tmp` tiene un nombre aleatorio y se crea con `CREATE_NEW` y la DACL de ADR-67 en `SECURITY_ATTRIBUTES`. Se escribe, `FlushFileBuffers` y `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)`.
  - **Rutas protegidas.**
    - **Nunca se leen** (igual que en Linux): `secrets.bin` y `%APPDATA%\gcloud`.
    - **Confirmación incluso para leer:**
      - **La lista de Linux entera, bajo `%USERPROFILE%\` (cambio del 2026-12-09, #137, decidido por el mantenedor):** `CONFIRM_READ` y `NEVER` de `policy/paths.rs` se derivan, sin copiarlas, con `\` como separador (`.claude.json`, `.cargo\credentials.toml`, `.config\git\credentials`, `.vault-token`, `.password-store`, `.terraformrc`, `.gem\credentials`, `.config\rclone`, los historiales de shell…). Una prueba recorre las dos tablas, así que una entrada nueva de Linux llega sola a Windows. Además, los equivalentes de Windows: `%APPDATA%\` `rclone`, `terraform.rc`, `Thunderbird` y `Code\User`, y `%ProgramData%\Microsoft\Wlansvc` (perfiles Wi-Fi). Sin equivalente: la papelera (`$Recycle.Bin`, una por unidad);
      - `%USERPROFILE%\` `.ssh`, `.gnupg`, `.aws`, `.azure`, `.kube`, `.docker`, `.git-credentials`, `.claude`, `.npmrc`, `.pypirc`, `_netrc`/`.netrc` y `.config\gh`;
      - `%APPDATA%\` `Dayana`, `GitHub CLI`, `glab-cli`, `Microsoft\{Credentials,Protect,Crypto,Vault}`, `Microsoft\Windows\PowerShell\PSReadLine\ConsoleHost_history.txt`, `Bitwarden`, `KeePass`, `Slack`, `discord` y `Microsoft\Teams`;
      - `%LOCALAPPDATA%\` `Dayana`, `Dayana-tmp`, `Microsoft\{Credentials,Vault}` y los perfiles de Google Chrome, Microsoft Edge, BraveSoftware, Vivaldi y Chromium (`User Data`). También `%APPDATA%\Mozilla\Firefox\Profiles` y `Opera Software`;
      - en cualquier perfil: `Local State`, `Login Data` y `Cookies`;
      - `%ProgramData%\Microsoft\Crypto`;
      - `C:\Windows\System32\config` (con `RegBack`) y `NTUSER.DAT`;
      - los patrones `*.kdbx`, `*.pfx`, `*.p12`, `id_*` y `.env*`;
      - toda ruta UNC (`\\…`, fuga de NTLM).
    - **Escritura que pide confirmación:** las carpetas Startup (del usuario y comunes), `profile.ps1` (los perfiles de PowerShell), `%ProgramFiles%\Dayana`, `LocalAppData\Dayana-models`, `HKCU\…\Run` y `HKCU\Environment`.
    - **Escritura protegida como en Linux (#129).** Además de lo anterior, escribir pide confirmación en:
      - la lista de escritura de Linux (`CONFIRM_WRITE`) bajo `%USERPROFILE%` (`.gitconfig`, `.config\git`, `.cargo` con `config` y `config.toml`, `.bashrc` y demás perfiles de *shell*, `.local\bin`, `.claude`…);
      - sus equivalentes de Windows: `.claude.json`, `Documents\PowerShell`, `Documents\WindowsPowerShell`, `_vimrc`, `vimfiles`, `%APPDATA%\` `.emacs`, `.emacs.d`, el menú Inicio (usuario y común) y `SendTo`, y `%LOCALAPPDATA%\` `Microsoft\WindowsApps` y `nvim`;
      - lo que se ejecuta al abrir una consola, un editor o un cliente MCP: `%APPDATA%\` `npm` (los `.cmd` globales), `Claude\claude_desktop_config.json` y `Code\User`; `%LOCALAPPDATA%\` `Microsoft\Windows Terminal` y los paquetes `Packages\Microsoft.WindowsTerminal*`; y, con la carpeta Documentos real (`FOLDERID_Documents`, también redirigida a OneDrive), `PowerShell` y `WindowsPowerShell` (módulos y perfiles);
      - en cualquier carpeta: `.git` entera, `.git\…\hooks`, `.git\…\config`, `.claude\…`, `.mcp.json` y `.vscode` entera;
      - un **antepasado** de cualquier ruta protegida, cuando es lo que una acción crea, mueve, copia encima o borra (Linux solo cubre los antepasados con nombre y los de la configuración de Dayana). Mover un repositorio entero no pregunta, como en Linux;
      - un **enlace colgante**: se clasifica el destino recorrido y nunca es libre.
    - **Lectura sobre rutas protegidas** con `type`, `dir /s`, `findstr /s` o `where /r`: se aplica la regla del antepasado de Linux (si el argumento es un antepasado de una ruta protegida y hay búsqueda recursiva, se pide confirmación).
  - **Normalización (M2):**
    - `\\?\` y `\\.\` se rechazan **en la entrada**;
    - se abre una vez (`CreateFileW` con `FILE_FLAG_BACKUP_SEMANTICS`);
    - `GetFinalPathNameByHandleW` **sobre ese *handle*** (más `GetLongPathNameW` contra los nombres 8.3);
    - se compara con `CompareStringOrdinal(…, TRUE)`;
    - **se usa ese mismo *handle*** para leer o escribir.
    - Se rechazan:
      - los puntos y espacios al final;
      - las rutas relativas a una unidad (`C:foo`);
      - los nombres reservados con extensión (`CON.txt`, `COM¹`, `LPT²`);
      - los flujos alternativos (`:` después de la unidad).
    - **Enlaces duros:** en las rutas protegidas, `FileIdInfo` / `FileStandardInfo`, y se rechaza `NumberOfLinks > 1`.
  - **Riesgos aceptados (#70, decididos por la orquestadora el 2026-12-06; si Andrés no está de acuerdo, se reabre):**
    - `git diff` (y `log -p`, `show`) dentro de una carpeta que tiene un `.env` **versionado**: `git diff` solo enseña archivos que git ya sigue, y `--no-index` y nombrar el `.env` ya piden confirmación. Un `.env` que alguien subió al repositorio ya está en su historia.
    - Un repositorio de *dotfiles* dentro del perfil: `git log -p` y `git diff` sobre él dan `Allow`, igual que sobre cualquier repositorio; lo que contiene lo ha versionado el usuario.
    - `-S` de `git` se trata como ruta en todos los subcomandos y `[`/`]` cuentan como comodín en los pathspecs de `git`: pide confirmación de más (falla cerrado).
- **Descartado:** el Administrador de credenciales (por entrada; `keyring` no se puede usar entre hilos).
- **Consecuencias:** cambia la firma de `write_atomic` en todas sus llamadas. Linux sigue igual (prueba de regresión de 0600).

---

## 7. Audio y voz

### ADR-69 · WASAPI en el proceso; Whisper y Piper como hijos con barrera

- **Decisión.**
  - **Micrófono:** `wasapi` en modo compartido, con un hilo dedicado que convierte a 16 kHz mono. Implementa `Source`.
  - **VAD y detector:** sin cambios. **`onnxruntime.dll`** se carga desde la carpeta de binarios **por ruta absoluta**:
    - con `ort::init_from(<ruta>)` si nuestra versión de `ort` lo tiene, *a confirmar*; si no, `LoadLibraryExW` con la ruta y `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR`;
    - **nunca se lee `ORT_DYLIB_PATH`** (A8).
  - **El modelo VAD se carga en el propio demonio (N1, B3 obligatorio):**
    - está en `LocalAppData\Dayana-models` (ADR-67): el marcador no puede escribirlo, así que un hijo no puede dejar un ONNX manipulado para el demonio;
    - además, el demonio lee el `.onnx` a memoria, calcula su **SHA-256** (BCrypt, `dayana-win32`) y lo compara con una constante del binario (el modelo tiene una versión fija). Después se lo pasa a `ort` desde esos bytes, no desde la ruta, para que no haya carrera entre comprobar y cargar;
    - si no coincide, la voz no arranca y se dice «el modelo de voz está dañado: reinstálalo». No hay vuelta silenciosa;
    - en Linux no cambia.
  - **Whisper local:** un hijo bajo demanda que muere al acabar, como en Linux (ADR-21). **(W-09b, 2026-12-05)** `whisper-rs` no compila con mingw (R-136: ggml deja vacío `CMAKE_STATIC_LIBRARY_PREFIX`), así que en Windows se usa `whisper-cli.exe` de `whisper-bin-x64.zip` (`ggml-org/whisper.cpp` b5907), con el sha256 fijado. No da `no_speech`: en Windows no hay aprobación por voz (falla cerrado, solo clic; #111).
  - **Piper:** `piper.exe` de `piper_windows_amd64.zip` (`rhasspy/piper` 2023.11.14-2). **(W-09b, 2026-12-05)** El sucesor `piper1-gpl` (M12) solo publica ruedas de Python para Windows (R-146). Versión y sha256 fijados en el binario (`voice/verified.rs`); la URL está en la bitácora W-09b. La salida, por `Speaker` (WASAPI), y «para» corta al momento.
  - **Barrera (A7):**
    - `whisper-cli.exe`, `piper.exe` y `pdftotext.exe` se lanzan con la barrera de ADR-67 (job, token restringido y marcador). **Si no se puede aplicar, no se lanzan.**
    - Leen sus modelos de `Dayana-models` (solo lectura para el marcador). El audio y el texto entran y salen por tuberías anónimas heredadas (`HANDLE_LIST`). No necesitan el escritorio privado.
  - **Entrada de `pdftotext` (N1):**
    - el demonio abre el adjunto con las reglas de ADR-68 (*handle* único y rutas protegidas) y lo copia a `LocalAppData\Dayana-tmp\<aleatorio>\in.pdf`, con la DACL de solo lectura para el marcador (ADR-67);
    - `pdftotext` escribe el texto en stdout (`-`);
    - la copia se borra al terminar, también si falla o vence el tiempo;
    - **(cerrado en W-12c, 2026-12-04) sin stdin:** se usa la copia. El `pdftotext` de Xpdf (D-81) no lee el PDF por stdin (solo admite `-` para la salida), porque leer un PDF necesita acceso aleatorio al archivo;
    - **(W-12c, 2026-12-04) escritorio privado:** `pdftotext` usa la barrera de ADR-67 tal cual, también con su escritorio privado, aunque no lo necesite. Es más restrictivo y evita una variante nueva de `barrier_spawn`;
    - **(W-12c) dónde está:** `pdftotext.exe` va en la carpeta de binarios del demonio y se lanza por ruta absoluta. La ACL de esa carpeta la comprueba el arranque (D-95) y el sha256 lo fija el instalador (W-13b). Si falta, el adjunto se rechaza con un mensaje claro, sin lanzar nada;
    - **(W-12c) quién borra:** la unidad borra su propia copia siempre (también tras un error o al vencer el plazo). Vaciar `Dayana-tmp` al arrancar es del demonio (ADR-67, W-07b T3);
    - Whisper no necesita copia: recibe el audio por la tubería.
  - **Otros modelos (B3):** los de Whisper y las voces de Piper solo los leen los hijos con barrera, así que comprobar su sha256 era opcional `[planner]`; **desde W-09b se comprueba**, con los binarios, antes de cada lanzamiento. El del VAD es obligatorio (arriba).
  - **Meet:**
    - el micrófono, más `new_application_loopback_client(pid, true)` para la app que elija el usuario (Windows 10 20348 o posterior; LTSC 2024 cumple);
    - si no se puede, *loopback* de todo el sistema, avisando al usuario;
    - las dos capturas implementan `Source`; el `Sink` de siempre (el `.md`) ordena los canales «Tú» y «Otros», sin sumar muestras.
  - **Música:** `MediaPauser` con SMTC.
  - **Bloqueo:** `WTSRegisterSessionNotification`. Al bloquear se para el micrófono.
- **Descartado:**
  - `cpal` (sobra);
  - Whisper dentro del demonio (no devuelve la memoria);
  - dar al marcador acceso de lectura a `%LOCALAPPDATA%\Dayana` (abriría la base de datos y los registros).

---

## 8. Herramientas del PC

### ADR-70 · Entregas, la lista negra en Windows y `open`

**Lista negra (CC-07.1, la decisión de siempre).** Se llevan a Windows **las mismas categorías de §F2.3**, con las mismas reglas:
- una tubería toma el peor riesgo de sus tramos;
- **comparación del programa (A6.1):** se compara el nombre escrito y el de la imagen canonicalizada, **sin extensión y sin distinguir mayúsculas**, tanto si llega como nombre (`pwsh`, `PWSH.EXE`) como si llega como ruta (`C:\…\pwsh.exe`). Primero se comparan los nombres y después se aplica la regla de la ruta;
- **solo un `.exe` puede ser «seguro por omisión» (A6.1):**
  - `CreateProcessW` pasa `.bat`, `.cmd`, `.com` y `.pif` a `cmd.exe`, que los analiza a su manera (BatchBadBut);
  - por eso, como programa de `run_command`, **todo lo que no sea `.exe` es «No analizable»**: scripts, accesos directos o sin extensión resuelta;
  - **y un programa dado por ruta, o con una extensión de script, nunca es seguro por omisión**.

| Categoría (F2.3) | Windows | Riesgo |
|---|---|---|
| No analizable | metacaracteres de `cmd`: `& \| < > ^ % ! ( ) "` y saltos de línea; programa dado por ruta; programa que no sea `.exe` (`.bat .cmd .com .pif .ps1 .vbs .js` y demás); intérpretes y envoltorios: `cmd`, `powershell`, `powershell_ise`, `pwsh` (cualquier `-c`, `-Command`, `-File`, `-enc`, `iex`), `wscript`, `cscript`, `mshta`, `rundll32`, `regsvr32`, `regasm`, `installutil`, `msbuild`, `python*`, `py`, `perl`, `ruby`, `php`, `java`, `dotnet`, `node`, `deno`, `bun`, `go`, `make`, `sh`, `bash`, `wsl`, `forfiles`, `pcalua`; `git -c` y los alias de git; LOLBins: `cmstp`, `mofcomp`, `odbcconf`, `infdefaultinstall`, `syncappvpublishingserver`, `hh` | `Confirm(UnverifiedCommand)` |
| Lanzadores fuera del árbol | `start`, `explorer`, `at`, `wt`, `runas` | `Confirm(UnverifiedCommand)` |
| Red | `curl`, `wget`, `certutil`, `bitsadmin` (igual que `curl` en Linux), más `ssh`, `scp` y `ftp` | `Confirm(UnverifiedCommand)` |
| Ajustes del sistema y persistencia | `reg`, `schtasks`, `sc`, `net`, `netsh`, `wmic`, `wevtutil`, `vssadmin`, `cipher`, `bcdedit`, `icacls`, `takeown`, `psexec`, `Set-ExecutionPolicy`, `setx`, `mklink`, `attrib`, `fsutil`, `diskpart`, `dism`, `pnputil`, `mountvol`, `cmdkey`, `esentutl` | `Confirm(UnverifiedCommand)` |
| Escalar privilegios | `runas`, `psexec -s` → flujo de ADR-66 | `Confirm(Sudo)` |
| Instalar | `winget`, `choco`, `msiexec`, `Add-AppxPackage`, `npm`/`npx`/`pnpm`/`yarn`, `pip`, `cargo` (salvo `list`, `show` y `search`). En `npm` y `cargo`, lo que no sea instalar es `UnverifiedCommand`, porque ejecuta código, igual que en Linux | `Confirm(Install)` |
| Escribir archivos | `copy`, `xcopy`, `robocopy`, `move`, `ren`, `replace`, `expand`, `extrac32`, `makecab` | `Confirm(WriteFile)` |
| Borrar | `del`, `erase`, `rd`, `rmdir`, `format`, `Remove-Item`; git destructivo como en Linux | `Confirm(Delete)` |
| Energía | `shutdown`, `logoff` | `Confirm(Power)` |

- **`reg query` también pide confirmación (a propósito, #149.10):** la clase «Ajustes del sistema y persistencia» se decide por el programa, no por la subcomando, y el registro puede contener secretos y rutas sensibles. Un `reg query` de solo lectura sin tarjeta sería una excepción nueva; hoy no la hay. Si el mantenedor la quiere, iría junto a `dir` y `findstr`, con una lista blanca de `query` y sin `add`, `delete`, `import`, `export`, `save`, `load`, `restore` ni `copy`.

- **Ejecución:**
  - los programas externos van por `CreateProcessW` directo, **solo `.exe`**, con la ruta absoluta resuelta en el PATH del sistema, **no a través de `cmd`**;
  - las órdenes internas (`dir`, `type`, `echo`, `where`) usan `cmd.exe /d /c` con la ruta de `GetSystemDirectoryW`, nunca `%COMSPEC%` ni el PATH. Antes, los metacaracteres ya habrán dado «no analizable».
- **`ShellExecuteExW("open")` es una forma de ejecutar (A6):**
  - sin preguntar, solo una URL `http(s)://` validada, de 256 caracteres como mucho;
  - se rechazan `file:`, `ms-*:`, `search-ms:` y UNC;
  - ~~abrir un archivo con extensión ejecutable (`.exe .bat .cmd .com .pif .ps1 .lnk .scr .hta .vbs .js .msi .jar .url .cpl .library-ms`) pide confirmación.~~
  - **Lista blanca de datos (decisión del mantenedor, 2026-12-05, #38; sustituye a la lista negra de extensiones de A6):**
    - sin preguntar se abren solo las carpetas y los archivos de datos `txt md pdf png jpg jpeg gif webp bmp mp3 flac wav ogg mp4 mkv webm csv json log`;
    - todo lo demás pide confirmación: cualquier otra extensión, un archivo sin extensión, una ruta con `:` después de la unidad (flujos NTFS) o con argumentos pegados;
    - motivo: con una lista negra, cualquier extensión nueva con programa asociado (`.wsf`, `.chm`, `.appref-ms`…) se ejecutaría sin preguntar.
- **Hijo corto (M5):**
  - `IFileOperation` (papelera), `ShellExecuteExW` e `IDesktopWallpaper` se ejecutan en un hijo bajo demanda (`dayana-win-ui --shell-op`), no en el demonio. Así las extensiones de shell de terceros no se cargan en el demonio ni le suman RAM;
  - **papelera:** si el volumen no tiene papelera, o si el destino o un antepasado es un punto de reanálisis, se rechaza. Borrar es mandar a la papelera.
  - **cómo recibe la orden (desvío de «con *nonce*», 2026-12-05, #38):** el demonio la escribe en una tubería anónima que solo hereda ese hijo; no hay *nonce* ni conexión de vuelta, y el resultado es el código de salida. Quien lance el exe a mano no gana nada que no pueda hacer ya como el mismo usuario.
- **Claude Code sin `wt` (2026-12-05, #45; sustituye a `wt.exe` + `claude` de la tabla):**
  - `claude.exe` se lanza directamente con `CreateProcessW` y `CREATE_NEW_CONSOLE`, con la carpeta como directorio de trabajo. Motivo: `wt` parte su línea de órdenes por `;`, y una carpeta puede llevarlo;
  - solo la ruta exacta `<perfil>\.local\bin\claude.exe`, con el perfil de `SHGetKnownFolderPath`: nunca PATH, `.cmd` ni un alias. Se rechaza si él o un antepasado es un punto de reanálisis, y queda abierto sin compartir escritura ni borrado mientras se lanza. **Provisional hasta que el mantenedor lo ratifique;** la firma Authenticode es el #124;
  - la terminal no entra en la barrera ni en ningún *job* de Dayana, no hereda *handles* y recibe una lista cerrada de variables (`dayana-win32/src/console.rs`), `USERPROFILE` y `NoDefaultCurrentDirectoryInExePath=1`;
  - listar sesiones y buscar la carpeta por su nombre quedan para el #125.
- **Cerrar procesos (M6):**
  - nunca se cierran `lsass`, `csrss`, `wininit`, `winlogon`, `services`, `smss`, `explorer`, `dwm`, `svchost`, `sihost`, `consent`, `MsMpEng`, `SecurityHealth*` ni `dayana*`;
  - se compara por la **ruta de la imagen**, no por el nombre;
  - se termina **con el mismo *handle*** con el que se comprobó.

| Linux | Windows | Entrega |
|---|---|---|
| texto, 3 proveedores, aprobaciones y registro | común + ventana Slint | **1** |
| D-Bus | tubería (ADR-65) | **1** |
| `secrets.toml` 0600 | DPAPI (ADR-68) | **1** |
| notas, recordatorios, Gmail, Drive y Calendar | común + *toast* | **1** |
| `run_command` | ADR-67 + la lista negra de arriba | **1** |
| `fs` | común + rutas de ADR-68 | **1** |
| `gio trash` / `xdg-open` | hijo `--shell-op` | **1** |
| `pkexec` | UAC (ADR-66) | **1** |
| bandeja con la carita | `tray-icon` | **1** |
| voz | ADR-69 | 2 |
| isla, bloqueo y pausar la música | ADR-64, WTS y SMTC | 2 |
| volumen, MPRIS, UPower | `IAudioEndpointVolume`, SMTC, `GetSystemPowerStatus` | 2 |
| bloquear, suspender y apagar | `LockWorkStation`, `SetSuspendState`, `shutdown` (crítico) | 2 |
| fondo, captura, `ps`/`kill`, terminal | `IDesktopWallpaper` (`--shell-op`), `Windows.Graphics.Capture`, Toolhelp y M6, `claude.exe` en una consola nueva | 2 |
| Meet, Wi-Fi, Bluetooth y `pdftotext` | ADR-69, WLAN API, WinRT y `pdftotext.exe` (D-81, con barrera) | 3 |

- **Descartado:** PowerShell como ejecutor general.

---

## 9. Compilar y probar desde la VPS

### ADR-75 · `x86_64-pc-windows-gnu`, enlace estático; Wine valida el protocolo, no la seguridad

- **Decisión.**
  - Se usa gnu con mingw-w64. Plan B: msvc con `cargo-xwin` (R-136). Los binarios que se entregan se compilan en la VPS (D-82).
  - **Enlace estático (M3):** en `.cargo/config.toml`:

    ```toml
    [target.x86_64-pc-windows-gnu]
    linker = "x86_64-w64-mingw32-gcc"
    rustflags = ["-C", "target-feature=+crt-static", "-C", "link-arg=-static-libgcc"]
    ```

    La G1 de Windows comprueba con `x86_64-w64-mingw32-objdump -p <exe> | grep "DLL Name"` que no se importan `libgcc_s_seh-1.dll`, `libwinpthread-1.dll` ni `libstdc++-6.dll`.
  - **DLL al arrancar (M3):** al principio de cada `main`:
    - `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_APPLICATION_DIR)`;
    - `SetDllDirectoryW("")`;
    - y los hijos, con `NoDefaultCurrentDirectoryInExePath=1` en su entorno.
  - **Puertas de Windows en la VPS:**
    - `clippy` y `build` para el objetivo;
    - con Wine, las pruebas de la **lógica y el protocolo**: rutas, normalización, SDDL como texto, el formato y los límites de la tubería, `classify`, la cita de argumentos y la lista negra.

      `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine cargo test --target x86_64-pc-windows-gnu -p dayana-common -p dayana --lib`.
  - **Wine no valida la seguridad (M4):** las DACL efectivas, los tokens restringidos, el *job*, DPAPI, UAC y la comprobación mutua de la tubería tienen **pruebas manuales en el PC con su criterio escrito** (§17).
- **Consecuencia:** los crates `windows_x86_64_gnu` traen **bibliotecas de importación precompiladas** (`.a`) de Microsoft. Se aceptan como parte de `windows-rs` y se fija su versión en `Cargo.lock` (M12).

---

## 10. `unsafe` frente a Win32

### ADR-72 · Un único crate `dayana-win32` con `unsafe` permitido

- **Decisión.**
  - `crates/dayana-win32` es solo `cfg(windows)` (vacío en otros SO). Es el único con `#![allow(unsafe_code)]`.
  - Solo expone funciones **seguras**: **ninguna `pub unsafe fn`** (M4).
  - Reglas:
    1. `// SAFETY:` en cada bloque;
    2. `#![deny(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks, clippy::multiple_unsafe_ops_per_block)]`;
    3. *handles* en `OwnedHandle` o en tipos con `Drop`;
    4. búferes con tamaño explícito. **En la frontera se valida** que no haya NUL interiores en las cadenas y que las longitudes quepan en `u32`;
    5. las *features* del crate `windows` se listan una a una;
    6. **fallo cerrado:** toda función de seguridad (token, *job*, DACL, comprobar la tubería, DPAPI, ACL de los binarios) devuelve `Err` ante cualquier fallo, y **tiene pruebas del camino de fallo**;
    7. `rust-reviewer` y `security-reviewer` revisan siempre este crate.
  - `grep -rn "allow(unsafe_code)" crates` da las excepciones de ADR-22 más `crates/dayana-win32/src/lib.rs`.
- **Descartado:** `unsafe` repartido por cada `platform/windows`.

---

## 11. Dependencias nuevas candidatas

| Crate | Para qué | Licencia | Mantenimiento |
|---|---|---|---|
| `windows` / `windows-sys` (*features* explícitas) | Win32 y WinRT; BCrypt para SHA-256 y el *nonce* | MIT/Apache-2.0 | Microsoft. Trae `windows_x86_64_gnu` con bibliotecas de importación precompiladas |
| `slint` (`renderer-software`, `backend-winit`) | ventana, isla y `--sudo` | GPL-3.0-only o Royalty-free 2.0 (D-77) | SixtyFPS, activo |
| `window-vibrancy` 0.7 | Mica | MIT/Apache-2.0 | Tauri |
| `raw-window-handle` 0.6 | HWND | MIT/Apache-2.0/Zlib | activo |
| `wasapi` 0.26 | audio y *loopback* por proceso | MIT | un solo mantenedor (R-137) |
| `tray-icon` | bandeja | MIT/Apache-2.0 | Tauri |
| `tauri-winrt-notification` | *toast* | MIT/Apache-2.0 | Tauri |
| `ort` (ya está) | VAD | MIT/Apache-2.0 | ADR-26 |

**`deny.toml` (M12):**
- `GPL-3.0-only` **no** entra en el `allow` global. Va en `[[licenses.exceptions]]` solo para `slint`, los `i-slint-*` y `slint-macros`;
- `[graph] targets = ["x86_64-unknown-linux-gnu", "x86_64-pc-windows-gnu"]`;
- `[advisories] yanked = "deny"`;
- `[sources] unknown-registry = "deny"` y `unknown-git = "deny"`;
- `[bans] wildcards = "deny"`;
- en cada actualización de Slint, `cargo tree -d --target x86_64-pc-windows-gnu`, y se revisan los duplicados (D-94).

**Lo demás:**
- **No se añaden:** `keyring`, `cpal`, `rappct` (D-80), `notify-rust`, `egui`, `tauri`/`wry`, WebView2 ni un crate de SHA-256 (se usa BCrypt).
- **Binarios de terceros** (sha256 fijado y verificado sobre la copia ya protegida, M8):
  - `piper.exe` de `rhasspy/piper` 2023.11.14-2 (ADR-69);
  - `onnxruntime.dll` de la *release* oficial de Microsoft;
  - `whisper-cli.exe` de `whisper.cpp` b5907 (R-136, ADR-69);
  - `pdftotext.exe` (D-81).

---

## 12. El tope de RAM del instalador

### ADR-73 · Las cifras, qué pasa si no llega y el uso en marcha

| Componente | Linux (medido o del diseño) | Windows (estimado) | Cuándo |
|---|---|---|---|
| demonio en reposo | 11-18 MB medidos (AR-18: 17,9 MB) | 20-40 MB | siempre |
| `pw-record` | ~4-6 MB | 0 | siempre |
| isla | ≤ 5 MB en gnome-shell | ~15-25 MB (un proceso Slint) | **siempre** |
| ventana | ~60-90 MB (GTK) | ~30-50 MB | abierta |
| Whisper local (small-q5) | ~250-500 MB | ~250-500 MB | conversación o Meet |
| Piper | ~80-120 MB | ~80-120 MB | al hablar |
| `--sudo` / `--shell-op` | ~50 MB / — | ~25-40 MB / ~10-20 MB | con una aprobación o un `open` |

- **Funcionar (reposo = demonio + isla):** ≤ 100 MB (CC-01). Previsto en Windows: **unos 35-65 MB, estimados**. Lo confirma la medida M-RAM en el PC (R-153).
- **Trabajar:** en el peor caso, ≈ 760 MB, así que el tope es de **1 GB**.
- **El instalador:**
  - lee la RAM y guarda `[ram] total_mb` y `tope_mb = 1024`;
  - por debajo de 4 GB, avisa de que Whisper local puede ir lento;
  - por debajo de 2 GB, pide confirmación;
  - **no cambia qué se instala**.
- **`install.ps1` en dos unidades (D-86 y D-84):**
  - **una básica, en la entrega 1:** un solo UAC, la copia a `%ProgramFiles%\Dayana`, las ACL y ACE de ADR-67 y la clave Run;
  - **otra completa, al final:** las descargas, las preguntas de CC-05, el aviso de RAM y desinstalar.
- **Validación de `tope_mb` (M9):** entre 512 y la RAM física. Fuera de ese rango, el demonio arranca con 1024 y dice en el registro y en Ajustes «tope_mb no válido: se usa 1024».
- **En marcha (M9; CLAUDE.md §9):**
  - antes de cargar Whisper local, se compara la memoria disponible con lo que necesita Whisper;
  - **el respaldo solo va del remoto al local.** Si el usuario eligió Whisper local y no hay memoria, **nunca se envía audio a un remoto que no haya configurado como su opción**: se dice «no hay memoria para entenderte ahora» en voz y en la isla;
  - no es un límite duro del proceso.
- **Descartado:** el *job* sobre el demonio.

---

## 13. PN-5, PN-6, PN-7 y PN-8

### ADR-74 · Acento, icono e icono del adjunto

- **PN-5:**
  - `[ui] accent = "system" | "#RRGGBB"`; el valor por defecto es `#A78BFA` en Linux y `system` en Windows;
  - en Windows, `UISettings` más `WM_SETTINGCHANGE`; en Linux, `accent-color` de GNOME;
  - una función pura común, `accent_for(bg, accent)`, que llega a 4,5:1;
  - con alto contraste, los colores del sistema;
  - la isla de Linux lo recibe por una propiedad D-Bus nueva, `Accent`.
- **PN-6:**
  - `data/icons/dayana.svg` es el único origen;
  - en Windows, `.ico` de 16 a 256 px con `windres` (o `embed-resource`, D-89) y el mismo en la bandeja;
  - en Linux, en `island.js:80` y en el `.desktop`.
- **PN-7:** una función pura común, `attachment_kind`, que da {Text, Image, Pdf, Other}, con su icono y un nombre accesible («PDF: informe.pdf»).

### ADR-76 · La posición de la isla, elegible en Ajustes (PN-8, Windows y Linux)

- **Contexto.** El mantenedor quiere elegir en qué borde de la pantalla va la isla. La forma no cambia: siempre la misma píldora horizontal.
- **Decisión.**
  - **Configuración:** `[ui] island_position = "top" | "right" | "bottom" | "left"`, con `top` por defecto.
    - Ajustes la escribe en `config.toml` y llama a `reload_config`.
    - Un valor desconocido se trata como `top` y se registra un aviso.
  - **Geometría:** la isla es **siempre horizontal**, **centrada en el borde elegido** y **dentro del área de trabajo**. No tapa la barra de tareas ni la barra superior de GNOME. Decisión del mantenedor: no hay diseño vertical.
  - **Función pura común:** `island_origin(work_area, island_size, position) -> (x, y)`, en `dayana-common`, con un margen al borde que depende del SO:
    - **Windows: 0**, la isla va pegada al borde (decisión del mantenedor, 2026-12-05, al verla en el PC; #43);
    - **GNOME: 8 px lógicos**, por la línea superior de Wayland. Los escritorios de Linux sin Wayland se ajustan cuando lleguen.
    - `top`: x centrada, y = arriba + margen.
    - `bottom`: x centrada, y = abajo − alto − margen.
    - `left` / `right`: y centrada, x pegada al borde con el margen.
    - Prueba de tabla con los 4 bordes, un área de trabajo desplazada (barra de tareas arriba o a la izquierda) y una isla más ancha que el área (se recorta a x = izquierda + margen).
  - **Linux:**
    - el demonio publica una propiedad D-Bus nueva, `IslandPosition` (`s`), igual que `Accent` (ADR-74);
    - la extensión recoloca la isla cuando cambia la propiedad y con `monitors-changed`, con el `_reposition()` que ya existe, sobre el área de trabajo del monitor principal;
    - como la isla es GJS, la misma fórmula se repite en `model.js` con **la misma tabla de casos** en una prueba `gjs` (lección de AR-21: la isla copia las tablas de la ventana) `[planner]`.
  - **Windows:**
    - el valor llega por la tubería;
    - `SetWindowPos` dentro de `MONITORINFO.rcWork` del monitor principal, con `island_origin`;
    - se recoloca con `WM_DISPLAYCHANGE` y `WM_SETTINGCHANGE` (barra de tareas movida o escalado distinto).
- **Descartado:**
  - una isla vertical en los lados (decisión del mantenedor);
  - posiciones libres o arrastrar la isla;
  - elegir el monitor.
- **Consecuencias:** cambia el contrato D-Bus de Linux: hay una propiedad nueva y `gnome-shell-reviewer` revisa la extensión. Las pruebas existentes de la isla no cambian, porque `top` es el comportamiento de hoy.

---

## 14. Riesgos

| ID | Riesgo | Mitigación |
|---|---|---|
| R-132 | Inyección en `dayana-win-ui` por un proceso no restringido del mismo usuario | aceptado, como ADR-28; el marcador sí está excluido (ADR-67) |
| R-133 | El proceso elevado queda fuera del *job* | se guarda el *handle* y se termina al vencer |
| R-134 | Código malicioso aprobado persiste (tareas, WMI, Run, servicios) | **aceptado (D-91)**; aprobación, lista negra y registro |
| R-135 | `cmd`, `git` o `winget` fallan con el token restringido | se ajusta la lista de SID; **nunca se quita la restricción** |
| R-136 | `whisper-rs` u `ort` no compilan con mingw | **ocurrió con `whisper-rs` (W-09b):** `whisper-cli.exe`. Para `ort`, msvc con `cargo-xwin` |
| R-137 | `wasapi` tiene un solo mantenedor | acotado tras los traits |
| R-138 | Slint pesa más de lo estimado | medir en la entrega 1 |
| R-139 | Wine da falsos resultados | solo lógica y protocolo; la seguridad, en el PC |
| R-140 | SmartScreen o Defender: un exe sin firmar que usa `runas`, DPAPI y carga DLL se parece a un malware (B4) | D-83 |
| R-141 | Secuestro de DLL | ADR-75 (M3) y ADR-69 (ruta absoluta, sin `ORT_DYLIB_PATH`) |
| R-142 | Mover el código de Linux lo rompe | ADR-71 |
| R-143 | ~~La isla bajo demanda cambia RF-06.2~~ | **resuelto en el G0:** la isla está siempre visible (D-79 = no) |
| R-144 | El *hook* contra la entrada inyectada no cubre UI Automation | escritorio privado para `run_command` (D-90 = sí) y retraso de 1,5 s |
| R-145 | El escritorio privado rompe comandos que necesitan ventanas | se aprueban igualmente, pero sin interfaz visible; se prueba en el PC |
| R-146 | `piper1-gpl` sin *release* de Windows | **resuelto (W-09b):** la última `rhasspy/piper` con su sha256 |
| R-147 | Superficie de dependencias de Slint (winit, resvg, fuentes) | reglas de `deny.toml` y `cargo tree -d` (D-94) |
| R-148 | Reuniones en una carpeta de OneDrive | aviso (B2) |
| R-149 | Las bibliotecas de importación precompiladas de `windows-rs` | versión fijada en `Cargo.lock` |
| R-150 | Una DACL de archivo puesta después de crearlo deja una ventana de carrera | siempre en `SECURITY_ATTRIBUTES` (C1) |
| R-151 | Una copia temporal de un adjunto queda en `Dayana-tmp` si el demonio muere | se borra al terminar el hijo y, al arrancar, lo que quede; la carpeta es una ruta protegida (ADR-68) |
| R-152 | Un proceso no restringido del usuario cambia un modelo de `Dayana-models` | VAD: sha256 obligatorio en el demonio (ADR-69). Whisper y Piper: los cargan hijos con barrera, así que el daño queda contenido; sha256 opcional |
| R-153 | La isla siempre viva pesa más de lo estimado (~15-25 MB) y el reposo se acerca a 100 MB | medida M-RAM en el PC en cuanto exista la isla. Si pasa de 40 MB, se recortan las capas del personaje en reposo antes de seguir |
| R-154 | La isla cae en bucle (controlador gráfico o Slint) | 5 reintentos con espera creciente en 10 min, registro y aviso en la bandeja (ADR-64). Dayana sigue escuchando y aprobando desde la ventana |

---

## 15. Dudas para el mantenedor

**Resueltas en el G0 (2026-12-04).** No queda ninguna abierta.

- **D-77 · Licencia de Slint:** GPL-3.0-only como excepción en `deny.toml` solo para los crates de Slint.
- **D-78 · WinUI 3:** se vuelve a evaluar en 2027.
- **D-79 · La isla en reposo:** **no** a la isla bajo demanda. Está siempre visible también en Windows (ADR-64). RF-06.2 y RF-03.4 no cambian.
- **D-80 · AppContainer:** aplazado.
- **D-81 · `pdftotext`:** Xpdf con el sha256 fijado, con barrera.
- **D-82 · Compilar en la VPS:** sí. El PC no necesita Rust.
- **D-83 · Firmar los exe:** más adelante.
- **D-84 · `install.ps1`:** en dos fases (sin elevar: perfil, `HKCU`, ACE del marcador y clave Run; elevada: solo `%ProgramFiles%\Dayana`, con el sha256 sobre la copia ya protegida y el SID del token sin elevar). Se hace en dos unidades (ADR-73).
- **D-85 · Tope de RAM:** 1 GB, con avisos por debajo de 4 GB y de 2 GB.
- **D-86 (plan) · Instalar para la entrega 1:** se adelanta una parte básica de `install.ps1` a la entrega 1 (ADR-73).
- **D-87 (plan) · SID marcador:** una constante en `dayana-win32` que da `dayana --detect` (ADR-67).
- **D-88 (plan) · Detección común:** el subcomando `dayana --detect`.
- **D-89 (plan) · Herramientas y crates nuevos:** se acepta la propuesta del plan.
- **D-90 · Escritorio privado para `run_command`:** sí.
- **D-91 · Alcance de la barrera:** se acepta que no contiene código malicioso aprobado.
- **D-92 · Solo se aprueba desde procesos lanzados por el demonio, con *nonce*:** sí.
- **D-93 · UAC desactivado:** se rechaza `sudo`.
- **D-94 · Superficie de dependencias de Slint:** se acepta, con las reglas de `deny.toml`.
- **D-95 (plan) · La ACL de la carpeta de binarios está mal al arrancar:** fallo cerrado. El demonio no arranca, lo registra y la bandeja avisa.

---

## 16. Qué instalar en la VPS

**No se ejecuta:** lo pide la orquestadora al mantenedor.

```sh
# Dentro de la carpeta del proyecto (toolchain fijada 1.99.1)
rustup target add x86_64-pc-windows-gnu
sudo apt install mingw-w64 wine64
# Plan B (R-136), exige aceptar la licencia del SDK de Microsoft:
# sudo apt install clang lld llvm
# cargo install --locked cargo-xwin
```

- En Debian 13 están `mingw-w64` 12.0.0 y `wine64` 10.0 (comprobado el 2026-12-04).
- Comprobación: `x86_64-w64-mingw32-gcc --version`, `wine --version` (en Debian 13, el paquete `wine64` instala la orden `wine`) y `rustup target list --installed`.
- El PC no necesita Rust (D-82).

---

## 17. Qué solo se prueba en el PC

**Seguridad, con su criterio escrito** (M4; Wine no sirve para esto):
- **ADR-67/68 (C1):** un proceso con el token restringido y el marcador **no abre** `secrets.bin`, `config.toml`, `dayana.db` ni `-wal` (lectura, escritura, borrado o `WRITE_DAC`: `ACCESS_DENIED`). En cambio, `cmd /c dir %USERPROFILE%`, `git status` y `winget list` funcionan (R-135).
- **ADR-67/69 (N1):**
  - `dayana-stt`, `piper` y `pdftotext` con la barrera **leen** su modelo o su entrada en `Dayana-models` y `Dayana-tmp`;
  - el mismo proceso **no puede** escribir, borrar, renombrar ni cambiar la DACL de un modelo (`ACCESS_DENIED`);
  - tras terminar, también por tiempo límite, `Dayana-tmp` queda vacía;
  - un `.onnx` del VAD alterado a mano hace que la voz no arranque y se diga.
- **ADR-67 (A3):**
  - ese proceso no abre el demonio ni `dayana-win-ui` con `PROCESS_VM_READ`;
  - no abre la tubería;
  - no lee el portapapeles;
  - no ve las ventanas del escritorio normal.
- **ADR-65 (A1 y M1):**
  - un proceso del usuario no puede crear una segunda instancia de la tubería;
  - un `dayana-win-ui` lanzado a mano no puede aprobar;
  - un servidor falso hace que el cliente se cierre;
  - un *digest* que no coincide se rechaza.
- **ADR-66 (A4 y A5):**
  - un `.bat` se rechaza;
  - lo que llega a UAC coincide con lo que mostró la ventana;
  - no se crea ningún archivo de salida;
  - con UAC desactivado, `sudo` se rechaza.
- **ADR-70 (A6.1):** `run_command` con `x.bat`, `x.cmd`, `C:\…\PWSH.EXE` o `cmd` (con cualquier capitalización) pide confirmación como «No analizable». En Wine, también como prueba de unidad de la lógica.
- **ADR-64 (M10):** un clic con `SendInput` sobre «Aprobar» se ignora.
- **DPAPI:** cifrar, cerrar la sesión y descifrar.

**Funcionalidad:**
- RAM en reposo (≥ 30 s) y la vuelta a reposo;
- WASAPI, el detector con la voz real, Piper, «para» y el *loopback* de Meet;
- la isla: encima, sin foco, fuera de Alt+Tab, con varios monitores y con escalado del 125 % y del 150 %;
- Mica, el tema, el acento y el alto contraste;
- el Narrador;
- SMTC, el bloqueo, la batería, los *toast* (sin detalle en la pantalla de bloqueo) y la bandeja;
- SmartScreen y Defender.

---

## 18. Orden sugerido de unidades para el planner

1. **W-00 · Toolchain:** gnu, `.cargo/config.toml` estático y la puerta de `objdump`.
2. **W-01 · Mover sin cambiar** (ADR-62).
3. **W-02 · Costuras:** `write_atomic(FileAccess)`, `Paths` por SO y `Source` sin `AsFd`.
4. **W-03 · `dayana-win32`:** reglas de ADR-72, DPAPI, `final_path`, DACL al crear y `MARKER_SID`.
5. **W-04 · El demonio en modo texto en Windows:** DLL al arrancar (M3) y rutas de carpetas conocidas.
6. **W-05 · Tubería:** DACL, comprobación mutua, *nonce*, *digest* y límites.
7. **W-06 · `dayana-win-ui --window`** (Slint). Medir la RAM.
8. **W-07 · `run_command`:** token, *job*, escritorio privado, fallo cerrado, lista negra y rutas protegidas.
9. **W-08 · `--shell-op`** (papelera y `open`), UAC y la bandeja. **Fin de la entrega 1: G3 de seguridad en el PC (§17).**
10. **W-09 · Audio**, `dayana-stt` y Piper con barrera.
11. **W-10 · La isla** (entrada inyectada y retraso), bloqueo, SMTC, energía y cerrar procesos (M6).
12. **W-11 · Vistas,** PN-5 y PN-7.
13. **W-12 · Meet,** Wi-Fi, Bluetooth, captura y `pdftotext`.
14. **W-13 · `install.ps1`** en dos fases y `dayana --detect`.

Lo descartado, en una línea: macOS, los escritorios de Linux distintos de GNOME, MSI y winget, AppContainer, WinUI 3 y la firma de código.
