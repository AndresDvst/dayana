# Fase 6: instalador (plan)

> **Estado:** **G0 aprobado (2026-11-16, CC-12.7; O-1 = (a), desde la ventana).** Las decisiones de diseño ya están tomadas en CC-12 (cierra P-21). Este plan solo las reparte en unidades.
>
> **Destino:** `docs/planes/fase-6.md`.
>
> **Base:**
> - `docs/arquitectura.md`, «Fase 6: diseño (2026-11-16)»: ADR-53 a ADR-57, F6.0 a F6.8 y R-98 a R-107;
> - `REQUERIMIENTOS.md`: **CC-12** (manda sobre las «Preguntas para el G0» de la arquitectura), CC-05, RF-06.6, CC-11.1, CC-03 y RF-05;
> - `docs/planes/exploraciones/F6-inventario.md`;
> - `docs/planes/plan-general.md`, fichas F6-U01 a F6-U04;
> - CLAUDE.md §4, §6.1, §7 y §8.
>
> **Condición previa (CC-11.1 y CC-12.6):** las unidades de F6 se implementan cuando terminen el plan de mejoras del PC y su G3. Este G0 se puede aprobar antes.
>
> **Modo ponytail:** el cambio completo más pequeño que cumpla CC-05, RF-06.6 y CC-12. Lo descartado va en una línea por unidad y en §6.

---

## 0. Antes de empezar

### 0.1 De F6.3 a este plan

| F6.3 (arquitectura) | Este plan | Motivo |
|---|---|---|
| F6-U01 | **F6-U01**, igual, con Piper en `/opt` (CC-12.2) | Unas 165 líneas de Rust. Con Piper entra RF-05, así que lleva la G2 completa igualmente. Partirla solo añadiría una ronda de G2 |
| F6-U02 | **F6-U02a** (estructura, fase 0, plan y confirmación, apt, compilación y binarios) + **F6-U02b** (preguntas, `config.toml` y `secrets.toml`) | Los secretos quedan solos en una revisión, con SEC centrado en ellos |
| F6-U03 | **F6-U03a** (descargas verificadas, Piper en `/opt` y referencias) + **F6-U03b** (PipeWire, unidad, `.desktop`, extensión, `--check`, resumen y README) | Cada mitad cabe en una revisión, y U03b espera al `.conf` del usuario. U03a no |
| *(se caía)* | **F6-U04**, `install.sh --uninstall` | **CC-12.3** |
| F6.4, «fuera de F6» | **F6-SECa** (política de RF-05) + **F6-SECb** (`set_authorizer`) | **CC-12.4**: una unidad aparte, en paralelo. Se parte porque los crates, los revisores y el riesgo son distintos |
| F6-cierre | igual | — |

### 0.2 Orden y paralelo

**Grafo de dependencias:**

```
F6-U01 ──┬──────────────► F6-U03a ─► F6-U03b ─► F6-U04 ─► F6-cierre
         │                   ▲          ▲  (.conf del usuario)
F6-U02a ─► F6-U02b ──────────┘          │
         (su G1 cruzada necesita U01 en main)
F6-SECa ─► F6-SECb ───────────────────────────────────────► F6-cierre
```

**Carriles** (como mucho 3 unidades a la vez; CLAUDE.md §7, «Paralelo»):

| Carril | Unidades, en serie | Worktree | ¿Compila? |
|---|---|---|---|
| **A · Rust del instalador** | U01 | `.worktrees/F6-U01` (rama `f6-u01`) | sí (1 `cargo`) |
| **B · Shell** | U02a → U02b → U03a → U03b → U04 | Una por unidad: `.worktrees/F6-U02a`…, cada una creada desde `main` cuando se fusiona la anterior | **no**. Solo `bash`, `shellcheck` y dobles. No cuenta para el tope de `cargo` |
| **C · SEC** | SECa → SECb | `.worktrees/F6-SECa` y después `.worktrees/F6-SECb` | sí (1 `cargo`) |

- **Primera ola:** U01, U02a y SECa a la vez. Son 2 `cargo` (A y C), lo que permite la regla del 2026-11-16, con `CARGO_BUILD_JOBS=3` y `nice -n 10` para compilar. Si la carga pasa de unos 10, A y C se turnan.
- **Orden de fusión:** primero **U01**, después **SECa**, que se rebasa sobre `main` (los dos pueden tocar `main.rs`; ver C5). SECb toca otro crate (`dayana-common/db`) y no choca con nada.
- **U02b** se escribe en paralelo con U01, pero su **G1 con la validación cruzada** (R-107) se ejecuta en `main` después de fusionarla, donde ya existe `target/debug/dayana` con `--check`. En el worktree esa parte se salta con un AVISO.
- **U03a** necesita U01 en `main`: Piper ya se busca en `exe.parent()/piper`. También necesita U02b.
- **U03b** necesita el `.conf` de PipeWire del PC (§3).

### 0.3 Decisiones de este plan

1. **`rustup`:** cuenta como presente si `command -v rustup` lo encuentra o si existe `~/.cargo/bin/rustup`. En la VPS está instalado desde rustup.rs, no con apt: `dpkg` no tiene ningún paquete `rustup`. Solo entra en la lista de apt (y con él el aviso de que «apt QUITA rustc y cargo») si no aparece de ninguna de las dos formas. Se compila con `rustup run <channel> cargo build --release --locked`, así que no depende del `PATH`.
2. **Las comprobaciones de lo que es de root** (los 3 binarios, los 2 enlaces y `piper/piper` en `/opt`) son funciones que reciben la ruta como argumento (`same_file a b`, `link_is l t`, `sha_is f suma`). Se prueban con archivos temporales.
   - En la prueba de la segunda ejecución se sustituyen después del `source`, porque sin `sudo` no se puede crear nada en `/opt`.
   - Lo mismo vale para la tabla de descargas (se cambia por *fixtures* pequeñas con su suma) y para `run_check`.
   - **No** hay variables de entorno ni `--prefix` para el usuario (F6.8).
3. **Un solo doble** `scripts/test-install/double`, enlazado con cada nombre (`sudo`, `dpkg-query`, `curl`, `rustup`, `cargo`, `systemctl`, `gnome-extensions`, `gnome-shell`, `gsettings`, `pw-dump`, `journalctl`). Hace tres cosas:
   - guarda su argv (`%q`) y su entorno (`env -0`) en `$LOG/<nombre>.log`;
   - responde con `$CANNED/<nombre>.out` y `.rc`;
   - **no ejecuta nada**.

   `test-install.sh` aborta antes de empezar si `command -v sudo` no es el doble, o si se ejecuta como root.
4. **Ninguna *fixture* de las pruebas de shell se sube al repositorio** si su nombre coincide con `.gitignore` (`*.wav`, `*.onnx`, `*.bin`, `secrets*`, `.env*`). Las crea `test-install.sh` al vuelo en el temporal (lección de F2-U17).
5. **`/usr/local/bin/dayana` o `dayana-ui` ya existen y no son un enlace a `/opt/dayana`:** el instalador se para con 1 («ya existe … y no es de Dayana»). No los pisa con `ln -sfn`.
6. **El orden de las preguntas:** todas van en la fase 1, antes del plan. Cada unidad añade la suya:
   - U02b, los proveedores y Whisper;
   - U03a, la carpeta de las referencias;
   - U03b, el arranque automático.
7. **F6-SECa no crea ningún `Reason` nuevo.** Se toca la menor cantidad posible de `match` exhaustivos y tablas.
   - `lock` y `suspend` repetidos → `Confirm(Power)`, de la misma familia que RF-05.10.
   - La ráfaga de cierres de procesos → `Confirm(External)`.
   - Los dos se aprueban por la isla, por la ventana o por voz, con la regla de siempre.
8. **Los plazos de SECa usan `tokio::time::Instant`** (monotónico), para que las pruebas puedan pausar el reloj. En Linux no cuenta el tiempo suspendido, así que el plazo es de **tiempo despierto**. Se acepta: detecta igual un bucle tras volver de suspender.
9. **«Desconectar Google» en U04 no lleva código Rust.** `DisconnectGoogle` solo lo acepta `Window` (`caller.rs:538`).
   - El desinstalador mira si existe la clave `gcal_refresh` con `grep -q` (solo el código de salida; nunca lee ni muestra el valor).
   - Con el servicio todavía en marcha, abre `/opt/dayana/dayana-ui`, pide pulsar Ajustes → Cuentas → Desconectar, y espera a que el usuario pulse Enter.
   - La alternativa, `dayana --google-logout` (unas 30 líneas que reutilizan `GoogleAuth::revoke`), queda como **O-1** para el G0.

