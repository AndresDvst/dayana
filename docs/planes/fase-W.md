# Fase W: versión de Windows (plan)

> **Estado:** **aprobado en el G0 (2026-12-04)**, con las decisiones de «Dudas: resueltas en el G0». Cambios respecto a la propuesta: **D-79 = no** (la isla siempre visible, también en Windows), **D-86 = adelantar el instalador** (W-08c), **PN-8** (posición de la isla, ADR-76: W-10a y W-P8) y **D-90 = sí**.
> **Issue:** #3 (W-PLAN). **Base:** `docs/arquitectura-windows.md` (ADR-62 a ADR-76, R-132 a R-154, D-77 a D-85 y D-90 a D-94; ronda de seguridad del 2026-12-04), `docs/planes/version-windows.md` §5-§6, CLAUDE.md §4, §7 y §13.
> **Numeración:** en el documento de arquitectura, «Linux no cambia» es **ADR-71** y Slint es **ADR-63**. Aquí se citan con los números del documento. Las marcas `[planner]` de la arquitectura están todas pasadas a los criterios de su unidad.
> **Modo ponytail:** el plan más pequeño que cumple los RF. **Descartado (una línea):** macOS, los escritorios de Linux distintos de GNOME, MSI y winget, AppContainer (D-80), WinUI 3 (D-78) y la firma de código (D-83).
> **Cifras:** todas las de RAM de Windows son estimaciones de la arquitectura. Aquí no se da ninguna medida nueva.

---

## 0. Antes de empezar

### 0.1 Abreviaturas

**Comandos de la G1:**
- **G1-L** (G1 completa de Linux, ADR-71): `cargo fmt --all -- --check` · `cargo clippy --all-targets --all-features -- -D warnings` · `cargo test --workspace` (con el **mismo número de pruebas que antes o más**) · `cargo deny check` · `grep -rn "allow(unsafe_code)" crates` (solo las excepciones de ADR-22, las pruebas con `set_var` y, desde W-03, `crates/dayana-win32/src/lib.rs`).
  - **+banco:** `cargo test -p dayana-voice --features bench`, si la unidad toca `dayana-voice`.
  - **+gjs:** `( for t in tests/*.test.js; do gjs -m "$t" || exit 1; done )` desde `extension/dayana@andresdvst.github.io/`, comprobando que sale una línea «todo bien» por cada archivo `tests/*.test.js` (seis desde W-P5) (con `gjs -m tests/*.test.js` solo corre el primero), si toca `dayana-ui` o `extension/`.
- **G1-W:**
  - `cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu --target-dir target/win -- -D warnings`;
  - `cargo build --target x86_64-pc-windows-gnu --target-dir target/win -p dayana` (más `-p dayana-win-ui` desde W-06b);
  - **desde W-04**, `x86_64-w64-mingw32-objdump -p <cada exe> | grep "DLL Name"` no muestra `libgcc_s_seh-1.dll`, `libwinpthread-1.dll` ni `libstdc++-6.dll` (M3).
- **G1-Wine:** `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine cargo test --target x86_64-pc-windows-gnu --target-dir target/win -p <crates de la unidad> --lib`. **Solo valida la lógica y el protocolo, nunca la seguridad** (ADR-75, M4). Las DACL efectivas, los tokens, el *job*, DPAPI, UAC y la comprobación mutua de la tubería se prueban **en el PC** con su criterio escrito (§17 de la arquitectura y las G3 de este plan).
- **G1-M:** en las unidades que mueven código, `git diff -M --stat main...` y `git diff -M main... -- '*tests*'`. Las pruebas de Linux solo pueden cambiar sus líneas `use`.
- Todos los `cargo` llevan `CARGO_BUILD_JOBS=3` (y `nice -n 10` en las compilaciones), y antes se mira `free -g`.

**Revisores:**
- **RR** `rust-reviewer` · **SFH** `silent-failure-hunter` · **PTA** `pr-test-analyzer` · **SEC** `security-reviewer`.
- **TDA** `type-design-analyzer` · **GSR** `gnome-shell-reviewer` · **ShR** `shell-reviewer`.
- Siempre: RR, SFH y PTA. Todo cambio en `dayana-win32` lleva RR y SEC (ADR-72).
- **PowerShell (D-89):** ShR, con la nota de que es PowerShell, más SEC. Sin PSScriptAnalyzer ni Pester: la G3 se hace en el PC.

**Fallo cerrado (ADR-67 y ADR-72, regla 6):** toda función de seguridad devuelve `Err` ante cualquier fallo, y quien la llama **no ejecuta** la acción y lo registra. Afecta a token, *job*, DACL, escritorio, comprobación de la tubería, DPAPI y ACL de los binarios. Cada una lleva **pruebas del camino de fallo** (un doble que falla en cada paso → no se ejecuta y queda registrado).

**Flujo por unidad (CLAUDE.md §7):** `code-explorer` (si toca código existente) → `tdd-guide` → `gan-generator` → G1 → G2 → G3 → `doc-updater` (`docs/construccion/W-xx.md`). Cada unidad es un issue (§13) con el hito «Windows», salvo W-13a y W-13b.

### 0.2 Cambios respecto al orden de §18 de la arquitectura

| §18 | Aquí | Por qué |
|---|---|---|
| W-01 | W-01a (`dayana`) → W-01b (`dayana-voice`, `dayana-ui`, `dayana-stt`) | Cada mitad cabe en una revisión de `git diff -M` |
| W-02 | W-02a (`write_atomic` + `Paths` + `protected_roots`) ∥ W-02b (`Source` sin `AsFd`) | Crates distintos: pueden ir en paralelo |
| W-06 | W-06a (`ui_text` común, también en Linux) → W-06b (ventana Slint mínima) → **M-RAM** | Mide R-138 antes de portar el resto |
| W-07 | **W-07s (pico de la barrera en el PC)** → W-07a (política pura: lista negra, rutas y normalización) ∥ W-07b (token, *job*, escritorio y DACL de proceso) | R-135: la barrera se prueba **antes** de construir encima |
| W-08 | W-08a (`--shell-op`: papelera y `open`; UAC) ∥ W-08b (bandeja, *toast* e icono .ico) ∥ **W-08c (`install.ps1` básico)** | RF-05 por un lado y la interfaz por otro. W-08c: D-86 = adelantar el instalador |
| W-10 | W-10a (isla siempre visible + PN-8 en Windows) ∥ W-10b (música, volumen, energía y apagado) ∥ W-10c (fondo, captura, procesos y `wt`) | Más de 600 líneas juntas. Si W-10a pasa de ~600, PN-8 sale a W-10d |
| W-11 | W-11a (historial y notas) → W-11b (acciones, ajustes, PN-5, PN-7 y el selector de PN-8 en Windows) | Portar las vistas, partido |
| W-12 | W-12a (Meet) ∥ W-12b (Wi-Fi y Bluetooth) ∥ W-12c (`pdftotext`) | Independientes |
| W-13 | W-13a (detección común y `[ram]` en el demonio) → W-13b (`install.ps1` completo) | Rust y PowerShell, con revisores distintos |
| — | **W-P5, W-P6, W-P7 y W-P8** en Linux (ADR-74 y ADR-76) | Unidades propias |

### 0.3 Grafo de dependencias

```
W-00 ─► W-01a ─► W-01b ─┬─► W-02a ─┬─► W-04 ─► W-05 ─► W-06b ─► M-RAM ─┐
                        ├─► W-02b ─┤        └──► W-08c ────────────────┤
                        ├─► W-03 ──┼─► W-07s ═(PC: pasa)═► W-07b ──┐   │
                        │          └──────────────────► (W-04)     │   │
                        ├─► W-06a ──────────────────► (W-06b)      │   │
                        ├─► W-07a ─────────────────────────────────┤   │
                        ├─► W-P8 ─► W-P5 · W-P6 · W-P7             ▼   ▼
                        │                  W-08a, W-08b (tras W-06b y W-07a/b) ─► G3-E1
G3-E1 ─► W-09a ─► W-09b ─► W-10a (+W-P8) ┬─► W-11a ─► W-11b ─► G3-E2
                 W-10b ∥ W-10c ──────────┘ (W-10b/c, tras W-04)
G3-E2 ─► W-12a ∥ W-12b ∥ W-12c ─► G3-E3 ─► W-13a ─► W-13b ─► G3-final
```

- **W-01a y W-01b van solas:** ninguna otra unidad de código a la vez.
- **W-07s es una puerta.** El mantenedor lo prueba en el PC en cuanto se fusiona W-03, en paralelo con W-04, con la ACE del marcador puesta a mano en una carpeta de prueba. **Si falla, se paran W-07b, W-09b y W-12c** y se escala (R-135: se ajusta la lista de SID, **nunca se quita la restricción**).
- **W-08c tiene que estar en `main` antes de G3-E1:** con él se instala para la prueba.
- W-P5 necesita W-06a y choca con W-11b, que lo usa en Windows. W-P7 va antes de W-11b. **W-P8 va antes que W-P5** (orquestadora, 2026-12-04: así W-10a no espera al acento), porque los dos tocan el objeto D-Bus, la extensión y los Ajustes de GTK. W-10a usa `island_origin` de W-P8.

### 0.4 Carriles (2 empleadas, hasta 3 unidades cada una y 2 `cargo` por sesión como mucho, 1 si la carga de la VPS pasa de ~10)

| Tramo | Empleada A | Empleada B |
|---|---|---|
| 1 | W-00 → W-01a → W-01b (solas) | — (espera) |
| 2 | W-02a → W-04 → W-05 | W-02b · W-03 → **W-07s** (+ prueba del PC) · W-06a |
| 3 | W-06b → M-RAM → W-08b · **W-08c** | W-07a · W-07b (si W-07s pasa) → W-08a |
| 3' | — | W-P8 → W-P5 · W-P6 · W-P7 (Linux; usan `gjs`, que no compila) |
| 4 (E2) | W-09a → W-09b → W-10a | W-10b · W-10c |
| 5 | W-11a → W-11b | W-12a · W-12b · W-12c (tras G3-E2) |
| 6 | W-13a → W-13b | — |

**Archivos que no pueden coincidir en paralelo:**
- W-02a y W-03 tocan `Cargo.toml` del workspace: el segundo que se fusione resuelve.
- **`dayana-win32` lo tocan W-03, W-07s, W-04 (DACL al crear), W-05 (BCrypt), W-06b (*hook*) y W-07b (token).** Cada unidad añade su propio módulo (`dpapi.rs`, `barrier.rs`, `pipe.rs`, `input.rs`…). En `lib.rs` solo se añaden líneas `mod`, y se fusionan en serie.
- W-07a y W-07b no comparten archivos: política frente a ejecutor.
- W-10b y W-10c tocan `tools/mod.rs` (el registro): se fusionan en serie.
- W-P8 y W-P5 tocan el objeto D-Bus, `extension/` y los Ajustes de GTK: en serie, primero W-P8.

---

## Entrega 1: texto, aprobaciones, ventana, `run_command`, UAC y bandeja

### W-00 · Cadena de compilación de Windows
- **Requisitos:** CC-03.4 · ADR-75 y ADR-71 · M3 y M12. **Riesgo:** bajo.
- **Previo (hecho):** en la VPS ya están instalados el objetivo gnu, mingw-w64 (GCC 14) y Wine 10.0.
- **Entra:**
  - `.cargo/config.toml` con `[target.x86_64-pc-windows-gnu]`, `linker = "x86_64-w64-mingw32-gcc"` y `rustflags = ["-C","target-feature=+crt-static","-C","link-arg=-static-libgcc"]`;
  - **`deny.toml` (M12):**
    - `[graph] targets = ["x86_64-unknown-linux-gnu","x86_64-pc-windows-gnu"]`;
    - `[advisories] yanked = "deny"`;
    - `[sources] unknown-registry = "deny"` y `unknown-git = "deny"`;
    - `[bans] wildcards = "deny"`;
    - **ninguna GPL** en el `allow` global (la excepción de Slint va en W-06b);
  - `target/win` ya cubierto por `target/` en `.gitignore` (se comprueba);
  - una línea base de G1-W en `docs/construccion/W-00.md`: se registra cuántos errores hay, aún sin pasar.
- **No entra:** ningún cambio en `.rs`.
- **Pruebas:** ninguna nueva (no hay lógica).
- **Aceptación:**
  - `x86_64-w64-mingw32-gcc --version`, `wine --version` (en Debian 13, el paquete `wine64` instala la orden `wine`) y `rustup target list --installed` muestran lo instalado;
  - `cargo deny check` en verde con las reglas nuevas. Si `wildcards` o `sources` rompen alguna dependencia actual, se para y se informa: no se relaja la regla;
  - G1-L en verde, sin cambios;
  - la línea base de G1-W queda registrada. La comprobación con `objdump` se registra como pendiente hasta que exista un exe (W-04).
- **G1:** G1-L; G1-W solo se registra.
- **G2:** RR, SEC (`deny.toml`). **Depende de:** —. **G3:** —.

### W-01a · Mover sin cambiar lo solo de Linux en `dayana`
- **Requisitos:** ADR-62 y ADR-71 · R-142. **Riesgo:** medio.
- **Entra:**
  - mover a `crates/dayana/src/platform/linux/`: `dbus.rs`, `procfs.rs`, `reaper.rs`, `barrier.rs`, `policy/caller.rs` (sin `classify` ni la tabla de permisos por método, `Method`, `allowed` y `approver`, que se quedan comunes), `tools/{system,net,desktop,media,claude_code}` y `alerts/battery`;
  - `platform/linux/desktop/gnome/`: `gsettings`, el portal y `gnome-terminal`;
  - `#[cfg(target_os="linux")]` en cada `mod`;
  - las dependencias `rustix`, `zbus` y `landlock` en `[target.'cfg(target_os="linux")'.dependencies]`;
  - `compile_error!` para cualquier SO que no sea Linux ni Windows.
  - **`voice/` del crate `dayana`** (orquestadora, 2026-12-04, a partir del análisis de E3): a `platform/linux` van **solo** `Recorder` (`pw-record`, en `voice/capture/record.rs`) y `voice/lock.rs`. **Se quedan comunes** el trait `Source`, `FrameReader` (`frames.rs`), el bucle del detector (`thread.rs`) y `watchdog.rs`; si no compilan sin el `poll` de `rustix`, ese `use` queda tras `cfg(unix)` hasta W-02b. Un reexport en `voice::capture` conserva las rutas de `meet/*`, `voice/start.rs` y las pruebas.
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
- **Desvío aceptado (E1, 2026-12-04):** no se crea `platform/linux/desktop/gnome/`. `gsettings`, el portal y `gnome-terminal` están dentro de `tools/desktop.rs`, `desktop/screenshot.rs` y `claude_code.rs`, y separarlos rompería el 90 % de similitud. El `poll` de `thread.rs` va tras `cfg(target_os = "linux")`, porque `rustix` es dependencia solo de Linux.

