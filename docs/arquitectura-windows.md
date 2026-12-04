# Dayana para Windows · arquitectura (W-ARQ, issue #2)

**Fecha:** 2026-12-04 · **Autor:** `architect` · **Estado:** propuesta para el G0 · **Base:** `docs/planes/version-windows.md`, `docs/arquitectura.md` §1-§5, §8, §10, ADR-01 a 61.
**Numeración:** ADR-62 en adelante · riesgos desde R-132 · dudas desde D-77.
**Advertencia sobre cifras:** todas las cifras de RAM de Windows de este documento son **estimaciones** (anécdotas públicas más la analogía con lo medido en Linux). No hay ninguna medida en el PC. Cada una se confirma en la G3 de su unidad.

---

## 0. Resumen

1. El núcleo (proveedores, sesión, política, aprobaciones, SQLite, detector, VAD, Google) se comparte sin cambios. Lo propio de cada SO va en módulos `platform/{linux,windows}` detrás de los traits que ya existen (ADR-62).
2. Linux no cambia de comportamiento: su código se mueve como mucho detrás de `#[cfg(target_os = "linux")]`, y cada unidad pasa la G1 completa de Linux más `cargo clippy --target x86_64-pc-windows-gnu` (ADR-62 y ADR-71).
3. Ventana e isla en Windows con **Slint** (renderizado por CPU y estilo Fluent) en un solo binario `dayana-win-ui`. Se abre bajo demanda y se cierra para liberar la memoria. Mica con `window-vibrancy` (ADR-63 y ADR-64).
4. IPC: una tubería con nombre con una DACL del usuario, más la comprobación del cliente (PID → exe → ruta de instalación). El contrato `Dayana` se convierte en mensajes JSON por línea. Sustituye a D-Bus solo en Windows (ADR-65).
5. `sudo` → la ventana propia de Dayana y después UAC con `ShellExecuteExW runas`. La contraseña la pide Windows y nunca pasa por el modelo (ADR-66).
6. La barrera de `run_command` es un *job object* (mata el árbol y pone límites). La configuración queda protegida con una ACL de solo lectura para un token restringido. AppContainer se aplaza (ADR-67).
7. Los secretos se cifran con DPAPI (ámbito del usuario) en `%APPDATA%\Dayana\secrets.bin`. Los binarios van en `%ProgramFiles%\Dayana` (equivale a ADR-53) (ADR-68).
8. Audio con WASAPI (`wasapi`): micrófono y Meet con captura por proceso. Piper y `whisper-cli` se ejecutan como procesos bajo demanda, y `onnxruntime.dll` va junto al exe (ADR-69).
9. Primera entrega: texto con los 3 proveedores, aprobaciones, ventana y bandeja. Después: voz, isla, Meet y el resto de herramientas (ADR-70).
10. Se compila con `x86_64-pc-windows-gnu` (mingw-w64) en la VPS. Las pruebas de la lógica pura corren en Wine. Todo lo demás se prueba en el PC. El `unsafe` de Win32 queda encerrado en un único crate, `dayana-win32` (ADR-72).

```
 ┌──────────── Explorer / sesión de usuario de Windows ───────────────────┐
 │ Bandeja (icono carita)  ·  Notificaciones toast  ·  Diálogo UAC         │
 └───────▲───────────────────────────────────────────────▲───────────────┘
         │ Shell_NotifyIcon (lo registra el demonio)       │ consent.exe
 ┌───────┴────────────────────────────────────────────────┴─────────────┐
 │ dayana.exe (demonio, arranca al iniciar sesión: clave Run de HKCU)   │
 │  voz: WASAPI→anillo→VAD(ort)→Wake ─(Dayana)→ whisper* → agente        │
 │  agente: Session → Router[3] → Providers(HTTP) → Tools → Policy/Appr. │
 │  avisos: GetSystemPowerStatus · disco · Calendar · recordatorios      │
 │  IPC: \\.\pipe\dayana-<SID>  (DACL del usuario + comprobar exe)       │
 │  SQLite (escritura)                               * = bajo demanda    │
 └──┬─────────────┬─────────────┬──────────────┬────────────────────────┘
    │hijo*        │hijo*        │hijo*         │hijo* (en job object)
 piper.exe     dayana-win-ui   dayana-win-ui   cmd/herramienta aprobada
 (TTS, WASAPI)  --island      --window /       ShellExecuteEx runas (tras aprobar)
                (siempre       --sudo <id>
                 encima,        └──tubería──► SendText, Approve…
                 sin foco)      └──lee──► SQLite (WAL)
```

---

## 1. Estructura multi-SO

### ADR-62 · Plataforma por módulos `cfg`, no por crates nuevos