### 0.4 Reglas comunes de los encargos

**G1 Rust** (U01, SECa y SECb), con las puertas aligeradas:

```
cargo fmt --all -- --check
CARGO_BUILD_JOBS=3 nice -n 10 cargo clippy --all-targets --all-features -- -D warnings
CARGO_BUILD_JOBS=3 cargo test --workspace     # una vez; ×3 al fusionar en main y al cerrar la fase
cargo deny check
grep -rn "allow(unsafe_code)" crates           # solo las excepciones de ADR-22 y los set_var de las pruebas
```

- **U01 toca `crates/dayana/src/voice/`**, pero no `dayana-voice`: el banco (`--features bench`) solo se pasa en el cierre.
- **SECb:** `git diff main -- Cargo.lock` tiene que salir **vacío**. Activar la feature `hooks` de rusqlite no añade ningún crate (`hooks = ["wal"]`, y `wal = []` en rusqlite 0.41.1).

**G1 Shell** (U02a a U04):

```
bash -n install.sh scripts/test-install.sh scripts/test-install/double
shellcheck -x install.sh scripts/test-install.sh scripts/test-install/double   # limpio
bash scripts/test-install.sh                    # sin sudo, sin red, HOME temporal
grep -nE 'set -x|set -a|BASH_COMMAND|<<<' install.sh   # vacío (ADR-54)
git ls-files -o -i --exclude-standard scripts data      # vacío (§0.3.4)
```

- Antes de cada `commit`, `git diff --staged` no puede llevar claves, `.wav` ni modelos.

**Pruebas:**
- **Rust:** sin red, sin D-Bus real y sin `sudo`. `HOME`, `XDG_CONFIG_HOME` y `XDG_DATA_HOME` en un `TempDir`. La sonda de Landlock se inyecta.
- **Shell:**
  - `HOME` temporal y una copia mínima del repositorio en un temporal (`install.sh`, `rust-toolchain.toml`, `data/` y `extension/`);
  - dobles en `PATH`;
  - funciones cargadas con `source` (el `main` está protegido por `[[ "${BASH_SOURCE[0]}" == "$0" ]]`);
  - las respuestas, por stdin.
- **Nada real** fuera del temporal, salvo la prueba de `ETXTBSY` (§0.6), que usa `install` y `sleep` reales sobre archivos del temporal.

**Secretos (CLAUDE.md §3.4):**
- Las claves se leen con `read -rs` y se escriben con `printf` (orden interna) a un `mktemp` de la carpeta (`umask 077`), seguido de `mv`. Después, `unset`.
- Nunca van en el argv ni en el entorno de un proceso externo, ni en un *here-string*.
- En `test-install.sh`, **la clave falsa no puede aparecer** en ningún `$LOG/*.log`, ni en la salida del instalador, ni en la de `--check`.

**Revisores de la G2:**
- R = `rust-reviewer`, SH = `shell-reviewer`, GS = `gnome-shell-reviewer`, SEC = `security-reviewer`, SF = `silent-failure-hunter`, PT = `pr-test-analyzer`, TD = `type-design-analyzer` y DB = `database-reviewer` (**SQLite, no PostgreSQL**).
- A todos se les pide **solo informe**, con cada hallazgo clasificado CRÍTICO / ALTO / MEDIO / BAJO y con archivo:línea.
- A SH y a SEC se les recuerda que ignoren npm y web, y que `shellcheck` es la G1.

**RAM (CC-01):** el RSS en reposo en la VPS después de U01 y de SECa debe ser el del cierre de F5 (11,3 MB) ± 3 MB. En el PC se mide en el cierre (§4).

### 0.5 Datos que hay que confirmar antes de cada encargo

| # | Unidad | Dato | Cómo / si no se cumple |
|---|---|---|---|
| C1 | U01 | **Paso 1, `code-explorer`:** (a) la **contradicción 10** del inventario: el registro antes de apagar de M3 y el error 11; (b) la forma real de `user_paths`, `Config::load`, `Secrets::load`, `GCAL_PARTIAL`, el `Display` de `barrier::Failure`, `dayana_voice::vad::{MODEL_SHA256, sha256_hex}` y la visibilidad de `barrier` y `check_pieces` desde un `check.rs` nuevo; (c) todos los llamadores y *fixtures* de `PiperConfig::system`, `check_piper` y `data_dir/piper` (`tests/voice.rs:918`, `tests/voice_stt.rs:1814`, `tests/voice_tts.rs:1719` y `tests/security.rs:993,1010`) | **Lo que ya vio el planner:** M3 está hecho (`docs/construccion/README.md:101`, `97a8667`). Y `systemctl` no aparece en `crates/dayana/src` fuera de las herramientas y la lista negra, así que el error 11 parece cerrado en F5-cierre-a (`notas-reparto.md:1`). Si `code-explorer` lo confirma, **se tachan las dos cosas en este plan, sin código**. Las rutas protegidas de `security.rs` se quedan como están: `data_dir` sigue protegido · **✅ C1 hecha (c4, 2026-11-16, `docs/planes/exploraciones/F6-U01.md`):** M3 y el error 11 **están hechos** (se tachan, sin código); falta en los archivos de U01 `crates/dayana-voice/src/vad/mod.rs` (`MODEL_SHA256` es privada); `security.rs` 993/1010 → 1054/1071; `--check` entra en `UsageError`/`parse_daemon_args`; 5 dudas para el G0 |
| C2 | U02b | El esquema de `config.toml` (`ProviderConfig`: `kind`, `model`, `images`, `project`, `location`; `[voice]`: `stt`, `wake_threshold`…), los nombres de las claves de `secrets.toml` de cada proveedor y de cada Whisper remoto, la regla de `check_vertex_chars` y el modelo «de hoy» de Groq, OpenRouter y Anthropic | El orquestador lee `crates/dayana-common/src/{config,secrets}.rs`, `~/.config/dayana/config.toml` (no los secretos) y `config.toml.bak-2026-11-13`. `images` de los modelos por defecto: el mismo valor que tiene hoy la configuración · **✅ C2, parte de código (c4, 2026-11-16, `docs/planes/exploraciones/F6-U02b.md`):** esquema, claves (`ProviderKind::name()`; Whisper remoto reutiliza la del proveedor; `FUNCTION_ID` de Riva fijo en el código), `check_vertex_chars` y sin modelos por defecto en el código. ⚠ El `config.toml` de la VPS es la configuración antigua: el `images` vigente se confirma en el PC |
| C3 | U03a | Las sumas y URL. **sha256 ya localizados:** Whisper `ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb` (F3P:256), Silero `1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3` (F3P:508), tar de Piper `a50cb45f355b7af1f6d758c1b360717877ba0a398cc8cbe6d2a7a3a26e225992` (C/F3-U05.md:43), Daniela `.onnx` `7ceb1fc0…c985` y `.onnx.json` `aedbf696…852b` (MPC:1317). **`piper/piper` ✅ (c4, 2026-11-16):** `12672a94ca6716e5a8f335cfa68bf43bd9a33284960e3f9d16b85090bf7aab6b` (ELF x86-64, 4 999 768 bytes, del tar de 2023-11-14 ya verificado) | Sacado con `sha256sum ~/.local/share/dayana/piper/piper` en la VPS (solo lectura). Las URL se copian de F3P y MPC:1317 |
| C4 | U03b | (a) El `.conf` de PipeWire del PC; (b) si `LogFilterPatterns` filtra en una unidad de usuario (R-101); (c) que `gnome-extensions pack --extra-source` acepta una carpeta (`character`) | (a) Lo da el usuario (§3). (b) Ver §0.6. (c) `gnome-extensions` no está en la VPS (no tiene `gnome-shell`). Se usa un doble y se confirma en la G3 del PC. Si no acepta carpetas, se pasa un `--extra-source` por cada archivo de `character/` |
| C5 | SECa | **`code-explorer`:** si hay **un solo `Executor`** compartido por los canales de voz y de texto, dónde se conoce el `Ok` de una acción ejecutada (para anotarla) y todos los `PolicyEnv { … }` literales: `gmail_tests.rs`, `tools/{command,mail_tests,notes,claude_code,process,desktop}.rs`, `rf05_e2e_tests.rs`, `blacklist/search.rs`, `calendar_tests.rs`, `paths.rs` y `desktop/youtube.rs`. También si SECa toca `main.rs` | Si hay dos ejecutores, el registro de lo reciente va en `DaemonContext` y se pasa en `ToolCtx`. Se ajusta el encargo, sin cambiar la regla |
| C6 | SECb | Qué órdenes SQL emite la escritora de notas: `SAVEPOINT`, CTE o funciones | `code-explorer` o una lectura de `db/notes.rs`. Lo que use, se permite. Lo demás se niega |