### W-01b · Mover sin cambiar en `dayana-voice`, `dayana-ui` y `dayana-stt`
- **Requisitos:** ADR-62 y ADR-71. **Riesgo:** medio.
- **Entra:**
  - `dayana-ui` (GTK) entero tras `cfg(target_os="linux")`: `gtk4` y `libadwaita` como dependencias de Linux, y un `main` vacío con un mensaje en los demás SO;
  - `dayana-stt`: solo el `cfg` de lo que dependa de Linux, si hay algo.
- **No entra:** el trait `Source` (W-02b).
- **Pruebas:** las existentes, más el banco.
- **Aceptación:**
  - G1-M;
  - el mismo número de pruebas, incluidas las del banco (227 hasta W-06b; 225 desde W-06b, que llevó `sha256` a `dayana-common`);
  - `gjs` en verde.
- **G1:** G1-L + banco + gjs + G1-M. **G2:** RR, SFH, PTA. **Depende de:** W-01a. **G3:** —. **Va sola.**
- **Ajuste (E1, 2026-12-04):** `dayana-stt` no se toca: todo es de Linux, y su lado de Windows lo hace W-09b. En `dayana-ui` se pone el `cfg` sin mover archivos, porque la isla lee sus rutas.

### W-02a · Costuras de archivos y rutas
- **Requisitos:** CC-03.5 y RF-05 (rutas sensibles) · ADR-68 y ADR-62. **Riesgo:** medio (secretos).
- **Entra:**
  - `write_atomic(path, bytes, FileAccess)` con `enum FileAccess { Private, Normal }`. En Linux, `Private` es 0600. **Se actualizan todas las llamadas**;
  - `Paths::resolve(os_map) -> Paths`: función pura con el mapa de Linux y el de Windows (tabla de ADR-68: `config.toml` en `RoamingAppData\Dayana`; `secrets.bin`, `dayana.db`, los registros y los modelos en `LocalAppData\Dayana`). Recibe las carpetas conocidas ya resueltas, **nunca variables de entorno** (A8);
  - `fn protected_roots(&Paths) -> Vec<PathBuf>`, que en Linux hoy da lo mismo que `policy/paths.rs` y `blacklist`.
- **No entra:**
  - el `write_atomic` de Windows (W-04);
  - las rutas protegidas de Windows (W-07a).
- **Pruebas (primero):**
  - regresión del modo 0600 de `Private`;
  - `Paths::resolve` con los dos mapas (pura, también en Wine): `secrets.bin` cae en `LocalAppData` y no en `RoamingAppData`;
  - `protected_roots` de Linux igual a la lista anterior (prueba de seguridad de CC-03.3).
- **Ronda 2 de seguridad (orquestadora, 2026-12-04)** · N1: el mapa de `Paths` de Windows incluye `LocalAppData\Dayana-models` (modelos) y `LocalAppData\Dayana-tmp` (entradas temporales de los hijos), las dos **fuera** de `LocalAppData\Dayana`. En Linux, los modelos siguen donde están.
- **Aceptación:** el comportamiento de Linux es idéntico.
- **G1:** G1-L + G1-W (la parte que ya compile).
- **G2:** RR, SFH, PTA, **SEC** (secretos y configuración), **TDA** (`FileAccess` y `Paths`).
- **Depende de:** W-01b. **G3:** —.
- **Desvío aceptado (E1 y TDA, 2026-12-04):** en vez de `Paths::resolve(os_map)` hay dos funciones puras: `resolve` conserva su firma en Linux y se añade `Paths::resolve_windows(home, roaming, local)`. `FileAccess { Private, Normal }` sustituye al `u32` de `write_atomic` y `copy_atomic`. El `u32` interno de `replace()` queda para W-04a.

### W-02b · `Source` sin `AsFd`
- **Requisitos:** ADR-62 · CC-01. **Riesgo:** bajo.
- **Entra:** se quita `AsFd` del límite del trait `Source`. La implementación de Linux lo sigue exigiendo por dentro.
- **Pruebas:** un doble de `Source` sin descriptor de archivo que pasa por el bucle del detector.
- **Aceptación:** banco con todas sus pruebas (225 desde W-06b); RSS en reposo sin cambios.
- **G1:** G1-L + banco. **G2:** RR, SFH, PTA, TDA. **Depende de:** W-01b. **G3:** —.
- **También el `poll` de `meet/capture.rs`** (líneas 270-278 en `main` el 2026-12-04): espera sobre el fd de un `Source`, como `voice/capture/thread.rs`. Sale con el mismo cambio (E3, 2026-12-04).


### W-03 · Crate `dayana-win32`: reglas de `unsafe`, DPAPI, `final_path`, DACL al crear y `MARKER_SID`
- **Requisitos:** RNF-04 y CC-03.5 · ADR-72, ADR-65, ADR-67 y ADR-68 · R-149 y R-150. **Riesgo:** alto.
- **Entra:**
  - crate nuevo `crates/dayana-win32`, vacío fuera de Windows;
  - en `lib.rs`: `#![allow(unsafe_code)]` y `#![deny(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks, clippy::multiple_unsafe_ops_per_block)]`;
  - **ninguna `pub unsafe fn`**;
  - `windows`/`windows-sys` con las *features* **listadas una a una** y la versión fijada en `Cargo.lock` (R-149). Pasa por SEC y `cargo deny`;
  - `pub const MARKER_SID: &str` (resuelve D-87, ADR-67);
  - funciones seguras:
    - `fn dpapi_protect(&[u8]) -> io::Result<Vec<u8>>` y `fn dpapi_unprotect(&[u8]) -> io::Result<Vec<u8>>`, con `CRYPTPROTECT_UI_FORBIDDEN` y la entropía fija (B1);
    - `fn final_path(&Path) -> io::Result<PathBuf>`;
    - `fn create_private_file(dir: &Path) -> io::Result<(File, PathBuf)>`: `.tmp` con nombre aleatorio, `CREATE_NEW` y la DACL `D:P(D;;FA;;;<marcador>)(A;;FA;;;<usuario>)(A;;FA;;;SY)(A;;;;;OW)` (`FA`, no `GA`, y OWNER RIGHTS sin derechos: W-03, SEC) en `SECURITY_ATTRIBUTES` al crear, **nunca después** (C1, R-150). La ACE `D` del marcador incluye `DELETE`, `FILE_DELETE_CHILD`, `WRITE_DAC` y `WRITE_OWNER`;
    - `fn current_user_sid() -> io::Result<String>`, sacado de `GetTokenInformation(TokenUser)`, nunca del entorno;
    - `fn pipe_client_exe(&NamedPipeServer) -> io::Result<(OwnedHandle, PathBuf)>`;
  - cada bloque `unsafe` con su comentario `// SAFETY:`; los *handles* en `OwnedHandle`;
  - **en la frontera:** se rechazan las cadenas con NUL interiores y las longitudes que no quepan en `u32`.
- **No entra:** el *job*, el token y UAC (W-07s, W-07b y W-08a); las ventanas.
- **Pruebas:**
  - **del camino de fallo de cada función:** NUL interior → `Err`; longitud de más de `u32` → `Err`; DPAPI con datos corruptos → `Err`, nunca bytes vacíos;
  - en Wine: DPAPI ida y vuelta (si Wine no lo soporta, `#[ignore]` con el motivo y comprobación en el PC);
  - `final_path` con una unión de carpetas;
  - `create_private_file`: dos llamadas no chocan, y si el archivo existe, `CREATE_NEW` falla;
  - la cadena SDDL generada es exactamente la esperada (se compara como texto en Wine);
  - `MARKER_SID` es un SID válido (`ConvertStringSidToSidW`).
- **Aceptación:**
  - G1-W en verde para `dayana-win32`;
  - `grep -n "pub unsafe fn" crates/dayana-win32` sale vacío;
  - `grep allow(unsafe_code)` solo añade `crates/dayana-win32/src/lib.rs`.
- **G1:** G1-L + G1-W + G1-Wine (`-p dayana-win32`). **G2:** RR, SFH, PTA, **SEC**, TDA.
- **Depende de:** W-01b. **G3:** la DACL efectiva y DPAPI real, en W-07s y G3-E1.

### W-07s · Pico de la barrera, probado en el PC (R-135; puerta de W-07b)
- **Requisitos:** RF-05 y RNF-04 · ADR-67 · R-135 y R-150. **Riesgo:** RF-05 (G2 completa).
- **Por qué va aquí:** el resto de la barrera (W-07b, W-09b y W-12c) se apoya en ella. Se prueba lo mínimo **antes de construir nada encima**, justo después de W-03, mientras se hace W-04. No espera a W-08c: la ACE se pone a mano en una carpeta de prueba.
- **Entra:**
  - en `dayana-win32`, el núcleo mínimo de `fn restricted_spawn(exe: &Path, args: &[OsString]) -> io::Result<RestrictedChild>`:
    - `CreateRestrictedToken` con `DISABLE_MAX_PRIVILEGE` y la lista de **7 SID**: el usuario, `TokenLogonSid`, Everyone, BUILTIN\Users, Authenticated Users, RESTRICTED y `MARKER_SID`;
    - *job* con `KILL_ON_JOB_CLOSE` y sin `BREAKAWAY_OK`;
    - `CREATE_SUSPENDED` → asignar al *job* → reanudar;
    - **fallo cerrado** en cada paso;
  - un ejemplo `crates/dayana-win32/examples/barrier_probe.rs`:
    1. crea un archivo de prueba con `create_private_file` en una carpeta de prueba;
    2. lanza con la barrera `cmd.exe` (ruta de `GetSystemDirectoryW`): `/d /c type <archivo>`, `/d /c dir %USERPROFILE%`, `git status` y `winget list`;
    3. imprime el código de salida de cada uno.
- **No entra:**
  - escritorio privado, límites de interfaz del *job*, DACL de proceso, `HANDLE_LIST` y entorno mínimo (W-07b);
  - la integración con `CommandRunner`.
- **Pruebas:**
  - del camino de fallo: un doble que falla al crear el token, el *job* o la asignación → no se lanza nada y se devuelve `Err`;
  - la lista de SID tiene exactamente esos 7.
- **Aceptación en el PC** (el mantenedor ejecuta `barrier_probe.exe`, con la ACE `(D;OICI;FA;;;<MARKER_SID>)` puesta a mano con `icacls` en la carpeta de prueba; el procedimiento va en `docs/construccion/W-07s.md`):
  - `type` del archivo privado → `ACCESS_DENIED`; borrarlo y cambiarle la DACL → `ACCESS_DENIED`;
  - `dir %USERPROFILE%`, `git status` y `winget list` → funcionan.
- **Si falla:** **se paran W-07b, W-09b y W-12c**, y se escala. Se ajusta la lista de SID; nunca se quita la restricción (ADR-67).
- **G1:** G1-L + G1-W. **G2:** RR, SFH, PTA, **SEC**.
- **Depende de:** W-03. **G3:** la prueba del PC de arriba (es la puerta).
- **Prueba en el PC (SEC, 2026-12-04):** por SSH puede no valer como puerta. El token de sshd puede no tener `TokenLogonSid`, el proceso ya va dentro de un *job* de sshd y no es la sesión interactiva. Por SSH es orientativa. Si falla por esas causas, se repite en la sesión interactiva de Andrés: o la lanza él en su PowerShell, o la orquestadora la lanza en esa sesión con una tarea programada `/IT`, que se borra después.