- **Contexto.** Hoy nada compila en Windows. El 15-20 % del código es solo de Linux y el 25 % es mixto. Ya hay costuras (traits): `CommandRunner`, `Dayana`, `Source`, `Speaker`, `ScreenSaver`, `MediaPauser`, `Players`, `UPower`, `ScreenshotPortal`, `Sink` y `Transcriber`. El orden es Windows, después los escritorios de Linux y después macOS.
- **Decisión.**
  - Dentro de cada crate, lo propio del SO va en `src/platform/linux/…` y `src/platform/windows/…`. Cada carpeta se protege con `#[cfg(target_os = "…")]` en su `mod`. Lo que hoy es solo de Linux **se mueve sin cambiarlo** a `platform/linux` (`dbus.rs`, `procfs.rs`, `reaper.rs`, `barrier.rs`, `policy/caller.rs` salvo `classify`, `tools/{system,net,desktop,media,claude_code}`, `alerts/battery`, `voice/capture`, `voice/lock`).
  - **Los traits se extraen solo cuando Windows necesita un segundo implementador**, y a partir de las costuras que ya existen:
    - `CommandRunner` / `CmdSpec`: ya es portable; `RealRunner` pasa a ser por SO;
    - el trait `Dayana`: el transporte (servidor D-Bus o tubería) va por SO;
    - `Source`: se quita `AsFd` del límite del trait (la versión de Linux sigue exigiéndolo por dentro);
    - `Speaker`, `ScreenSaver`, `MediaPauser`, `Players`, `UPower`/`DisplayDevice` (nombre neutro: `PowerSource`), `ScreenshotPortal` (`Screenshot`), `Sink` y `Transcriber`;
    - uno nuevo, pequeño: `ProtectedPaths` (las fuentes de las listas de `policy/paths.rs` y `blacklist`). Es una función `fn protected_roots(&Paths) -> Vec<…>` por SO, no un trait con estado.
  - **Común sin cambios:** `providers/*`, `agent/*`, `policy/risk`, `approval`, `recipients`, `db`, `config`, `tools/{mod,specs,parse,actions,notes,mail,drive}`, los detectores de `dayana-voice` y los tipos de `dbus_api.rs` (`WireState`, `ApprovalWire` y `MeetWire`).
  - **Escritorios de Linux:** queda el sitio `platform/linux/desktop/gnome/…`. Ahora solo se crea la carpeta `gnome` moviendo lo de `gsettings`, el portal y `gnome-terminal`. KDE y los demás serán carpetas hermanas que elige el arranque según `XDG_CURRENT_DESKTOP`. **No se diseñan.**
  - **macOS:** el sitio es `platform/macos`, que hoy no existe. Un `compile_error!` en `lib.rs` para cualquier SO que no sea Linux ni Windows deja claro que no está soportado.
  - **Dependencias por SO** en `[target.'cfg(target_os = "linux")'.dependencies]`: `rustix`, `zbus`, `landlock`, `gtk4` y `libadwaita`. En `[target.'cfg(windows)'.dependencies]`, las de §11.
- **Descartado:** un crate por SO y por capa (`dayana-linux`, `dayana-windows`): duplica los límites de los crates y obliga a exportar tipos internos. Solo se hace una excepción para `unsafe` (ADR-72).
- **Consecuencias.** El primer paso (mover sin cambiar) es grande pero mecánico, y se revisa con `git diff -M`. La regla «el demonio no enlaza GTK» se mantiene: en Windows, el demonio no enlaza Slint.

### ADR-71 · Cómo se garantiza que Linux no cambia

- **Decisión.** Cada unidad de Windows pasa:
  1. la G1 completa de Linux (fmt, clippy, `cargo test --workspace`, banco, `gjs` y `cargo deny`), con el mismo número de pruebas que antes o más;
  2. además, `cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu -- -D warnings`.
  - Una unidad que **mueve** código de Linux no puede cambiar las pruebas de Linux más allá de las rutas de `use`. El revisor lo comprueba con `git diff -M --stat`.
  - La RAM de Linux en reposo (hoy unos 11-18 MB) se vuelve a medir en las unidades que muevan el demonio.
- **Descartado:** una rama aparte para Windows, porque divergiría.
- **Consecuencia:** las compilaciones tardan más. Para Windows se usa un `target/` propio (`--target-dir target/win`) para no invalidar la caché de Linux.

---

## 2. Ventana e isla

### ADR-63 · Interfaz de Windows con Slint (renderizado por software, estilo `fluent`)

- **Contexto.** Hacen falta el aspecto de Windows 11, poca RAM, el personaje SVG con *tint* y capas (ADR-46), accesibilidad con el Narrador y una isla siempre encima. GTK en Windows es posible, pero pesado y con aspecto ajeno. WebView2 ya está descartado.

| Opción | RAM estimada con la ventana abierta | Fluent | Accesibilidad | Madurez desde Rust | Veredicto |
|---|---|---|---|---|---|
| **Slint** (CPU, `fluent`) | unos 30-50 MB (un informe da ~30 MB) | estilo Fluent 2 incluido | AccessKit → UIA (Narrador) | estable 1.x, GPL-3.0 | **elegida** |
| WinUI 3 (Reactor / windows-rs) | sin cifras; el runtime de WinAppSDK suele pasar de 50 MB | nativo | nativa | presentado en mayo de 2026, sin madurez probada | descartada por ahora (D-78) |
| Win32 + Direct2D/DComp | unos 10-20 MB | todo a mano | UIA a mano: mucho código `unsafe` | crate `windows` | descartada: el coste de construir UIA y los controles |
| egui | unos 100-135 MB con GPU | no | AccessKit, parcial | estable | descartada por la RAM y el aspecto |

- **Decisión.**
  - Un binario `dayana-win-ui` (un crate nuevo, solo para Windows, que depende de `dayana-common`). Tiene tres modos, como hoy `dayana-ui`: `--window`, `--sudo <id>` y `--island`.
  - Slint con `renderer-software` y `backend-winit`, estilo `fluent`. Sin el renderizador de GPU, para no cargar los controladores de D3D/GL de la HD 620.
  - El personaje: los SVG de `extension/…/character/` se cargan con el soporte de SVG de Slint (resvg). El *tint* se hace con `colorize` y las capas con `Image` superpuestas. Animaciones solo en escuchar, pensar y hablar, y en reposo solo el parpadeo (ADR-46).
  - **Mica** con `window-vibrancy::apply_mica` en la ventana principal. Si falla, se usa un color sólido del tema. **Sin Acrylic**, por lo lenta que es en algunas compilaciones de Windows.
  - Esquinas redondeadas con `DwmSetWindowAttribute(DWMWA_WINDOW_CORNER_PREFERENCE)`. Tema claro u oscuro según `AppsUseLightTheme` (registro de HKCU), que se vuelve a leer con `WM_SETTINGCHANGE`.
  - El acento según PN-5 (§13).
- **Consecuencias.** Hay que portar a `.slint` las vistas de GTK (conversación, historial, notas, acciones y ajustes): es la unidad más grande de la fase. Las tablas y los textos se comparten moviéndolos a `dayana-common::ui_text` (lección de AR-21).
- **RAM estimada** (sin medir):
  - en reposo, 0 MB, porque la ventana está cerrada;
  - con la ventana abierta, unos 30-50 MB;
  - la isla, unos 15-25 MB mientras existe.

### ADR-64 · La isla: un proceso aparte, siempre encima y sin foco