### 0.6 Lo que la arquitectura dejó «sin comprobar»

| Dato | Estado | Dónde se resuelve y cómo |
|---|---|---|
| **El paquete del cargador SVG** | ✅ **Resuelto ahora** (solo lectura): `/usr/lib/x86_64-linux-gnu/gdk-pixbuf-2.0/2.10.0/loaders/libpixbufloader_svg.so` pertenece a **`librsvg2-common:amd64`** (`/var/lib/dpkg/info/librsvg2-common:amd64.list:8`, el equivalente a `dpkg -S`) | U02a lo pone en la lista de ejecución tal cual |
| **`install` con `ETXTBSY`** | Sin comprobar: se supone que `install` borra el destino antes de copiar | **U02a**, con una prueba real sin `sudo` en `test-install.sh`: se copia `/bin/sleep` a `$TMP/x`, se lanza `$TMP/x 30 &` y se hace `install -m 755 /bin/true $TMP/x`. Tiene que salir con 0, y el proceso tiene que seguir vivo. Si falla, el paso 5 copia a `x.new` y hace `mv` (con `sudo`), y se cambia el bloque de ADR-53 |
| **`LogFilterPatterns` en las unidades de usuario** (R-101) | Sin comprobar. La VPS tiene systemd **257.13** (dpkg) y un gestor de usuario (lo usa `test-measure-ram.sh`) | **Antes del encargo de U03b**, el orquestador ejecuta en la VPS una unidad transitoria, como `test-measure-ram.sh`: `systemd-run --user --collect -p Type=exec -p 'LogFilterPatterns=~^Schema error' sh -c 'echo "Schema error x"; echo ok'` y después `journalctl --user -u <unidad>`. **Si filtra:** la línea se queda. **Si no:** también se queda (no hace daño), se anota R-101 como BAJO aceptado y en la G3 del PC se cuentan las líneas. Nada de código |
| **`gnome-extensions enable` antes de volver a entrar** | Sin comprobar | **No hace falta resolverlo:** ADR-57 activa la extensión con `gsettings`, no con `enable`. En la G3 de U03b se anota, solo como información, el código de salida de `gnome-extensions enable dayana@andresdvst.github.io` justo después de instalar. Si funciona, se corrige la frase de ADR-57 |
| **`rustup` de apt o de rustup.rs** | **Visto ahora:** en la VPS no está en dpkg, sino en `~/.cargo/bin/rustup` | **U02a**, con la decisión §0.3.1 y sus pruebas |

---

## 1. Unidades

### F6-U01 · `dayana --check`, `barrier::probe`, la unidad de systemd y Piper en `/opt`

- **Objetivo:** que el instalador y el usuario puedan verificar una instalación sin efectos (ADR-55); escribir la unidad de usuario (ADR-56); y que Piper se busque junto a los binarios, en una carpeta de root (ADR-53, CC-12.2).
- **Requisitos:** CC-05, RF-06.6, RNF-07, RF-05 (integridad de un programa que el demonio lanza) y CC-03.3.
- **Riesgo:** **alto** (RF-05 por Piper). **G2 completa:** R, SF, PT, SEC y **TD** (`Report`, `Level` y `DaemonMode::Check` son públicos).
- **Depende de:** CC-11.1.
- **Paso 1, `code-explorer`:** C1. Si M3 y el error 11 están hechos, se tachan en §1 y en el inventario, sin código.
- **Archivos:**
  - `crates/dayana/src/daemon.rs`: `DaemonMode::Check`; `[one] if one == "--check"`; el texto de `UsageError` con `--check`.
  - `crates/dayana/src/check.rs` (nuevo, unas 150 líneas):
    - `Level { Ok, Warn, Fail }`;
    - `Report` (las líneas);
    - `run(paths, exe, ort_lib, landlock: impl Fn(&[PathBuf]) -> Result<(), String>) -> Report`;
    - `exit_code(&Report) -> u8`.
  - `crates/dayana/src/lib.rs`: declarar `check`.
  - `crates/dayana/src/main.rs`:
    - despachar `Check`: imprimir las líneas y salir con 0, 1 o 2. Con root o sin `HOME`, 2;
    - **los `shortcut:` del grupo C de M7d:**
      - **`:144`** deja de ser un atajo y pasa a ser un comentario normal: «binario sustituido (R-98): el exec falla, sale con 2 y lo levanta `Restart=on-failure` (`data/dayana.service`, ADR-56)»;
      - **`:646`** sigue siendo un atajo, con el disparador al día: `// shortcut: pw-record puede sobrevivir al exec hasta el siguiente stop o restart de dayana.service (KillMode=control-group, ADR-56); esperarlo si la G3 de F6 ve más de 1 pw-record`.
  - `crates/dayana/src/barrier.rs`: `pub(crate) fn probe(p: &[PathBuf]) -> Result<(), String> { build(p).map(drop).map_err(|e| e.to_string()) }`.
  - `crates/dayana/src/voice/tts/config.rs`:
    - `PiperConfig::system` y `from_vars` reciben `exe` y ponen `piper = exe.parent()/piper/piper`;
    - `check_piper` usa `check_owner_or_root`;
    - el comentario de la línea 24.
  - `crates/dayana/src/voice/start.rs`: la línea 70 pasa a `exe.parent()/piper/piper`, y la llamada de la línea 222 pasa `exe`.
  - Pruebas: `crates/dayana/tests/check.rs` (nueva), `crates/dayana/tests/service_unit.rs` (nueva, un `#[test]` que lee `include_str!("../../../data/dayana.service")`), y las *fixtures* de C1 (c).
  - `data/dayana.service` (nuevo): el texto de ADR-56 tal cual.
- **NO TOCAR:** `install.sh`, `extension/`, `policy/` y `dayana-common`.
- **Pruebas RED:**
  - **`tests/check.rs`** (con `HOME` temporal, la sonda inyectada y el ayudante, los modelos y Piper falsos junto a un `exe` falso en el temporal):
    - **salen con 1:**
      - `secrets.toml` en 644: el texto nombra el archivo y el 600;
      - `config.toml` roto;
      - `config.toml` con un campo desconocido;
      - `config.toml` en 664;
      - el sha256 de Silero distinto;
      - ningún proveedor con clave;
      - falta `piper` junto a `exe`;
    - **salen con 0 y un AVISO:**
      - todo bien, en una carpeta del usuario: AVISO «solo para desarrollo»;
      - falta la clave de un proveedor;
      - `stt = "groq"` sin la clave de Groq: «se usará el local»;
      - el trío `gcal_*` incompleto;
      - la sonda de Landlock da `Err`: AVISO con el texto de ADR-55;
    - **la salida nunca contiene la clave de la *fixture***: se recorren todas las líneas;
    - **el binario real:** `env!("CARGO_BIN_EXE_dayana") --check` con `HOME` temporal y `secrets.toml` en 644 → código 1. Con `--check x` → código 2 y el texto de uso.
  - **`daemon.rs`:** `parse_daemon_args(["--check"]) == Check`; `["--check", "--muted"]` → `UsageError`.
  - **Piper:**
    - `from_vars` con `exe = /opt/dayana/dayana` → `/opt/dayana/piper/piper`;
    - **`check_piper(Path::new("/usr/bin/true"))` → `Ok`**. Es de root y 755, y su carpeta también: antes del cambio da `Err("… no es del usuario")`, así que falla por la razón correcta;
    - `check_piper` sobre una carpeta del usuario en 775 → `Err`;
    - `check_pieces` sin `piper` junto a `exe` → `Missing(PIPER)`.
  - **`service_unit.rs`:**
    - `KillMode=control-group`, sin `KillMode=process` ni `mixed`;
    - `Restart=on-failure`, `RestartSec=3`, `StartLimitBurst=5`, `TimeoutStopSec=15`, `MemoryMax=2G`, `LimitCORE=0`;
    - `UnsetEnvironment=` con `SSL_CERT_FILE` y `SSL_CERT_DIR`;
    - `PartOf=` y `WantedBy=graphical-session.target`;
    - `ExecStart=/opt/dayana/dayana`.
  - **Sonda real:** `barrier::probe` en la VPS, siguiendo la regla `DAYANA_SKIP_LANDLOCK` de `tests/barrier.rs`.
