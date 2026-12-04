# Fase W: versión de Windows (plan)

> **Estado:** propuesta para el G0 (#4). No se implementa nada hasta que el mantenedor lo apruebe.
> **Issue:** #3 (W-PLAN). **Base:** `docs/arquitectura-windows.md` (ADR-62 a ADR-75, R-132 a R-143, D-77 a D-85), `docs/planes/version-windows.md` §5-§6, CLAUDE.md §4, §7 y §13.
> **Numeración:** en el documento de arquitectura, «Linux no cambia» es **ADR-71** y Slint es **ADR-63**. Aquí se citan con los números del documento.
> **Modo ponytail:** el plan más pequeño que cumple los RF. **Descartado (una línea):** macOS, los escritorios de Linux distintos de GNOME, MSI y winget, AppContainer (D-80), WinUI 3 (D-78) y la firma de código (D-83).
> **Cifras:** todas las de RAM de Windows son estimaciones de la arquitectura. Aquí no se da ninguna medida nueva.

---

## 0. Antes de empezar

### 0.1 Abreviaturas

**Comandos de la G1:**
- **G1-L** (G1 completa de Linux, ADR-71): `cargo fmt --all -- --check` · `cargo clippy --all-targets --all-features -- -D warnings` · `cargo test --workspace` (con el **mismo número de pruebas que antes o más**) · `cargo deny check` · `grep -rn "allow(unsafe_code)" crates` (solo las excepciones de ADR-22, las pruebas con `set_var` y, desde W-03, `crates/dayana-win32/src/lib.rs`).
  - **+banco:** `cargo test -p dayana-voice --features bench`, si la unidad toca `dayana-voice`.
  - **+gjs:** `gjs -m tests/*.test.js`, si toca `dayana-ui` o `extension/`.
- **G1-W:** `cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu --target-dir target/win -- -D warnings` y `cargo build --target x86_64-pc-windows-gnu --target-dir target/win -p dayana` (más `-p dayana-win-ui` desde W-06b).
- **G1-Wine:** `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine cargo test --target x86_64-pc-windows-gnu --target-dir target/win -p <crates de la unidad> --lib`.
- **G1-M:** en las unidades que mueven código, `git diff -M --stat main...` y `git diff -M main... -- '*tests*'`. Las pruebas de Linux solo pueden cambiar sus líneas `use`.
- Todos los `cargo` llevan `CARGO_BUILD_JOBS=3` (y `nice -n 10` en las compilaciones), y antes se mira `free -g`.

**Revisores:**
- **RR** `rust-reviewer` · **SFH** `silent-failure-hunter` · **PTA** `pr-test-analyzer` · **SEC** `security-reviewer`.
- **TDA** `type-design-analyzer` · **GSR** `gnome-shell-reviewer` · **ShR** `shell-reviewer`.
- Siempre: RR, SFH y PTA. Todo cambio en `dayana-win32` lleva RR y SEC (ADR-72).

**Flujo por unidad (CLAUDE.md §7):** `code-explorer` (si toca código existente) → `tdd-guide` → `gan-generator` → G1 → G2 → G3 → `doc-updater` (`docs/construccion/W-xx.md`). Cada unidad es un issue (§13) con el hito «Windows», salvo W-13a y W-13b.

### 0.2 Cambios respecto al orden de §18 de la arquitectura

| §18 | Aquí | Por qué |
|---|---|---|
| W-01 | W-01a (`dayana`) → W-01b (`dayana-voice`, `dayana-ui`, `dayana-stt`) | Cada mitad cabe en una revisión de `git diff -M` |
| W-02 | W-02a (`write_atomic` + `Paths` + `protected_roots`) ∥ W-02b (`Source` sin `AsFd`) | Crates distintos: pueden ir en paralelo |
| W-06 | W-06a (`ui_text` común, también en Linux) → W-06b (ventana Slint mínima) → **M-RAM** | Mide R-138 antes de portar el resto |
| W-07 | W-07a (política pura: críticos de Windows y rutas protegidas) ∥ W-07b (job + token) | La política se prueba en Wine sin `unsafe` |
| W-08 | W-08a (papelera, `open` y UAC) ∥ W-08b (bandeja, *toast* e icono .ico) | RF-05 por un lado y la interfaz por otro |
| W-10 | W-10a (isla) ∥ W-10b (música, volumen, energía y apagado) ∥ W-10c (fondo, captura, procesos y `wt`) | Más de 600 líneas juntas |
| W-11 | W-11a (historial y notas) → W-11b (acciones, ajustes, PN-5 y PN-7 en Windows) | Portar las vistas, partido |
| W-12 | W-12a (Meet) ∥ W-12b (Wi-Fi y Bluetooth) ∥ W-12c (`pdftotext`) | Independientes |
| W-13 | W-13a (detección común y `[ram]` en el demonio) → W-13b (`install.ps1`) | Rust y PowerShell, con revisores distintos |
| — | **W-P5, W-P6 y W-P7** en Linux (ADR-74) | Unidades propias (pedido del encargo) |

### 0.3 Grafo de dependencias

```
W-00 ─► W-01a ─► W-01b ─┬─► W-02a ─┬─► W-04 ─► W-05 ─► W-06b ─► M-RAM ─┐
  (instalar             ├─► W-02b ─┤                                   │
   mingw y Wine)        ├─► W-03 ──┘──────► W-07b ──┐                  │
                        ├─► W-06a ───────────────────┼──► (W-06b)       │
                        ├─► W-07a ───────────────────┤                  │
                        ├─► W-P5 ∥ W-P6 ∥ W-P7       │                  │
                        │                            ▼                  ▼
                        │                   W-08a, W-08b (tras W-06b y W-07a/b) ─► G3-E1
                        │
G3-E1 ─► W-09a ─► W-09b ─► W-10a ┬─► W-11a ─► W-11b ─► G3-E2
                 W-10b ∥ W-10c ──┘ (W-10b/c, tras W-04)
G3-E2 ─► W-12a ∥ W-12b ∥ W-12c ─► G3-E3 ─► W-13a ─► W-13b ─► G3-final
```

- **W-01a y W-01b van solas:** ninguna otra unidad de código a la vez.
- W-P5 necesita W-06a (textos y tablas comunes) y choca con W-11b, que lo usa en Windows. W-P7 va antes de W-11b.

### 0.4 Carriles (2 empleadas, hasta 3 unidades cada una y 2 `cargo` por sesión como mucho, 1 si la carga de la VPS pasa de ~10)

| Tramo | Empleada A | Empleada B |
|---|---|---|
| 1 | W-00 → W-01a → W-01b (solas) | — (espera) |
| 2 | W-02a → W-04 → W-05 | W-02b · W-03 · W-06a |
| 3 | W-06b → M-RAM → W-08b | W-07a · W-07b → W-08a |
| 3' | — | W-P5 · W-P6 · W-P7 (Linux; usan `gjs`, que no compila) |
| 4 (E2) | W-09a → W-09b → W-10a | W-10b · W-10c |
| 5 | W-11a → W-11b | W-12a · W-12b · W-12c (tras G3-E2) |
| 6 | W-13a → W-13b | — |

**Archivos que no pueden coincidir en paralelo:**
- W-02a y W-03 tocan `Cargo.toml` del workspace: el segundo que se fusione resuelve.
- W-07a y W-07b no comparten archivos: política frente a ejecutor.
- W-10b y W-10c tocan `tools/mod.rs` (el registro): se fusionan en serie.

---

## Entrega 1: texto, aprobaciones, ventana, `run_command`, UAC y bandeja

### W-00 · Cadena de compilación de Windows
- **Requisitos:** CC-03.4 · ADR-75 y ADR-71. **Riesgo:** bajo.
- **Previo:** el mantenedor aprueba e instala lo de arquitectura §16 (`rustup target add x86_64-pc-windows-gnu`, `mingw-w64` y `wine64`).
- **Entra:**
  - `.cargo/config.toml` con el enlazador de mingw;
  - `target/win` ya cubierto por `target/` en `.gitignore` (se comprueba);
  - una línea base de G1-W en `docs/construccion/W-00.md`: se registra cuántos errores hay, aún sin pasar.
- **No entra:** ningún cambio en `.rs`.
- **Pruebas:** ninguna nueva (no hay lógica).
- **Aceptación:**
  - `x86_64-w64-mingw32-gcc --version`, `wine64 --version` y `rustup target list --installed` muestran lo instalado;
  - G1-L en verde, sin cambios;
  - la línea base de G1-W queda registrada.
- **G1:** G1-L; G1-W solo se registra.
- **G2:** RR. **Depende de:** la aprobación de la instalación. **G3:** —.

### W-01a · Mover sin cambiar lo solo de Linux en `dayana`
- **Requisitos:** ADR-62 y ADR-71 · R-142. **Riesgo:** medio.
- **Entra:**
  - mover a `crates/dayana/src/platform/linux/`: `dbus.rs`, `procfs.rs`, `reaper.rs`, `barrier.rs`, `policy/caller.rs` (sin `classify` ni la tabla de permisos por método, `Method`, `allowed` y `approver`, que se quedan comunes), `tools/{system,net,desktop,media,claude_code}` y `alerts/battery`;
  - `platform/linux/desktop/gnome/`: `gsettings`, el portal y `gnome-terminal`;
  - `#[cfg(target_os="linux")]` en cada `mod`;
  - las dependencias `rustix`, `zbus` y `landlock` en `[target.'cfg(target_os="linux")'.dependencies]`;
  - `compile_error!` para cualquier SO que no sea Linux ni Windows.
- **No entra:**
  - cambios de lógica;
  - ningún trait nuevo;
  - código de Windows.
- **Pruebas:** las de Linux, intactas salvo los `use`. Una prueba nueva de que `classify` sigue siendo común (se compila sin `cfg`).
- **Aceptación:**
  - G1-M: renombres con similitud de 90 % o más;
  - el mismo número de pruebas;
  - la excepción `allow(unsafe_code)` de `reaper.rs` solo cambia de ruta;
  - RSS del demonio en reposo en la VPS igual al de antes de mover, ±1 MB (se mide antes y después en la misma VPS; los 17,9 MB de AR-18 son del PC).
- **G1:** G1-L + G1-M. **G2:** RR, SFH, PTA. **Depende de:** W-00. **G3:** —.
- **Va sola.**

### W-01b · Mover sin cambiar en `dayana-voice`, `dayana-ui` y `dayana-stt`
- **Requisitos:** ADR-62 y ADR-71. **Riesgo:** medio.
- **Entra:**
  - `voice/capture` y `voice/lock` → `platform/linux`;
  - `dayana-ui` (GTK) entero tras `cfg(target_os="linux")`: `gtk4` y `libadwaita` como dependencias de Linux, y un `main` vacío con un mensaje en los demás SO;
  - `dayana-stt`: solo el `cfg` de lo que dependa de Linux, si hay algo.
- **No entra:** el trait `Source` (W-02b).
- **Pruebas:** las existentes, más el banco.
- **Aceptación:**
  - G1-M;
  - el mismo número de pruebas, incluidas las 204 del banco;
  - `gjs` en verde.
- **G1:** G1-L + banco + gjs + G1-M. **G2:** RR, SFH, PTA. **Depende de:** W-01a. **G3:** —. **Va sola.**

### W-02a · Costuras de archivos y rutas
- **Requisitos:** CC-03.5 y RF-05 (rutas sensibles) · ADR-68 y ADR-62. **Riesgo:** medio (secretos).
- **Entra:**
  - `write_atomic(path, bytes, FileAccess)` con `enum FileAccess { Private, Normal }`. En Linux, `Private` es 0600. **Se actualizan todas las llamadas**;
  - `Paths::resolve(os_map) -> Paths`: función pura con el mapa de Linux y el de Windows (§6 de la arquitectura);
  - `fn protected_roots(&Paths) -> Vec<PathBuf>`, que en Linux hoy da lo mismo que `policy/paths.rs` y `blacklist`.
- **No entra:**
  - la DACL de Windows (W-04);
  - las rutas protegidas de Windows (W-07a).
- **Pruebas (primero):**
  - regresión del modo 0600 de `Private`;
  - `Paths::resolve` con los dos mapas (pura, también en Wine);
  - `protected_roots` de Linux igual a la lista anterior (prueba de seguridad de CC-03.3).
- **Aceptación:** comportamiento de Linux idéntico; el mapa de Windows da `%APPDATA%\Dayana` y `%LOCALAPPDATA%\Dayana\models`.
- **G1:** G1-L + G1-W (la parte que ya compile).
- **G2:** RR, SFH, PTA, **SEC** (secretos y configuración), **TDA** (`FileAccess` y `Paths`).
- **Depende de:** W-01b. **G3:** —.

### W-02b · `Source` sin `AsFd`
- **Requisitos:** ADR-62 · CC-01. **Riesgo:** bajo.
- **Entra:** se quita `AsFd` del límite del trait `Source`. La implementación de Linux lo sigue exigiendo por dentro.
- **Pruebas:** un doble de `Source` sin descriptor de archivo que pasa por el bucle del detector.
- **Aceptación:** banco con 204 pruebas o más; RSS en reposo sin cambios.
- **G1:** G1-L + banco. **G2:** RR, SFH, PTA, TDA. **Depende de:** W-01b. **G3:** —.

### W-03 · Crate `dayana-win32` (política `unsafe`) con DPAPI, `final_path` y `pipe_client_exe`
- **Requisitos:** RNF-04 y CC-03.5 · ADR-72, ADR-65 y ADR-68. **Riesgo:** alto.
- **Entra:**
  - crate nuevo `crates/dayana-win32`, vacío fuera de Windows, con `#![allow(unsafe_code)]` y `clippy::undocumented_unsafe_blocks="deny"`;
  - dependencia `windows-sys` (o `windows`), que pasa por SEC y `cargo deny`;
  - funciones seguras:
    - `fn dpapi_protect(&[u8]) -> io::Result<Vec<u8>>`
    - `fn dpapi_unprotect(&[u8]) -> io::Result<Vec<u8>>`
    - `fn final_path(&Path) -> io::Result<PathBuf>`
    - `fn pipe_client_exe(&NamedPipeServer) -> io::Result<(OwnedHandle, PathBuf)>`
  - cada bloque `unsafe` con su comentario `// SAFETY:`; los *handles* en `OwnedHandle`.
- **No entra:** el job object, UAC ni las ventanas (sus unidades).
- **Pruebas:**
  - en Wine: DPAPI ida y vuelta (si Wine lo soporta; si no, `#[ignore]` con el motivo y comprobación en el PC);
  - `final_path` con una unión de carpetas;
  - `pipe_client_exe` contra un *pipe* real.
- **Aceptación:**
  - G1-W en verde para `dayana-win32`;
  - `grep allow(unsafe_code)` solo añade `crates/dayana-win32/src/lib.rs`.
- **G1:** G1-L + G1-W + G1-Wine (`-p dayana-win32`). **G2:** RR, SFH, PTA, **SEC**, TDA.
- **Depende de:** W-01b. **G3:** DPAPI real, en la G3 de la entrega 1.

### W-04 · El demonio compila en Windows (modo texto)
- **Requisitos:** RF-01 (3 proveedores y respaldo), CC-03.5 y RF-08.3 · ADR-62, ADR-68 y ADR-71. **Riesgo:** alto (secretos).
- **Entra:**
  - `platform/windows` en `dayana`;
  - la capa de bytes de `Secrets::load` con DPAPI (`secrets.bin`);
  - `FileAccess::Private` con una DACL protegida (`dayana-win32`) y `MoveFileExW`;
  - `Paths` de Windows;
  - `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` al arrancar (R-141);
  - el demonio arranca sin voz ni IPC, y el modo texto funciona por la CLI que ya exista.
- **No entra:** la tubería (W-05) ni las herramientas del PC.
- **Pruebas:**
  - **respaldo entre proveedores** (CC-03.3), que se vuelven a ejecutar en Wine con *mocks*, sin red;
  - `Secrets` con un doble de DPAPI: los bytes nunca llegan en claro al registro;
  - en Wine, una prueba de que el archivo `Private` no se puede leer con otro SID, si Wine lo soporta.
- **Aceptación:** `cargo build --target …-gnu -p dayana` en verde; las pruebas de proveedores y de la sesión pasan en Wine.
- **G1:** G1-L + G1-W + G1-Wine (`-p dayana-common -p dayana`). **G2:** RR, SFH, PTA, **SEC**.
- **Depende de:** W-02a, W-02b y W-03. **G3:** la conversación de texto real en el PC (G3-E1).

### W-05 · Tubería con nombre e IPC con RNF-04
- **Requisitos:** RNF-04 y RF-05 · ADR-65 · R-132. **Riesgo:** RF-05 (G2 completa).
- **Entra:**
  - la tabla de permisos por método (`Method`, `allowed` y `approver`, hoy en `policy/caller.rs` e importados por `dbus.rs`) pasa a `dayana-common`, y la comparten los dos servidores (Linux sin cambios);
  - mensajes JSON por línea: `enum PipeMsg { Call{call,id,args}, Reply{ok|err}, Prop{prop,value} }` en `dayana-common`;
  - servidor `\\.\pipe\dayana-<SID>` con `first_pipe_instance(true)`, `reject_remote_clients(true)`, la DACL `D:P(A;;GA;;;<SID>)(A;;GA;;;SY)` y la comprobación del exe;
  - `classify(exe, launched_by_daemon) -> Role`.
- **No entra:** el cliente de Slint (W-06b).
- **Pruebas (primero):**
  - `classify`: exe desconocido → rechazado; exe correcto lanzado por el demonio → `Island`/`Sudo`; exe correcto no lanzado por él → `Window`, y `Approve` de sudo y `StartMeet` se niegan (seguridad, CC-03.3);
  - análisis del JSON: líneas largas, rotas o con `call` desconocido → error, sin pánico;
  - en Wine, un *pipe* real: un segundo servidor con el mismo nombre no arranca;
  - la tabla de permisos es la misma en Linux y en Windows.
- **Aceptación:** pruebas de D-Bus en Linux intactas; G1-Wine en verde.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**, TDA.
- **Depende de:** W-04. **G3:** en el PC, un `dayana-win-ui.exe` copiado fuera de `%ProgramFiles%` no puede aprobar.

### W-06a · Textos y tablas de la interfaz en `dayana-common::ui_text`
- **Requisitos:** RF-06 · ADR-63 (lección de AR-21). **Riesgo:** bajo.
- **Entra:** los textos y las tablas de estado que hoy viven en `dayana-ui` pasan a `dayana-common::ui_text`. GTK los usa desde allí; la isla GJS sigue con su copia, comprobada por la prueba `gjs` que ya existe.
- **No entra:** Slint.
- **Pruebas:** las existentes de `dayana-ui` y `gjs`, y una de que la tabla de `ui_text` y la de la isla coinciden.
- **Aceptación:** la interfaz de Linux, idéntica.
- **G1:** G1-L + gjs. **G2:** RR, SFH, PTA. **Depende de:** W-01b. **G3:** —.

### W-06b · `dayana-win-ui --window` mínima (conversación y aprobaciones)
- **Requisitos:** RF-06.1, RF-05 (aprobar y rechazar), RNF-03 y CC-01.3 · ADR-63 y ADR-65 · R-138. **Riesgo:** RF-05.
- **Entra:**
  - crate nuevo `crates/dayana-win-ui`, solo para Windows, con `slint` (`renderer-software`, `backend-winit`, estilo `fluent`) y `window-vibrancy`;
  - `deny.toml` admite `GPL-3.0-only`, con su comentario (D-77);
  - vista de conversación y de aprobaciones, con el cliente de la tubería;
  - Mica, con color sólido si falla; esquinas; tema por `AppsUseLightTheme` y `WM_SETTINGCHANGE`;
  - nombres accesibles (AccessKit);
  - el proceso se cierra al cerrar la ventana.
- **No entra:** historial, notas, acciones, ajustes, la isla ni `--sudo`.
- **Pruebas:**
  - el cliente de la tubería contra un servidor doble (en Wine);
  - un botón «Aprobar» envía `Approve{id}` con el id exacto y nunca otro (seguridad);
  - análisis de los argumentos `--window`, `--sudo <id>` e `--island`.
- **Aceptación:** `cargo build -p dayana-win-ui --target …-gnu` en verde; `cargo deny check` en verde con la excepción de la GPL.
- **G1:** G1-L + G1-W + G1-Wine (`-p dayana-win-ui`). **G2:** RR, SFH, PTA, **SEC** (dependencias nuevas y aprobaciones).
- **Depende de:** W-05 y W-06a. **G3:** M-RAM.

### M-RAM · Medida de la RAM en el PC (R-138), no es código
- Se hace en el PC, con los binarios de W-06b:
  1. el demonio en reposo durante ≥ 30 s: RSS (Administrador de tareas, «Espacio de trabajo privado», o `Get-Process`);
  2. la ventana abierta con una conversación;
  3. se cierra la ventana y se espera ≥ 30 s: el demonio vuelve a la cifra de reposo y el proceso de la ventana ya no existe.
- **Umbral:** reposo ≤ 100 MB (CC-01). La cifra de la ventana se compara con la estimación de 30-50 MB.
- **Si se supera:** se para antes de W-11a y se escala al mantenedor (D-78).
- El resultado va en `docs/construccion/M-RAM.md`.

### W-07a · Política de Windows: comandos críticos y rutas protegidas
- **Requisitos:** RF-05 (todos), RNF-04 y CC-03.3 · ADR-67, ADR-68 y ADR-70 · R-134. **Riesgo:** RF-05.
- **Entra:**
  - en `policy/risk`, la lista de críticos de Windows: `del`, `erase`, `rd`, `rmdir`, `format`, `reg`, `schtasks`, `sc`, `bcdedit`, `icacls`, `takeown`, `Set-ExecutionPolicy`, `powershell -enc`/`-EncodedCommand`, `shutdown` y la escritura en la clave Run;
  - `protected_roots` de Windows (la lista de ADR-68);
  - una normalización pura: sin distinguir mayúsculas; rechazo de UNC (`\\`), `\\?\`, `\\.\`, los flujos alternativos, los nombres 8.3 que no se puedan resolver y los nombres reservados.
- **No entra:** el ejecutor (W-07b). La resolución real de uniones llama a `final_path` (W-03) detrás de un trait que en las pruebas es un doble.
- **Pruebas (primero; seguridad, CC-03.3):**
  - una tabla de ≥ 40 comandos, críticos y no críticos (`dir`, `git status` y `winget list` no lo son);
  - `cmd /c` con texto del modelo dentro sin partir → rechazado;
  - las rutas `C:\USERS\x\.SSH\id`, `\\srv\c$`, `file.txt:ads`, `CON` y `%APPDATA%\Dayana\secrets.bin` piden confirmación incluso para leerse;
  - la lista de Linux, sin cambios.
- **Aceptación:** todas las pruebas, también en Wine.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**.
- **Depende de:** W-02a. **G3:** en G3-E1, un comando crítico pide aprobación.

### W-07b · `run_command` en Windows: job object y token restringido
- **Requisitos:** RF-05, RF-08.3 y RNF-04 · ADR-67 · R-134 y R-135. **Riesgo:** RF-05.
- **Entra:**
  - `dayana-win32::restricted_token_spawn(&CmdSpec, marker_sid) -> io::Result<Child>`;
  - `job_assign`: `KILL_ON_JOB_CLOSE`, 512 MB, 32 procesos y sin `BREAKAWAY`;
  - el `RealRunner` de Windows: `CREATE_SUSPENDED`, job, reanudar; stdin cerrado, tiempo límite (mata el job) y salida recortada;
  - `cmd.exe /d /c` sin texto del modelo dentro de `/c` sin partir.
- **No entra:**
  - poner la ACE en las carpetas (D-86/D-87);
  - AppContainer.
- **Pruebas:**
  - `CommandRunner` doble: el tiempo límite mata el árbol;
  - stdin cerrado y la salida recortada;
  - en Wine, si soporta los *jobs*, un hijo que lanza un nieto y muere al vencer el tiempo; si no, `#[ignore]` y se comprueba en el PC.
- **Aceptación:** G1-W en verde; el registro de acciones guarda cada comando y si se aprobó.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**, TDA.
- **Depende de:** W-03 y W-04. **G3:** R-135 en el PC (`git`, `winget list` y `dir` funcionan; escribir en `%APPDATA%\Dayana` falla).
- **Si D-80 cambia a AppContainer:** W-07b se rehace con `rappct`, sin la ACE del marcador.

### W-08a · Papelera, `open` y `sudo` con UAC
- **Requisitos:** RF-05.5, RF-05 (borrar) y RF-08.3 · ADR-66 y ADR-70 · R-133. **Riesgo:** RF-05.
- **Entra:**
  - `dayana-win32::recycle(&Path)` (`IFileOperation` con `FOFX_RECYCLEONDELETE`);
  - `shell_open(&Path)`;
  - `shell_execute_runas(exe, args, timeout) -> io::Result<ExitCode>`;
  - el modo `--sudo <id>` en `dayana-win-ui`: comando exacto, explicación, Aprobar y Rechazar;
  - si hace falta la salida del proceso elevado: un archivo temporal en `%LOCALAPPDATA%\Dayana\tmp`, que se lee y se borra;
  - el *handle* del proceso elevado se termina al vencer el tiempo (R-133).
- **No entra:** la contraseña, que nunca pasa por Dayana.
- **Pruebas (seguridad):**
  - sin `Approve` de un `--sudo` lanzado por el demonio, `shell_execute_runas` no se llama (doble);
  - ejecutable y argumentos validados, nunca `cmd /c` con texto del modelo;
  - borrar sin aprobación → rechazado;
  - el registro de acciones guarda el resultado y si se aprobó.
- **Aceptación:** todas las pruebas con dobles; G1-W en verde.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**, TDA.
- **Depende de:** W-06b, W-07a y W-07b. **G3:** UAC real; el registro de acciones; la papelera real.

### W-08b · Bandeja, *toast* e icono .ico (PN-6 en Windows)
- **Requisitos:** RF-06.6 (aviso de que escucha), RF-08 (avisos) y PN-6 · ADR-64, ADR-70 y ADR-74. **Riesgo:** bajo.
- **Entra:**
  - `tray-icon` en el demonio (menú: abrir la ventana, silenciar e iniciar o parar Meet; Meet queda desactivado hasta W-12a);
  - *toast* con `tauri-winrt-notification` para notas, recordatorios y Calendar;
  - el `.ico` (16, 24, 32, 48 y 256 px) generado desde `data/icons/dayana.svg` e incrustado con `windres`, o con `embed-resource` tras SEC (D-89).
- **No entra:** el cambio de icono en Linux (W-P6).
- **Pruebas:**
  - del menú a la acción (pura);
  - el *toast* no ofrece aprobar (seguridad: un *toast* no sustituye a una aprobación).
- **Aceptación:** los exe llevan el icono; G1-W en verde.
- **G1:** G1-L + G1-W. **G2:** RR, SFH, PTA, SEC (dependencias nuevas).
- **Depende de:** W-04 (y W-06b para «abrir la ventana»). **G3:** bandeja, *toast* y el icono a 125 % y 150 %.

### G3-E1 · G3 de la entrega 1, en el PC
Requiere D-86 resuelta (cómo se instala para la prueba).

1. Texto con Vertex → NVIDIA → AI Studio. Se fuerza el fallo del primero (una clave mala) y entra el respaldo.
2. `secrets.bin` cifrado: no se lee en claro. Se cierra y se abre la sesión y sigue funcionando.
3. Aprobaciones desde la ventana. Un `dayana-win-ui.exe` copiado en el Escritorio no puede aprobar (RNF-04).
4. `run_command`:
   - `dir`, `git status` y `winget list` funcionan;
   - `echo x > %APPDATA%\Dayana\x` falla;
   - un comando que no acaba muere a su tiempo límite y sin dejar procesos (R-135).
5. Lo crítico pide aprobación: `del`, `schtasks` y leer `%USERPROFILE%\.ssh`.
6. `sudo`: la ventana de Dayana y después UAC. La contraseña no aparece en ningún registro de Dayana.
7. Papelera, `open`, bandeja, *toast*, icono, Mica, tema claro y oscuro, y el Narrador en la ventana y en `--sudo`.
8. RAM: reposo ≥ 30 s ≤ 100 MB; ventana abierta; vuelta a reposo (M-RAM repetida con todo lo de la entrega).
9. SmartScreen y Defender con los exe sin firmar (D-83).

---

## Entrega 2: voz e isla

### W-09a · Audio WASAPI: micrófono, salida y bloqueo
- **Requisitos:** RF-02, RF-03, CC-01.2 y RNF-06 · ADR-69 · R-137. **Riesgo:** medio.
- **Entra:**
  - `platform/windows` de `dayana-voice`: `Source` con `wasapi` (hilo propio, 16 kHz mono);
  - `Speaker` con `wasapi` («para» corta al momento);
  - `ScreenSaver` con `WTSRegisterSessionNotification`: al bloquear se para el micrófono;
  - `ORT_DYLIB_PATH` absoluta a `%ProgramFiles%\Dayana\onnxruntime.dll`.
- **No entra:** Whisper ni Piper (W-09b); Meet (W-12a).
- **Pruebas:**
  - la conversión a 16 kHz mono (pura, en Wine);
  - el VAD y el detector con un `Source` doble que da los WAV del banco;
  - al bloquear, el doble deja de leer.
- **Aceptación:** banco en verde; G1-W en verde.
- **G1:** G1-L + banco + G1-W + G1-Wine (`-p dayana-voice`). **G2:** RR, SFH, PTA, SEC (dependencia nueva y DLL).
- **Depende de:** G3-E1. **G3:** la activación con la voz real y la RAM en reposo con el micrófono abierto.

### W-09b · `dayana-stt.exe` y `piper.exe` bajo demanda
- **Requisitos:** RF-02.1 (remoto con respaldo en el local), CC-01.3 y CC-01.4 · ADR-69 · R-136. **Riesgo:** medio.
- **Entra:**
  - primero, un pico: ¿compila `whisper-rs` con mingw? Si sí, `dayana-stt.exe`. Si no, `whisper-cli.exe` oficial detrás de `Transcriber`;
  - `piper.exe` como hijo bajo demanda, con salida por `Speaker`;
  - los dos procesos mueren al acabar.
- **No entra:** el plan B de msvc, que solo se abre si fallan las dos opciones (va al mantenedor).
- **Pruebas:**
  - **respaldo** del Whisper remoto al local con dobles (CC-03.3);
  - el proceso hijo se mata al vencer el tiempo límite;
  - el sha256 del binario de terceros se comprueba antes de ejecutarlo.
- **Aceptación:** G1-W en verde, con `-p dayana-stt` si se usa `whisper-rs`.
- **G1:** G1-L + banco + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC** (binarios de terceros).
- **Depende de:** W-09a. **G3:** una conversación por voz y la vuelta a reposo (AR-18).

### W-10a · La isla: `dayana-win-ui --island`
- **Requisitos:** RF-06.2 (según D-79), RF-06.3, RF-06.5, RF-03.4, RF-06.8 y RF-05 (aprobaciones rápidas) · ADR-64. **Riesgo:** RF-05.
- **Entra:**
  - `dayana-win32::apply_island_styles(hwnd)` (`TOPMOST`, `NOACTIVATE` y `TOOLWINDOW`);
  - la isla con el personaje SVG (*tint*, capas y animaciones de ADR-46) y región *live*;
  - el demonio la lanza al oír «Dayana», con una aprobación o con Meet, y la cierra 10 s después de volver a reposo;
  - pulsar la isla abre la ventana.
- **No entra:** una isla siempre viva (salvo que D-79 se niegue: ver abajo).
- **Pruebas:**
  - la máquina de estados del demonio (pura): cuándo lanzar y cuándo cerrar la isla;
  - una aprobación rápida solo vale si el rol es `Island` lanzada por el demonio.
- **Aceptación:** G1-W en verde. Los textos salen de `ui_text`.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**.
- **Depende de:** W-09a y W-06b. **G3:** encima, sin foco, fuera de Alt+Tab, varios monitores, 125 % y 150 %, el Narrador.
- **Si D-79 = no (isla siempre visible):** se quita la máquina de lanzar y cerrar; la isla arranca con la sesión. El reposo pasa a sumar ~15-25 MB (estimado), y M-RAM tiene que confirmarlo bajo 100 MB. RF-06.2 no cambia.

### W-10b · Música, volumen, energía y apagado
- **Requisitos:** RF-07 (las herramientas correspondientes), RF-08 (batería) y RF-05 (apagar es crítico; bloquear y suspender siguen CC-12.4) · ADR-69 y ADR-70. **Riesgo:** RF-05.
- **Entra:**
  - `MediaPauser`/`Players` con SMTC;
  - volumen con `IAudioEndpointVolume`;
  - `PowerSource` con `GetSystemPowerStatus`;
  - `LockWorkStation`, `SetSuspendState` y `shutdown /s /t 0` (crítico).
- **Pruebas (seguridad):**
  - apagar y reiniciar sin aprobación → no se ejecuta;
  - más de 3 cierres en 60 s y bloquear o suspender repetido en menos de 10 min piden aprobación (CC-12.4, la misma tabla que en Linux).
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**.
- **Depende de:** W-04. **G3:** SMTC con Spotify o el navegador; la batería.

### W-10c · Fondo, captura, procesos y `wt` + `claude`
- **Requisitos:** RF-07 · ADR-70. **Riesgo:** medio.
- **Entra:**
  - `IDesktopWallpaper`;
  - `Screenshot` con `Windows.Graphics.Capture`;
  - procesos con `CreateToolhelp32Snapshot` y `TerminateProcess` (cerrar apps según CC-12.4);
  - `wt.exe` + `claude`.
- **Pruebas:** dobles por trait; `TerminateProcess` nunca sobre el propio demonio ni sobre procesos del sistema.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, SEC (procesos).
- **Depende de:** W-04 (se fusiona después de W-10b, porque los dos tocan `tools/mod.rs`). **G3:** cada herramienta, una vez.

### W-11a · Ventana Slint: historial y notas
- **Requisitos:** RF-06.1 y RF-08 · ADR-63. **Riesgo:** bajo.
- **Entra:** las vistas de historial, notas y recordatorios en `.slint`, con los textos de `ui_text`.
- **Pruebas:** los modelos de las vistas (puros) con datos de prueba de SQLite.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA.
- **Depende de:** M-RAM aceptable y W-10a (comparten `dayana-win-ui`). **G3:** el Narrador.

### W-11b · Ventana Slint: acciones, ajustes, PN-5 y PN-7 en Windows
- **Requisitos:** RF-06.7, RF-08.3 y PN-5/PN-7 (RF-06.9 y RF-06.11) · ADR-63 y ADR-74. **Riesgo:** medio (configuración).
- **Entra:**
  - las vistas del registro de acciones y de los ajustes en 4 partes (con un solo Guardar);
  - acento `system` con `UISettings` y `WM_SETTINGCHANGE`;
  - alto contraste con `SPI_GETHIGHCONTRAST`;
  - los iconos de adjunto de Fluent.
- **Pruebas:**
  - Guardar escribe con `FileAccess::Private` y nunca muestra una API key (seguridad);
  - con alto contraste se ignora el acento.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC** (configuración y secretos).
- **Depende de:** W-11a, W-P5 y W-P7. **G3:** el acento del sistema, el alto contraste y el Narrador.

### G3-E2 · G3 de la entrega 2, en el PC
1. «Dayana» con la voz real activa; aparece la isla; Whisper (remoto y local, forzando el fallo del remoto); Piper responde; «para» corta.
2. La isla: encima, sin foco, fuera de Alt+Tab y de la barra de tareas; 125 % y 150 %; dos monitores; desaparece 10 s después de volver a reposo (según D-79).
3. Una aprobación rápida desde la isla; pulsar la isla abre la ventana.
4. El bloqueo para el micrófono; SMTC pausa la música; volumen; batería; apagar pide aprobación.
5. Las vistas de historial, notas, acciones y ajustes; el acento del sistema; el alto contraste; el Narrador.
6. **RAM:** reposo ≥ 30 s ≤ 100 MB; una conversación; vuelta a reposo; el RSS de la isla mientras existe.

---

## Entrega 3: Meet, Wi-Fi, Bluetooth y `pdftotext`

### W-12a · Meet con *loopback* por proceso
- **Requisitos:** RF-07.13, RF-06.5 y CC-01.3 · ADR-69. **Riesgo:** medio.
- **Entra:**
  - `Sink` con dos capturas: micrófono y `new_application_loopback_client(pid, true)`;
  - el PID de la ventana que elija el usuario;
  - si no se puede, *loopback* de todo el sistema con aviso;
  - el menú de Meet de la bandeja se activa.
- **Pruebas:** la mezcla y el aviso cuando se pasa a todo el sistema (con dobles).
- **G1:** G1-L + banco + G1-W + G1-Wine. **G2:** RR, SFH, PTA, SEC (audio de otros).
- **Depende de:** G3-E2. **G3:** una reunión real en el navegador.

### W-12b · Wi-Fi y Bluetooth
- **Requisitos:** RF-07 y CC-12.4 (contenido ajeno) · ADR-70. **Riesgo:** RF-05.
- **Entra:** WLAN API y WinRT `Radios`/`Bluetooth`, en `dayana-win32` o con `windows`.
- **Pruebas (seguridad):** las mismas excepciones de aprobación de CC-12.4 que en Linux.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**.
- **Depende de:** W-04. **G3:** conectar y desconectar en el PC.

### W-12c · `pdftotext` en Windows
- **Requisitos:** PN-3 (PDF de 32 KiB, CC-13.8) · ADR-70 · D-81. **Riesgo:** medio.
- **Entra:**
  - se busca `pdftotext.exe` en `%ProgramFiles%\Dayana`, por ruta absoluta;
  - se ejecuta con el ejecutor de W-07b;
  - si falta, un mensaje claro.
- **No entra:** descargarlo (lo hace W-13b).
- **Pruebas:** con un doble de `CommandRunner`: el recorte a 32 KiB y el caso de que falte.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA.
- **Depende de:** W-07b. **G3:** adjuntar un PDF.
- **Si D-81 = Poppler:** solo cambia el binario que baja W-13b.

### G3-E3 · G3 de la entrega 3, en el PC
1. Meet: transcripción de una llamada real, con captura solo de la app elegida, y la vuelta a reposo al acabar.
2. Wi-Fi y Bluetooth: listar, conectar y las aprobaciones de CC-12.4.
3. Un PDF adjunto: se extrae el texto.
4. RAM durante Meet con Whisper local; la vuelta a reposo.

---

## Final: instalador y detección común

### W-13a · Detección del SO, el escritorio y la RAM, y `[ram]` en el demonio
- **Requisitos:** CC-05 y CC-01.4 · ADR-73 · D-85 y D-88. **Riesgo:** medio.
- **Entra:**
  - una función pura `fn ram_advice(total_mb, avail_mb) -> RamAdvice { Ok, Warn4G, Confirm2G }`;
  - `[ram] total_mb` y `tope_mb = 1024` en la configuración;
  - antes de cargar Whisper local: si la memoria disponible no basta, se usa el remoto, y si no hay remoto, se dice en voz y en la isla;
  - un subcomando `dayana --detect` que da el SO, el escritorio (`XDG_CURRENT_DESKTOP`) y la RAM, y que usan `install.sh` y `install.ps1` (D-88);
  - `install.sh` lo usa para avisar.
- **Pruebas:**
  - `ram_advice` en los límites (2048 y 4096);
  - **respaldo** al remoto con poca memoria (CC-03.3).
- **G1:** G1-L + G1-W + G1-Wine; `shellcheck` si el mantenedor lo instala. **G2:** RR, SFH, PTA, **ShR** (`install.sh`).
- **Depende de:** G3-E3. **Hito:** Multi-OS.

### W-13b · `install.ps1`
- **Requisitos:** CC-05, RF-06.6 y RF-05 · ADR-66, ADR-67, ADR-68 y ADR-73 · D-84. **Riesgo:** RF-05.
- **Entra:**
  - un solo UAC;
  - copia a `%ProgramFiles%\Dayana`;
  - las ACL (la denegación del SID marcador en `%APPDATA%\Dayana` y `%LOCALAPPDATA%\Dayana`);
  - la clave Run de HKCU;
  - descargas con sha256 fijado (`piper.exe`, `onnxruntime.dll`, `pdftotext.exe` y, según R-136, `whisper-cli.exe`), y los modelos;
  - las preguntas de CC-05; las claves se escriben sin mostrarse y se cifran con DPAPI desde `dayana`, nunca desde el script;
  - el aviso de RAM con `dayana --detect`;
  - se puede repetir sin romper nada, con `-Uninstall`.
- **Pruebas:** **PSScriptAnalyzer** y Pester solo si el mantenedor los aprueba (D-89). Si no, la G3 en el PC.
- **Revisor:** no hay revisor de PowerShell. `shell-reviewer` con la aclaración de que es PowerShell, más SEC (D-89).
- **G1:** G1-L + G1-W. **G2:** SEC, ShR (PowerShell), SFH, PTA.
- **Depende de:** W-13a. **Hito:** Phase 6 · Installer.
- **G3-final:**
  - instalar en limpio;
  - repetirlo;
  - desinstalar;
  - arrancar con la sesión;
  - SmartScreen.

---

## PN-5, PN-6 y PN-7 en Linux (ADR-74)

### W-P5 · Color de acento (común y Linux)
- **Requisitos:** PN-5 (RF-06.9) y RF-06.4 (contraste de 4,5:1) · ADR-74. **Riesgo:** bajo.
- **Entra:**
  - `[ui] accent = "system" | "#RRGGBB"`;
  - `fn accent_for(bg: Rgb, accent: Rgb) -> Rgb` en `dayana-common` (WCAG AA);
  - GNOME: `accent-color` y `high-contrast`;
  - la propiedad D-Bus `Accent` (`s`), usada por GTK y por la isla.
- **Pruebas:**
  - `accent_for` cumple 4,5:1 con fondo claro y oscuro;
  - el alto contraste ignora el acento;
  - la propiedad D-Bus `Accent` aparece en la prueba del contrato;
  - `gjs` de la isla.
- **G1:** G1-L + gjs. **G2:** RR, SFH, PTA, **GSR**, TDA.
- **Depende de:** W-06a. **G3:** Linux (#15, en pausa).

### W-P6 · Icono de la carita (Linux)
- **Requisitos:** PN-6 (RF-06.10) · ADR-74. **Riesgo:** bajo.
- **Entra:**
  - `data/icons/dayana.svg` como único origen;
  - `island.js:80`: el micrófono se cambia por la carita;
  - el `.desktop` usa `dayana.svg`.
- **Pruebas:** `gjs` (el icono existe y se carga) y la prueba de la API de St.
- **G1:** G1-L + gjs. **G2:** GSR, SFH, PTA. **Depende de:** W-01b. **G3:** Linux.

### W-P7 · Icono del tipo de adjunto (común y GTK)
- **Requisitos:** PN-7 (RF-06.11) · ADR-74. **Riesgo:** bajo.
- **Entra:**
  - `fn attachment_kind(mime_or_ext: &str) -> AttachmentKind { Text, Image, Pdf, Other }` en `dayana-common`;
  - el icono simbólico de Adwaita en la burbuja de GTK;
  - el nombre accesible: «Adjunto de texto: x.txt», «Imagen: …» y «PDF: …».
- **Pruebas:** la tabla de MIME y extensiones (mayúsculas, sin extensión) y el nombre accesible.
- **G1:** G1-L. **G2:** RR, SFH, PTA, TDA. **Depende de:** W-01b. **G3:** Linux.

---

## Dudas nuevas (desde D-86)

- **D-86 · Cómo se instala para la G3 de la entrega 1.**
  - **Problema:** ADR-65 compara el exe con `%ProgramFiles%\Dayana`, y ADR-67 necesita la ACE del marcador, pero `install.ps1` va al final.
  - *Propuesta:* G3-E1 y G3-E2 con un procedimiento a mano, escrito en `docs/construccion/W-08a.md`: copiar como administrador y un `icacls` dado por la orquestadora. El mantenedor lo aprueba.
  - *Alternativa:* adelantar una parte mínima de W-13b a la entrega 1.
- **D-87 · De dónde sale el SID marcador.**
  - ADR-67 no dice cómo se genera ni dónde se guarda, y lo necesitan el instalador y el demonio.
  - *Propuesta:* un SID fijo derivado de un GUID de Dayana, como constante en `dayana-win32`.
- **D-88 · Detección común.**
  - ADR-73 dice que `install.sh` e `install.ps1` comparten la detección, pero no cómo.
  - *Propuesta:* el subcomando `dayana --detect` (W-13a).
  - *Alternativa:* duplicarlo en los dos scripts, lo que va contra la lección de «un dato en un solo sitio».
- **D-89 · Herramientas y crates nuevos que hay que aprobar:**
  - `embed-resource` (o solo `windres`);
  - PSScriptAnalyzer y Pester para `install.ps1`;
  - no hay revisor de PowerShell. *Propuesta:* `shell-reviewer` + SEC.

## Qué pasa si el mantenedor elige lo contrario

| Duda | Propuesta | Si dice que no |
|---|---|---|
| D-77 | Slint con GPL | W-06b usa la Royalty-free 2.0: otro comentario en `deny.toml` y la cita en «Acerca de» |
| D-78 | Slint y revisar WinUI en 2027 | Sin cambios ahora. Si M-RAM falla, se reabre antes de W-11a |
| D-79 | Isla solo con actividad | W-10a: isla siempre viva (ver la unidad); RF-06.2 y RF-03.4 no cambian; M-RAM se repite con la isla |
| D-80 | Job + token | W-07b con AppContainer (`rappct`, SEC) y sin la ACE del marcador en W-13b |
| D-81 | Xpdf | Poppler en W-13b (solo cambia el binario) |
| D-82 | Compilar en la VPS | Una unidad nueva de la cadena de compilación en el PC (necesita aprobación para instalar Rust) |
| D-83 | Sin firmar | Firmar en W-13b (certificado del mantenedor) |
| D-84 | `install.ps1` | MSI o winget: W-13b se rehace con otra herramienta, que hay que aprobar |
| D-85 | Tope de 1 GB, solo avisos | Si se quiere un límite duro: un *job* al demonio en W-13a (ADR-73 lo desaconseja) |

## Tabla para los issues

| ID | Título | Etiquetas | Hito | Depende de |
|---|---|---|---|---|
| W-00 | Cadena de compilación de Windows en la VPS | type: chore, priority: high, os: common | Windows | aprobación de instalación |
| W-01a | Mover lo de Linux a platform/linux (dayana) | type: chore, priority: high, os: linux | Windows | W-00 |
| W-01b | Mover lo de Linux a platform/linux (voz, ui, stt) | type: chore, priority: high, os: linux, area: voice | Windows | W-01a |
| W-02a | Costuras: write_atomic, Paths y rutas protegidas | type: feature, priority: high, os: common, area: data | Windows | W-01b |
| W-02b | Source sin AsFd | type: chore, priority: medium, os: common, area: voice | Windows | W-01b |
| W-03 | Crate dayana-win32: DPAPI, final_path y exe del cliente | type: security, priority: high, os: windows | Windows | W-01b |
| W-04 | Demonio en Windows en modo texto | type: feature, priority: high, os: windows, area: providers | Windows | W-02a, W-02b, W-03 |
| W-05 | Tubería con nombre y RNF-04 | type: security, priority: high, os: windows, area: approvals | Windows | W-04 |
| W-06a | Textos de la interfaz en dayana-common | type: chore, priority: medium, os: common, area: window | Windows | W-01b |
| W-06b | Ventana Slint mínima | type: feature, priority: high, os: windows, area: window | Windows | W-05, W-06a |
| M-RAM | Medir la RAM de Slint en el PC | type: performance, priority: high, os: windows, needs real test | Windows | W-06b |
| W-07a | Críticos y rutas protegidas de Windows | type: security, priority: high, os: windows, area: approvals | Windows | W-02a |
| W-07b | run_command con job y token restringido | type: security, priority: high, os: windows, area: tools | Windows | W-03, W-04 |
| W-08a | Papelera, open y sudo con UAC | type: security, priority: high, os: windows, area: approvals | Windows | W-06b, W-07a, W-07b |
| W-08b | Bandeja, toast e icono .ico | type: feature, priority: medium, os: windows, area: window | Windows | W-04, W-06b |
| W-09a | Audio WASAPI y bloqueo | type: feature, priority: high, os: windows, area: voice | Windows | G3-E1 |
| W-09b | Whisper y Piper como procesos | type: feature, priority: high, os: windows, area: voice | Windows | W-09a |
| W-10a | Isla de Windows | type: feature, priority: high, os: windows, area: island | Windows | W-09a, W-06b |
| W-10b | Música, volumen, energía y apagado | type: feature, priority: medium, os: windows, area: tools | Windows | W-04 |
| W-10c | Fondo, captura, procesos y wt | type: feature, priority: medium, os: windows, area: tools | Windows | W-04, W-10b |
| W-11a | Ventana: historial y notas | type: feature, priority: medium, os: windows, area: window | Windows | M-RAM, W-10a |
| W-11b | Ventana: acciones, ajustes, acento y adjuntos | type: feature, priority: medium, os: windows, area: window | Windows | W-11a, W-P5, W-P7 |
| W-12a | Meet con loopback por proceso | type: feature, priority: medium, os: windows, area: voice | Windows | G3-E2 |
| W-12b | Wi-Fi y Bluetooth | type: feature, priority: low, os: windows, area: tools | Windows | W-04 |
| W-12c | pdftotext en Windows | type: feature, priority: low, os: windows, area: tools | Windows | W-07b |
| W-13a | Detección común y tope de RAM | type: feature, priority: medium, os: common, area: installer | Multi-OS | G3-E3 |
| W-13b | install.ps1 | type: feature, priority: medium, os: windows, area: installer | Phase 6 · Installer | W-13a |
| W-P5 | Color de acento (PN-5) | type: accessibility, priority: low, os: common, area: window | Windows | W-06a |
| W-P6 | Icono de la carita (PN-6) | type: feature, priority: low, os: linux, desktop: gnome, area: island | Windows | W-01b |
| W-P7 | Icono del tipo de adjunto (PN-7) | type: accessibility, priority: low, os: common, area: window | Windows | W-01b |

---

## Apéndice · Cambios propuestos a REQUERIMIENTOS v0.40

> **Se aplican después del G0 (#4)**, con lo que decida el mantenedor en D-77 a D-89. Sobre todo D-79, de la que dependen RF-06.2, RF-03.4 y RF-06.6.

1. **RNF-01**
   - *Ahora:* funciona en Debian 13 · GNOME 48 · Wayland · i5-7300U sin GPU.
   - *Nuevo:* «Multi-SO, por este orden: **Windows 11** (referencia: LTSC 2024, i5-7300U, 16 GB, sin GPU dedicada) → **Linux** con GNOME 48 en Wayland (después KDE Plasma, Hyprland, XFCE y Cinnamon) → **macOS**. El núcleo es común; lo propio de cada SO va en `platform/<so>` (ADR-62)».
2. **CC-01.1**
   - *Ahora:* la isla en JavaScript porque GNOME lo exige.
   - *Nuevo:* añadir «En Windows, la isla y la ventana son Slint, en Rust (ADR-63)».
3. **CC-01.2**
   - *Ahora:* en reposo, la captura, el VAD y el detector.
   - *Nuevo:* añadir «En Windows, la captura es WASAPI dentro del proceso, sin `pw-record`, y en reposo no existe ningún proceso de isla (si se aprueba D-79)».
4. **CC-01.3**, tabla:
   - añadir la fila «Isla (Windows) | Con actividad: "Dayana", una aprobación o Meet | 10 s después de volver a reposo»;
   - añadir «En Windows, Whisper y Piper son siempre procesos hijo».
5. **CC-01.5**
   - *Ahora:* se mide en el equipo del usuario.
   - *Nuevo:* añadir «En Windows se mide por entrega (G3-E1, E2 y E3) y antes de portar todas las vistas (M-RAM): reposo ≥ 30 s, conversación y vuelta a reposo».
6. **CC-03.5**
   - *Ahora:* configuración en `~/.config/dayana`; las API keys en un archivo legible solo por el usuario.
   - *Nuevo:* añadir «En Windows: `%APPDATA%\Dayana`, con las claves en `secrets.bin` cifrado con DPAPI y una DACL solo del usuario y SYSTEM (ADR-68)».
7. **CC-05**
   - *Ahora:* un script `.sh` con preguntas que lo instala todo.
   - *Nuevo:* «Un instalador por SO con la misma detección común (`dayana --detect`: SO, escritorio y RAM):
     - `install.sh` (Linux);
     - **`install.ps1`** (Windows): un solo UAC, `%ProgramFiles%\Dayana`, las ACL, la clave Run de HKCU y descargas con sha256 fijado.

     **Tope de RAM:** se guarda `[ram] tope_mb = 1024`; por debajo de 4 GB físicos, aviso y Whisper remoto propuesto; por debajo de 2 GB, se pide confirmación. No hay límite duro en marcha: antes de cargar Whisper local se comprueba la memoria disponible (ADR-73)». Se quita «Rust actualizado» en Windows (D-82).
8. **RF-05.5**
   - *Ahora:* `sudo` siempre con su ventana, comando exacto y qué hace.
   - *Nuevo:* añadir «En Windows, el equivalente es la elevación: primero la ventana de Dayana (`--sudo`) y, tras aprobar, **UAC** (`ShellExecuteExW runas`). La contraseña o el consentimiento los gestiona Windows y nunca pasan por Dayana ni por el modelo (ADR-66)».
9. **RF-06.2** *(pendiente de D-79)*
   - *Ahora:* isla siempre visible cuando la ventana no está en uso.
   - *Nuevo:* añadir «En Windows, la isla aparece **cuando hay actividad** (al oír "Dayana", con una aprobación o con Meet) y desaparece 10 s después de volver a reposo. En reposo, el icono de la bandeja indica que Dayana escucha».
10. **RF-03.4**, que se cae si se aprueba D-79
    - *Ahora:* la isla muestra en todo momento si Dayana escucha.
    - *Nuevo:* añadir «En Windows, en reposo, lo indica el icono de la bandeja».
11. **RF-06.6**
    - *Ahora:* arranca al iniciar sesión, la isla aparece y escucha.
    - *Nuevo:* añadir «En Windows, por la clave Run de HKCU; aparece el icono de la bandeja (D-79)».
12. **RF-06.9 (nuevo, PN-5) · Color de acento:** «`[ui] accent = "system" | "#RRGGBB"`. Por defecto, `#A78BFA` en Linux y `system` en Windows. El contraste se ajusta a 4,5:1 o más. Con el alto contraste del sistema se usan los colores del sistema».
13. **RF-06.10 (nuevo, PN-6) · Icono:** «La carita de Dayana (`data/icons/dayana.svg`) es el icono de la app, de la isla de Linux y de la bandeja de Windows; ya no el micrófono».
14. **RF-06.11 (nuevo, PN-7) · Icono del adjunto:** «La burbuja del adjunto muestra un icono por tipo (texto, imagen, PDF u otro) y un nombre accesible ("PDF: x.pdf")».
15. **RNF-04**
    - *Ahora:* nada crítico se ejecuta sin aprobación.
    - *Nuevo:* añadir «…y solo los procesos de Dayana pueden pedirlo o aprobarlo. Linux: D-Bus con la comprobación de `/proc/<pid>/exe` y el anclaje a la isla (ADR-28). Windows: la tubería con nombre `\\.\pipe\dayana-<SID>` con una DACL del usuario y SYSTEM, la ruta del exe en `%ProgramFiles%` y el rol según si el demonio lanzó el proceso (ADR-65)».
16. **CC-02**
    - *Ahora:* fases 1-5 para Linux.
    - *Nuevo:* añadir «**Fase W (Windows):** entrega 1 (texto, aprobaciones, ventana, `run_command`, UAC y bandeja) → entrega 2 (voz e isla) → entrega 3 (Meet, Wi-Fi, Bluetooth y `pdftotext`) → instalador. Plan: `docs/planes/fase-W.md`».
17. **Historial, nueva fila:** `| 0.40 | 2026-12-0X | **Multi-SO, Windows primero** (ADR-62 a 75): plataforma Windows en RNF-01; CC-05 con install.ps1, detección común y tope de RAM de 1 GB; RF-05.5 con UAC; RF-06.2, RF-03.4 y RF-06.6 con la isla bajo demanda y la bandeja en Windows (D-79); CC-01 y CC-03.5 para Windows; RNF-04 con la tubería con nombre; PN-5, PN-6 y PN-7 pasan a RF-06.9, RF-06.10 y RF-06.11 |`