- **Decisión.**
  - `dayana-win-ui --island` crea una ventana sin marco con `WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` (fuera de la barra de tareas y de Alt+Tab), arriba y en el centro del monitor principal. Se aplican con `SetWindowLongPtrW` sobre el HWND que da `raw-window-handle` (en `dayana-win32`).
  - Se dibuja solo con el estado de la tubería (como hoy con las propiedades D-Bus).
  - **Muestra y se oculta según el estado:**
    - en reposo no hay isla, solo el icono de la bandeja, y el proceso no existe;
    - el demonio la lanza al oír «Dayana», con una aprobación o con Meet;
    - y la cierra 10 s después de volver a reposo.
  - Así el reposo cumple CC-01 sin contar la isla.
  - **La bandeja** la registra el demonio (`tray-icon`, que es poco). Su menú: abrir la ventana, silenciar e iniciar o parar Meet.
  - **Ventana:** proceso aparte que se cierra para liberar la memoria (lo mismo que CC-01.3). La isla y la ventana son dos procesos del mismo binario, nunca uno compartido.
  - **Narrador:** AccessKit da nombres accesibles a todos los controles. La isla anuncia los cambios de estado con una región *live*. Se prueba en el PC.
- **Descartado:** la isla siempre viva, porque suma unos 15-25 MB en reposo y rompería el margen; y la isla dentro de Explorer, porque no se puede.
- **Consecuencias.**
  - RF-06.2 cambia en Windows: la isla aparece cuando hay algo que mostrar. En reposo, «Dayana escuchando» se indica con el icono de la bandeja. **Va al G0 (D-79).**
  - Un *toast* no sustituye a una aprobación: las aprobaciones se hacen en la isla o en la ventana.

---

## 3. IPC y RNF-04

### ADR-65 · Una tubería con nombre, con DACL y comprobación del exe

- **Contexto.** D-Bus no existe en Windows. RNF-04 pide comprobar quién llama. En Linux, `verify_caller` usa `/proc/<pid>/exe` y la isla está anclada al dueño de `org.gnome.Shell` (ADR-28).
- **Decisión.**
  - **Contrato:** el trait `Dayana` (`dbus_api.rs:188`) y sus tipos se quedan en `dayana-common`. En Windows, el transporte son **mensajes JSON por línea** sobre `tokio::net::windows::named_pipe`: `{"call":"Approve","id":7}` → `{"ok":…}`. Las propiedades llegan como `{"prop":"State","value":…}` en la misma conexión, que hace de suscripción. La tabla de permisos por método (`Method`, `allowed` y `approver`, hoy en `policy/caller.rs`) se lleva a `dayana-common` y la comparten los dos servidores.
  - **Nombre:** `\\.\pipe\dayana-<SID-del-usuario>`. Se crea con `first_pipe_instance(true)` (si otro proceso ya lo tiene, el demonio no arranca y lo registra) y con `reject_remote_clients(true)`.
  - **La DACL** (SDDL `D:P(A;;GA;;;<SID-usuario>)(A;;GA;;;SY)`) solo deja entrar al usuario y a SYSTEM.
  - **Comprobación del cliente**, en cada conexión:
    1. `GetNamedPipeClientProcessId`;
    2. `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)`, y **el *handle* se mantiene abierto** durante toda la conexión, para que el PID no se reutilice mientras se comprueba;
    3. `QueryFullProcessImageNameW`, comparado sin distinguir mayúsculas con `%ProgramFiles%\Dayana\dayana-win-ui.exe`, la ruta canónica que da `GetFinalPathNameByHandleW`;
    4. el rol (isla, ventana o sudo) **no** lo dice el cliente: el demonio lo sabe porque lanzó ese proceso (guarda el *handle* del hijo y compara el PID con `GetProcessId` de los hijos que viven). Si el usuario abre la ventana desde el menú Inicio, el PID es desconocido y el rol es `Window`: la isla, `StartMeet` y `--sudo` exigen haber sido lanzados por el demonio.
  - La función pura `classify` (`caller.rs:440`) se reutiliza: recibe la ruta del exe y si el demonio lanzó al proceso, y devuelve el rol.
  - **Sustituto del anclaje a `org.gnome.Shell`:** que el demonio sea el padre del proceso de la isla (el *handle* del hijo), más la ruta del exe en `%ProgramFiles%`, que solo puede escribir un administrador (ADR-68).
- **Descartado:**
  - TCP en localhost: lo puede usar cualquier proceso y no da un PID fiable;
  - COM o RPC: demasiado código `unsafe`;
  - AF_UNIX en Windows: sin forma de saber quién está al otro lado.
- **Consecuencias.** El código del servidor Linux no cambia. El de Windows reutiliza el despacho a través del trait. Riesgo R-132: un proceso del mismo usuario puede inyectarse en `dayana-win-ui.exe`, igual que en Linux con `ptrace`, que ADR-28 ya aceptó.

---

## 4. `sudo` en Windows

### ADR-66 · La ventana propia de Dayana, después UAC

- **Decisión.**
  - Igual que RF-05.5:
    1. el agente pide una acción de administrador;
    2. el demonio lanza `dayana-win-ui --sudo <id>` con el comando exacto y la explicación (`GetSudoRequest`);
    3. el usuario aprueba;
    4. el demonio llama a `ShellExecuteExW` con `lpVerb = "runas"`, el exe y los argumentos ya validados (nunca `cmd /c` con texto del modelo), `SEE_MASK_NOCLOSEPROCESS` y un tiempo límite;
    5. Windows muestra UAC en el escritorio seguro.
  - **La contraseña o el consentimiento los gestiona `consent.exe`:** nunca pasan por Dayana ni por el modelo.
  - Si el usuario no es administrador, UAC pide credenciales de otro usuario. Igual, fuera de Dayana.
  - La salida de un proceso elevado no se puede recoger por tuberías heredadas. El código de salida se toma del *handle*. Si hace falta la salida, se redirige a un archivo temporal en `%LOCALAPPDATA%\Dayana\tmp`, se lee y se borra.
  - Se registra en el registro de acciones (RF-08.3).