- **HECHO CUANDO:**
  - pasa la G1 Rust;
  - las pruebas de arriba están en verde;
  - `grep -n 'join("piper")' crates/dayana/src` solo da resultados en `exe.parent()`;
  - `--check` no crea ningún archivo: `find $HOME_TMP -newer <marca>` sale vacío tras ejecutarlo;
  - el RSS en reposo de la VPS es el de F5 ± 3 MB;
  - **en desarrollo:** se documenta en el README (sección de desarrollo) el enlace `target/<perfil>/piper → ~/.local/share/dayana/piper`. Lo crea el orquestador en la VPS, dentro del proyecto.
- **G3 en el PC** (en la sesión del cierre):
  - `/opt/dayana/dayana --check` sin FALLO y con Landlock en OK;
  - Dayana habla con el Piper de `/opt`;
  - `systemd-analyze --user verify ~/.config/systemd/user/dayana.service`.
- **Descartado:** comprobar en `--check` `RLIMIT_CORE`, el sha de Whisper, D-Bus, la red o PipeWire (ADR-55); `ProtectProc`, `ProcSubset` y `Type=dbus` (ADR-56).

### F6-U02a · `install.sh` (1): estructura, fase 0, plan y confirmación, apt, compilación y binarios

- **Objetivo:** el esqueleto de ADR-54, más las fases 0, 2, 3, 4 y 5, de modo que una segunda ejecución no haga nada.
- **Requisitos:** CC-05, CC-12.1 y RF-05 (cómo se pide `sudo`, CLAUDE.md §3.2).
- **Riesgo:** **alto** (`sudo`). **G2:** SH, SF, PT y SEC.
- **Depende de:** nada. Va en paralelo con U01 y no compila.
- **Archivos:**
  - **`install.sh`** (nuevo, en la raíz):
    - `set -Eeuo pipefail` y `umask 077`;
    - `trap ERR` que imprime solo el número de línea;
    - `readonly BIN_DIR=/opt/dayana` y `readonly LINK_DIR=/usr/local/bin`;
    - `main "$@"` protegido;
    - **el único argumento que admite es `--uninstall`**, que aquí todavía da el texto de uso hasta U04. Cualquier otro → uso y salida con 2.
  - **Funciones:**
    - `refuse_root uid`;
    - `check_os archivo`, que lee `ID=` y `VERSION_ID=` sin hacer `source` de `os-release`;
    - `check_gnome "texto de --version"`;
    - `check_session`, que exige `XDG_RUNTIME_DIR` y `DBUS_SESSION_BUS_ADDRESS`;
    - el aviso de `dayana-dev.scope` (R-103);
    - `missing_packages`, con `dpkg-query -W` y la regla de `rustup` de §0.3.1;
    - `toolchain_channel`, que lee `rust-toolchain.toml` y valida `^[0-9]+\.[0-9]+\.[0-9]+$`;
    - `build`: `rustup toolchain install <ch> --profile minimal`, y después `env -u CARGO_TARGET_DIR` más el `unset` de `WHISPER_*`, `GGML_*` y `CMAKE_*` en una subshell, y `rustup run <ch> cargo build --release --locked`;
    - `same_file`, `link_is` y `install_binaries`, con el bloque exacto de ADR-53 y el caso de §0.3.5;
    - `print_plan` y `confirm` con `[s/N]`. Todo al día → «Dayana ya está al día» y salida con 0, sin preguntar;
    - el aviso de que «compilar puede tardar 15-30 min» y de que `sudo` puede volver a pedir la contraseña.
  - **Paquetes:**
    - para compilar: `build-essential pkg-config cmake clang libclang-dev libgtk-4-dev libadwaita-1-dev curl`, y `rustup` solo según §0.3.1;
    - para ejecutar: `pipewire-bin libonnxruntime1.21 libgtk-4-1 libadwaita-1-0 libglib2.0-bin librsvg2-common wl-clipboard poppler-utils` (`poppler-utils` da `pdftotext` para adjuntar PDF: PN4p, CC-13.8).
  - **`scripts/test-install.sh`** (nuevo, al estilo de `test-measure-ram.sh`) y **`scripts/test-install/double`** (§0.3.3).
- **NO TOCAR:** `crates/`, `data/` y `extension/`.
- **Pruebas RED:**
  - **Con `source`:**
    - `check_os`: Debian 13 vale; 12, Ubuntu y un archivo sin `VERSION_ID` no;
    - `check_gnome`: `GNOME Shell 48.7` vale; 47.x, 49.0 y la cadena vacía no;
    - `refuse_root 0` → 2;
    - `missing_packages`:
      - todo instalado → lista vacía;
      - falta `wl-clipboard` → solo ese;
      - falta `poppler-utils` → solo ese (PN4p);
      - sin `rustup` en `PATH` ni en `~/.cargo/bin` → `rustup` en la lista;
      - con `~/.cargo/bin/rustup` → no está en la lista;
    - `toolchain_channel`: `1.99.1` vale; `stable` y `1.99.1; rm` no;
    - `same_file` y `link_is`, sobre archivos y enlaces del temporal.
  - **Prueba real de `ETXTBSY`** (§0.6).
  - **De principio a fin** (con `source`, dobles y respuestas por stdin):
    - **primera ejecución:** el argv de `sudo` es **exactamente** el del bloque de ADR-53 (apt con solo lo que falta, `install -d`, `install -t`, los dos `ln -sfn`), en ese orden;
    - el entorno de `cargo` no tiene `CARGO_TARGET_DIR`, ni `WHISPER_*`, ni `GGML_*`, ni `CMAKE_*`. La prueba los pone a propósito en el entorno del test;
    - contestar «n» → sale con 0 y no llama a `sudo`, `rustup` ni `cargo` (es el *dry-run*);
    - **segunda ejecución** (con las sondas de root sustituidas, §0.3.2) → «Dayana ya está al día», sin `sudo` y sin `cargo`;
    - `install.sh --foo` → 2 con el texto de uso;
    - `/usr/local/bin/dayana` que no es un enlace → 1 sin `ln`.
  - **Archivo estático:** el `ExecStart` de `data/dayana.service` es igual a `$BIN_DIR/dayana`. Si U01 todavía no está en `main`, se salta con un AVISO.
- **HECHO CUANDO:** pasa la G1 Shell (con `shellcheck`, que instala el usuario; §3) y todas las pruebas de arriba están en verde.
- **G3 en el PC** (en el cierre): el plan que se imprime es legible, los `sudo` coinciden con lo que se ejecuta, y repetir no hace nada.
- **Descartado:** `--dry-run`, `--prefix`, `flock`, un registro en disco, comprobar el espacio libre y `git pull` dentro del instalador (F6.8).

### F6-U02b · `install.sh` (1, parte 2): preguntas, `config.toml` y `secrets.toml`

- **Objetivo:** las preguntas de CC-05 y D-72, y la fase 7, sin tocar nunca una configuración que ya exista (CC-12.5).
- **Requisitos:** CC-05, CC-03.5, RF-01 (3 proveedores en orden), RF-02.1, RF-02.1c, CLAUDE.md §3.4 y CC-12.5.
- **Riesgo:** **alto** (secretos). **G2:** SH, SF, PT y **SEC**, con el foco en los secretos.
- **Depende de:** U02a. Para su G1 cruzada, de U01 en `main` (§0.2).
- **Archivos:**
  - **`install.sh`**:
    - `ask_providers`: los 3 tipos distintos entre los 7; por defecto `vertex`, `nvidia` y `ai_studio`, con los modelos de hoy (C2); para `openai`, sin valor por defecto;
    - `ask_vertex`: `project` y `location`, con `global` por defecto y la regla de `check_vertex_chars`;
    - `ask_key`: `read -rs`, con la regla `^[A-Za-z0-9._~+/=-]+$`; hasta 3 intentos y después sale con 1;
    - `ask_stt`: `groq` por defecto, más `local`, `nvidia` y `openrouter`. Con un Whisper remoto, el aviso de RF-02.1c; si su clave no está entre las de los 3 proveedores, se pide;
    - `toml_value`: valida `^[A-Za-z0-9._:/@-]+$` y escribe un literal `'…'`;
    - `write_private`: `mktemp` en la carpeta, `printf`, `mv` y `unset`;
    - la fase 7: `install -d -m 700 ~/.config/dayana`; escribe `secrets.toml` y `config.toml` en 600 con `wake_threshold = 0.6` (D-73) y el `images` de C2.
    - **Las preguntas y la fase 7 solo se hacen si no existe ni `config.toml` ni `secrets.toml`.** Si existe cualquiera de los dos, no se toca ninguno y se dice «ajústalo en Ajustes».
  - **`scripts/test-install.sh`:** sus casos.