### W-04a · `dayana-common` compila en Windows
> **W-04 se divide en W-04a, W-04b y W-04c** (orquestadora, 2026-12-04, a partir del análisis de E1 en el #31): tal como estaba, «`cargo build -p dayana` en verde» quedaba muy lejos. Donde el plan dice «depende de W-04», se entiende **W-04c**.
- **Requisitos:** CC-03.5 y RF-08.3 · ADR-68, ADR-72 y M2. **Riesgo:** alto (secretos y archivos privados).
- **Entra:**
  - `proc` tras `cfg(unix)`;
  - `Db` en Windows: sin `.mode(0o600)` ni `PermissionsExt`; un archivo normal y sin enlace, en la carpeta con la ACE del marcador (ADR-67);
  - `write_atomic` y `copy_atomic` de Windows: `create_private_file` + `FlushFileBuffers` + `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)`, con `dir_synced = true` (en Windows no se sincroniza la carpeta con `File::open(dir)`);
  - `Secrets` con una costura para DPAPI y `secrets.bin`; `check_mode` solo en unix;
  - **en `dayana-win32` (ADR-72),** lo que falte: `SHGetKnownFolderPath`, `GetModuleFileNameW`, `SetDefaultDllDirectories`/`SetDllDirectoryW`, leer la ACL (D-95), `MoveFileExW` y `FlushFileBuffers`, y una forma de crear con DACL un archivo de **nombre fijo** (`dayana.db`, `secrets.bin`).
- **Pruebas:**
  - `Secrets` con un doble de DPAPI: los bytes nunca llegan en claro al registro, y un DPAPI que falla da `Err`, no claves vacías;
  - `write_atomic`: si falla el `MoveFileExW`, el archivo anterior queda intacto;
  - las pruebas de `dayana-common` pasan en Wine.
- **G1:** G1-L + G1-W + G1-Wine (`-p dayana-common`). **G2:** RR, SFH, PTA, **SEC**. **Depende de:** W-02a y W-03. **G3:** DPAPI en el PC (G3-E1).
- **Ajuste (E1, aceptado por la orquestadora, 2026-12-04):** en W-04a entra solo lo de `dayana-win32` que usa `dayana-common`:
  - `create_private_file_named(dir, name)` pasa a `pub` (el archivo de nombre fijo con DACL, para `dayana.db`);
  - `replace_file` con `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)`;
  - `FlushFileBuffers` es `File::sync_all`, sin `unsafe`.

  `SHGetKnownFolderPath`, `SetDefaultDllDirectories`/`SetDllDirectoryW` y la lectura de la ACL (D-95) pasan a **W-04c**. La carpeta de binarios sale de `std::env::current_exe()`, que por dentro usa `GetModuleFileNameW`.
- **`Secrets`:** la costura es un códec `protect`/`unprotect` en todas las plataformas: identidad en Linux (`secrets.toml` no cambia) y DPAPI en Windows. Así las pruebas del doble («un DPAPI que falla da `Err`» y «los bytes no salen en claro») corren también en la G1 de Linux.

### W-04b · `dayana` compila en Windows
- **Requisitos:** ADR-62 y ADR-71. **Riesgo:** medio.
- **Entra:**
  - lo que es solo de Linux y sigue fuera de `platform/linux` (`voice`, `meet`, `tools/fs`, `tools/process`, `tools/command`, `exec`, `calendar_login`, `alerts/{tick,unread}`, `voices`…) pasa tras `cfg(target_os = "linux")`, con *stubs* que **fallan cerrado** donde el código común los llama;
  - los validadores puros que W-01a movió (`claude_code::resolve`, `is_folder_name`, `desktop::normalize_url`, `media::clean_field`…) vuelven a código común;
  - `policy/caller.rs` sin `crate::reaper` fuera de `cfg`;
  - **`dayana-voice` pasa a dependencia solo de Linux** hasta W-09a (decisión de la orquestadora, 2026-12-04);
  - `tests/common` dividido en una parte común y otra de Linux (`UnixStream`, `/proc`).
- **No entra:** cambiar la lógica en Linux.
- **Aceptación:** `cargo build --target x86_64-pc-windows-gnu -p dayana` en verde; G1-L sin cambios en el número de pruebas; la prueba común de `classify` (de W-01a) pasa en Wine.
- **G1:** G1-L + G1-W. **G2:** RR, SFH, PTA. **Depende de:** W-04a y W-02b. **G3:** —.

### W-04c · El demonio de Windows en modo texto
- **Decisión (orquestadora, 2026-12-04):** en W-04c **lo crítico se deniega siempre** (fallo cerrado). No se aprueba por stdin, porque RF-05 exige la ventana de Dayana; la aprobación llega con W-05 y W-06b.

- **Requisitos:** RF-01 (3 proveedores y respaldo), CC-03.5 y RF-08.3 · ADR-62, ADR-68, ADR-71 y ADR-75 · R-141. **Riesgo:** alto (secretos).
- **Entra:**
  - `platform/windows` en `dayana`;
  - **al principio de cada `main`:** `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_APPLICATION_DIR)` y `SetDllDirectoryW("")` (M3);
  - **justo después, sin token elevado** (orquestadora, 2026-12-04; paridad con `refuse_root`): si `GetTokenInformation(TokenElevation)` dice que el proceso está elevado, o no se puede leer, el demonio no arranca. Sale con 2 y el mensaje «Dayana no se ejecuta como administrador.». Se prueba con un doble del token;
  - las carpetas conocidas **solo con `SHGetKnownFolderPath`** (`RoamingAppData`, `LocalAppData` y `Documents`), sin variables de entorno (A8);
  - **la carpeta de binarios** sale de `GetModuleFileNameW`. Al arrancar se comprueba que su ACL no da escritura a quien no sea administrador; **si la da, fallo cerrado**: el demonio no arranca, lo registra y la bandeja avisa (D-95);
  - `Secrets::load` con el DPAPI real sobre `LocalAppData\Dayana\secrets.bin` (B1), usando la costura de W-04a;
  - el demonio arranca sin voz ni IPC, con un modo nuevo **`dayana --text`** (stdin/stdout) sobre `daemon::enqueue`/`run_worker`; las herramientas de solo lectura funcionan y lo crítico se deniega.
- **No entra:** la tubería (W-05) ni las herramientas del PC.
- **Pruebas:**
  - **respaldo entre proveedores** (CC-03.3), que se vuelven a ejecutar en Wine con *mocks*, sin red;
  - la comprobación de la ACL de los binarios con un doble que da escritura a `Users` → el demonio no arranca y lo registra;
  - `dayana --text`: una acción crítica pedida por el modelo se deniega y queda en el registro de acciones (RF-08.3).
- **Aceptación:**
  - `cargo build --target …-gnu -p dayana` en verde;
  - la comprobación con `objdump` de G1-W en verde;
  - las pruebas de proveedores y de la sesión pasan en Wine.
- **G1:** G1-L + G1-W + G1-Wine (`-p dayana`). **G2:** RR, SFH, PTA, **SEC**.
- **Depende de:** W-04b. **G3:** la conversación de texto real y DPAPI en el PC (G3-E1).
- **De W-01a (PTA, MEDIO):** demostrar que `policy::caller::classify` es común. Se compila para `x86_64-pc-windows-gnu` y se ejecuta su prueba en Wine (G1-W). Hoy su módulo de pruebas usa `/proc` y `reaper`, solo de Linux.
- **De W-03 (SEC, 2026-12-04):** la DACL de proceso `(D;;GA;;;<marcador>)` se lee de vuelta (`GetSecurityInfo`) en una prueba de Wine. Si la máscara no queda traducida a derechos de proceso, se pone explícita (`0x001FFFFF`).
- **De W-04a (2026-12-04):** W-04c añade a `dayana-win32` `SHGetKnownFolderPath`, `SetDefaultDllDirectories`/`SetDllDirectoryW` y la lectura de la ACL de la carpeta de binarios (D-95), con sus pruebas. La carpeta sale de `std::env::current_exe()`.
- **De W-04a (SEC y E1, 2026-12-04; detalle en el #31):**
  - **W-04c bloquea la entrega 1:** W-04a no lee la ACL de un `dayana.db` o un `secrets.bin` que ya existan (D-95). W-04c la comprueba al arrancar y, si da escritura a otro, falla cerrado.
  - **La carpeta de datos se crea con la DACL de ADR-67**, porque `-wal` y `-shm` de SQLite heredan la DACL de la carpeta. Se comprueba en la G3-E1.
- **De W-09a, parte 1 (RR y SEC, 2026-12-04):** cuando W-04c quite el fallo cerrado de `dayana_voice::check_library`, en **el mismo cambio** entra la comprobación de la ACL de la carpeta del ejecutable y de la DLL (que no la pueda escribir quien no sea administrador).
- **Token elevado (orquestadora, 2026-12-04), paridad con `refuse_root` de Linux:** si el proceso corre con un token elevado (`TokenElevation`), el demonio no arranca: falla cerrado, sale con 2 y dice «Dayana no se ejecuta como administrador». Así la barrera nunca se construye sobre un token de administrador. Las pruebas del exe en el PC van con la tarea `/IT`, en la sesión normal, no por SSH, porque SSH da un token elevado a los administradores.

### W-05 · Tubería con nombre e IPC con RNF-04
- **Requisitos:** RNF-04 y RF-05 · ADR-65 y ADR-64 (M1) · R-132 y R-144 · D-92. **Riesgo:** RF-05 (G2 completa).
- **Entra:**
  - la tabla de permisos por método (`Method`, `allowed` y `approver`, hoy en `policy/caller.rs`) pasa a `dayana-common`, y la comparten los dos servidores (Linux sin cambios);
  - mensajes JSON por línea en `dayana-common`: `enum PipeMsg { Call{call,id,args}, Reply{ok|err}, Prop{prop,value} }`, con `#[serde(deny_unknown_fields)]` en todos;
  - **nombre:** `\\.\pipe\dayana-<SID>`, con el SID de `current_user_sid()`; `first_pipe_instance(true)` y `reject_remote_clients(true)`. Si la primera instancia falla, el demonio no arranca y lo registra;
  - **DACL exacta:** `D:P(D;;GA;;;<marcador>)(A;;0x00120083;;;<SID-usuario>)(A;;;;;OW)`, sin `FILE_CREATE_PIPE_INSTANCE` y sin SYSTEM (A1);
  - **el servidor comprueba al cliente:**
    - `pipe_client_exe`;
    - `OpenProcess(QUERY_LIMITED | SYNCHRONIZE)`, con el *handle* abierto toda la conexión;
    - el proceso sigue vivo y su hora de creación (`GetProcessTimes`) coincide con la del hijo lanzado;
    - la ruta, con `CompareStringOrdinal(…, TRUE)` contra `<carpeta de binarios>\dayana-win-ui.exe`;
  - **el *nonce*:**
    - 32 bytes de `BCryptGenRandom` por hijo, entregados por una tubería anónima heredada solo con `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` (M11);
    - es de un solo uso por conexión y fija el rol;
    - **sin *nonce*, el único método permitido es `OpenWindow`** (D-92);
  - **el *digest*:** `Approve(id, nonce, digest)` con `digest = SHA-256(comando ‖ 0x00 ‖ explicación)`, calculado con BCrypt (sin crate nuevo). **Solo en el transporte de Windows**: el contrato común y Linux no cambian;
  - **límites:** una línea de 1 MB como mucho, 8 conexiones a la vez y 5 min de inactividad (salvo la isla y la ventana);
  - `classify(exe, nonce_role) -> Role`;
  - lanzar un hijo devuelve `{handle, pid, creation_time, nonce}`.
- **No entra:** el cliente de Slint (W-06b).
- **Pruebas (primero; seguridad, CC-03.3):**
  - `classify`: exe desconocido → rechazado; exe correcto sin *nonce* → solo `OpenWindow`; con el *nonce* de la isla → `Island`; con el de `sudo <id>` → solo ese id;
  - el *nonce* repetido en una segunda conexión → rechazado;
  - el PID correcto con otra hora de creación (PID reutilizado) → rechazado;
  - **un *digest* que no coincide → rechazo y registro**, y la acción sigue pendiente, sin ejecutarse;
  - JSON: una línea de 1 MB + 1 byte, campos desconocidos, una línea rota o un `call` desconocido → error, sin pánico;
  - la conexión 9 se rechaza;
  - la cadena SDDL es exactamente la de arriba (texto);
  - en Wine, un *pipe* real: un segundo servidor con el mismo nombre no arranca (lógica; la seguridad se prueba en el PC);
  - la tabla de permisos es la misma en Linux y en Windows.
- **Aceptación:** las pruebas de D-Bus de Linux, intactas; G1-Wine en verde.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**, TDA.
- **Depende de:** W-04. **G3:** la seguridad de la tubería en G3-E1 (puntos S1 a S4).
- **De W-03 (SEC, 2026-12-04):** la `D;;GA` del marcador en la DACL de la tubería se lee de vuelta en una prueba de Wine. Si no queda traducida, pasa a `FA`.
- **De W-03 (E2, 2026-12-04):** `dayana_win32::final_path` devuelve una ruta, pero ADR-68 (M2) pide leer y escribir con el **mismo *handle*** de la normalización. Quien la use tiene que conservar ese *handle* y no volver a abrir por la ruta. Además, **las UNC se clasifican y se confirman ANTES de llamar a `final_path`**, porque abrir la ruta conecta por SMB y filtra NTLM.
- **Ajustes (E1, aceptados por la orquestadora, 2026-12-04; ADR-65 corregido):**
  - el *digest* es `shown_digest(approval_card(…))` = SHA-256(título ‖ 0x00 ‖ detalle), con el `sha256` de `dayana-common` (no BCrypt; no «comando ‖ explicación»);
  - el *nonce* va **una vez** en `Hello{nonce}`, atado a la conexión (el PID del cliente es el PID lanzado con ese *nonce*); después, `Approve(id, digest)`. Hay una prueba de que un `Approve` sin `Hello` válido se rechaza;
  - **el reparto:** el demonio (lanzar `--window` al recibir `OpenWindow`, `HANDLE_LIST`, la tabla de *nonce*s de un solo uso y el servidor) va en W-05; el cliente (leer el *nonce* heredado y `Hello`) va en la tanda C de W-06b (E4);
  - la tabla de permisos (`Method`, `CallerClass`, `allowed`, `approver`) y `ApprovalId` pasan a `dayana-common`, con reexport; `PipeMsg` va con `serde_json`, que lo ve SEC; y hay un modo `--pipe`.

### W-06a · Textos y tablas de la interfaz en `dayana-common::ui_text`
- **Requisitos:** RF-06 · ADR-63 (lección de AR-21). **Riesgo:** bajo.
- **Entra:** los textos y las tablas de estado que hoy viven en `dayana-ui` pasan a `dayana-common::ui_text`. GTK los usa desde allí; la isla GJS sigue con su copia, comprobada por la prueba `gjs` que ya existe.
- **No entra:** Slint.
- **Pruebas:** las existentes de `dayana-ui` y `gjs`, y una de que la tabla de `ui_text` y la de la isla coinciden.
- **Aceptación:** la interfaz de Linux, idéntica.
- **G1:** G1-L + gjs. **G2:** RR, SFH, PTA. **Depende de:** W-01b. **G3:** —.

### W-06b · `dayana-win-ui --window` mínima (conversación y aprobaciones)
- **Requisitos:** RF-06.1, RF-05 (aprobar y rechazar), RNF-03, RNF-04 y CC-01.3 · ADR-63, ADR-64 y ADR-65 · R-138, R-144 y R-147. **Riesgo:** RF-05.
- **Entra:**
  - crate nuevo `crates/dayana-win-ui`, solo para Windows, con `slint` (`renderer-software`, `backend-winit`, estilo `fluent`) y `window-vibrancy`;
  - `deny.toml`: `GPL-3.0-only` en `[[licenses.exceptions]]` **solo** para `slint`, los `i-slint-*` y `slint-macros` (D-77, M12). Se registra `cargo tree -d --target x86_64-pc-windows-gnu` en la bitácora (D-94);
  - vista de conversación y de aprobaciones;
  - **el cliente de la tubería comprueba al servidor:** abre con `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` y exige `GetNamedPipeServerProcessId` == el PID del demonio recibido al lanzarlo. Si no coincide, se cierra sin mostrar nada;
  - envía el *nonce* en el primer mensaje y el *digest* de lo que **mostró**;
  - **lanzado desde Inicio sin *nonce***: solo envía `OpenWindow` y termina (M1);
  - **aprobar, M10:**
    - «Aprobar» se activa 1,5 s después de mostrarse, y el foco empieza en «Cancelar» en las aprobaciones críticas;
    - un *hook* de bajo nivel (`dayana-win32::input_guard`) descarta `LLMHF_INJECTED`/`LLKHF_INJECTED` mientras hay una aprobación en pantalla;
    - el clic se acepta solo si `WindowFromPoint` cae en la ventana propia;
  - Mica, con color sólido si falla; esquinas; tema por `AppsUseLightTheme` y `WM_SETTINGCHANGE`;
  - nombres accesibles (AccessKit);
  - el proceso se cierra al cerrar la ventana.
- **No entra:** historial, notas, acciones, ajustes, la isla ni `--sudo`.
- **Pruebas:**
  - el cliente contra un servidor doble (Wine): con el PID del servidor distinto, se cierra y no muestra nada;
  - el *digest* que envía es SHA-256 del texto exacto que se mostró (con un caso de texto Unicode);
  - «Aprobar» antes de 1,5 s → ignorado; el foco inicial está en «Cancelar»;
  - un evento con la marca de inyectado → descartado; un clic cuyo `WindowFromPoint` es otra ventana → descartado (lógica pura con un doble);
  - sin *nonce* → solo `OpenWindow`;
  - análisis de los argumentos `--window`, `--sudo <id>`, `--island` y `--shell-op`.
- **Aceptación:** `cargo build -p dayana-win-ui --target …-gnu` en verde; `cargo deny check` en verde con la excepción acotada; la comprobación con `objdump` en verde.
- **G1:** G1-L + G1-W + G1-Wine (`-p dayana-win-ui`). **G2:** RR, SFH, PTA, **SEC** (dependencias nuevas y aprobaciones).
- **Depende de:** W-05 y W-06a. **G3:** M-RAM, y S5 en G3-E1.
- **Reasignada a E4** (orquestadora, 2026-12-04), para aliviar el camino crítico de E1. Se hace con dobles de la tubería y se entrega cuando W-05 esté en `main`.

### M-RAM · Medida de la RAM en el PC (R-138), no es código
- Se hace en el PC, con los binarios de W-06b:
  1. el demonio en reposo durante ≥ 30 s: RSS (Administrador de tareas, «Espacio de trabajo privado», o `Get-Process`);
  2. la ventana abierta con una conversación;
  3. se cierra la ventana y se espera ≥ 30 s: el demonio vuelve a la cifra de reposo y el proceso de la ventana ya no existe.
- **Umbral:** reposo ≤ 100 MB (CC-01). La cifra de la ventana se compara con la estimación de 30-50 MB.
- **Si se supera:** se para antes de W-11a y se escala al mantenedor (D-78).
- **Se repite con la isla en G3-E2 (D-79 = no):** en reposo, el demonio más la isla, siempre viva, tienen que quedar por debajo de 100 MB.
- El resultado va en `docs/construccion/M-RAM.md`.

### W-07a · Política de Windows: lista negra, rutas protegidas y normalización
- **Requisitos:** RF-05 (todos), CC-07.1, RNF-04 y CC-03.3 · ADR-67, ADR-68 y ADR-70 · R-134. **Riesgo:** RF-05.
- **Entra:**
  - **la lista negra por categorías de F2.3** (tabla de ADR-70), en `policy/risk`:
    - se compara el nombre escrito **y** el de la imagen canonicalizada;
    - una tubería toma el peor riesgo de sus tramos;
    - categorías: no analizable (metacaracteres de `cmd` `& | < > ^ % ! ( ) "` y saltos de línea, programa dado por ruta, intérpretes y envoltorios), lanzadores, red (`curl`, `wget`, `certutil`, `bitsadmin`, `ssh`, `scp` y `ftp`), ajustes y persistencia, escalar privilegios (→ ADR-66), instalar (salvo `list`, `show` y `search`), borrar y energía;
  - **cómo se ejecuta (decisión pura):** los programas externos, con `CreateProcessW` directo y la ruta absoluta resuelta en el PATH **del sistema**; las órdenes internas (`dir`, `type`, `echo` y `where`), con `cmd.exe /d /c` desde `GetSystemDirectoryW`, nunca `%COMSPEC%`;
  - **`protected_roots` de Windows** (ADR-68, A9):
    - **nunca se leen:** `secrets.bin` y `%APPDATA%\gcloud`;
    - confirmación incluso para leer: la lista ampliada, con `.claude`, `.npmrc`, `PSReadLine`, los gestores de contraseñas, los perfiles de los navegadores, `Login Data`, `*.kdbx`, `*.pfx`, `id_*`, `.env*` y UNC;
    - **escritura que pide confirmación:** las carpetas Startup, `profile.ps1`, `%ProgramFiles%\Dayana`, `HKCU\…\Run` y `HKCU\Environment`;
  - **la regla del antepasado** con `type`, `dir /s`, `findstr /s` y `where /r`;
  - **normalización (M2), detrás del trait `PathResolver`** (en las pruebas, un doble; la versión real abre el *handle* una vez y usa `GetFinalPathNameByHandleW`, `GetLongPathNameW` y el mismo *handle* para leer o escribir): se rechazan en la entrada `\\?\` y `\\.\`; se compara con el equivalente de `CompareStringOrdinal(…, TRUE)`.
- **No entra:** el ejecutor (W-07b).
- **Pruebas (primero; seguridad, CC-03.3), **una por categoría** como mínimo:**
  - `dir`, `git status` y `winget list` → no críticos; `winget install x` → `Install`;
  - `echo a & del x`, `dir | findstr`, `cmd /c …` y `powershell -enc …` / `-Command` / `iex` → no analizable;
  - `certutil -urlcache -f http://…` y `bitsadmin` → red;
  - `schtasks`, `reg add HKCU\…\Run` y `icacls` → ajustes;
  - `runas` / `psexec -s` → `Sudo`; `shutdown` → `Power`; `rd /s` → `Delete`;
  - `C:\Windows\System32\certutil.exe` dado por ruta → no analizable; `CERTUTIL.EXE` → red;
  - `dir /s C:\Users\x` → confirmación por el antepasado de `.ssh`;
  - rutas: `C:\USERS\x\.SSH\id_ed25519`, `\\srv\c$`, `file.txt:ads`, `C:foo`, `x.txt.` (punto al final), `x.txt ` (espacio al final), `CON.txt`, `COM¹`, `LPT²`, `PROGRA~1` sin resolver, `\\?\C:\…` y un enlace duro con `NumberOfLinks > 1` en una ruta protegida → rechazo o confirmación según ADR-68;
  - `secrets.bin` y `%APPDATA%\gcloud` → nunca se leen, ni con aprobación;
  - la lista de Linux, sin cambios.
- **Ronda 2 de seguridad (orquestadora, 2026-12-04)** · A6.1, A6.2 y A6.3:
  - como programa de `run_command`, todo lo que no sea `.exe` es «No analizable»;
  - el nombre se compara sin extensión ni mayúsculas, como nombre y como ruta;
  - nada dado por ruta es seguro por omisión (ADR-70).
  - **Pruebas:** `x.bat`, `x.cmd`, `x.com`, `x.pif`, `C:\…\PWSH.EXE`, `CMD`, `py -c`, `setx`, `mklink`, `robocopy` y `cmstp` dan la categoría de la tabla de ADR-70.
- **Aceptación:** todas las pruebas, también en Wine.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**.
- **Depende de:** W-02a. **G3:** en G3-E1, lo crítico pide aprobación.
- **De W-03 (E2, 2026-12-04):** `dayana_win32::final_path` devuelve una ruta, pero ADR-68 (M2) pide leer y escribir con el **mismo *handle*** de la normalización. Quien la use tiene que conservar ese *handle* y no volver a abrir por la ruta. Además, **las UNC se clasifican y se confirman ANTES de llamar a `final_path`**, porque abrir la ruta conecta por SMB y filtra NTLM.
- **De W-02a (TDA, 2026-12-04):** las tablas `CONFIRM_*` de Linux usan «/». W-07a añade **su propia tabla de Windows** y no reutiliza esas.

### W-07b · `run_command` en Windows: la barrera completa
- **Requisitos:** RF-05, RF-08.3 y RNF-04 · ADR-67 · R-134, R-135, R-144 y R-145 · D-90 y D-91. **Riesgo:** RF-05.
- **Previo:** **W-07s pasó en el PC.**
- **Entra (sobre `restricted_spawn` de W-07s):**
  - los límites del *job*: 512 MB, 32 procesos y `JOB_OBJECT_BASIC_UI_RESTRICTIONS` con `HANDLES`, `READCLIPBOARD`, `WRITECLIPBOARD`, `SYSTEMPARAMETERS`, `DESKTOP`, `EXITWINDOWS`, `GLOBALATOMS` y `DISPLAYSETTINGS`;
  - **un escritorio privado** (`CreateDesktopW` + `STARTUPINFO.lpDesktop`; D-90 = sí);
  - **la DACL de proceso** (`SetSecurityInfo`, `(D;;GA;;;<marcador>)`) del demonio al arrancar y de cada `dayana-win-ui` que lanza (A3);
  - sin heredar *handles* salvo `HANDLE_LIST`; un entorno mínimo con el PATH del sistema y `NoDefaultCurrentDirectoryInExePath=1` (M11 y M3);
  - el `RealRunner` de Windows: stdin cerrado, tiempo límite (mata el *job*) y salida recortada; ejecuta según la decisión de W-07a (`CreateProcessW` o `cmd` de System32);
  - **fallo cerrado:** si falla el token, el *job*, la asignación, la DACL o el escritorio, el comando no se ejecuta y se registra.
- **No entra:** AppContainer; poner la ACE en las carpetas (W-08c).
- **Pruebas:**
  - **el camino de fallo, paso a paso:** un doble falla en cada uno de los 5 pasos → no se ejecuta y queda en el registro;
  - con un `CommandRunner` doble: el tiempo límite mata el árbol; stdin cerrado; la salida recortada;
  - el entorno del hijo no lleva el PATH del usuario;
  - la lista de `HANDLE_LIST` solo tiene los *handles* de stdout y stderr;
  - en Wine, si soporta los *jobs*, un nieto muere al vencer el tiempo; si no, `#[ignore]` y se comprueba en el PC.
- **Aceptación:** G1-W en verde; el registro de acciones guarda cada comando y si se aprobó.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**, TDA.
- **Depende de:** W-07s (pasado en el PC), W-04 y W-07a. **G3:** S6 a S8 en G3-E1.
- **De la G2 de W-07s (E2 y SEC, 2026-12-04):**
  - `restricted_spawn(exe, args)` crece, o tiene una variante, para capturar stdout y stderr (`STARTF_USESTDHANDLES` + `STARTUPINFOEX` con `HANDLE_LIST`);
  - el hijo recibe un **entorno mínimo** (`CREATE_UNICODE_ENVIRONMENT`), **stdin cerrado** y `CREATE_NO_WINDOW` o el escritorio privado; no hereda la carpeta actual ni la consola;
  - **`cmd /c`:** `quote_arg` no cubre `%`, `^`, `&` ni `|`. Hacen falta pruebas de que `a&b` y `%X%` no se expanden, o se rechazan;
  - `kill()` con `TerminateJobObject`;
  - **`winget`:** el alias de `WindowsApps` (un *reparse point*) puede fallar con el error 1920 con el token restringido. Si falta algún SID (INTERACTIVE S-1-5-4 o LOCAL S-1-2-0), se ajusta la lista; **nunca se quita la restricción**.
- **De la prueba real de W-07s (PC, 2026-12-04; detalle en el #30):**
  - **Primer paso de W-07b:** `winget list` falla **solo con la barrera**, con 0x80090305 (`SEC_E_SECPKG_NOT_FOUND`) al actualizar las fuentes; sin la barrera da 0. Se hace una variante de la sonda que acepte SID extra **solo para la prueba**, y la orquestadora la lanza en el PC (`/IT`) con INTERACTIVE (S-1-5-4), LOCAL (S-1-2-0) y lo que haga falta, hasta dar con el conjunto mínimo. **Nunca se quita la restricción** ni se añaden SID con privilegios (Administradores, SYSTEM). Si no hay conjunto que funcione, `winget` queda como «no se puede ejecutar con la barrera» y se avisa al usuario.
  - **`git` y los repositorios de `Administradores`** (creados desde una consola elevada): con el token restringido git da *dubious ownership*. Se documenta y el mensaje de error lo explica; no se añade el grupo de Administradores.
- **Decisión del mantenedor (2026-12-04):** W-07a se fusiona con sus 2 ALTO pendientes, que se arreglan **aquí**: `-x:valor` se trata como `/x:valor` en `findstr`/`where`, y un comodín intermedio frente a las raíces de «nunca» da `Deny`. Además, `winget list`/`search` que fallen por no poder actualizar las fuentes lo dicen así, porque `install` va por UAC en W-08a.

### W-08a · `--shell-op` (papelera y `open`) y `sudo` con UAC
- **Requisitos:** RF-05.5, RF-05 (borrar y abrir) y RF-08.3 · ADR-66 y ADR-70 · R-133 · D-93. **Riesgo:** RF-05.
- **Entra:**
  - **`dayana-win-ui --shell-op`** (M5), un hijo corto lanzado por el demonio con *nonce*, que ejecuta `IFileOperation` (papelera) y `ShellExecuteExW("open")`. Las extensiones de shell no se cargan en el demonio;
  - **papelera:** si el volumen no tiene papelera, o si el destino o un antepasado es un punto de reanálisis, se rechaza;
  - **`open` restringido (A6):**
    - sin preguntar, solo `http(s)://` validada, de 256 caracteres como mucho;
    - se rechazan `file:`, `ms-*:`, `search-ms:` y UNC;
    - una extensión ejecutable (`.exe .bat .cmd .ps1 .lnk .scr .hta .vbs .js .msi .jar .url .cpl .library-ms`) pide confirmación;
  - **validación de `sudo` (A4):**
    - **solo un `.exe`**; se rechazan `.bat`, `.cmd`, `.ps1`, `.lnk`, `.vbs`, `.js`, `.hta`, `.msi` y cualquier otra extensión;
    - ruta absoluta con `SearchPathW` sobre el PATH **del sistema** (HKLM);
    - el exe tiene que estar en una carpeta que solo escriben los administradores (se comprueba la DACL);
    - argumentos citados con el algoritmo de `CommandLineToArgvW`; se rechazan `"`, `%`, `\0` y los saltos de línea dentro de un argumento;
  - `--sudo <id>` muestra la ruta del exe y **la cadena exacta** de `lpParameters`, y aprueba con el *nonce* y el *digest*;
  - `shell_execute_runas(exe, params, timeout) -> io::Result<u32>`: `lpVerb="runas"`, `lpDirectory=System32`, `SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC`; el *handle* se termina al vencer el tiempo (R-133);
  - **sin captura de salida (A5):** solo el código de salida, sin archivo temporal;
  - **el registro de acciones:** la ruta del exe, su **SHA-256**, los argumentos, el resultado y la aprobación;
  - **UAC desactivado (M7, D-93):** si `EnableLUA = 0` o `ConsentPromptBehaviorAdmin = 0`, `sudo` se rechaza y se registra.
- **No entra:** la contraseña, que nunca pasa por Dayana.
- **Pruebas (seguridad):**
  - `.bat`, `.cmd`, `.ps1`, `.lnk` y `.msi`, y un exe en `%USERPROFILE%` → rechazados;
  - la cita de argumentos ida y vuelta: `quote(args)` analizado con la regla de `CommandLineToArgvW` == `args`, con espacios, barras finales y Unicode; `"`, `%`, NUL y salto de línea → rechazo;
  - sin `Approve` con el *nonce* de ese `--sudo` y el *digest* correcto, `shell_execute_runas` no se llama (doble);
  - `EnableLUA=0` (doble del registro de Windows) → rechazo y registro;
  - el registro contiene el SHA-256 del exe;
  - `open`: `file:///C:/x`, `ms-settings:`, `search-ms:`, `\\srv\x` y una URL de 257 caracteres → rechazados; `x.lnk` → confirmación;
  - papelera: un punto de reanálisis en un antepasado → rechazo; borrar sin aprobación → rechazo.
- **Aceptación:** todas las pruebas con dobles; G1-W en verde.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**, TDA.
- **Depende de:** W-06b, W-07a y W-07b. **G3:** S9 a S12 en G3-E1.
- **`winget install`/`upgrade`/`uninstall` por UAC (decisión del mantenedor, 2026-12-04; ADR-66):** con la ventana `--sudo` y sin capturar la salida. El exe es el `winget.exe` real de `%ProgramFiles%\WindowsApps\Microsoft.DesktopAppInstaller_…`, no el alias del usuario. Hay pruebas de que el alias se rechaza y de que nada de esto se ejecuta sin aprobación. La prueba real va en el PC (G3-E1).

### W-08b · Bandeja, *toast* e icono .ico (PN-6 en Windows)
- **Requisitos:** RF-08 (avisos) y PN-6 · ADR-64, ADR-70 y ADR-74. **Riesgo:** bajo.
- **Entra:**
  - `tray-icon` en el demonio, solo con acciones **no críticas**: «abrir ventana» y «silenciar». **Sin Meet** (M10);
  - *toast* con `tauri-winrt-notification`: XML escapado, **sin botones de acción**, AUMID `io.github.andresdvst.Dayana` y sin detalle en la pantalla de bloqueo («Dayana tiene un aviso»);
  - el `.ico` (16, 24, 32, 48 y 256 px) generado desde `data/icons/dayana.svg` e incrustado con `windres`, o con `embed-resource` tras SEC (D-89).
- **No entra:** el cambio de icono en Linux (W-P6).
- **Pruebas:**
  - el menú solo tiene esas dos acciones (pura);
  - un texto con `<`, `&` o `"` sale escapado en el XML;
  - el XML del *toast* no tiene `<actions>`.
- **Aceptación:** los exe llevan el icono; G1-W en verde.
- **G1:** G1-L + G1-W. **G2:** RR, SFH, PTA, SEC (dependencias nuevas).
- **Depende de:** W-04 (y W-06b para «abrir la ventana»). **G3:** bandeja, *toast* y el icono a 125 % y 150 %.

### W-08c · `install.ps1` básico (D-86: instalador adelantado)
- **Requisitos:** CC-05, RF-06.6 y RF-05 · ADR-67, ADR-68 y D-84 (M8) · R-150. **Riesgo:** RF-05.
- **Entra:**
  - **en `dayana`:** un `dayana --detect` mínimo que solo da `MARKER_SID` y el SID del token del proceso (clave=valor). W-13a le añade el SO, el escritorio y la RAM;
  - **`install.ps1`, fase 1, sin elevar:**
    - el SID del usuario y `MARKER_SID` salen de `dayana --detect` ejecutado **sin elevar**;
    - crea `RoamingAppData\Dayana`, `LocalAppData\Dayana`, `Dayana-models` y `Dayana-tmp`;
    - pone las ACE del marcador: `(D;OICI;FA;;;<marcador>)` en `LocalAppData\Dayana` y `RoamingAppData\Dayana` (`FA`, no `GA`), **y se decide y prueba la ACE de OWNER RIGHTS que heredan los archivos**, para que el dueño no conserve WRITE_DAC (W-03, SEC, 2026-12-04); `(D;OICI;0x000D0156;;;<marcador>)` en `Dayana-models` (ronda 2); la de `Dayana-tmp`, según ADR-67;
    - deniega la escritura al marcador en `HKCU\Environment` y en la clave Run de Dayana;
    - escribe la clave Run de HKCU;
  - **fase 2, elevada (un solo UAC), solo para `%ProgramFiles%\Dayana`:**
    - copia los binarios compilados en la VPS;
    - pone la ACL (solo los administradores escriben);
    - **verifica el sha256 sobre la copia ya protegida**, contra un manifiesto generado en la VPS junto a los binarios;
    - recibe el SID de la fase 1; no lo vuelve a calcular elevada;
  - **`-Uninstall` mínimo:** quita la clave Run y `%ProgramFiles%\Dayana`; los datos del usuario se quedan, y se avisa.
- **No entra:**
  - las descargas de terceros, los modelos, las preguntas de CC-05 y el aviso de RAM (W-13b);
  - la desinstalación completa (W-13b).
- **Pruebas:**
  - `--detect` (Rust): la salida es estable y el SID sale del token, no del entorno (con `USERNAME` cambiado da lo mismo);
  - sin PSScriptAnalyzer ni Pester (D-89): el script se prueba en la G3 del PC.
- **Aceptación:** el script es idempotente (ejecutarlo dos veces no cambia las ACL ni duplica entradas); un sha256 que no coincide aborta la fase 2 sin dejar binarios a medias.
- **G1:** G1-L + G1-W. **G2:** ShR (PowerShell), **SEC**, SFH, PTA; RR por `--detect`.
- **Depende de:** W-04 (y W-06b, para copiar `dayana-win-ui.exe`). **Tiene que estar en `main` antes de G3-E1.** **G3:** S15 en G3-E1.
- **De la prueba real de W-07s (2026-12-04):** `icacls /deny "*<MARKER_SID>:…"` **no se aplica** (el SID no corresponde a ninguna cuenta: «no se efectuó ninguna asignación…»). Las ACE del marcador se ponen con `Set-Acl` y `System.Security.Principal.SecurityIdentifier` (o con SDDL), y se leen de vuelta con `(Get-Acl).Sddl` para comprobarlas.
- **Cambio de orden (orquestadora, 2026-12-04):** W-13a (`dayana --detect`, E4) va **antes** que W-08c y depende de W-04b. W-08c usa ese `--detect` y no trae uno mínimo propio.
- **Reasignada a E4** (orquestadora, 2026-12-04), para que E1 siga con W-05. **Además:** el instalador detecta un UAC desactivado (`EnableLUA=0`) y avisa con claridad, porque sin UAC Dayana no arranca (W-04c, token elevado) y `sudo` se rechaza (D-93). Lo vimos en el PC del mantenedor.

### G3-E1 · G3 de la entrega 1, en el PC
Se instala con `install.ps1` de W-08c (D-86).

**Seguridad (criterio escrito; Wine no sirve):**
- **S1 · Otro proceso abre la tubería.** Desde una PowerShell del usuario: `[System.IO.Pipes.NamedPipeClientStream]` hacia `dayana-<SID>` y envío de un `Approve` → se acepta la conexión, pero no hay *nonce*: solo se admite `OpenWindow`, y el `Approve` se rechaza y queda en el registro. Desde un proceso con el token restringido (W-07s) → `ACCESS_DENIED` al abrir.
- **S2 · Segunda instancia.**
  - Un segundo `dayana.exe` no arranca y lo registra (`first_pipe_instance`).
  - Un proceso del usuario que intenta `CreateNamedPipe` con el mismo nombre falla (sin `FILE_CREATE_PIPE_INSTANCE`).
- **S3 · Servidor falso:** con el demonio parado y un servidor de prueba con ese nombre, `dayana-win-ui` se cierra sin mostrar nada.
- **S4 · Un `dayana-win-ui.exe` lanzado a mano** (desde Inicio o copiado al Escritorio) no puede aprobar; un *digest* alterado se rechaza y se registra.
- **S5 · `SendInput` a «Aprobar»:** un script que hace clic con `SendInput` sobre el botón → se ignora; la acción sigue pendiente.
- **S6 · `secrets.bin` con el token restringido:** un comando aprobado con `type` sobre `secrets.bin`, `config.toml`, `dayana.db` y `dayana.db-wal` → `ACCESS_DENIED` (también al borrar o cambiar la DACL).
- **S7 · `dir %USERPROFILE%`, `git status` y `winget list` funcionan** (R-135). Un comando que no acaba muere a su tiempo límite sin dejar procesos.
- **S8 · Proceso restringido:**
  - no abre el demonio ni `dayana-win-ui` con `PROCESS_VM_READ`;
  - no lee el portapapeles;
  - no ve las ventanas del escritorio normal (escritorio privado, D-90).
- **S9 · UAC desactivado:** con `EnableLUA=0` (en una máquina virtual o con el permiso del mantenedor), `sudo` se rechaza y se registra.
- **S10 · `sudo` con un `.bat`** → rechazado. **Lo que muestra UAC** coincide con lo que mostró la ventana `--sudo`. No se crea ningún archivo de salida.
- **S11 · La contraseña** no aparece en ningún registro de Dayana.
- **S12 · `open`:** `file:` y `ms-settings:` → rechazados.
- **S13 · DPAPI:** se cifra, se cierra la sesión, se vuelve a entrar y se descifra.
- **S14 · `run_command` con `x.bat`, `x.cmd`, `C:\…\PWSH.EXE` o `CMD`** (cualquier capitalización): pide confirmación como «No analizable» (A6.1, ronda 2).
- **S15 · Instalador (W-08c):**
  - `icacls` muestra las ACE del marcador en las cuatro carpetas;
  - `%ProgramFiles%\Dayana` no se puede escribir sin elevar;
  - repetir la instalación no cambia nada;
  - un binario alterado en el manifiesto aborta la fase 2;
  - `-Uninstall` quita la clave Run y la carpeta de binarios.

**Funcionalidad:**
1. Texto con Vertex → NVIDIA → AI Studio. Se fuerza el fallo del primero (una clave mala) y entra el respaldo.
2. Aprobaciones desde la ventana: 1,5 s y el foco en «Cancelar».
3. Lo crítico pide aprobación: `del`, `schtasks` y leer `%USERPROFILE%\.ssh`.
4. Papelera, `open` de una URL, bandeja (sin Meet), *toast* (sin detalle en la pantalla de bloqueo), icono, Mica, tema claro y oscuro, y el Narrador en la ventana y en `--sudo`.
5. RAM: reposo ≥ 30 s ≤ 100 MB; ventana abierta; vuelta a reposo (M-RAM repetida con todo lo de la entrega).
6. El demonio arranca con la sesión (clave Run).
7. SmartScreen y Defender con los exe sin firmar (D-83, R-140).

---

## Entrega 2: voz e isla

### W-09a · Audio WASAPI: micrófono, salida y bloqueo
- **Requisitos:** RF-02, RF-03, CC-01.2 y RNF-06 · ADR-69 · R-137 y R-141. **Riesgo:** medio.
- **Entra:**
  - `platform/windows` de `dayana-voice`: `Source` con `wasapi` (hilo propio, 16 kHz mono);
  - `Speaker` con `wasapi` («para» corta al momento);
  - `ScreenSaver` con `WTSRegisterSessionNotification`: al bloquear se para el micrófono;
  - **`onnxruntime.dll` por ruta absoluta** desde la carpeta de binarios (A8): primero se **confirma** si nuestra versión de `ort` tiene `init_from` (se anota en la bitácora); si no, `LoadLibraryExW` con `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR`. **Nunca se lee `ORT_DYLIB_PATH`**.
- **No entra:** Whisper ni Piper (W-09b); Meet (W-12a).
- **Pruebas:**
  - la conversión a 16 kHz mono (pura, en Wine);
  - el VAD y el detector con un `Source` doble que da los WAV del banco;
  - al bloquear, el doble deja de leer;
  - con `ORT_DYLIB_PATH` apuntando a otra DLL, se carga igualmente la de la carpeta de binarios (la ruta que se calcula no depende del entorno).
- **Ronda 2 de seguridad (orquestadora, 2026-12-04)** · N1 y B3:
  - el modelo VAD vive en `Dayana-models`;
  - el demonio lo lee a memoria, comprueba su SHA-256 con la constante del binario y se lo pasa a `ort` **desde esos bytes**;
  - si no coincide, la voz no arranca y se dice «el modelo de voz está dañado: reinstálalo».
  - **Prueba:** un modelo alterado (doble) da un error explícito, nunca una vuelta silenciosa.
- **Aceptación:** banco en verde; G1-W en verde; `grep -rn ORT_DYLIB_PATH crates` solo aparece en código de Linux o en esa prueba.
- **G1:** G1-L + banco + G1-W + G1-Wine (`-p dayana-voice`). **G2:** RR, SFH, PTA, **SEC** (dependencia nueva y DLL).
- **Depende de:** G3-E1. **G3:** la activación con la voz real y la RAM en reposo con el micrófono abierto.
- **Al construirla (E3, 2026-12-04), parte 1:** `dayana-voice` compila y pasa sus pruebas en Windows sin cambiar Linux. Se hizo antes de W-04c, por orden de la orquestadora; la LISTA espera a que W-04c esté en `main`.
  - `rustix` pasa a `cfg(unix)`. `Owner` es el uid en Unix y una estructura vacía en Windows, sin inventar un uid.
  - **`init_from` existe en `ort =2.0.0-rc.15`**: no hace falta `LoadLibraryExW`.
  - `read_owned` en Windows abre con `FILE_FLAG_OPEN_REPARSE_POINT` y `FILE_SHARE_READ`, y decide sobre el descriptor abierto: rechaza puntos de reanálisis (enlaces, uniones y archivos de la nube sin descargar), lo que no sea un archivo regular y lo que pase del tope. Antes de abrir rechaza los flujos alternativos (`:`) y las rutas UNC o de dispositivo.
  - `check_library` **falla cerrado** en Windows; `ort_lib_path()` es `onnxruntime.dll` junto a `current_exe()`, sin variables de entorno. El sha256 del modelo VAD sigue siendo obligatorio.
- **Lo que la parte 2 (con W-04c) tiene que cerrar**, de la G2 de la parte 1:
  - **el SID dueño** en `read_owned` (las referencias de voz no tienen sha256: hoy solo las protege la ACL del perfil). Decisión de la orquestadora: entra completo en W-09a, no como `shortcut:`;
  - **al quitar el fallo cerrado de `check_library`:** la ACL de la DLL **y de su carpeta** (una carpeta del ejecutable que el usuario pueda escribir permite plantar la DLL); la versión, leída del recurso de versión, porque `LIB_PREFIX` y `version_in_name` son de Linux; y `SetDefaultDllDirectories` o `LOAD_LIBRARY_SEARCH_*` para las dependencias de la DLL;
  - los componentes intermedios de la ruta (uniones en carpetas padre) solo los cubre la ACL del directorio: queda para la comprobación de W-04c;
  - la prueba del enlace simbólico de Windows es `#[ignore]` (Wine no sigue enlaces): **se ejecuta en el PC con `--include-ignored` antes de cerrar** (`needs real test`).
- **Desvío aceptado (E3, 2026-12-04):** el trait `Source` vive en `dayana::voice`, que solo compila en Linux, y `dayana-voice` no puede implementarlo. `WasapiSource` da `Read` y `wait_readable` con la misma firma, y el `impl Source` de tres líneas entra en **W-09b**, cuando `voice` compile en Windows. La parte 2 va en dos tandas: 2a (`check_library` con el SID dueño, ACL de la DLL y de su carpeta, y versión por recurso) y 2b (`wasapi` 0.26, el reproductor y `ScreenSaver` con WTS).

### W-09b · `dayana-stt.exe`, `whisper-cli.exe` y `piper.exe` con barrera
- **Requisitos:** RF-02.1 (remoto con respaldo en el local), CC-01.3 y CC-01.4 · ADR-69 y ADR-67 · R-136 y R-146. **Riesgo:** RF-05 (barrera).
- **Entra:**
  - primero, un pico: ¿compila `whisper-rs` con mingw? Si sí, `dayana-stt.exe`. Si no, `whisper-cli.exe` oficial detrás de `Transcriber`;
  - **confirmar `piper1-gpl`:** que tenga una *release* de Windows, y fijar su versión, URL y sha256 en la bitácora. Si no la tiene, R-146: se compila o se usa la última de `rhasspy/piper` con su sha256 (decide el mantenedor);
  - **barrera (A7):** los hijos se lanzan con `restricted_spawn` y el *job* de W-07b, sin escritorio privado; **si no se puede aplicar, no se lanzan** (fallo cerrado);
  - el sha256 del binario de terceros se comprueba antes de ejecutarlo;
  - **modelos (B3):** el sha256 de los `.onnx` y del modelo de Whisper se comprueba al cargarlos. Se mide cuánto tarda y se anota; si es caro, lo decide el mantenedor;
  - los procesos mueren al acabar.
- **No entra:** el plan B de msvc, que solo se abre si fallan las dos opciones (va al mantenedor).
- **Pruebas:**
  - **respaldo** del Whisper remoto al local con dobles (CC-03.3);
  - **fallo cerrado:** la barrera falla → el hijo no se lanza, se registra y la voz informa del error;
  - un sha256 que no coincide → no se ejecuta o no se carga;
  - el proceso hijo se mata al vencer el tiempo límite.
- **Ronda 2 de seguridad (orquestadora, 2026-12-04)** · N1: los hijos leen sus modelos de `Dayana-models` (el marcador lee, pero no escribe). El audio y el texto pasan por tuberías anónimas (`HANDLE_LIST`), sin archivos temporales.
- **Aceptación:** G1-W en verde, con `-p dayana-stt` si se usa `whisper-rs`.
- **G1:** G1-L + banco + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC** (binarios de terceros y barrera).
- **Depende de:** W-09a y W-07b. **G3:** una conversación por voz y la vuelta a reposo (AR-18); `piper.exe` aparece con el token restringido en Process Explorer.

### W-10a · La isla siempre visible (`dayana-win-ui --island`) y su posición (PN-8)
- **Requisitos:** RF-06.2, RF-06.3, RF-06.5, RF-03.4, RF-06.6, RF-06.8, RF-06.12 (PN-8) y RF-05 (aprobaciones rápidas) · ADR-64 y ADR-76 · R-144 · D-79 = no. **Riesgo:** RF-05.
- **Entra:**
  - `dayana-win32::apply_island_styles(hwnd)` (`TOPMOST`, `NOACTIVATE` y `TOOLWINDOW`);
  - la isla con el personaje SVG (*tint*, capas y animaciones de ADR-46) y región *live*;
  - **siempre visible (D-79 = no):**
    - el demonio la lanza al arrancar con la sesión (con *nonce*);
    - **si muere, la relanza** con un *nonce* nuevo y lo registra; el *nonce* viejo deja de valer;
  - pulsar la isla abre la ventana; Meet se inicia desde la isla;
  - **aprobaciones rápidas con las mismas defensas que W-06b**, reutilizando el mismo componente: 1,5 s, el foco en «Cancelar», el *hook* de entrada inyectada, `WindowFromPoint` y el *digest*;
  - **PN-8 (ADR-76):**
    - `[ui] island_position` llega por la tubería;
    - se coloca con `SetWindowPos` en el origen que da `island_origin(work_area, size, position)` (de W-P8), siempre horizontal y centrada en el borde elegido, dentro de `rcWork` del monitor;
    - se recoloca si cambia el valor o el área de trabajo;
  - **si W-10a pasa de unas 600 líneas, PN-8 sale a una W-10d** con las mismas dependencias.
- **No entra:** el selector de Ajustes (W-11b).
- **Pruebas:**
  - el demonio relanza la isla cuando muere el hijo (doble), y el *nonce* anterior se rechaza;
  - una aprobación rápida solo vale con el *nonce* de la isla y el *digest* correcto;
  - antes de 1,5 s, un clic inyectado o un clic fuera de la ventana → ignorado;
  - con los cuatro valores de `island_position` y un área de trabajo de prueba, `SetWindowPos` recibe el origen de `island_origin` (doble); un valor desconocido → `top`.
- **Aceptación:** G1-W en verde. Los textos salen de `ui_text`.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**.
- **Depende de:** W-09a, W-06b y W-P8. **G3:** en G3-E2.

### W-10b · Música, volumen, energía y apagado
- **Requisitos:** RF-07 (las herramientas correspondientes), RF-08 (batería) y RF-05 (apagar es crítico; bloquear y suspender siguen CC-12.4) · ADR-69 y ADR-70. **Riesgo:** RF-05.
- **Entra:**
  - `MediaPauser`/`Players` con SMTC;
  - volumen con `IAudioEndpointVolume`;
  - `PowerSource` con `GetSystemPowerStatus`;
  - `LockWorkStation`, `SetSuspendState` y `shutdown` (crítico, `Confirm(Power)`).
- **Pruebas (seguridad):**
  - apagar y reiniciar sin aprobación → no se ejecuta;
  - más de 3 cierres en 60 s y bloquear o suspender repetido en menos de 10 min piden aprobación (CC-12.4, la misma tabla que en Linux).
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**.
- **Depende de:** W-04. **G3:** SMTC con Spotify o el navegador; la batería.
- **Desvío aceptado (E3, 2026-12-04):** `MediaPauser`/SMTC (pausar la música mientras Dayana habla, MA-06) pasa a **W-09b**, porque depende de `voice`. Las 5 órdenes de música sí entran. Suspender con `SetSuspendState` responde «suspendiendo» tras unos 2 s sin error, porque la llamada bloquea hasta que el equipo despierta. Las herramientas van tras un trait `Os` con `RealOs` (`Executor::with_os`); sin él, todo da `NotExecuted`.

### W-10c · Fondo, captura, cerrar procesos y `wt` + `claude`
- **Requisitos:** RF-07 y RF-05 · ADR-70 (M5 y M6). **Riesgo:** RF-05.
- **Entra:**
  - el fondo con `IDesktopWallpaper` **a través de `--shell-op`**;
  - `Screenshot` con `Windows.Graphics.Capture`;
  - **cerrar procesos (M6):**
    - `CreateToolhelp32Snapshot`;
    - se abre el proceso, se compara la **ruta de la imagen** con la lista protegida (`lsass`, `csrss`, `wininit`, `winlogon`, `services`, `smss`, `explorer`, `dwm`, `svchost`, `sihost`, `consent`, `MsMpEng`, `SecurityHealth*` y `dayana*`) y se termina **con el mismo *handle***;
    - CC-12.4 como en Linux;
  - `wt.exe` + `claude`.
- **Pruebas:**
  - cada nombre de la lista protegida, también con mayúsculas distintas y con otra ruta (`C:\Temp\lsass.exe` **no** está protegido: se compara la ruta, no el nombre) → como corresponda;
  - el *handle* de la comprobación y el de `TerminateProcess` son el mismo (doble);
  - nunca se termina el propio demonio.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**.
- **Depende de:** W-04 y W-08a (`--shell-op`); se fusiona después de W-10b porque los dos tocan `tools/mod.rs`. **G3:** cada herramienta, una vez; intentar cerrar `explorer` se rechaza.

### W-11a · Ventana Slint: historial y notas
- **Requisitos:** RF-06.1 y RF-08 · ADR-63. **Riesgo:** bajo.
- **Entra:** las vistas de historial, notas y recordatorios en `.slint`, con los textos de `ui_text`.
- **Pruebas:** los modelos de las vistas (puros) con datos de prueba de SQLite.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA.
- **Depende de:** M-RAM aceptable y W-10a (comparten `dayana-win-ui`). **G3:** el Narrador.
- **De W-04a (2026-12-04):** `tests/localtime.rs::local_times_in_three_zones` y, desde el #66, `db::tests::reminders_follow_the_time_zone_of_the_process` (la hora local de los recordatorios, `localtime` de SQLite) se ignoran en Windows, porque `TZ` con nombres IANA es de glibc. Esta unidad, o la de recordatorios que use la hora local en Windows, añade su prueba equivalente con la zona de Windows.

### W-11b · Ventana Slint: acciones, ajustes, PN-5, PN-7 y el selector de PN-8
- **Requisitos:** RF-06.7, RF-08.3 y PN-5/PN-7/PN-8 (RF-06.9, RF-06.11 y RF-06.12) · ADR-63, ADR-73, ADR-74 y ADR-76. **Riesgo:** medio (configuración).
- **Entra:**
  - las vistas del registro de acciones y de los ajustes en 4 partes (con un solo Guardar);
  - acento `system` con `UISettings` y `WM_SETTINGCHANGE`;
  - alto contraste con `SPI_GETHIGHCONTRAST`;
  - los iconos de adjunto de Fluent;
  - **el selector «Posición de la isla»** (arriba, derecha, abajo o izquierda) en Ajustes, que guarda `[ui] island_position`, y la isla se recoloca;
  - el aviso de Ajustes «tope_mb no válido: se usa 1024» (lo da W-13a; aquí solo se muestra).
- **Pruebas:**
  - Guardar escribe con `FileAccess::Private` y nunca muestra una API key (seguridad);
  - con alto contraste se ignora el acento;
  - el selector escribe uno de los cuatro valores y nada más.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC** (configuración y secretos).
- **Depende de:** W-11a, W-P5 y W-P7. **G3:** el acento del sistema, el alto contraste, la posición de la isla y el Narrador.

### G3-E2 · G3 de la entrega 2, en el PC
1. «Dayana» con la voz real activa; Whisper (remoto y local, forzando el fallo del remoto); Piper responde; «para» corta.
2. **La isla, siempre visible** (D-79 = no):
   - aparece al iniciar sesión;
   - encima, sin foco, fuera de Alt+Tab y de la barra de tareas;
   - 125 % y 150 %; dos monitores;
   - si se mata su proceso, el demonio la relanza;
   - **PN-8:** en los cuatro bordes queda horizontal, centrada y dentro del área de trabajo (también con la barra de tareas a un lado).
3. Una aprobación rápida desde la isla; **S5 repetido sobre la isla** (`SendInput` → se ignora); pulsar la isla abre la ventana.
4. **Barrera de la voz:** `piper.exe` y `dayana-stt.exe`/`whisper-cli.exe` corren con el token restringido y dentro del *job* (Process Explorer); una `ORT_DYLIB_PATH` puesta en el entorno no cambia la DLL cargada.
5. El bloqueo para el micrófono; SMTC pausa la música; volumen; batería; apagar pide aprobación; cerrar `explorer` se rechaza.
6. Las vistas de historial, notas, acciones y ajustes; el acento del sistema; el alto contraste; el Narrador.
7. **RAM (M-RAM con la isla):** reposo ≥ 30 s con **el demonio y la isla < 100 MB** en total; una conversación; vuelta a reposo. Si se supera, se para y se escala.
8. **N1 (ronda 2):**
   - un hijo con barrera lee su modelo de `Dayana-models`, pero no puede escribirlo, borrarlo ni renombrarlo;
   - un `.onnx` del VAD alterado a mano hace que la voz no arranque y se diga.

---

## Entrega 3: Meet, Wi-Fi, Bluetooth y `pdftotext`

### W-12a · Meet con *loopback* por proceso
- **Requisitos:** RF-07.13, RF-06.5 y CC-01.3 · ADR-69 y ADR-68 (B2) · R-148. **Riesgo:** medio.
- **Entra:**
  - dos capturas que implementan `Source`: el micrófono y `new_application_loopback_client(pid, true)`. El `Sink` (el `.md`) ordena los canales «Tú» y «Otros», sin sumar muestras;
  - el PID de la ventana que elija el usuario;
  - si no se puede, *loopback* de todo el sistema con aviso;
  - Meet se inicia **solo desde la isla** (RF-06.5 y RF-07.13; ni la bandeja ni la ventana, M10);
  - **aviso de OneDrive (B2):** si `Documents\Reuniones` está bajo una carpeta de OneDrive, se avisa **una vez** de que las reuniones se suben a la nube.
- **Pruebas:**
  - la mezcla y el aviso cuando se pasa a todo el sistema (con dobles);
  - el aviso de OneDrive solo sale una vez (estado guardado) y solo si la ruta está bajo OneDrive.
- **G1:** G1-L + banco + G1-W + G1-Wine. **G2:** RR, SFH, PTA, SEC (audio de otros).
- **Depende de:** G3-E2. **G3:** una reunión real en el navegador.

### W-12b · Wi-Fi y Bluetooth
- **Requisitos:** RF-07 y CC-12.4 (contenido ajeno) · ADR-70. **Riesgo:** RF-05.
- **Entra:** WLAN API y WinRT `Radios`/`Bluetooth`, en `dayana-win32` o con `windows`.
- **Pruebas (seguridad):** las mismas excepciones de aprobación de CC-12.4 que en Linux.
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, **SEC**.
- **Depende de:** W-04. **G3:** conectar y desconectar en el PC.
- **Desvío aceptado (E3, 2026-12-04):** `bt_connect` y `bt_disconnect` dan un `Error` claro («Windows no permite conectar ni desconectar por nombre; hazlo desde Configuración»), porque no hay API pública para eso; no se inventan acciones de radio. `wifi_connect` solo es «petición aceptada» y se confirma con `wifi_list`, con un tope.

### W-12c · `pdftotext` en Windows
- **Requisitos:** PN-3 (PDF de 32 KiB, CC-13.8) · ADR-69 (A7) y ADR-70 · D-81. **Riesgo:** medio.
- **Entra:**
  - `pdftotext.exe` (Xpdf, D-81) desde la carpeta de binarios, por ruta absoluta;
  - **con la barrera** de W-07b y **fallo cerrado** (A7);
  - si falta, un mensaje claro.
- **No entra:** descargarlo (lo hace W-13b).
- **Pruebas:** con un doble de `CommandRunner`: el recorte a 32 KiB, el caso de que falte y el de que falle la barrera (no se lanza).
- **G1:** G1-L + G1-W + G1-Wine. **G2:** RR, SFH, PTA, SEC.
- **Ronda 2 de seguridad (orquestadora, 2026-12-04)** · N1:
  - el adjunto se copia a `Dayana-tmp\<aleatorio>\in.pdf`, con `CREATE_NEW` y `D:P(D;;0x000D0156;;;<marcador>)(A;;FR;;;<marcador>)(A;;FA;;;<usuario>)(A;;;;;OW)`;
  - `pdftotext` escribe en stdout;
  - la copia se borra **siempre**, también por error o por tiempo límite, y el demonio vacía `Dayana-tmp` al arrancar;
  - si el binario lee el PDF por stdin, no hay copia (a confirmar).
  - **Prueba (doble de `CommandRunner`):** tras un fallo y tras el tiempo límite, `Dayana-tmp` queda vacía.
- **Depende de:** W-07b. **G3:** adjuntar un PDF.

### G3-E3 · G3 de la entrega 3, en el PC
1. Meet: transcripción de una llamada real, con captura solo de la app elegida, y la vuelta a reposo al acabar. Con `Documents` en OneDrive sale el aviso una vez.
2. Wi-Fi y Bluetooth: listar, conectar y las aprobaciones de CC-12.4.
3. Un PDF adjunto: se extrae el texto; `pdftotext.exe` corre con el token restringido.
4. RAM durante Meet con Whisper local; la vuelta a reposo (demonio + isla).
5. **N1 (ronda 2):** después de adjuntar un PDF, y después de forzar el tiempo límite de `pdftotext`, `Dayana-tmp` queda vacía.

---

## Final: instalador y detección común

### W-13a · Detección del SO, el escritorio y la RAM, y `[ram]` en el demonio
- **Requisitos:** CC-05 y CC-01.4 · ADR-73 (M9) y ADR-67 (`MARKER_SID`) · D-85 y D-88. **Riesgo:** medio.
- **Entra:**
  - una función pura `fn ram_advice(total_mb, avail_mb) -> RamAdvice { Ok, Warn4G, Confirm2G }`;
  - `[ram] total_mb` y `tope_mb = 1024` en la configuración;
  - **validación de `tope_mb` (M9):** entre 512 y la RAM física; si no, se usa 1024, con «tope_mb no válido: se usa 1024» en el registro y en Ajustes;
  - **antes de cargar Whisper local:** si la memoria disponible no basta, **nunca se envía audio a un remoto que el usuario no eligió**. Se dice «no hay memoria para entenderte ahora» en voz y en la isla. El respaldo solo va del remoto al local;
  - `dayana --detect` (el mínimo es de W-08c) añade el SO, el escritorio (`XDG_CURRENT_DESKTOP`) y la RAM (D-88). Lo usan `install.sh` y `install.ps1`;
  - `install.sh` lo usa para avisar.
- **Pruebas:**
  - `ram_advice` en los límites (2048 y 4096);
  - `tope_mb` de 511, 512, la RAM física y la RAM física + 1;
  - **con Whisper local elegido y sin memoria, ningún doble remoto recibe audio** (seguridad y privacidad);
  - **respaldo** del remoto al local (CC-03.3);
  - la salida de `--detect` es estable (formato clave=valor) y conserva las claves de W-08c.
- **G1:** G1-L + G1-W + G1-Wine; `shellcheck` si el mantenedor lo instala. **G2:** RR, SFH, PTA, **ShR** (`install.sh`), SEC.
- **Depende de:** G3-E3. **Hito:** Multi-OS.
- **Lo que pide el instalador de Linux** (`docs/planes/fase-6.md`, F6-U02c; E4, 2026-12-04):
  - los nombres exactos de las claves de `--detect` (SO, escritorio y RAM), fijados y documentados. En Linux funciona **sin el demonio en marcha y sin configuración**, porque `install.sh` lo llama recién compilado, antes de escribir `config.toml`;
  - `--detect` da ya el veredicto `ram_advice` (`Ok` / `Warn4G` / `Confirm2G`), además de `total_mb`, para que `install.sh` no repita los umbrales;
  - la prueba de «salida estable» incluye Linux con `XDG_CURRENT_DESKTOP=GNOME` y con otro valor.
- **Cambio de orden (orquestadora, 2026-12-04):** W-13a depende de **W-04b** (no de W-08c) y va antes que W-08c, que la usa. La lleva E4.

### W-13b · `install.ps1` completo
- **Se parte en dos (2026-12-04, aceptado por la orquestadora; detalle en el #52):**
  - **W-13b-1 (#52), primero:**
    - las preguntas de CC-05;
    - `dayana --set-key <proveedor>`, con la clave por stdin y nunca en argv, guardada con `save_key` y DPAPI, sin registro ni eco;
    - `dayana --init-config` (respuestas por stdin, solo si `config.toml` no existe), en Rust;
    - el aviso de RAM;
    - si arranca al iniciar sesión, con «sí» por defecto;
    - el AUMID de los *toasts* (W-08b): `HKCU\Software\Classes\AppUserModelId\io.github.andresdvst.Dayana`, con `DisplayName` = `Dayana` e `IconUri` = el `dayana.ico` instalado. El `.ico` sale de W-08b, así que W-13b-1 va después de W-08b;
    - la desinstalación completa: no borra `Documents\Reuniones`, solo avisa. `wake_threshold` no se escribe.
  - **W-13b-2 (#88), después de W-09b y W-12c:** las descargas de terceros y los modelos.
- **Requisitos:** CC-05, RF-06.6 y RF-05 · ADR-66, ADR-67, ADR-68 y ADR-73 · D-84 (M8). **Riesgo:** RF-05.
- **Entra (sobre W-08c, con las mismas dos fases):**
  - **descargas con sha256 fijado**, verificado sobre la copia ya protegida en la fase elevada: `piper.exe`, `onnxruntime.dll`, `pdftotext.exe` (Xpdf) y, según R-136, `whisper-cli.exe`;
  - los modelos en `Dayana-models`, con su sha256;
  - las preguntas de CC-05; las claves se escriben sin mostrarse y las cifra `dayana` con DPAPI, nunca el script;
  - el aviso de RAM con `dayana --detect`;
  - **la desinstalación completa:** pregunta si se borran los datos del usuario y las cuatro carpetas, y quita las ACE del registro de Windows.
- **No entra:** lo que ya hace W-08c (carpetas, ACE, clave Run y la copia de los binarios propios).
- **Pruebas:** sin PSScriptAnalyzer ni Pester (D-89); la G3 en el PC.
- **G1:** G1-L + G1-W. **G2:** ShR (PowerShell), **SEC**, SFH, PTA.
- **Depende de:** W-13a y W-08c. **Hito:** Phase 6 · Installer.
- **G3-final:**
  - instalar en limpio, repetirlo y desinstalar (con y sin borrar los datos);
  - arrancar con la sesión, con la isla visible;
  - un binario alterado después de descargarlo y antes de protegerlo no se acepta;
  - `icacls` muestra las ACE del marcador; S6 y S7 repetidas con la instalación real;
  - SmartScreen.

---

## PN-5, PN-6, PN-7 y PN-8 en Linux (ADR-74 y ADR-76)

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
- **Depende de:** W-06a y W-P8 (comparten el objeto D-Bus, la extensión y los Ajustes). **G3:** Linux (#15, en pausa).

### W-P6 · Icono de la carita (Linux)
- **Requisitos:** PN-6 (RF-06.10) · ADR-74. **Riesgo:** bajo.
- **Entra:**
  - `data/icons/dayana.svg` como único origen;
  - `island.js:80`: el micrófono se cambia por la carita;
  - el `.desktop` usa `dayana.svg`.
- **Pruebas:** `gjs` (el icono existe y se carga) y la prueba de la API de St.
- **G1:** G1-L + gjs. **G2:** GSR, SFH, PTA. **Depende de:** W-01b. **G3:** Linux.
- **Al construirla (E3, 2026-12-04):**
  - GNOME Shell 48 solo acepta en `addGroup` un **nombre del tema** (`ctrlAltTab.js:30-45` y `:178-183`), así que la isla y el `.desktop` usan `io.github.andresdvst.Dayana`;
  - el origen es `data/icons/dayana.svg`, con los `<path>` de `character/avatar.svg`;
  - lo instala en `hicolor` el instalador, F6-U03b (#60).
- **MEDIO de la G2 (SFH), justificado:** hasta que el instalador copie el icono, Ctrl+Alt+Tab y el lanzador muestran un icono genérico, sin aviso; antes salía el micrófono.
  - No se añade código: el instalador ya tiene ese paso como criterio (`fase-6.md`, F6-U03b, y el #60), y hoy Linux solo se instala a mano.
  - La unidad lleva `needs real test`.

### W-P7 · Icono del tipo de adjunto (común y GTK)
- **Requisitos:** PN-7 (RF-06.11) · ADR-74. **Riesgo:** bajo.
- **Entra:**
  - `fn attachment_kind(mime_or_ext: &str) -> AttachmentKind { Text, Image, Pdf, Other }` en `dayana-common`;
  - el icono simbólico de Adwaita en la burbuja de GTK;
  - el nombre accesible: «Adjunto de texto: x.txt», «Imagen: …» y «PDF: …».
- **Pruebas:** la tabla de MIME y extensiones (mayúsculas, sin extensión) y el nombre accesible.
- **G1:** G1-L. **G2:** RR, SFH, PTA, TDA. **Depende de:** W-01b. **G3:** Linux.
- **Al construirla (E3, 2026-12-04), desvíos:**
  - no se crea `AttachmentKind`: se reutiliza `AttachKind {File, Image, Pdf}`, que ya existía; `File` hace de «Text»;
  - no hay `Other` ni MIME: la ventana solo tiene la ruta;
  - `attach_kind(path)` pasa de `dayana-ui` a `dayana-common`;
  - la burbuja reconoce la línea del adjunto con `parse_attach_line`, la inversa de `attach_line` (marcado con `shortcut:`).
- **MEDIO de la G2 justificados:**
  - **TDA, «Adjunto de texto» para `File`:** lo que llega a la burbuja como `File` es texto.
    - El selector solo admite texto, imágenes y PDF (`FILE_FILTERS`), y la ventana no acepta arrastrar archivos.
    - El demonio solo enmarca como texto el UTF-8 (`Attached::Text`).
    - El «otro» de RF-06.11 no llega a la burbuja. Si algún día llega (arrastrar archivos, otros tipos), hace falta `Other`.
  - **PTA, `attachment_row` sin prueba automática:** el proyecto no tiene pruebas de widgets GTK. Lo puro (icono, nombre accesible y separación de líneas) sí está probado. El icono y lo que lee Orca se comprueban en la G3 de Linux.
  - **SFH, texto tecleado con el mismo prefijo:** sale con icono. Es solo estético, y está marcado con `shortcut:` en `window/turns.rs`.

### W-P8 · Posición de la isla (común y Linux)
- **Requisitos:** PN-8 (RF-06.12) · ADR-76. **Riesgo:** bajo.
- **Entra:**
  - `[ui] island_position = "top" | "right" | "bottom" | "left"`, con `top` por defecto; un valor desconocido se trata como `top`;
  - `fn island_origin(work_area: Rect, size: Size, position: IslandPosition) -> Point` en `dayana-common`: siempre horizontal, centrada en el borde elegido y dentro del área de trabajo;
  - la propiedad D-Bus `IslandPosition` (`s`);
  - la extensión recoloca con `_reposition()` al cambiar la propiedad; con un valor desconocido, `top`;
  - el selector «Posición de la isla» en los Ajustes de GTK.
- **Pruebas:**
  - `island_origin` en los 4 bordes con áreas de trabajo desplazadas (con un panel a un lado): el rectángulo resultante cabe dentro del área y está centrado en ese borde;
  - un valor desconocido en la configuración → `top`;
  - la propiedad `IslandPosition` aparece en la prueba del contrato;
  - `gjs`: `_reposition()` con los 4 valores y con uno desconocido.
- **G1:** G1-L + gjs. **G2:** RR, SFH, PTA, **GSR**, TDA.
- **Depende de:** W-01b. Va antes que W-P5 (comparten el objeto D-Bus, la extensión y los Ajustes). **G3:** Linux.

---

## Dudas: resueltas en el G0 (2026-12-04)

- **D-77 · Licencia de Slint:** aceptado. GPL-3.0-only como excepción solo para los crates de Slint en `deny.toml` (W-06b).
- **D-78 · WinUI 3:** aceptado. Se vuelve a evaluar en 2027, o antes si M-RAM falla.
- **D-79 · La isla en reposo:** **no**. La isla está siempre visible, también en Windows (W-10a). RF-06.2, RF-03.4 y RF-06.6 no cambian.
- **D-80 · AppContainer:** aceptado. Aplazado; se usan el *job* y el token (W-07s y W-07b).
- **D-81 · `pdftotext`:** aceptado. Xpdf con el sha256 fijado y con barrera (W-12c y W-13b).
- **D-82 · Compilar en la VPS:** aceptado. El PC no necesita Rust.
- **D-83 · Firmar los exe:** aceptado. Al principio, sin firmar.
- **D-84 · `install.ps1` en dos fases:** aceptado (W-08c y W-13b).
- **D-85 · El tope de RAM:** aceptado. 1 GB, con avisos por debajo de 4 GB y de 2 GB, y sin límite duro (W-13a).
- **D-86 · Cómo se instala antes del final:** **se adelanta el instalador**. W-08c es el `install.ps1` básico de la entrega 1. W-07s sigue con la ACE puesta a mano en una carpeta de prueba.
- **D-87 · El SID marcador:** resuelta en ADR-67 (`dayana-win32::MARKER_SID`, que se obtiene con `dayana --detect`).
- **D-88 · Detección común:** aceptado. `dayana --detect`: lo mínimo en W-08c y el resto en W-13a.
- **D-89 · Herramientas:** aceptado. Sin PSScriptAnalyzer ni Pester; ShR (PowerShell) + SEC; `embed-resource` solo tras SEC (o `windres`).
- **D-90 · Escritorio privado para `run_command`:** **sí** (W-07b).
- **D-91 · Alcance de la barrera:** aceptado. No contiene código malicioso aprobado (R-134).
- **D-92 · Solo se aprueba con *nonce*:** aceptado (W-05).
- **D-93 · UAC desactivado:** aceptado. `sudo` se rechaza (W-08a).
- **D-94 · Las dependencias de Slint:** aceptadas, con las reglas de `deny.toml` (W-00 y W-06b).
- **D-95 · ACL de los binarios incorrecta al arrancar:** aceptado. Fallo cerrado (W-04).

**Alternativas:** todas las propuestas se aceptaron, salvo D-79 (isla siempre visible) y D-86 (instalador adelantado).

## Tabla para los issues

| ID | Título | Etiquetas | Hito | Depende de |
|---|---|---|---|---|
| W-00 | Cadena de compilación de Windows en la VPS | type: chore, priority: high, os: common | Windows | — |
| W-01a | Mover lo de Linux a platform/linux (dayana) | type: chore, priority: high, os: linux | Windows | W-00 |
| W-01b | Mover lo de Linux a platform/linux (voz, ui, stt) | type: chore, priority: high, os: linux, area: voice | Windows | W-01a |
| W-02a | Costuras: write_atomic, Paths y rutas protegidas | type: feature, priority: high, os: common, area: data | Windows | W-01b |
| W-02b | Source sin AsFd | type: chore, priority: medium, os: common, area: voice | Windows | W-01b |
| W-03 | Crate dayana-win32: DPAPI, DACL al crear y MARKER_SID | type: security, priority: high, os: windows | Windows | W-01b |
| W-07s | Pico de la barrera (token de 7 SID) en el PC | type: security, priority: critical, os: windows, area: tools, needs real test | Windows | W-03 |
| W-04a | dayana-common compila en Windows: Db, write_atomic, Secrets con DPAPI | type: security, priority: high, os: windows, area: data | Windows | W-02a, W-03 |
| W-04b | dayana compila en Windows: lo de Linux tras cfg con stubs | type: chore, priority: high, os: common | Windows | W-04a, W-02b |
| W-04c | Demonio en Windows en modo texto (modo texto; lo crítico se deniega) | type: feature, priority: high, os: windows, area: providers | Windows | W-04b |
| W-05 | Tubería con nombre: DACL, nonce y digest (RNF-04) | type: security, priority: high, os: windows, area: approvals | Windows | W-04 |
| W-06a | Textos de la interfaz en dayana-common | type: chore, priority: medium, os: common, area: window | Windows | W-01b |
| W-06b | Ventana Slint mínima con aprobación protegida | type: feature, priority: high, os: windows, area: window | Windows | W-05, W-06a |
| M-RAM | Medir la RAM de Slint en el PC | type: performance, priority: high, os: windows, needs real test | Windows | W-06b |
| W-07a | Lista negra, rutas protegidas y normalización de Windows | type: security, priority: high, os: windows, area: approvals | Windows | W-02a |
| W-07b | run_command: barrera completa y fallo cerrado | type: security, priority: high, os: windows, area: tools | Windows | W-07s, W-04, W-07a |
| W-08a | --shell-op (papelera y open) y sudo con UAC | type: security, priority: high, os: windows, area: approvals | Windows | W-06b, W-07a, W-07b |
| W-08b | Bandeja, toast e icono .ico | type: feature, priority: medium, os: windows, area: window | Windows | W-04, W-06b |
| W-08c | install.ps1 básico: ACL, clave Run y binarios | type: security, priority: high, os: windows, area: installer, needs real test | Windows | W-04, W-06b |
| W-09a | Audio WASAPI, bloqueo y onnxruntime por ruta | type: feature, priority: high, os: windows, area: voice | Windows | G3-E1 |
| W-09b | Whisper y Piper con barrera | type: security, priority: high, os: windows, area: voice | Windows | W-09a, W-07b |
| W-10a | Isla de Windows siempre visible y su posición (PN-8) | type: feature, priority: high, os: windows, area: island | Windows | W-09a, W-06b, W-P8 |
| W-10b | Música, volumen, energía y apagado | type: feature, priority: medium, os: windows, area: tools | Windows | W-04 |
| W-10c | Fondo, captura, cerrar procesos y wt | type: feature, priority: medium, os: windows, area: tools | Windows | W-04, W-08a, W-10b |
| W-11a | Ventana: historial y notas | type: feature, priority: medium, os: windows, area: window | Windows | M-RAM, W-10a |
| W-11b | Ventana: acciones, ajustes, acento, adjuntos y posición de la isla | type: feature, priority: medium, os: windows, area: window | Windows | W-11a, W-P5, W-P7 |
| W-12a | Meet con loopback por proceso | type: feature, priority: medium, os: windows, area: voice | Windows | G3-E2 |
| W-12b | Wi-Fi y Bluetooth | type: feature, priority: low, os: windows, area: tools | Windows | W-04 |
| W-12c | pdftotext en Windows con barrera | type: feature, priority: low, os: windows, area: tools | Windows | W-07b |
| W-13a | Detección común y tope de RAM | type: feature, priority: medium, os: common, area: installer | Multi-OS | G3-E3 |
| W-13b | install.ps1 completo: descargas, modelos y preguntas | type: feature, priority: medium, os: windows, area: installer | Phase 6 · Installer | W-13a, W-08c |
| W-P5 | Color de acento (PN-5) | type: accessibility, priority: low, os: common, area: window | Windows | W-06a, W-P8 |
| W-P6 | Icono de la carita (PN-6) | type: feature, priority: low, os: linux, desktop: gnome, area: island | Windows | W-01b |
| W-P7 | Icono del tipo de adjunto (PN-7) | type: accessibility, priority: low, os: common, area: window | Windows | W-01b |
| W-P8 | Posición de la isla (PN-8) en Linux | type: feature, priority: low, os: common, desktop: gnome, area: island | Windows | W-01b |

---

## Apéndice · Cambios propuestos a REQUERIMIENTOS v0.40

> **Con las decisiones del G0 (2026-12-04).** D-79 = no: RF-06.2, RF-03.4 y RF-06.6 **no cambian**.

1. **RNF-01**
   - *Ahora:* funciona en Debian 13 · GNOME 48 · Wayland · i5-7300U sin GPU.
   - *Nuevo:* «Multi-SO, por este orden: **Windows 11** (referencia: LTSC 2024, i5-7300U, 16 GB, sin GPU dedicada) → **Linux** con GNOME 48 en Wayland (después KDE Plasma, Hyprland, XFCE y Cinnamon) → **macOS**. El núcleo es común; lo propio de cada SO va en `platform/<so>` (ADR-62)».
2. **CC-01.1**
   - *Ahora:* la isla en JavaScript porque GNOME lo exige.
   - *Nuevo:* añadir «En Windows, la isla y la ventana son Slint, en Rust (ADR-63)».
3. **CC-01.2**
   - *Ahora:* en reposo, la captura, el VAD y el detector.
   - *Nuevo:* añadir «En Windows, la captura es WASAPI dentro del proceso, sin `pw-record`».
4. **CC-01.3**, tabla:
   - añadir «En Windows, Whisper, Piper y `pdftotext` son siempre procesos hijo con la barrera de ADR-67».
5. **CC-01.5**
   - *Ahora:* se mide en el equipo del usuario.
   - *Nuevo:* añadir «En Windows se mide por entrega (G3-E1, E2 y E3) y antes de portar todas las vistas (M-RAM): reposo ≥ 30 s, conversación y vuelta a reposo. El reposo cuenta el demonio y la isla, siempre visible».
6. **CC-03.5**
   - *Ahora:* configuración en `~/.config/dayana`; las API keys en un archivo legible solo por el usuario.
   - *Nuevo:* añadir «En Windows: `config.toml` en `RoamingAppData\Dayana`, y las claves en `LocalAppData\Dayana\secrets.bin`, cifradas con DPAPI y con una DACL creada con el archivo: el usuario y SYSTEM, y denegada al SID marcador de la barrera (ADR-67 y ADR-68)».
7. **CC-05**
   - *Ahora:* un script `.sh` con preguntas que lo instala todo.
   - *Nuevo:* «Un instalador por SO con la misma detección común (`dayana --detect`: SO, escritorio y RAM):
     - `install.sh` (Linux);
     - **`install.ps1`** (Windows), en **dos fases**: sin elevar (HKCU, la clave Run, las ACE del marcador y las preguntas) y con un solo UAC (copiar a `%ProgramFiles%\Dayana`, poner su ACL y verificar el sha256 sobre la copia ya protegida).

     **Tope de RAM:** `[ram] tope_mb = 1024`, válido entre 512 y la RAM física; por debajo de 4 GB físicos, un aviso; por debajo de 2 GB, se pide confirmación. No hay límite duro en marcha, y nunca se envía audio a un Whisper remoto que el usuario no eligió (ADR-73)». Se quita «Rust actualizado» en Windows (D-82).
8. **RF-05.5**
   - *Ahora:* `sudo` siempre con su ventana, comando exacto y qué hace.
   - *Nuevo:* añadir «En Windows, el equivalente es la elevación:
     - primero la ventana de Dayana (`--sudo`), con la ruta del exe y la cadena exacta de argumentos, y después **UAC**;
     - solo se admite un `.exe` de una carpeta que solo escriben los administradores;
     - sin capturar la salida;
     - con UAC desactivado, se rechaza.

     La contraseña o el consentimiento los gestiona Windows y nunca pasan por Dayana ni por el modelo (ADR-66)».
9. **RF-06.9 (nuevo, PN-5) · Color de acento:** «`[ui] accent = "system" | "#RRGGBB"`. Por defecto, `#A78BFA` en Linux y `system` en Windows. El contraste se ajusta a 4,5:1 o más. Con el alto contraste del sistema se usan los colores del sistema».
10. **RF-06.10 (nuevo, PN-6) · Icono:** «La carita de Dayana (`data/icons/dayana.svg`) es el icono de la app, de la isla de Linux y de la bandeja de Windows; ya no el micrófono».
11. **RF-06.11 (nuevo, PN-7) · Icono del adjunto:** «La burbuja del adjunto muestra un icono por tipo (texto, imagen, PDF u otro) y un nombre accesible ("PDF: x.pdf")».
12. **RF-06.12 (nuevo, PN-8) · Posición de la isla:** «En Ajustes se elige dónde va la isla: `[ui] island_position = "top" | "right" | "bottom" | "left"`, con `top` por defecto. Siempre horizontal, centrada en el borde elegido y dentro del área de trabajo. Un valor desconocido se trata como `top`. Vale para todos los SO (ADR-76)».
13. **RNF-04**
    - *Ahora:* nada crítico se ejecuta sin aprobación.
    - *Nuevo:* añadir «…y solo los procesos de Dayana pueden pedirlo o aprobarlo.
      - **Linux:** D-Bus con la comprobación de `/proc/<pid>/exe` y el anclaje a la isla (ADR-28).
      - **Windows:** la tubería con nombre `\\.\pipe\dayana-<SID>` con una DACL mínima; la comprobación mutua de cliente y servidor; un *nonce* por cada hijo lanzado por el demonio; y la aprobación con el *digest* de lo que se mostró. Además, «Aprobar» se activa tras 1,5 s y descarta la entrada inyectada (ADR-64 y ADR-65)».
14. **CC-02**
    - *Ahora:* fases 1-5 para Linux.
    - *Nuevo:* añadir «**Fase W (Windows):** entrega 1 (texto, aprobaciones, ventana, `run_command`, UAC, bandeja e `install.ps1` básico) → entrega 2 (voz e isla) → entrega 3 (Meet, Wi-Fi, Bluetooth y `pdftotext`) → instalador completo. Plan: `docs/planes/fase-W.md`».
15. **CC-07.1** (lista negra)
    - *Nuevo:* añadir «En Windows, las mismas categorías de F2.3 con sus equivalentes (tabla de ADR-70): `certutil` y `bitsadmin` cuentan como red; los metacaracteres de `cmd` y los intérpretes, como no analizables. `open` sin preguntar solo para URL `http(s)`».
16. **Historial, nueva fila:** `| 0.40 | 2026-12-04 | **Multi-SO, Windows primero** (ADR-62 a 76, ronda de seguridad incluida; G0 de la fase W): plataforma Windows en RNF-01; CC-05 con install.ps1 en dos fases (básico en la entrega 1), detección común y tope de RAM de 1 GB; RF-05.5 con UAC (solo .exe, sin salida, rechazo sin UAC); la isla siempre visible también en Windows (D-79 = no); CC-01, CC-03.5 y CC-07.1 para Windows; RNF-04 con la tubería (DACL, nonce y digest); PN-5 a PN-8 pasan a RF-06.9 a RF-06.12 |`