- **Descartado:** un servicio de Windows con privilegios. Sería un demonio de SYSTEM siempre vivo: más superficie de ataque y más RAM.
- **Consecuencia:** el comando elevado **no** va en el *job object* (UAC lo crea fuera del árbol). Queda como riesgo R-133, igual que R-22 en Linux.

---

## 5. La barrera de `run_command`

### ADR-67 · Un *job object* más un token restringido para la configuración

- **Contexto.**
  - En Linux, Landlock deja la configuración en solo lectura (ADR-43b) y el *subreaper* recoge a los nietos.
  - En Windows, un *job* solo no aísla los archivos. AppContainer (`rappct`) aísla mucho, pero rompe casi cualquier comando útil, porque no tiene acceso a `%USERPROFILE%`.
- **Decisión.**
  - Cada comando aprobado (y cada herramienta externa) se lanza:
    1. `CREATE_SUSPENDED`, dentro de un **job object** con `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, un límite de memoria (512 MB) y un límite de procesos activos (32). Después se reanuda. El tiempo límite mata el job entero (sustituye a `killpg` y al *subreaper*);
    2. con un **token restringido** (`CreateRestrictedToken` con `DISABLE_MAX_PRIVILEGE`). Su lista de SID restringidos lleva **el SID del usuario más un SID marcador propio de Dayana**.
  - El instalador pone en `%APPDATA%\Dayana` y en `%LOCALAPPDATA%\Dayana` una ACE que **niega leer y escribir** al SID marcador.
  - El token restringido tiene que pasar dos comprobaciones de acceso: una con los SID normales y otra con la lista restringida.
    - En el resto de `%USERPROFILE%`, el SID del usuario de la lista restringida pasa la segunda comprobación, así que el comando puede leer y escribir.
    - En las dos carpetas de Dayana, la ACE de denegación del marcador hace fallar esa segunda comprobación.
  - *(Corrección de la orquestadora, 2026-12-04: con solo el SID propio en la lista restringida, la segunda comprobación fallaría en todo `%USERPROFILE%`.)*
  - stdin cerrado y salida recortada, como hoy (`CmdSpec`).
- **Qué protege:** la configuración, `secrets.bin`, la base de datos y los binarios (estos ya por `%ProgramFiles%`). Además, que ningún proceso sobreviva al tiempo límite.
- **Qué riesgo queda (R-134):**
  - DPAPI del usuario funciona con el token del comando: si pudiera leer `secrets.bin`, podría descifrarlo. Por eso la ACE niega también la lectura;
  - un comando puede salir del job con `CREATE_BREAKAWAY_FROM_JOB` si el job lo permite: no se permite;
  - y puede programar una tarea (`schtasks`) o una clave Run: la lista de comandos críticos de Windows (§8) los marca como críticos.
- **Descartado:**
  - AppContainer o LPAC: rompe los comandos normales del usuario. Queda como mejora (D-80);
  - nada más que el *job*: no protege la configuración.
- **Consecuencia:** esto también va en `dayana-win32`, porque necesita `unsafe`. Hay que probar en el PC que `git`, `winget list` y `dir` funcionan con el token restringido (R-135).

---

## 6. Secretos y rutas

### ADR-68 · DPAPI, `%APPDATA%`, `%ProgramFiles%` y la lista de rutas protegidas

- **Decisión.**
  - **Secretos:** `secrets.toml` → `%APPDATA%\Dayana\secrets.bin`, cifrado con `CryptProtectData` (ámbito del usuario, con una entropía fija de Dayana). `ApiKey` y `Secrets::load` no cambian, solo la capa que lee los bytes. Se elige DPAPI y no el Administrador de credenciales porque un solo archivo encaja con el formato TOML que ya existe, y porque `keyring` no se puede serializar entre hilos.
  - **Rutas** (`Paths::resolve`, una función pura con un mapa por SO):

| Qué | Linux | Windows |
|---|---|---|
| `config.toml`, `secrets.bin` | `~/.config/dayana/` | `%APPDATA%\Dayana\` (Roaming) |
| `dayana.db`, registros | `~/.local/share/dayana/` | `%LOCALAPPDATA%\Dayana\` (no debe viajar con el perfil) |
| modelos | `~/.local/share/dayana/models` | `%LOCALAPPDATA%\Dayana\models` |
| binarios | `/opt/dayana/` (ADR-53) | `%ProgramFiles%\Dayana\` (solo un administrador puede escribir) |
| reuniones | `~/Documentos/Reuniones` | carpeta conocida Documentos (`SHGetKnownFolderPath`)`\Reuniones` |

  - **En lugar de 0600:** `write_atomic(path, bytes, mode)` cambia `mode` por un tipo `FileAccess::{Private, Normal}`. En Linux, `Private` significa 0600, sin cambiar lo que hace. En Windows, se crea con una DACL protegida (sin herencia) solo para el usuario y SYSTEM, se escribe en un `.tmp` y se renombra con `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`.
  - **Rutas protegidas de Windows** (piden confirmación incluso para leerlas):
    - `%USERPROFILE%\.ssh`, `.gnupg`, `.aws`, `.azure`, `.kube`, `.docker` y `.git-credentials`;
    - `%APPDATA%\Dayana` y `%LOCALAPPDATA%\Dayana`;
    - `%APPDATA%\Microsoft\Credentials`, `Protect` y `Crypto`; `%LOCALAPPDATA%\Microsoft\Credentials`;
    - los perfiles de los navegadores (`Google\Chrome\User Data`, `Microsoft\Edge\User Data`, `Mozilla\Firefox\Profiles`);
    - `.env*`;
    - `C:\Windows\System32\config`;
    - y todas las rutas UNC (`\\…`) y de dispositivo (`\\?\`, `\\.\`).
  - **Normalización antes de comparar:**
    - sin distinguir mayúsculas;
    - resolviendo las uniones y los enlaces simbólicos con `GetFinalPathNameByHandleW`;
    - rechazando los nombres cortos 8.3 que no se puedan resolver, los flujos alternativos (`:` después de la letra de unidad) y los nombres reservados (`CON`, `NUL`…).
- **Descartado:** el Administrador de credenciales, porque es por entrada y tiene el problema de los hilos de `keyring`.
- **Consecuencia:** cambia la firma de `write_atomic` y hay que actualizar todas sus llamadas, también en Linux. El comportamiento de Linux no cambia (prueba de regresión del modo 0600).

---

## 7. Audio y voz

### ADR-69 · WASAPI en el proceso; Whisper y Piper bajo demanda

- **Decisión.**
  - **Micrófono:** `wasapi` en modo compartido, con un hilo dedicado que convierte a 16 kHz mono. Implementa `Source` (sin `AsFd`; ADR-62). Así se evita un proceso `pw-record`, y el reposo pesa menos.
  - El VAD (`ort`, carga dinámica) y el detector MFCC+DTW no cambian. **`onnxruntime.dll`** va en `%ProgramFiles%\Dayana\` y se carga con la ruta absoluta (`ORT_DYLIB_PATH`), nunca por la búsqueda de DLL. Así no se puede secuestrar.
  - **Whisper local:** igual que en Linux (ADR-21), `dayana-stt.exe` es un proceso hijo bajo demanda que muere al acabar. Es lo que garantiza que la memoria vuelve, y en Windows tampoco hay `malloc_trim`. Compilar `whisper-rs` con mingw es el riesgo R-136. La alternativa es el `whisper-cli.exe` oficial, con su sha256 fijado.
  - **Piper:** `piper.exe` oficial (sha256 fijado), como hijo bajo demanda. El audio sale con `wasapi` (en `Speaker`), no con `pw-play`. «Para» corta la reproducción al momento.
  - **Meet:** dos capturas. El micrófono, y la app de la reunión con `new_application_loopback_client(pid, true)` (Windows 10 20348 o posterior: LTSC 2024 cumple). El PID sale de la ventana del navegador o la app que elija el usuario. Si no se puede, *loopback* de todo el sistema avisando al usuario. Implementa `Sink`.
  - **Pausar la música:** `MediaPauser` con SMTC (`GlobalSystemMediaTransportControlsSessionManager`, crate `windows`).
  - **Bloqueo:** `ScreenSaver` con `WTSRegisterSessionNotification` (`WTS_SESSION_LOCK`/`UNLOCK`) en una ventana solo de mensajes del demonio. Al bloquear se para el micrófono, como en Linux.
- **Descartado:** `cpal` (`wasapi` ya cubre el micrófono y el *loopback*, así que una dependencia sobra) y Whisper en el proceso en Windows (no hay forma fiable de devolver la memoria).
- **Consecuencias.**
  - En reposo: el demonio sin `pw-record`.
  - Al hablar: más `dayana-stt` y `piper`, que mueren al acabar.

---

## 8. Herramientas del PC

### ADR-70 · Primera entrega y después

| Linux | Windows | Entrega |
|---|---|---|
| texto, 3 proveedores y respaldo | igual (común) | **1** |
| aprobaciones normales y registro de acciones | igual (común) + ventana Slint | **1** |
| ventana GTK | `dayana-win-ui --window` | **1** |
| D-Bus | tubería (ADR-65) | **1** |
| `secrets.toml` 0600 | DPAPI (ADR-68) | **1** |
| notas, recordatorios, Gmail, Drive y Calendar | igual (común) + *toast* (`tauri-winrt-notification`) | **1** |
| `run_command` (bwrap/Landlock) | job + token restringido (ADR-67), `cmd.exe /d /c` sin texto del modelo dentro de `/c` sin partir; lista de críticos: `del`, `rd`, `format`, `reg`, `schtasks`, `sc`, `bcdedit`, `icacls`, `takeown`, `Set-ExecutionPolicy`, `powershell -enc`… | **1** |
| `fs` (leer/escribir) | igual + rutas protegidas de Windows | **1** |
| `gio trash` | `IFileOperation` con `FOFX_RECYCLEONDELETE` | **1** |
| `pkexec` | UAC (ADR-66) | **1** |
| `xdg-open` | `ShellExecuteExW("open")` | **1** |
| bandeja, icono carita | `tray-icon` | **1** |
| voz: captura, VAD, detector, Whisper y Piper | ADR-69 | 2 |
| isla | ADR-64 | 2 |
| bloqueo y pausar música | WTS y SMTC | 2 |
| `wpctl` volumen | `IAudioEndpointVolume` | 2 |
| MPRIS | SMTC | 2 |
| UPower | `GetSystemPowerStatus` | 2 |
| `loginctl` y `systemctl` (bloquear, suspender, apagar) | `LockWorkStation`, `SetSuspendState`, `shutdown /s /t 0` (crítico) | 2 |
| `gsettings` (fondo) | `IDesktopWallpaper` | 2 |
| captura de pantalla (portal) | `Windows.Graphics.Capture` | 2 |
| `ps` / `kill` | `CreateToolhelp32Snapshot` / `TerminateProcess` | 2 |
| `gnome-terminal` + `claude` | `wt.exe` + `claude` | 2 |
| Meet | ADR-69 | 3 |
| `nmcli` (Wi-Fi) | WLAN API (`WlanEnumInterfaces`…) | 3 |
| `bluetoothctl` | WinRT `Windows.Devices.Bluetooth` / `Radios` | 3 |
| `pdftotext` | `Windows.Data.Pdf` no da texto; se instala el `pdftotext.exe` de Xpdf o Poppler (D-81) | 3 |

- `gh` y `glab` se usan igual, porque tienen binarios de Windows.
- **Descartado:** PowerShell como ejecutor general. Es lento al arrancar (~100 MB) y amplía lo que se puede hacer sin aprobación.

---

## 9. Compilar y probar desde la VPS

### ADR-75 · Objetivo `x86_64-pc-windows-gnu`; Wine solo para la lógica

- **Decisión.**
  - **Objetivo gnu con mingw-w64:** sin licencia de Microsoft y con un paquete de Debian. msvc con `cargo-xwin` (aceptar la licencia del SDK y LLVM completo) queda como plan B si `whisper-rs` u `ort` no van con gnu (R-136).
  - **Los binarios que se entregan** en la primera versión se compilan **en la VPS** con gnu. El PC no necesita Rust (D-82).
  - **Puertas de Windows en la VPS:**
    - `cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu --target-dir target/win -- -D warnings`;
    - `cargo build --target x86_64-pc-windows-gnu -p dayana -p dayana-win-ui`;
    - las pruebas de la lógica de Windows (rutas, normalización, SDDL, el protocolo de la tubería con un *pipe* real en Wine, `classify`) con el ejecutor Wine: `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine cargo test --target x86_64-pc-windows-gnu -p dayana-common -p dayana --lib`.
  - Wine **no** sirve como prueba de WASAPI, UAC, DPAPI real, el Narrador, Mica, el job object con el token restringido ni SMTC. Esas pruebas usan los dobles de los traits y se confirman en el PC.
- **Consecuencia:** se añade un `.cargo/config.toml` con `[target.x86_64-pc-windows-gnu] linker = "x86_64-w64-mingw32-gcc"`.

---

## 10. `unsafe` frente a Win32

### ADR-72 · Un único crate `dayana-win32` con `unsafe` permitido

- **Contexto.** ADR-22: `unsafe_code = "deny"` en todo el workspace, con una sola excepción (`reaper.rs`). Win32 necesita `unsafe` en cada llamada al crate `windows`.
- **Decisión.**
  - Un crate nuevo, `crates/dayana-win32` (lib, solo `cfg(windows)`; en otro SO está vacío). Es **el único sitio** con `#![allow(unsafe_code)]` a nivel de crate. Expone solo funciones seguras: `pipe_client_exe`, `apply_island_styles(hwnd)`, `dpapi_protect/unprotect`, `restricted_token_spawn`, `job_assign`, `shell_execute_runas`, `recycle`, `final_path`, `power_status`, `lock_workstation`…
  - Reglas:
    1. cada bloque `unsafe` lleva su comentario `// SAFETY:` (qué invariante y quién lo garantiza);
    2. `clippy::undocumented_unsafe_blocks = "deny"` en ese crate;
    3. los *handles* se envuelven en tipos con `Drop` (`OwnedHandle` de std);
    4. los búferes llevan el tamaño explícito, nada de punteros que vivan más que la llamada;
    5. cada función pública tiene una prueba en Wine si Wine la soporta, o una prueba manual en el PC;
    6. `rust-reviewer` y `security-reviewer` revisan siempre todo cambio en este crate.
  - El resto de crates sigue con `deny`. `grep -rn "allow(unsafe_code)" crates` da las excepciones de ADR-22 más `crates/dayana-win32/src/lib.rs`.
  - Los crates de terceros (`wasapi`, `tray-icon`, `window-vibrancy`) ya encapsulan su `unsafe`.