- **NO TOCAR:** `crates/`; las fases 0 a 5, salvo lo que haga falta para encadenar.
- **Pruebas RED:**
  - **Con `source`:**
    - `ask_key` rechaza el vacío, un espacio, `"`, `'`, `\`, un salto de línea y `=` al principio (si la regla lo prohíbe); al tercer fallo sale con un código distinto de 0;
    - `toml_value` rechaza `'`, un espacio, `]` y un salto de línea;
    - `ask_vertex` aplica la regla de caracteres de C2;
    - `ask_providers` rechaza un proveedor repetido y un tipo desconocido.
  - **De principio a fin:**
    - `secrets.toml` y `config.toml` quedan en 600 y la carpeta en 700. Se prueba también con `umask 002` en el test, para que el modo explícito gane (F3P:1636);
    - **la clave falsa no aparece en ningún `$LOG/*.log` (argv y entorno), ni en la salida, ni en `/proc` de ningún doble.** Los dobles guardan su `cmdline` y su entorno;
    - **con un `config.toml` ya existente:** no se hace ninguna pregunta de proveedores y los dos archivos tienen el mismo sha256 antes y después. Lo mismo con solo `secrets.toml`;
    - elegir Whisper `nvidia` con NVIDIA entre los 3 proveedores no pide la clave otra vez; elegir `groq` sin Groq entre ellos, sí.
  - **Validación cruzada (R-107):** si existe `target/debug/dayana`, el `--check` real sobre los archivos generados no da ningún FALLO de `config.toml` ni de `secrets.toml`. Si no existe, AVISO y se salta.
- **HECHO CUANDO:**
  - pasa la G1 Shell;
  - las pruebas de arriba están en verde;
  - **la validación cruzada pasa en `main`** después de fusionar, con el binario de U01;
  - `grep -nE 'echo .*\$(key|clave)|printf .*%s.*>&2' install.sh` no da ninguna salida de secretos.
- **G3 en el PC** (en el cierre): las claves no se ven al escribirlas y `ls -l ~/.config/dayana` muestra 700 y 600.
- **Descartado:** preguntar la voz, Google, `gh`/`glab`, `[alerts]`, `[apps]` y el umbral (ADR-54); sobrescribir una configuración que existe (F6.8, CC-12.5).

### F6-U03a · `install.sh` (2): descargas verificadas, Piper en `/opt` y referencias de «Dayana»

- **Objetivo:** la fase 6 de ADR-54, con `fetch_verified`, Piper en `/opt/dayana/piper` (CC-12.2) y la copia de las referencias cuando `models/wake` está vacía (CC-12.5).
- **Requisitos:** CC-05 (los modelos), CC-12.2, CC-12.5, RF-02.1a (Whisper local siempre) y CC-01 (las piezas de la voz).
- **Riesgo:** **alto** (descargas, `sudo tar`). **G2:** SH, SF, PT y SEC.
- **Depende de:** U01 en `main` (Piper en `exe.parent()`) y U02b.
- **Antes del encargo:** C3.
- **Archivos:**
  - **`install.sh`**:
    - `fetch_verified url sha destino modo`: `curl --proto '=https' --tlsv1.2 -fL --retry 3 -o <destino>.part`, `sha256sum` y comparación exacta. Si coinciden, `chmod` y `mv`; si no, se borra el `.part` y sale con 1 citando el archivo. Si ya existe con la suma buena, no hay red; si existe con otra, el plan dice «se sustituye»;
    - la tabla de descargas: Whisper `ggml-small-q5_1.bin`, Silero `silero_vad.onnx`, Daniela `.onnx` y `.onnx.json` → `~/.local/share/dayana/models/` (700 y 600);
    - **Piper:**
      - el tar se descarga a un `mktemp -d`, que se borra con `trap EXIT`;
      - después, `sudo tar -xzf … -C /opt/dayana --no-same-owner` y `sudo chmod -R go-w /opt/dayana/piper`;
      - está al día si `sha_is /opt/dayana/piper/piper <sha de C3>`;
      - ese `sudo` va en el segundo momento, tras los binarios, y se enseña en el plan;
    - **`ask_wake_refs`** (en la fase 1, y solo si `models/wake` está vacía o no existe):
      - pide la ruta de una carpeta; Enter la salta y deja un AVISO de que la voz no arrancará sin referencias;
      - copia de 1 a 8 `*.wav` con nombre `[A-Za-z0-9._-]` y como mucho 128 KiB cada uno, con `install -m 600`, a `models/wake` (700);
      - con 0 o más de 8 válidos, o con alguno inválido, lo vuelve a pedir;
    - el orden: **la fase 6 va antes de la 7**, así que si una suma falla no se escribe la configuración.
  - **`scripts/test-install.sh`:** sus casos.
- **Pruebas RED** (los `.wav` y los modelos se crean al vuelo, §0.3.4):
  - **`fetch_verified`, con un doble de `curl` que escribe una *fixture*:**
    - con la suma buena, el archivo queda en su modo y no queda el `.part`;
    - con la suma mala, no queda ni el archivo ni el `.part`, y el código es distinto de 0;
    - si ya existe y está bien, `curl.log` queda vacío;
    - si existe con otra suma, se sustituye.
  - **`ask_wake_refs`:**
    - 3 WAV válidos → 3 copias en 600 y la carpeta en 700;
    - un nombre con espacio, uno de 129 KiB o 9 archivos → se rechaza;
    - Enter → AVISO, sin copias;
    - con `models/wake` ya poblada → no se pregunta.
  - **De principio a fin:**
    - la descarga de Silero con una suma mala → sale con 1, y **no existen ni `config.toml`, ni la unidad, ni la extensión**;
    - el argv de `sudo` del tar y del `chmod` coincide con el de ADR-53;
    - la segunda ejecución no llama a `curl` ni a `sudo` (con `sha_is` de `/opt` sustituida).
- **HECHO CUANDO:** pasa la G1 Shell, las pruebas están en verde y las sumas de la tabla coinciden con C3, una por una.
- **G3 en el PC** (en el cierre):
  - `ls -l /opt/dayana/piper/piper` muestra root y 755;
  - `stat -c %a ~/.local/share/dayana/models{,/wake}` da 700;
  - Dayana dice una frase.
- **Descartado:** elegir otra voz en el instalador (ADR-45); `chattr +i`; meter las referencias en el repositorio (P-24).

### F6-U03b · `install.sh` (2, parte 2): PipeWire, la unidad, el `.desktop`, la extensión, `--check`, el resumen y el README

- **Objetivo:** las fases 8 y 9 de ADR-54, con ADR-56 y ADR-57, de modo que al volver a entrar la isla aparezca y escuche (RF-06.6).
- **Requisitos:** RF-06.6, RNF-07, CC-05 (el servicio y la extensión), CC-03.6 (el README) y R-102, R-105.
- **Riesgo:** **alto**. **G2:** SH, SF, PT, SEC y **GS** (la lista de `--extra-source` y la activación).
- **Depende de:** U03a, y del **`.conf` de PipeWire del usuario** (C4 a). Antes del encargo, C4 (b) y C4 (c).
- **Archivos:**
  - **`data/60-dayana-microfono-limpio.conf`**: ya existe desde AR-01 (2026-11-22), corregido (`priority.session = 0`, la captura pasiva). Antes de U03b, contrastarlo con el del PC (`docs/planes/exploraciones/AR-01.md`). **El instalador nunca hace `wpctl set-default` de la fuente limpia** (AR-01).
  - **`install.sh`**:
    - **PipeWire:** `install -D -m 644` a `~/.config/pipewire/pipewire.conf.d/`. **Solo si ha cambiado:**
      - `systemctl --user restart wireplumber pipewire pipewire-pulse`, avisado en el plan;
      - después, una espera de como mucho 10 s a que `pw-dump` muestre `dayana_microfono_limpio`. Si no aparece, AVISO;
      - **siempre antes** de (re)arrancar `dayana.service`.
    - **La unidad:**
      - `install -m 644 data/dayana.service ~/.config/systemd/user/` y `daemon-reload`;
      - `ask_autostart` con `[S/n]` en la fase 1, solo si la unidad aún no está instalada. Después se respeta lo que diga `is-enabled`;
      - `enable --now` o `start`;
      - `restart` si cambiaron los binarios o la unidad (R-98);
      - a los 2 s, `is-active`. Si falla, las últimas 20 líneas de `journalctl --user -u dayana`.
    - **El `.desktop`:** `sed 's|@DAYANA_UI@|/opt/dayana/dayana-ui|'` y `install -m 644` a `~/.local/share/applications/io.github.andresdvst.Dayana.Window.desktop`. Está al día si `cmp -s`.
    - **La extensión:**
      - `gnome-extensions pack --force --out-dir=<tmp>` con `--extra-source` para `character`, `card.js`, `character.js`, `daemon.js`, `island.js` y `model.js`, y después `gnome-extensions install --force <zip>`;
      - está al día si `diff -rq --exclude=tests` no da nada;
      - `gvariant_append` (pura) añade el UUID a `org.gnome.shell enabled-extensions` con `gsettings`;
      - avisa si `disable-user-extensions` es `true` o si el UUID está en `disabled-extensions`;
      - siempre dice «cierra sesión y vuelve a entrar».
    - **Fase 9:** `run_check` (`/opt/dayana/dayana --check`; su código pasa al del instalador) y el resumen. El resumen incluye:
      - Google, desde Ajustes → Cuentas, con el enlace a `docs/guias/google-produccion-MC-P.md`;
      - `sudo apt install gh glab`, opcional;
      - cómo actualizar: `git pull && ./install.sh`;
      - cómo desinstalar: `./install.sh --uninstall`.
  - **`README.md`**, en español: Instalar, Actualizar, Desinstalar, Requisitos (Debian 13 y GNOME 48), «Dayana respeta `HTTPS_PROXY` y `NO_PROXY`; `SSL_CERT_*` solo si se ejecuta a mano» (ADR-56, PG:447) y Desarrollo (el enlace de Piper de U01).
  - **`scripts/test-install.sh`:** sus casos.
- **Pruebas RED:**
  - **`gvariant_append`:** `@as []` → `['dayana@…']`; `['a']` → `['a', 'dayana@…']`; ya presente → sin cambios.
  - **La lista de `--extra-source`:** toda entrada de primer nivel de `extension/dayana@andresdvst.github.io/`, salvo `tests/`, `extension.js`, `metadata.json` y `stylesheet.css`, está en la lista, y la lista no tiene nada que no exista.
  - **De principio a fin:**
    - el `systemctl` de PipeWire va **antes** del de `dayana.service` en el registro;
    - sin cambios en el `.conf`, no hay `restart` de PipeWire;
    - el `.desktop` instalado contiene `Exec="/opt/dayana/dayana-ui"` y ningún `@DAYANA_UI@`;
    - con `[S]`: `enable --now`; con `n`: `start`, sin `enable`;
    - `is-active` en fallo → aparece la llamada a `journalctl` y el código es 1;
    - **segunda ejecución:** ninguna llamada a `sudo` ni a `curl`, ningún `enable` ni `restart` de `systemctl` y ningún `gnome-extensions install`; los sha256 de todo lo que hay en el `HOME` temporal no cambian;
    - `run_check` con un código 1 → el instalador sale con 1.
- **HECHO CUANDO:**
  - pasa la G1 Shell;
  - las pruebas están en verde;
  - la G1 de la isla (`gjs`) no cambia, porque no se toca `extension/`;
  - el README cubre lo de arriba.
- **G3 en el PC** (en el cierre): todo F6.2, la G3 de la arquitectura, más la nota de `gnome-extensions enable` (§0.6).
- **Descartado:** la extensión como enlace al repositorio o instalada en el sistema; la unidad con `--global` (F6.8); `shellcheck` en el equipo del usuario final.

### F6-U04 · `install.sh --uninstall`

- **Objetivo:** quitar lo que instaló Dayana, conservando **por defecto** la configuración, los datos, los modelos y las reuniones (CC-12.3). Además, ofrecer «Desconectar Google» y borrar las voces descargadas (MPC:1333).
- **Requisitos:** CC-12.3, RF-05 (cómo se pide `sudo`; borrar, con confirmación) y CC-11.7 (borrar una voz es definitivo y se confirma).
- **Riesgo:** **alto** (`sudo rm`). **G2:** SH, SF, PT y SEC.
- **Depende de:** U03b.
- **Archivos:** `install.sh` (la rama `--uninstall` de `main`, unas 70 líneas), `scripts/test-install.sh` y `README.md` (la sección Desinstalar ya apunta aquí).
- **Flujo** (usa `refuse_root` y `check_session` de U02a; no pide Debian 13 ni GNOME 48):
  1. **El plan:** de lo que existe, solo lo que es de Dayana:
     - la unidad;
     - `/opt/dayana`;
     - los 2 enlaces, solo si `link_is` apunta a `/opt/dayana/…`;
     - el `.desktop`;
     - la carpeta de la extensión;
     - el `.conf` de PipeWire, **solo si `cmp -s` dice que es igual a `data/…`**; si no, se conserva y se dice.

     Se enseña con los `sudo` exactos (`sudo rm -f -- /usr/local/bin/dayana /usr/local/bin/dayana-ui` y `sudo rm -rf -- /opt/dayana`) y con la lista de **lo que se conserva**, con sus rutas: `~/.config/dayana`, `~/.local/share/dayana` (la BD, las reuniones y los modelos). Si no queda nada → «No queda nada de Dayana que quitar», y sale con 0.
  2. **«¿Desconectar Google?» `[s/N]`:** solo si `grep -q '^gcal_refresh[[:space:]]*='` en `secrets.toml` y el servicio está activo. Ver §0.3.9 y O-1.
  3. **«¿Desinstalar? [s/N]»**, una sola vez.
  4. **Lo que se hace, en orden:**
     - `systemctl --user disable --now dayana.service`, borrar la unidad y `daemon-reload`;
     - quitar el UUID de `enabled-extensions` (`gvariant_remove`, pura) y borrar la carpeta de la extensión;
     - el `.desktop`;
     - el `.conf`, si toca, y reiniciar PipeWire con el aviso;
     - los `sudo` del plan.
  5. **«¿Borrar las voces descargadas?» `[s/N]`:**
     - lista por nombre los `*.onnx` y `*.onnx.json` de `models_dir`, salvo `silero_vad.onnx`, y avisa de que «es definitivo»;
     - con «s», `rm -f --` de esos archivos y nada más;
     - las referencias de `models/wake` y Whisper se conservan.
  6. **El resumen:** «cierra sesión y vuelve a entrar»; lo que se conservó y cómo borrarlo a mano (se enseña, no se ejecuta); y el `target/` del repositorio.
- **Pruebas RED:**
  - **`gvariant_remove`:** `['a', 'dayana@…']` → `['a']`; `['dayana@…']` → `@as []`; ausente → sin cambios.
  - **De principio a fin, sobre un `HOME` instalado por la propia prueba:**
    - el argv de `sudo` es exactamente el de arriba;
    - **los sha256 de `~/.config/dayana/*`, `dayana.db`, `meetings/` y `models/` no cambian** si se contesta N a las voces;
    - con «s» a las voces, solo desaparecen los `.onnx` de voz: Silero, Whisper y `wake/*.wav` siguen ahí;
    - un `.conf` de PipeWire distinto al del repositorio se conserva;
    - un `/usr/local/bin/dayana` que no apunta a `/opt` no entra en el `rm`;
    - contestar N a «¿Desinstalar?» → no llama a nada;
    - la segunda ejecución → «No queda nada…», sin `sudo`;
    - `--uninstall extra` → 2.
  - **La clave falsa y el valor de `gcal_refresh`** no aparecen en ningún registro ni en la salida.
- **HECHO CUANDO:** pasa la G1 Shell y las pruebas están en verde.
- **G3 en el PC** (al final de la sesión del cierre, con el usuario delante):
  1. `./install.sh --uninstall`;
  2. comprobar que la configuración y la BD siguen ahí;
  3. volver a instalar con `./install.sh`: no hace ninguna pregunta de configuración, porque se conservó (CC-12.5).