- **Descartado:** permitir `unsafe` en `platform/windows` de cada crate, porque lo dispersa.

---

## 11. Dependencias nuevas candidatas

Todas van detrás de `cfg(windows)`, salvo Slint en `dayana-win-ui`. Pasan por `security-reviewer` y `cargo deny`. Las licencias hay que comprobarlas con `cargo deny` antes de aceptarlas.

| Crate | Para qué | Licencia | Mantenimiento |
|---|---|---|---|
| `windows` / `windows-sys` | Win32 y WinRT (SMTC, WTS, DPAPI, job, UAC, IFileOperation, WLAN, Bluetooth, Graphics.Capture) | MIT/Apache-2.0 | Microsoft, muy activo |
| `slint` (`renderer-software`, `backend-winit`) | ventana, isla y `--sudo` | GPL-3.0-only **o** Royalty-free 2.0; **compatible con GPL-3.0-or-later si se distribuye bajo GPL-3.0** (D-77) | SixtyFPS, activo |
| `window-vibrancy` 0.7 | Mica | MIT/Apache-2.0 | Tauri, activo |
| `raw-window-handle` 0.6 | HWND de Slint/winit | MIT/Apache-2.0/Zlib | activo |
| `wasapi` 0.26 | micrófono, salida y *loopback* por proceso | MIT | un solo mantenedor, activo (R-137) |
| `tray-icon` | bandeja | MIT/Apache-2.0 | Tauri, activo |
| `tauri-winrt-notification` | *toast* | MIT/Apache-2.0 | Tauri, activo |
| `ort` (ya está) | VAD; `onnxruntime.dll` | MIT/Apache-2.0 | ya revisado (ADR-26) |