- **Descartado:** borrar la configuración o los datos desde el desinstalador (se enseñan los comandos); quitar paquetes de apt o `rustup`; `--purge`.

### F6-SECa · Política de RF-05: plazos y Wi-Fi/Bluetooth con contenido ajeno (CC-12.4)

- **Objetivo:** cerrar 3 de los MEDIO de SEC heredados de F2:
  - **F2P:2824:** `lock` y `suspend` en bucle → un plazo;
  - **F2P:3018:** más de 3 cierres de procesos en 60 s → `Confirm`;
  - **F2P:3232:** `wifi_off`, `wifi_connect` y `bt_disconnect` → `Confirm(External)` con `tainted`.
- **Requisitos:** RF-05, RF-08.6, RF-08.7, CC-09.1 (la regla de la contaminación), CC-12.4 y CC-03.3.
- **Riesgo:** **alto** (RF-05). **G2 completa:** R, SF, PT, SEC y **TD** (`PolicyEnv` gana un campo público).
- **Depende de:** nada de F6. Va en el carril C, en paralelo.
- **Paso 1, `code-explorer`:** C5.
- **Diseño mínimo:**
  - **`policy/risk.rs`:**
    - `WifiConnect`, `WifiOff` y `BtDisconnect` pasan al brazo de `external`;
    - `PolicyEnv` gana `recent: Recent { kills_last_minute: u8, power_recently: bool }`, con `Default`;
    - **en `classify`:**
      - un `ProcessKill` que no está prohibido, con `kills_last_minute >= 3`, da `Confirm(External)`;
      - `Lock` o `Suspend` con `power_recently` dan `Confirm(Power)`;
      - las constantes son `KILL_BURST = 3`, `KILL_WINDOW = 60 s` y `POWER_REPEAT = 10 min`. Un mismo plazo vale para los dos: un bucle `lock` → `suspend` → `lock` también cae.
  - **El registro de lo reciente** (en `Executor` o en `DaemonContext`, según C5): `Mutex<RecentLog>` con los `Instant` de los `ProcessKill` y del último `Lock`/`Suspend` **que salieron con `Ok`**. `ToolCtx::policy_env()` lo lee. Es el único sitio donde se arma `PolicyEnv` (`turn/mod.rs:167`).
  - **Todos los `PolicyEnv { … }` literales de C5:** se añade `recent: Recent::default()` o `..`.
- **Archivos:** `policy/risk.rs`, `agent/turn/mod.rs`, el sitio del registro (C5), los literales de C5 y `crates/dayana/tests/security.rs`.
- **NO TOCAR:** `approval.rs` y `policy/mod.rs` (no hay `Reason` nuevo), `install.sh` y `dayana-common`.
- **Pruebas RED:**
  - **`tests/security.rs`, por tabla:**
    - `wifi_off`, `wifi_connect` y `bt_disconnect`: limpia → `Allow`; contaminada → `Confirm(External)`;
    - `wifi_on`, `bt_connect` y `wifi_list`: `Allow` siempre, para que no se cuele una regresión;
    - `ProcessKill` con `kills_last_minute` = 2 → `Allow`; = 3 → `Confirm(External)`; el pid 1 o el del demonio → sigue siendo `Deny`, con cualquier valor;
    - `Lock` y `Suspend` con `power_recently` → `Confirm(Power)`; sin él → `Allow`.
  - **CC-03.3, de punta a punta con `authorize`:** contaminada, `wifi_off` sin aprobación → `Denied::NotAsked`; aprobada → se ejecuta y queda con `approval()`. El 4.º cierre sin aprobación → `NotAsked`.
  - **El registro**, con `tokio::time::pause`:
    - 3 cierres con `Ok` → el 4.º pide aprobación; tras avanzar 61 s → vuelve a `Allow`;
    - un cierre que dio error no cuenta;
    - `lock` con `Ok`, después `suspend` → `Confirm(Power)`; tras 10 min y 1 s → `Allow`;
    - **un cierre por voz y 3 por texto suman** (si C5 confirma que el registro es compartido).
- **HECHO CUANDO:**
  - pasa la G1 Rust;
  - pasan las pruebas de arriba y **todas las de `security.rs` y `approval.rs` siguen en verde**;
  - el RSS en reposo es el de F5 ± 3 MB.
- **G3 en el PC** (en el cierre): «bloquea la pantalla» dos veces seguidas → la segunda pide aprobación en la isla; un uso normal no cambia.
- **Documentos (orquestador):** una nota en la lista «No requieren aprobación» de RF-05: «salvo lo de CC-12.4 (repetido en 10 min, más de 3 cierres en 60 s, Wi-Fi y Bluetooth con contenido ajeno)».
- **Descartado:**
  - un `Reason` nuevo, o una línea que explique en la aprobación por qué se pide;
  - un temporizador que vuelva a encender el Wi-Fi (la otra opción de F2P:3232);
  - guardar el registro en la BD (no sobrevive a un reinicio y no hace falta);
  - aplicarlo también a `close_app`.

### F6-SECb · `set_authorizer` en la escritora de notas de la ventana (CC-12.4)

- **Objetivo:** que la conexión con escritura de la ventana (`Db::open_notes_writer`) **solo pueda escribir en `notes`**. Cierra C/F4-cierre:86 (DB MEDIO-1) y F4P:1052.
- **Requisitos:** RF-05 (defensa en profundidad del registro, RF-08.3), CC-12.4 y CC-03.3.
- **Riesgo:** **medio**. **G2:** R, SF, PT, **SEC** (cambia la feature de una dependencia) y **DB**.
- **Depende de:** SECa, en el mismo carril. Toca otros archivos.
- **Paso 1:** C6.
- **Diseño mínimo:**
  - `crates/dayana-common/Cargo.toml`: `rusqlite` con `features = ["bundled", "hooks"]`.
  - `db/mod.rs`, en `open_checked`, con `!read_only` y **después** de comprobar `user_version`: `conn.authorizer(Some(notes_only))`. `notes_only` (pura) permite `Select`, `Read` de cualquier tabla, `Function`, `Transaction`, lo que diga C6 (por ejemplo `Savepoint`) e `Insert`/`Update`/`Delete` con `table_name == "notes"`. **Todo lo demás da `Deny`**, también `Unknown` (falla cerrado). `notes` no tiene *triggers* ni `AUTOINCREMENT` (`schema.sql:57`), así que no escribe en ninguna otra tabla.
- **Archivos:** `crates/dayana-common/Cargo.toml`, `crates/dayana-common/src/db/mod.rs` y `crates/dayana-common/tests/window_notes.rs`.
- **Pruebas RED** (`window_notes.rs`):
  - **Con la escritora, cada una de estas falla con un error de autorización:** `INSERT INTO actions`, `UPDATE sessions`, `DELETE FROM turns`, `CREATE TABLE x`, `DROP TABLE notes`, `ATTACH DATABASE`, `PRAGMA user_version = 2` y `PRAGMA writable_schema = 1`;
  - **siguen funcionando:** insertar, editar y borrar notas, y leer páginas;
  - todas las pruebas de `window_notes.rs` y `reminders.rs:134` siguen en verde;
  - **`Db::open`** (el demonio) **no** tiene autorizador: lo prueba la suite actual.
- **HECHO CUANDO:**
  - pasa la G1 Rust;
  - `git diff main -- Cargo.lock` sale vacío;
  - `cargo deny check` pasa;
  - `cargo tree -p dayana-ui` sigue sin `reqwest`, `whisper-rs`, `ort` ni `dayana-voice`.
- **G3 en el PC** (en el cierre): editar y borrar una nota desde la ventana funciona.
- **Descartado:** un autorizador en la conexión de solo lectura (ya tiene `query_only`) o en la del demonio.

### F6-cierre