- **`deny.toml`** hoy no admite ninguna GPL. La unidad que añada Slint mete `GPL-3.0-only` en `allow`, con su comentario.
- **No se añaden:** `keyring`, `cpal`, `rappct` (aplazado: D-80), `notify-rust` (más dependencias en Windows), `egui`, `tauri`/`wry` ni WebView2.
- **Binarios de terceros** (sha256 fijado en el instalador): `piper.exe`, `onnxruntime.dll` y, si R-136 se cumple, `whisper-cli.exe`.

---

## 12. El tope de RAM del instalador

### ADR-73 · Las cifras, qué pasa si no llega y el uso en marcha

**Por componente.** Linux medido en la VPS y el PC; Windows **estimado**:

| Componente | Linux (medido o del diseño) | Windows (estimado) | Cuándo |
|---|---|---|---|
| demonio en reposo (tokio, reqwest, SQLite, VAD, detector, anillo) | 11-18 MB medidos (AR-18: 17,9 MB) | 20-40 MB (DLL del sistema, WASAPI en el proceso y la bandeja) | siempre |
| `pw-record` | ~4-6 MB | 0 (WASAPI en el proceso) | siempre |
| ventana | ~60-90 MB (GTK) | ~30-50 MB (Slint en CPU) | abierta |
| isla | ≤ 5 MB en gnome-shell | ~15-25 MB (un proceso) | activa |
| Whisper local (small-q5) | ~250-500 MB | ~250-500 MB | conversación o Meet |
| Piper | ~80-120 MB | ~80-120 MB | al hablar |
| `--sudo` | ~50 MB | ~25-40 MB | con una aprobación de `sudo` |
| conversación (AR-18: 64,7 MB tras hablar) | medido | sin medir | |