- **G1 ×3** de toda la fase en `main`, con el banco (`cargo test -p dayana-voice --features bench`), la isla (`gjs`) y la G1 Shell. Antes, `df -h` y la limpieza del §8.
- **G2 de toda la fase:** R, SH, GS, SF, PT, SEC, TD y DB.
- `refactor-cleaner`, `agent-evaluator` (con la rúbrica en el encargo) y `/ponytail-debt`.
- **La G3 en el PC**, en una sola sesión con la guía nueva `docs/guias/sesion-escritorio-F6.md`, que escribe `doc-updater`:
  1. parar `dayana-dev.scope`;
  2. `./install.sh`: la instalación real encima del entorno de desarrollo;
  3. una segunda ejecución → «al día»;
  4. cerrar sesión y volver a entrar → la isla aparece y escucha (RF-06.6);
  5. `scripts/measure-ram.sh dayana.service 100` sale con 0 a los 5 minutos (CC-01);
  6. **`KillMode`:** durante una conversación, `systemctl --user restart dayana`, y después `pgrep -c pw-record` ≤ 1. Además, `StopMeet` y luego el reinicio;
  7. la ventana `sudo` funciona desde `/opt`;
  8. `dayana --check` sin FALLO, con Landlock en OK;
  9. `journalctl --user -u dayana | grep -c 'Schema error'` (R-101);
  10. `loginctl lock-session` desde el servicio;
  11. `systemd-analyze --user verify`;
  12. `MemoryMax` sin el aviso de controlador no delegado;
  13. las G3 de cada unidad de §1;
  14. por último, la de U04.
- Bitácoras `docs/construccion/F6-*.md` y `F6-cierre.md`, el índice, REQUERIMIENTOS (versión e historial) y el `push`.

---

## 2. Criterio de «fase terminada»

Es el de PG:1294, más CC-12:
- una instalación real y una segunda ejecución sin cambios;
- `shellcheck` limpio;
- tras iniciar sesión, la isla aparece y escucha;
- **`measure-ram.sh dayana.service 100` sale con 0** 5 minutos después de entrar;
- README final;
- `--uninstall` conserva la configuración, los datos, los modelos y las reuniones;
- los 4 MEDIO de SEC están cerrados con pruebas;
- y lo común a todas las fases: G1 y G2 de la fase, `refactor-cleaner`, `agent-evaluator`, `/ponytail-debt` y el informe.

---

## 3. Lo que tiene que hacer el usuario

| Cuándo | Qué |
|---|---|
| **G0** | Aprobar este plan y contestar **O-1** (§5) |
| **Antes de la G1 de U02a** | Instalar `shellcheck` en la VPS: `sudo apt-get install -y shellcheck`. Instala solo ese paquete, el analizador de scripts de shell. Es la G1 de U02a a U04 |
| **Antes del encargo de U03b** | Pasar el contenido de `~/.config/pipewire/pipewire.conf.d/60-dayana-microfono-limpio.conf` del PC, para `data/`. No tiene secretos: es la configuración de `module-echo-cancel` |
| **Antes de F6 (CC-11.1)** | Que esté terminado el plan de mejoras con su G3 |
| **El cierre (G3 en el PC)** | La sesión de §1, F6-cierre. Aprobar el `sudo` real del instalador (escribiendo la contraseña en la terminal), cerrar sesión y volver a entrar, y la prueba de `--uninstall` con la reinstalación |

---

## 4. Cambios en documentos anteriores (los hace el orquestador; F6.7 + CC-12)

- **`docs/arquitectura.md`:**
  - **§11:** una nota al principio: «Sustituida por "Fase 6: diseño"». Quedan obsoletos `~/.local/bin`, `%h/.local/bin`, `gcloud` y `gh`/`glab` en apt.
  - **R-12:** cerrado (D-69). **R-22:** la parte de F6, cubierta por ADR-56. **ADR-26:** una nota de que se usa el paquete de Debian (D-71).
  - **«Fase 6: diseño»:**
    - en «En corto», cambiar «No hay `--uninstall` (pregunta 3)» por «`install.sh --uninstall` (CC-12.3, F6-U04)»;
    - ADR-53: la fila de Piper queda fija en `/opt/dayana/piper`;
    - ADR-54: «Sin opciones» pasa a «solo `--uninstall`»;
    - F6.1: las filas 2 y 7 resueltas por CC-12;
    - F6.3: apunta a este plan;
    - F6.4: el primer punto pasa a F6-SECa y F6-SECb;
    - F6.8: quitar «`--uninstall`, si el G0 lo confirma»;
    - «Preguntas para el G0» → «Respondidas en CC-12»;
    - ADR-57: la frase de `gnome-extensions enable`, según la G3 (§0.6).
- **`docs/planes/plan-general.md`:**
  - la línea 1181 sin el ADC de `gcloud`;
  - F6-U01 con la aceptación de Landlock;
  - F6-U04 **ya no es opcional** (CC-12.3), igual que la Observación 12;
  - la línea 447 con lo de `SSL_CERT_*` de ADR-56;
  - la FASE 6 apunta a `fase-6.md`.
- **`docs/planes/fase-3.md:1869`:** el umbral (D-73: el instalador escribe 0,6 y el código sigue con 0,70).
- **`docs/planes/exploraciones/F6-inventario.md`:** §7 (los SEC, en F6-SECa/b), §10 (ya no es opcional) y la contradicción 10, según C1.
- **`REQUERIMIENTOS.md`:**
  - CC-05 deja de estar «a confirmar» y se confirma con D-72: Whisper y `project`/`location` de Vertex sí se preguntan; la voz no; el arranque automático `[S/n]`;
  - en RF-05, la nota de excepciones de CC-12.4 (ver SECa);
  - con el G0, la v0.32 y el historial.
- **`CLAUDE.md`:** en §5.3, `shellcheck` instalado, cuando lo esté; en §11, el estado de F6.
- **`docs/planes/tablero.md`:** las filas F6-U01, U02a, U02b, U03a, U03b, U04, SECa, SECb y F6-cierre, con ⬜.

---

> **Nota para el instalador (AR-13, 2026-11-26):** al guiar la conexión de Google, `install.sh` tiene que decir que se activen la Gmail API, la Google Drive API y la Google Calendar API en APIs y servicios → Biblioteca del proyecto (enlaces en `docs/guias/google-produccion-MC-P.md`, Parte 2b) y, si puede, comprobarlo (un 403 `accessNotConfigured` indica que falta alguna).

## 5. Observaciones para el G0

- **O-1 · «Desconectar Google» en `--uninstall`:**
  - **(a)** el desinstalador abre la ventana y el usuario pulsa Ajustes → Cuentas → Desconectar. No lleva Rust, pero necesita el servicio en marcha;
  - **(b)** `dayana --google-logout`: unas 30 líneas en U04 que reutilizan `GoogleAuth::revoke` y el borrado del token de `DisconnectGoogle`, con su prueba y R, SEC en la G2. Funciona sin el demonio.
  - **Recomiendo (a)** por ponytail. (b) es más cómoda si el usuario desinstala con el servicio parado.
- **O-2 · F6-SECa cambia una regla de RF-05** («cerrar procesos, bloquear y suspender no requieren aprobación»), pero solo en los patrones de abuso que acepta CC-12.4. En un uso normal no cambia nada. Los valores 3 en 60 s y 10 min son constantes: si el usuario prefiere otros, se cambian en el encargo.

---

## 6. Descartado (una línea cada uno)

- Partir F6-U01: la G2 completa se hace igual por Piper.
- `--dry-run`, `--prefix`, variables de rutas, `flock`, un registro del instalador, comprobar el espacio y `git pull` (F6.8).
- Sobrescribir la configuración, elegir la voz, preguntar por Google, `gh`/`glab`, `[alerts]` o `[apps]` en el instalador.
- `gcloud`, ADC, `gh` y `glab` en apt; `ProtectProc`, `ProcSubset`, `Type=dbus` y la unidad `--global`; `chattr +i`.
- Un `Reason` nuevo en SECa; un temporizador del Wi-Fi; el registro de lo reciente en la BD.
- El autorizador en las conexiones de solo lectura o del demonio.
- Borrar la configuración o los datos desde `--uninstall`, o quitar paquetes.
- El índice de `actions` en `schema.sql`, y el script que falla con un `shortcut:` sin disparador (F6.4).

## Añadido tras el G0 de las peticiones nuevas (2026-11-25, CC-13.8)

- **F6-U02a:** `poppler-utils` en «para ejecutar» y su caso en `missing_packages` (arriba).
- **F6-U01 (ADR-55):** una fila más en `--check`: «`pdftotext` en `SYSTEM_PATH` | `find_in_dirs` | AVISO: sin él no se pueden adjuntar PDF; instala `poppler-utils`».
- **F6-U03b:** el README lo nombra en «Requisitos».
- `--uninstall` no quita paquetes; eso no cambia.