- **Funcionar** (reposo): ≤ 100 MB (CC-01). Previsto en Windows: 20-40 MB.
- **Trabajar** (lo peor a la vez: demonio + ventana + isla + Whisper local + Piper + Meet): 40 + 50 + 25 + 500 + 120 + 20 ≈ **~760 MB**, que se redondea a **un tope de 1 GB**.
- **El instalador:**
  - lee la RAM física (`GlobalMemoryStatusEx` o `/proc/meminfo`) y la libre;
  - guarda en `config.toml`: `[ram] total_mb`, `tope_mb = 1024`;
  - si hay **menos de 4 GB físicos**, avisa de que Whisper local puede ir lento y propone Whisper remoto (Groq), que ya es el valor por defecto (CC-10). **No cambia qué se instala** (decisión tomada): solo avisa y sigue;
  - si hay **menos de 2 GB**, avisa de que Dayana puede no ir bien y pide confirmación para seguir.
- **En marcha:** el demonio lee `tope_mb`. Antes de cargar Whisper local, si la memoria disponible del sistema es menor que lo que necesita Whisper, usa el remoto, y si no hay remoto, lo dice en voz y en la isla. **No es un límite duro del proceso**: es una comprobación antes de cargar. El *job object* de ADR-67 no se aplica al demonio.
- **Descartado:** un límite duro del job al demonio, porque mataría a Dayana a mitad de una reunión.

---

## 13. PN-5, PN-6 y PN-7

### ADR-74 · Acento, icono e icono del adjunto

- **PN-5 (acento):**
  - en `config.toml`, `[ui] accent = "system" | "#RRGGBB"`;
  - el valor por defecto es `#A78BFA` en Linux y `system` en Windows;
  - en Windows, `system` lee `UISettings.GetColorValue(Accent)` y lo vuelve a leer con `WM_SETTINGCHANGE`;
  - en Linux, `system` sigue el acento de GNOME 47+ (`accent-color` de `org.gnome.desktop.interface`) y, si no está, `#A78BFA`;
  - **contraste:** una función pura común, `accent_for(bg, accent) -> Color`, que oscurece o aclara hasta llegar a 4,5:1 frente al fondo (WCAG AA), con su prueba;
  - **alto contraste:** si el sistema lo tiene activado (Windows: `SystemParametersInfo(SPI_GETHIGHCONTRAST)`; GNOME: `high-contrast`), se ignora el acento y se usan los colores del sistema;
  - la isla de Linux lo lee por una propiedad nueva `Accent` (`s`) del objeto D-Bus. En Windows llega por la tubería.
- **PN-6 (icono):**
  - la carita en reposo del personaje, como `data/icons/dayana.svg` (un solo origen);
  - en Windows se generan el `.ico` (16, 24, 32, 48 y 256 px) en la compilación y se incrustan en los exe con el recurso de mingw `windres` (o el crate `embed-resource`, que habría que revisar). El mismo `.ico` en la bandeja;
  - en Linux se cambia el icono simbólico del micrófono en `island.js:80` por la carita y el `.desktop` usa `dayana.svg`.
- **PN-7 (icono del adjunto):**
  - una función pura común, `attachment_kind(mime|ext) -> {Text, Image, Pdf, Other}`, en `dayana-common`;
  - cada tipo tiene su icono (de Fluent en Windows y simbólicos de Adwaita en GTK) y un nombre accesible: «Adjunto de texto: nombre.txt», «Imagen: …», «PDF: …».

---

## 14. Riesgos

| ID | Riesgo | Impacto | Mitigación |
|---|---|---|---|
| R-132 | Inyección en `dayana-win-ui.exe` por un proceso del mismo usuario | aprobar en su nombre | igual que ADR-28 en Linux: aceptado; `sudo` exige ser hijo del demonio y además pasa por UAC |
| R-133 | El proceso elevado por UAC queda fuera del *job* | sobrevive al tiempo límite | se guarda el *handle* y se termina al vencer; registro de acciones |
| R-134 | El token restringido no cubre todo: `schtasks`, claves Run, servicios | persistencia tras una aprobación | esos comandos están en la lista de críticos; deny de lectura y escritura en `%APPDATA%\Dayana` para el SID restringido |
| R-135 | Herramientas normales (git, winget) fallan con el token restringido | `run_command` inútil | se prueba en el PC en la entrega 1; si falla, sin el SID restringido y solo con la ACL (D-80) |
| R-136 | `whisper-rs` u `ort` no compilan con mingw | sin Whisper local | `whisper-cli.exe` oficial como proceso; plan B: msvc con `cargo-xwin` |
| R-137 | `wasapi` tiene un solo mantenedor | dependencia sin mantener | el uso está acotado tras `Source`/`Speaker`/`Sink`; se cambia por `windows` directo |
| R-138 | La RAM de Slint en el PC es mayor que la estimada | la ventana pesa más | se cierra al salir (no cuenta en reposo); medir en la entrega 1 antes de portar todas las vistas |
| R-139 | Wine da falsos positivos o negativos en las pruebas de Windows | se fusiona algo roto | Wine solo para la lógica; lo real, en el PC por entrega |
| R-140 | Antivirus o SmartScreen bloquean exe sin firmar | no arranca | D-83 (firma) |
| R-141 | Secuestro de DLL (`onnxruntime.dll`) | ejecución de código | se carga por ruta absoluta desde `%ProgramFiles%`; `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` al arrancar |
| R-142 | Mover el código de Linux a `platform/linux` rompe algo de forma sutil | regresión en Linux | `git diff -M`, G1 completa de Linux y medir la RAM (ADR-71) |
| R-143 | Isla bajo demanda en lugar de siempre visible: cambia RF-06.2 | expectativa del usuario | D-79 |

---

## 15. Dudas para el mantenedor

- **D-77 · Licencia de Slint.** ¿Vale distribuir Dayana bajo GPL-3.0-or-later usando Slint bajo GPL-3.0-only (el binario resultante queda bajo GPL-3.0)? *Propuesta:* sí; si no, la Royalty-free 2.0 de Slint con la cita en «Acerca de».
- **D-78 · WinUI 3 (Reactor).** ¿Se vuelve a evaluar en 2027? *Propuesta:* sí. Slint queda tras el contrato de la tubería, así que cambiar la interfaz no toca el demonio.
- **D-79 · La isla en reposo.** ¿Se acepta que en Windows la isla solo aparezca con actividad y en reposo esté el icono de la bandeja (cambia RF-06.2)? *Propuesta:* sí, por CC-01.
- **D-80 · AppContainer para `run_command`.** *Propuesta:* aplazado. Primero job + token restringido. Se vuelve a ver si R-135 o R-134 fallan en el PC.
- **D-81 · `pdftotext` en Windows.** *Propuesta:* el instalador baja `pdftotext.exe` de Xpdf con el sha256 fijado (entrega 3).
- **D-82 · Dónde se compila lo que se entrega.** *Propuesta:* en la VPS con gnu. El PC no necesita Rust.
- **D-83 · Firmar los exe.** *Propuesta:* al principio sin firmar (el usuario acepta SmartScreen). Más adelante, un certificado de firma de código si se publica.
- **D-84 · El instalador de Windows.** *Propuesta:* un script de PowerShell, `install.ps1`, que pide UAC una sola vez para `%ProgramFiles%`, pone las ACL y la clave Run de HKCU. MSI y winget, más adelante. `install.sh` sigue para Linux y los dos comparten la detección de la RAM y el tope.
- **D-85 · El tope de RAM.** *Propuesta:* 1 GB para trabajar, avisos por debajo de 4 GB y de 2 GB, y ningún límite duro en marcha (ADR-73).

---

## 16. Qué instalar en la VPS

**No se ejecuta:** lo pide la orquestadora al mantenedor.

```sh
# Objetivo de Windows en la toolchain fijada (rust-toolchain.toml)
rustup target add x86_64-pc-windows-gnu

# Enlazador y CRT de mingw-w64, y Wine para las pruebas de la lógica
sudo apt install mingw-w64 wine64

# Solo si R-136 obliga al plan B (msvc): exige aceptar la licencia del SDK de Microsoft
# sudo apt install clang lld llvm
# cargo install --locked cargo-xwin
```

- `rustup target add` se ejecuta **dentro de la carpeta del proyecto**, para que caiga en la toolchain fijada (1.99.1).
- En Debian 13 están `mingw-w64` 12.0.0 y `wine64` 10.0 (comprobado con `apt-cache policy` el 2026-12-04).
- Comprobación: `x86_64-w64-mingw32-gcc --version`, `wine64 --version` y `rustup target list --installed`.
- En el PC (Windows 11) **no hace falta Rust** si se acepta D-82. Solo se copian los binarios y se ejecuta el instalador.

---

## 17. Qué solo se prueba en el PC

- RAM real en reposo (≥ 30 s) y que vuelve a reposo tras hablar y tras cerrar la ventana (CC-01 y AR-18).
- WASAPI: el micrófono, el detector con la voz real, Piper con salida real, el corte con «para» y la captura por proceso de Meet.
- UAC con `runas` y el registro de acciones; que la contraseña nunca llega a Dayana.
- El job object con el token restringido: `git`, `winget list` y `dir` funcionan, y escribir en `%APPDATA%\Dayana` falla (R-135).
- DPAPI real (cifrar, descifrar y cerrar y volver a abrir la sesión).
- La isla: siempre encima, sin foco, fuera de Alt+Tab y de la barra de tareas; con varios monitores y escalado del 125 % y del 150 %.
- Mica, esquinas, el tema claro y oscuro, el acento del sistema y el alto contraste.
- El Narrador en la ventana, la isla y `--sudo`.
- SMTC (Spotify o el navegador), el bloqueo de sesión, la batería, los *toast* y la bandeja.
- SmartScreen y Defender con los exe sin firmar.

---

## 18. Orden sugerido de unidades para el planner

1. **W-00 · Toolchain:** objetivo gnu, `.cargo/config.toml` y la puerta `clippy --target windows` (todavía fallará; se registra la línea base).
2. **W-01 · Mover sin cambiar:** lo solo de Linux a `platform/linux` y las dependencias por `cfg` (ADR-62). G1 de Linux idéntica.
3. **W-02 · Costuras:** `write_atomic(FileAccess)`, `Paths` por SO y `Source` sin `AsFd`. Linux igual.
4. **W-03 · `dayana-win32`** con su política `unsafe` (ADR-72) y las primeras funciones: DPAPI, `final_path` y el exe del cliente de la tubería.
5. **W-04 · El demonio compila en Windows** solo en modo texto: proveedores, sesión, SQLite, secretos con DPAPI y rutas de Windows.
6. **W-05 · Tubería e IPC** con RNF-04 (ADR-65), con pruebas en Wine.
7. **W-06 · `dayana-win-ui --window`** con Slint: conversación y aprobaciones, Mica y tema. Medir la RAM (R-138) antes de seguir.
8. **W-07 · `run_command`** con job + token restringido, la lista de críticos de Windows y las rutas protegidas.
9. **W-08 · Papelera, `open`, UAC (`--sudo`)** y la bandeja con la carita (PN-6). **Fin de la entrega 1. G3 en el PC.**
10. **W-09 · Audio WASAPI**, VAD y detector; `dayana-stt` y Piper como procesos.
11. **W-10 · La isla** (ADR-64), bloqueo, SMTC, volumen, energía y apagado.
12. **W-11 · Resto de vistas** de la ventana, PN-5 y PN-7 (también en Linux).
13. **W-12 · Meet** con *loopback* por proceso; Wi-Fi, Bluetooth, captura y `pdftotext`.
14. **W-13 · `install.ps1`** y la detección común del SO, el escritorio y el tope de RAM (ADR-73 y D-84).

Lo descartado, en una línea: macOS, los escritorios de Linux distintos de GNOME, MSI y winget, AppContainer, WinUI 3 y la firma de código. Solo queda el sitio para ellos.
