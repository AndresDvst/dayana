# Fase 6: instalador de Linux (`install.sh`)

> **Estado:** **aprobado en el G0 (#54) el 2026-12-04, con D-F6-1 aceptada.** Propuesto en el #18 el mismo día. Sustituye al plan aprobado el 2026-11-16 (G0 de CC-12.7), que era un `install.sh` solo para Debian y GNOME. Lo que sigue valiendo de aquel plan (ADR-53 a ADR-57 y CC-12) se conserva aquí. El texto anterior está en `git show 17f3841:docs/planes/fase-6.md`.
>
> **Windows:** su instalador (`install.ps1`) y la detección común están en [`fase-W.md`](fase-W.md): W-08c (#40), **W-13a (#51)** y W-13b (#52). Este plan no los repite.
>
> **Base:**
> - `REQUERIMIENTOS.md` v0.40: **CC-05** (un instalador por SO con la misma detección común y el tope de RAM), CC-12, CC-01, RF-05, RF-02.1 y RF-06.6;
> - `docs/arquitectura.md`, «Fase 6: diseño» (ADR-53 a ADR-57, F6.0 a F6.8, R-98 a R-107);
> - `docs/arquitectura-windows.md`, ADR-73 (cifras de RAM y qué hace el instalador con ellas);
> - CLAUDE.md §3, §4, §7, §8 y §9.
>
> **Qué se construye ahora:** `install.sh` para **Debian 13 con GNOME 48**. Nada más.
>
> **Modo ponytail:** el cambio completo más pequeño que cumpla CC-05 en Linux. Lo descartado está en «Fuera de este plan».
>
> **Revisión de seguridad del plan (`security-reviewer`, 2026-12-04):** «apto con cambios». Los 3 ALTOS (el tar de Piper, que el usuario podía cambiar antes del `sudo`; un `rm` de la desinstalación que podía borrar archivos ajenos; y unas pruebas que podían ejecutar programas reales), los 8 MEDIOS y los 4 BAJOS ya están en §0.4, §0.5, en las unidades y en ADR-53 (`docs/arquitectura.md`).

---

## 0. Antes de empezar

### 0.1 Qué se toma de la detección común (W-13a, #51)

`install.sh` **no detecta por su cuenta** el escritorio ni la RAM: llama a `dayana --detect` (clave=valor, estable) y aplica lo que define W-13a. Ver [`fase-W.md`, W-13a](fase-W.md):
- el SO, el escritorio (`XDG_CURRENT_DESKTOP`) y la RAM;
- el tope `[ram] tope_mb` y sus avisos (por debajo de 4 GB, aviso; por debajo de 2 GB, confirmación). No hay límite duro. Los valores, los umbrales (`ram_advice`) y la validación viven en W-13a; aquí solo se muestran y se pide la confirmación;
- como dice ADR-73, el instalador **guarda `[ram] total_mb` y `tope_mb = 1024`** en la configuración nueva y **no cambia qué se instala** según la RAM.

**Lo único que `install.sh` mira antes de tener el binario:** `ID=` y `VERSION_ID=` de `/etc/os-release` (sin `source`), porque hace falta saber que hay `apt` antes de compilar. Es una comprobación previa, no la detección: la que manda es la de `--detect`.

**Orden resultante:** comprobación previa → preguntas → plan y confirmación → apt → compilar → **`target/release/dayana --detect`** (escritorio y RAM; con menos de 2 GB se pide confirmación aquí, antes del segundo `sudo`) → binarios → descargas → configuración → servicio y extensión → `--check`.

### 0.2 El escritorio

- **GNOME** (`XDG_CURRENT_DESKTOP` contiene `GNOME`): se exige GNOME Shell 48 (`gnome-shell --version`) y se instala la extensión de la isla.
- **Otro escritorio:** AVISO «sin isla: solo la ventana y la voz» y **se sigue sin la extensión**. CC-05 no pide parar, y el demonio y la ventana funcionan igual.
- KDE Plasma, Hyprland, XFCE y Cinnamon: más adelante.

### 0.3 Orden y dependencias

```
F6-U01 ──┬──────────────► F6-U03a ─► F6-U03b ─► F6-U04 ─► F6-cierre
         │                   ▲          ▲
F6-U02a ─► F6-U02b ──────────┘          │
W-13a (#51) ─► F6-U02c ─────────────────┘
```

- **Carriles:** A, Rust (U01); B, shell (U02a → U02b → U03a → U02c → U03b → U04), un *worktree* por unidad creado desde `main`.
- U01, U02a y U02b no esperan a W-13a. **U02c, U03b y U04 sí** (a través de U02c).
- U02b se escribe en paralelo con U01; su validación cruzada con `--check` (R-107) se ejecuta en `main` después de fusionar U01.
- **F6-SECa y F6-SECb ya están en `main`** (`6972f62` y `8c27f73`). Solo les falta su G3 en el PC, que va con el cierre de esta fase (`ENELPC.md`, §3 y §4).

### 0.4 Seguridad (la revisa `security-reviewer` en cada unidad de shell)

1. **Descargas de terceros** (Whisper, Silero/VAD, Piper y la voz Daniela): URL `https` fijas en el script, con **revisión inmutable** (*tag* de GitHub o *commit* de Hugging Face, nunca `main` ni `latest`), y **sha256 fijo**. `fetch_verified`:
   - borra un `.part` anterior y descarga a `<destino>.part` (sin `-C -`) con `curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fL --retry 3 --max-time <n> --max-filesize <tamaño + margen>`;
   - compara la suma exacta y solo entonces hace `chmod` y `mv`. **Si no coincide, borra el `.part` y para** (código 1, citando el archivo);
   - un `trap` en INT, TERM y EXIT borra el `.part`;
   - ya existente con la suma buena → sin red.
2. **`sudo` solo para lo que es de root:** `apt-get install` de lo que falta, `/opt/dayana` (binarios y Piper) y los enlaces de `/usr/local/bin`. **El argv exacto es el de ADR-53** (`docs/arquitectura.md`, revisado en #18):
   - se imprime tal cual, con las rutas absolutas, y se pide `[s/N]`;
   - todo lo de root pasa por una sola función, `root_run`, que llama a `/usr/bin/sudo` con rutas absolutas. Al empezar, el script fija `PATH` a las carpetas del sistema (`set_sys_path`); `~/.cargo/bin` solo se añade para compilar;
   - el tar de Piper se vuelve a comprobar sobre la copia de root (ADR-53);
   - si `/opt/dayana` existe y es un enlace o no es de `root`, para con 1;
   - **nunca `sudo`** para `~/.config`, `~/.local`, la unidad de usuario o la extensión. El script se niega a correr como root.
3. **Secretos:**
   - las claves se leen con `read -rs` (sin eco), solo con un terminal: la función `is_tty` (`[[ -t 0 ]]`). Un EOF cuenta como «no». En producción nunca se omite; solo la prueba sustituye `is_tty` tras el `source`, porque allí las respuestas llegan por stdin;
   - se escriben con `printf` (orden interna) en un `mktemp` dentro de `~/.config/dayana` (carpeta 700) con `umask 077`, y después se enlazan como `secrets.toml` sin pisar nada (`ln` del temporal, que falla si el destino ya existe; después se borra el temporal). **El archivo nace en 600**, sin ventana en que sea legible;
   - un `trap` EXIT borra el temporal si algo falla antes; después, `unset`;
   - al empezar, `set +x`, `unset BASH_XTRACEFD PS4` y `ulimit -c 0`, por si el entorno trae el modo traza o volcados de memoria;
   - nunca en argv, entorno de otro proceso, *here-string*, salida ni registro. **En las pruebas, solo claves falsas.**
4. **Idempotente:** una segunda ejecución dice «Dayana ya está al día» sin `sudo`, sin `curl` y sin `cargo`. Nunca pisa una configuración que ya existe (CC-12.5). Y hay desinstalación (U04).
5. **`set -Eeuo pipefail`**, `umask 077`, `trap ERR` que imprime solo el número de línea y una salida clara. Prohibido `set -x`, `set -a`, `BASH_COMMAND` y `<<<` (ADR-54).
6. **Lo que viene de fuera se valida antes de usarlo,** también en `(( ))` y `[[ -lt ]]`, donde bash evalúa expresiones: la salida de `--detect` (U02c), los nombres de proveedor y de STT (U02b), las rutas de las referencias de activación (U03a) y la lista de `gsettings` (U03b).
7. **Compilar con el entorno limpio:** `env -i` con solo `PATH`, `HOME`, `TERM` y `CARGO_BUILD_JOBS`, para que `RUSTFLAGS`, `RUSTC_WRAPPER`, `LD_PRELOAD` y parecidas no cuelen nada. `rustup` sale del paquete de Debian, **nunca de `curl … | sh`**. La cadena de Rust la verifica `rustup`, y los crates, `Cargo.lock` (`--locked`).

### 0.5 Pruebas sin efectos reales

- **`scripts/test-install.sh`** con `HOME` temporal y una copia mínima del repositorio en el temporal.
- **Un solo doble**, `scripts/test-install/double`, enlazado con cada nombre (`sudo`, `apt-get`, `dpkg-query`, `curl`, `rustup`, `cargo`, `systemctl`, `gnome-extensions`, `gnome-shell`, `gsettings`, `pw-dump`, `journalctl`, `dayana`): guarda argv y entorno en `$LOG/<nombre>.log`, responde con `$CANNED/<nombre>.out` y `.rc` y **no ejecuta nada**. El doble de `curl` copia una *fixture* local (las descargas «reales» son un directorio del temporal). El de `dayana --detect` devuelve la salida clave=valor que pida cada caso.
- **Nada real por accidente:**
  - en las pruebas, `PATH` es **solo** la carpeta del doble. Allí hay enlaces a las utilidades inocuas que usa el script (`cat`, `mkdir`, `mv`, `ln`, `install`, `chmod`, `sha256sum`, `stat`…) y los dobles de todo lo demás. Un nombre que no esté da 127, y la prueba falla;
  - tras el `source`, la prueba sustituye `root_run`, `set_sys_path` e `is_tty` por versiones que registran y usan los dobles, así que la ruta absoluta `/usr/bin/sudo` nunca se alcanza. Una prueba aparte comprueba que el `is_tty` real da «no» con stdin redirigido;
  - `XDG_RUNTIME_DIR` y `DBUS_SESSION_BUS_ADDRESS` apuntan al temporal, para que nada toque la sesión real; con `unshare -n`, si está disponible, también sin red;
  - `test-install.sh` aborta si corre como root, y al final comprueba que ningún `sudo`, `apt-get` ni `curl` real se ejecutó.
- Las funciones se cargan con `source` (`main` protegido con `[[ "${BASH_SOURCE[0]}" == "$0" ]]`) y las respuestas van por stdin.
- Las comprobaciones de lo que es de root (`same_file`, `link_is` y `sha_is`) reciben la ruta como argumento y se sustituyen tras el `source`. No hay variables de entorno ni `--prefix` para el usuario.
- **Ninguna *fixture* que case con `.gitignore`** (`*.onnx`, `*.bin`, `*.wav`, `secrets*` y `.env*`) se sube: se crean al vuelo.
- **`shellcheck` no está instalado.** Hay que pedírselo a Andrés (§3). No lo instala ningún agente.

**G1 Shell:**
```
bash -n install.sh scripts/test-install.sh scripts/test-install/double
shellcheck -x install.sh scripts/test-install.sh scripts/test-install/double
bash scripts/test-install.sh
grep -nE 'set -x|set -a|BASH_COMMAND|<<<' install.sh        # vacío
git ls-files -o -i --exclude-standard scripts data           # vacío
```

**G1 Rust** (solo U01): la de CLAUDE.md §7, con `CARGO_BUILD_JOBS=3`.

**Revisores (siempre solo informe, CRÍTICO / ALTO / MEDIO / BAJO con archivo:línea):** SH = `shell-reviewer`, R = `rust-reviewer`, SF = `silent-failure-hunter`, PT = `pr-test-analyzer`, SEC = `security-reviewer`, GS = `gnome-shell-reviewer` y TD = `type-design-analyzer`.

---

## 1. Unidades

### F6-U01 · `dayana --check`, la unidad de systemd y Piper en `/opt`

- **Entra:**
  - `DaemonMode::Check` y `crates/dayana/src/check.rs` (`Level`, `Report`, `run`, `exit_code`), según ADR-55, con la fila de `pdftotext` (CC-13.8);
  - `barrier::probe`;
  - `PiperConfig::system` busca Piper en `exe.parent()/piper/piper`, y `check_piper` acepta root (ADR-53, CC-12.2);
  - `data/dayana.service` con el texto de ADR-56.
- **No entra:** `--detect` (es de W-08c y W-13a); comprobar en `--check` el sha de Whisper, D-Bus, la red o PipeWire.
- **Requisitos:** CC-05, RF-06.6, RNF-07, RF-05 y CC-03.3.
- **Criterios de aceptación:**
  - `--check` sale con 1 con `secrets.toml` en 644, `config.toml` roto, con un campo desconocido o en 664, el sha de Silero distinto, sin ninguna clave, o sin `piper` junto al ejecutable;
  - sale con 0 y un AVISO si falta una clave, si hay Whisper remoto sin su clave («se usará el local»), con `gcal_*` incompleto o si Landlock falla;
  - **la clave de la *fixture* no aparece en la salida**;
  - `--check` no crea archivos (`find $HOME_TMP -newer <marca>` vacío);
  - `check_piper("/usr/bin/true")` → `Ok`; una carpeta del usuario en 775 → `Err`;
  - `service_unit.rs`: `KillMode=control-group`, `Restart=on-failure`, `MemoryMax=2G`, `LimitCORE=0`, `UnsetEnvironment=SSL_CERT_FILE SSL_CERT_DIR`, `WantedBy=graphical-session.target` y `ExecStart=/opt/dayana/dayana`;
  - RSS en reposo el de antes ± 3 MB (CC-01).
- **G2:** R, SF, PT, SEC (Piper es un programa que lanza el demonio) y TD.
- **Depende de:** nada.

### F6-U02a · `install.sh`: estructura, comprobación previa, plan, apt, compilación y binarios

- **Entra:**
  - el esqueleto de §0.4.5; el único argumento admitido es `--uninstall` (hasta U04 da el texto de uso); cualquier otro → uso y código 2;
  - `refuse_root`, `check_os` (Debian 13 desde `os-release`, sin `source`), `check_session` (`XDG_RUNTIME_DIR` y `DBUS_SESSION_BUS_ADDRESS`) y el aviso de `dayana-dev.scope`;
  - `missing_packages` con `dpkg-query -W`; `rustup` cuenta como presente en el `PATH` o en `~/.cargo/bin`;
  - `toolchain_channel` (valida `^[0-9]+\.[0-9]+\.[0-9]+$`) y `build` (`rustup run <ch> cargo build --release --locked`, con el entorno limpio de §0.4.7);
  - `set_sys_path` y `root_run` (§0.4.2);
  - `install_binaries` con el bloque de ADR-53. Si `/opt/dayana` es un enlace o no es de `root`, para con 1. Los enlaces de `/usr/local/bin` solo se crean si no existen; si existen y no apuntan a `/opt/dayana`, para con 1;
  - `print_plan` y `confirm [s/N]`;
  - paquetes para compilar: `build-essential pkg-config cmake clang libclang-dev libgtk-4-dev libadwaita-1-dev curl` (y `rustup` si falta); para ejecutar: `pipewire-bin libonnxruntime1.21 libgtk-4-1 libadwaita-1-0 libglib2.0-bin librsvg2-common wl-clipboard poppler-utils`;
  - `scripts/test-install.sh` y el doble.
- **No entra:** escritorio y RAM (U02c), preguntas (U02b), descargas (U03a).
- **Requisitos:** CC-05, CC-12.1 y RF-05 (cómo se pide `sudo`).
- **Criterios de aceptación:**
  - `check_os`: Debian 13 vale; Debian 12, Ubuntu y sin `VERSION_ID`, no;
  - `refuse_root 0` → 2; `install.sh --foo` → 2;
  - `missing_packages`: todo instalado → vacío; falta uno → solo ese; regla de `rustup`;
  - `toolchain_channel` rechaza `stable` y `1.99.1; rm`;
  - el argv de `sudo` es **exactamente** el de ADR-53, con rutas absolutas y en orden, y `apt-get install` solo lleva lo que falta;
  - `/opt/dayana` como enlace o de otro dueño → 1, sin más `sudo`; un `/usr/local/bin/dayana` ajeno → 1; uno que ya apunta a `/opt/dayana` → no se toca;
  - `build` con `RUSTFLAGS`, `RUSTC_WRAPPER` y `LD_PRELOAD` puestos → el `cargo.log` del doble no los tiene;
  - un comando que no está en la carpeta del doble hace fallar la prueba (127);
  - contestar «n» → 0, sin `sudo`, `rustup` ni `cargo`;
  - segunda ejecución → «Dayana ya está al día», sin `sudo` ni `cargo`;
  - la prueba real de `ETXTBSY` sobre archivos del temporal (`install` sobre un binario en uso sale con 0).
- **G2:** SH, SF, PT y SEC.
- **Depende de:** nada.

### F6-U02b · `install.sh`: preguntas, `config.toml` y `secrets.toml`

- **Entra:**
  - `ask_providers`: 3 de los 7, distintos y en orden; por defecto `vertex`, `nvidia` y `ai_studio`. Cada nombre se comprueba con un `case` contra la lista exacta de los 7, porque acaba en claves y cabeceras del TOML;
  - `ask_vertex` (`project` y `location`, `global` por defecto, la regla de `check_vertex_chars`);
  - `ask_key` (`read -rs`, regla `^[A-Za-z0-9._~+/=-]+$`, 3 intentos);
  - `ask_stt` (RF-02.1): `local`, `groq`, `nvidia` u `openrouter`, con un `case` contra esa lista; con un remoto, el aviso de RF-02.1c, y su clave solo si no está ya entre las de los 3 proveedores;
  - `toml_value` (valida `^[A-Za-z0-9._:/@-]+$`) y `write_private` (§0.4.3);
  - `config.toml` y `secrets.toml` en 600, carpeta en 700, `wake_threshold = 0.6`;
  - **orden y marca de «ya configurado»:** primero `secrets.toml` y al final `config.toml`, que es la marca (CC-12.5):
    - si existe `config.toml`, no se pregunta nada y se dice «ajústalo en Ajustes»;
    - si solo existe `secrets.toml` (una ejecución anterior falló entre los dos), no se toca ni se preguntan claves; se pregunta el resto y se escribe `config.toml`. Las claves que falten las avisa `--check` y se ponen en Ajustes.
- **No entra:** la voz, Google, `gh`/`glab`, `[alerts]`, `[apps]` y el umbral. `[ram]` lo añade U02c con los datos de `--detect` (ADR-73).
- **Requisitos:** CC-05, RF-01, RF-02.1, RF-02.1c, CC-12.5 y CLAUDE.md §3.4.
- **Criterios de aceptación:**
  - `ask_key` rechaza vacío, espacio, `"`, `'`, `\` y salto de línea; al tercer fallo, código distinto de 0;
  - `toml_value` rechaza `'`, espacio, `]` y salto de línea;
  - los archivos quedan en 600 y la carpeta en 700 **también con `umask 002`** en la prueba;
  - **la clave falsa no aparece en ningún `$LOG/*.log` (argv y entorno) ni en la salida**, tampoco con `SHELLOPTS=xtrace` en el entorno;
  - un fallo entre el temporal y `secrets.toml` no deja el temporal; un `secrets.toml` que aparece entretanto no se pisa;
  - sin terminal en stdin, o con EOF, no se escribe ninguna clave;
  - un proveedor o un STT fuera de la lista (`vertex]`, `x y`) se rechaza;
  - con un `config.toml` previo, ninguna pregunta y el mismo sha256 antes y después; con solo un `secrets.toml` previo, su sha256 no cambia y se escribe `config.toml`;
  - validación cruzada en `main`: el `--check` real sobre los archivos generados no da FALLO de configuración.
- **G2:** SH, SF, PT y **SEC** (centrado en los secretos).
- **Depende de:** U02a; para la validación cruzada, U01 en `main`.

### F6-U03a · `install.sh`: descargas verificadas, Piper en `/opt` y referencias de «Dayana»

- **Entra:**
  - `fetch_verified url sha destino modo` (§0.4.1), con `curl --proto '=https' --tlsv1.2 -fL --retry 3`;
  - la tabla con las URL y las sumas fijas → `~/.local/share/dayana/models/` (700 y 600). Las sumas, de C3 del plan anterior:

    | Archivo | URL (revisión fija) | sha256 |
    |---|---|---|
    | Whisper `ggml-small-q5_1.bin` | `https://huggingface.co/ggerganov/whisper.cpp/resolve/<commit>/ggml-small-q5_1.bin` | `ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb` |
    | Silero (VAD) | `https://github.com/snakers4/silero-vad/raw/v6.2.3/src/silero_vad/data/silero_vad.onnx` | `1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3` |
    | tar de Piper 2023.11.14-2 | `https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_linux_x86_64.tar.gz` | `a50cb45f355b7af1f6d758c1b360717877ba0a398cc8cbe6d2a7a3a26e225992` |
    | `piper/piper` (dentro del tar) | — | `12672a94ca6716e5a8f335cfa68bf43bd9a33284960e3f9d16b85090bf7aab6b` |
    | voz Daniela `.onnx` | `https://huggingface.co/rhasspy/piper-voices/resolve/<commit>/es/es_AR/daniela/high/es_AR-daniela-high.onnx` | `7ceb1fc0dab349418c5b54a639ae9ee595212d7c9ea422220d8419163d5cc985` |
    | voz Daniela `.onnx.json` | la misma, con `.onnx.json` | `aedbf69647e1d754c62ecf8e0366ca5f16af3e768e3c6b5329af6eb6bde3852b` |

    - **`<commit>`:** el implementador lo fija en U03a, con el *commit* de Hugging Face en el que la suma coincide. Hasta ahora se usaba `resolve/main`. La suma ya protegía la integridad, pero con `main` la descarga se rompería en cuanto cambiara el archivo.
    - La suma de `piper/piper` solo sirve para saber si Piper está al día: la seguridad la da la del tar.
  - Piper: el tar se verifica en un `mktemp -d` (borrado con `trap EXIT`), **se copia a `/opt/dayana` como root y se vuelve a verificar allí**; después se extrae en `.piper.new` y se mueve, con el argv de ADR-53. Está al día si `sha_is /opt/dayana/piper/piper <sha>`;
  - `ask_wake_refs` (solo si `models/wake` está vacía): de 1 a 8 `*.wav`, nombre `[A-Za-z0-9._-]`, máximo 128 KiB, `install -m 600`; Enter la salta con un AVISO. Cada origen tiene que ser un archivo normal (`[[ -f ]]` y no enlace, ni FIFO ni dispositivo), y el tamaño se mira con `stat` **antes** de copiar;
  - las descargas van **antes** de escribir la configuración.
- **No entra:** elegir otra voz, `chattr +i`, las referencias en el repositorio.
- **Requisitos:** CC-05, CC-12.2, CC-12.5, RF-02.1 (Whisper local siempre disponible como respaldo) y CC-01.
- **Criterios de aceptación:**
  - suma buena → archivo en su modo, sin `.part`; **suma mala → ni archivo ni `.part`, código 1, y no existen `config.toml`, la unidad ni la extensión**;
  - ya existente y bien → `curl.log` vacío;
  - el argv de `sudo` de Piper es el de ADR-53: copia a root, sha256 sobre esa copia, extracción en `.piper.new` y `mv`; **si la suma de la copia de root no coincide, se borra y para con 1, sin extraer**;
  - el `curl.log` del doble lleva `--proto-redir '=https'`, `--max-time` y `--max-filesize`, y ninguna URL con `/main/` ni `latest`; un INT a mitad de descarga no deja `.part`;
  - `ask_wake_refs`: 3 WAV → 3 copias en 600; un nombre con espacio, 129 KiB, 9 archivos, un enlace o un FIFO → se rechaza, sin colgarse;
  - segunda ejecución → sin `curl` ni `sudo`;
  - las sumas del script coinciden una por una con las de la tabla.
- **G2:** SH, SF, PT y SEC.
- **Depende de:** U01 en `main` y U02b.

### F6-U02c · `install.sh` usa `dayana --detect`: escritorio, GNOME 48 y RAM ⚠ depende de W-13a (#51)

- **Entra:**
  - `read_detect`: ejecuta `target/release/dayana --detect` (o `/opt/dayana/dayana --detect` si no hace falta compilar) y lee **solo** las claves que necesita (formato clave=valor de W-13a), sin `eval` ni `source`:
    - con `while IFS='=' read -r k v`, sobre como mucho 4 KiB de salida;
    - vale la **primera** aparición de cada clave, y las desconocidas se ignoran;
    - **cada valor se valida antes de usarlo:** `^[0-9]{1,7}$` para la RAM, y `^[A-Za-z0-9:_.-]{1,64}$` para el SO, el escritorio y el veredicto de RAM. Así, ni `(( ))` ni `[[ -lt ]]` llegan a evaluar un `a[$(cmd)]`;
    - una clave que falta, un valor que no pasa o un código distinto de 0 → para con 1;
  - escritorio (§0.2): GNOME → exige GNOME Shell 48 y marca la isla para U03b; otro → AVISO y sigue sin isla;
  - RAM: el aviso o la confirmación `[s/N]` según el veredicto de W-13a, justo antes del segundo `sudo`. «n» → sale con 0 sin tocar `/opt`;
  - **`[ram]` en la configuración (ADR-73):** si U02b creó `config.toml` en esta ejecución, le añade `total_mb` (de `--detect`) y `tope_mb = 1024`. Si la configuración ya existía, no se toca (CC-12.5).
- **No entra:** calcular la RAM o el escritorio en el script, ni validar `tope_mb` (es de W-13a).
- **Requisitos:** CC-05 y CC-01.
- **Criterios de aceptación** (con el doble de `dayana`):
  - `GNOME` + 48 → isla sí; `GNOME` + 47 → para con 1; `KDE` → AVISO y sin isla;
  - el veredicto de aviso de 4 GB → AVISO y sigue; el de 2 GB con «n» → 0, sin `sudo` de binarios; con «s» → sigue;
  - salida de `--detect` sin la clave de escritorio, o con código 1 → para con 1;
  - una salida con `$(…)`, `;` o `a[$(touch x)]` en un valor no se ejecuta: para con 1 y `x` no existe; una clave repetida → vale la primera;
  - instalación nueva → `config.toml` con `[ram] total_mb` y `tope_mb = 1024`, y el `--check` real lo acepta; con una configuración previa → mismo sha256 antes y después.
- **G2:** SH, SF, PT y SEC.
- **Depende de:** **W-13a (#51)** en `main`, y U03a.

### F6-U03b · `install.sh`: PipeWire, la unidad, el `.desktop`, la extensión, `--check`, el resumen y el README

- **Entra:**
  - `data/60-dayana-microfono-limpio.conf` (ya existe, AR-01) a `~/.config/pipewire/pipewire.conf.d/`; solo si cambió, `systemctl --user restart wireplumber pipewire pipewire-pulse` (avisado) y espera de 10 s a `pw-dump`; siempre antes del servicio. Nunca `wpctl set-default`;
  - la unidad: `install -m 644`, `daemon-reload`, `ask_autostart [S/n]` (solo la primera vez), `enable --now` o `start`, `restart` si cambiaron binarios o unidad, y `is-active` a los 2 s (si falla, 20 líneas de `journalctl` y código 1);
  - el `.desktop` con `Exec=/opt/dayana/dayana-ui`;
  - **solo si U02c dijo GNOME:** `gnome-extensions pack` + `install --force`, el UUID en `enabled-extensions` con `gvariant_append` (pura), avisos de `disable-user-extensions` y «cierra sesión y vuelve a entrar». La lista leída de `gsettings get` se valida (lista de UUID entre comillas simples) y el valor nuevo va como un solo argumento de `gsettings set`;
  - `run_check` (`/opt/dayana/dayana --check`, su código pasa al del instalador) y el resumen (Google desde Ajustes, con la nota de AR-13 sobre las tres APIs; `gh`/`glab` opcionales; cómo actualizar y desinstalar);
  - `README.md`: Instalar, Actualizar, Desinstalar, Requisitos (Debian 13, GNOME 48 para la isla) y Desarrollo.
- **No entra:** la extensión como enlace o en el sistema, la unidad `--global`.
- **Requisitos:** RF-06.6, RNF-07, CC-05 y CC-03.6.
- **Criterios de aceptación:**
  - `gvariant_append`: `@as []`, `['a']` y ya presente;
  - la lista de `--extra-source` coincide con las entradas de primer nivel de la extensión (salvo `tests/`, `extension.js`, `metadata.json` y `stylesheet.css`);
  - el `restart` de PipeWire va antes que el del servicio; sin cambios, no hay `restart`;
  - `[S]` → `enable --now`; `n` → `start`;
  - escritorio no GNOME → ninguna llamada a `gnome-extensions` ni a `gsettings`;
  - segunda ejecución → sin `sudo`, `curl`, `enable`, `restart` ni `gnome-extensions install`, y los sha256 del `HOME` temporal no cambian;
  - `--check` con 1 → el instalador sale con 1.
- **G2:** SH, SF, PT, SEC y GS.
- **Depende de:** U03a y **U02c (por tanto, W-13a #51)**.
- **Icono de la app (de W-P6, #6, 2026-12-04):** copiar `data/icons/dayana.svg` a `~/.local/share/icons/hicolor/scalable/apps/io.github.andresdvst.Dayana.svg` y lanzar `gtk-update-icon-cache` si hay `index.theme`. GNOME Shell 48 (`ctrlAltTabManager.addGroup`) y el `.desktop` solo admiten un nombre de icono del tema. Sin esto, Ctrl+Alt+Tab y el lanzador se quedan sin icono. `--uninstall` lo quita.

### F6-U04 · `install.sh --uninstall`

- **Entra:** el flujo del plan anterior, sin cambios (CC-12.3):
  - plan con solo lo que es de Dayana (unidad, `/opt/dayana`, enlaces que apuntan a `/opt/dayana`, `.desktop`, extensión, `.conf` de PipeWire solo si es igual al del repositorio), con los `sudo` exactos y la lista de lo que se conserva:
    - `sudo /usr/bin/rm -f -- <enlaces>`, **solo con los enlaces que pasan `link_is` justo antes** (apuntan a `/opt/dayana/…`). Si no pasa ninguno, no hay ese `sudo`;
    - `sudo /usr/bin/rm -rf -- /opt/dayana`, solo si es un directorio real (no un enlace) y de `root`; si no, se avisa y no se borra;
  - «¿Desconectar Google?» con la opción (a) de O-1 (abrir la ventana), solo si `grep -q` encuentra `gcal_refresh` (sin leer el valor);
  - «¿Desinstalar? [s/N]» una vez; `gvariant_remove` (pura);
  - «¿Borrar las voces descargadas?» `[s/N]`: solo los **nombres exactos** de la tabla de U03a (sin comodines).
- **No entra:** borrar configuración, datos, Whisper, Silero o las referencias; quitar paquetes o `rustup`; `--purge`.
- **Requisitos:** CC-12.3, RF-05 (`sudo` y borrar con confirmación) y CC-11.7.
- **Criterios de aceptación:**
  - el argv de `sudo` es exactamente el de arriba; un `/usr/local/bin/dayana` que es un archivo ajeno, o un enlace a otro sitio, no entra en el `rm`; un `/opt/dayana` que es un enlace no se borra;
  - con «s» a las voces, solo se borran los dos archivos de Daniela; otro `.onnx` de la carpeta se conserva;
  - con «n» a las voces, los sha256 de `~/.config/dayana/*`, la BD, `meetings/` y `models/` no cambian;
  - un `.conf` distinto y un enlace que no apunta a `/opt` se conservan;
  - «n» a «¿Desinstalar?» → nada; segunda ejecución → «No queda nada de Dayana que quitar», sin `sudo`; `--uninstall extra` → 2;
  - ni la clave falsa ni el valor de `gcal_refresh` aparecen en registros ni salida;
  - sin isla (escritorio no GNOME), no se llama a `gsettings`.
- **G2:** SH, SF, PT y SEC.
- **Depende de:** U03b.

### F6-cierre

- G1 ×3 en `main` (Rust, banco, `gjs` y G1 Shell) y G2 de toda la fase: R, SH, GS, SF, PT y SEC. `refactor-cleaner`, `agent-evaluator` (con la rúbrica en el encargo) y `/ponytail-debt`.
- **G3 en el PC con Debian 13 + GNOME 48** (`needs real test`), con la guía `docs/guias/sesion-escritorio-F6.md`:
  1. parar `dayana-dev.scope`;
  2. `./install.sh` real; las claves no se ven al escribirlas; `ls -l ~/.config/dayana` da 700 y 600;
  3. segunda ejecución → «al día»;
  4. cerrar sesión y volver a entrar → la isla aparece y escucha (RF-06.6);
  5. `scripts/measure-ram.sh dayana.service 100` sale con 0 a los 5 minutos (CC-01);
  6. `pgrep -c pw-record` ≤ 1 tras `systemctl --user restart dayana` en mitad de una conversación;
  7. `dayana --check` sin FALLO y con Landlock en OK; `systemd-analyze --user verify`;
  8. `./install.sh --uninstall`, comprobar que la configuración y la BD siguen, y reinstalar sin preguntas de configuración;
  9. los pasos de F6-SECa y F6-SECb de `ENELPC.md` (§3 y §4).
- Bitácoras `docs/construccion/F6-*.md`, el índice, REQUERIMIENTOS (versión e historial) y el `push`.

---

## 2. Criterio de «fase terminada»

- Una instalación real en Debian 13 con GNOME 48 y una segunda ejecución sin cambios.
- `shellcheck` limpio.
- Tras iniciar sesión, la isla aparece y escucha; con otro escritorio, el instalador avisa y termina sin isla (probado con dobles).
- `measure-ram.sh dayana.service 100` sale con 0.
- `--uninstall` conserva la configuración, los datos, los modelos y las reuniones.
- README final y lo común a todas las fases.

---

## 3. Lo que tiene que hacer Andrés

| Cuándo | Qué |
|---|---|
| **G0** | Aprobar este plan y contestar la duda D-F6-1 (§3.1) |
| **Antes de la G1 de U02a** | Instalar `shellcheck` en la VPS: `sudo apt-get install -y shellcheck` (solo ese paquete, el analizador de scripts de shell) |
| **Antes de U03b** | Confirmar que `data/60-dayana-microfono-limpio.conf` coincide con el del PC (`docs/planes/exploraciones/AR-01.md`) |
| **El cierre** | La G3 en el PC con Debian 13 + GNOME: aprobar el `sudo` real, cerrar sesión y volver a entrar, y la prueba de `--uninstall` |

### 3.1 Dudas para el G0

- **D-F6-1 · La confirmación de RAM llega después de compilar.** `--detect` necesita el binario, así que con menos de 2 GB la pregunta sale tras `apt` y la compilación (de 15 a 30 min). **Propuesta: se acepta.** En un equipo con menos de 2 GB la compilación ya es dudosa, y ADR-73 dice que la RAM no cambia qué se instala. La alternativa sería leer `MemTotal` en la comprobación previa, pero repetiría en el script los umbrales de W-13a: el mismo dato en dos sitios.

---

## 4. Fuera de este plan

- `install.ps1`, la detección común y `[ram]` en el demonio: [`fase-W.md`](fase-W.md), W-08c (#40), W-13a (#51) y W-13b (#52).
- F6-SECa y F6-SECb: ya en `main`; solo su G3 va en el cierre.
- Otras distribuciones (Ubuntu, Fedora, Arch) y otros gestores de paquetes.
- La isla en KDE Plasma, Hyprland, XFCE y Cinnamon.
- `--dry-run`, `--prefix`, variables de rutas, `flock`, registro del instalador, comprobar el espacio libre y `git pull` (F6.8).
- Sobrescribir la configuración; preguntar la voz, Google, `gh`/`glab`, `[alerts]`, `[apps]` o `[ram]`.
- `gcloud`, ADC, `gh` y `glab` en apt; `ProtectProc`, `ProcSubset`, `Type=dbus` y la unidad `--global`; `chattr +i`.
- `dayana --google-logout` (O-1 b); borrar datos o quitar paquetes desde `--uninstall`.
- Calcular la RAM o el escritorio dentro de `install.sh`.

---

## 5. Issues propuestos

| ID | Título | Etiquetas | Hito | Depende de |
|---|---|---|---|---|
| F6-U01 | `dayana --check`, unidad de systemd y Piper en `/opt` | type: feature, priority: high, os: linux, area: installer, needs real test | Phase 6 · Installer | — |
| F6-U02a | install.sh: estructura, apt, compilación y binarios | type: security, priority: high, os: linux, area: installer, needs real test | Phase 6 · Installer | — |
| F6-U02b | install.sh: preguntas y secretos en 600 | type: security, priority: high, os: linux, area: installer, needs real test | Phase 6 · Installer | F6-U02a, F6-U01 |
| F6-U03a | install.sh: descargas con sha256 y Piper en `/opt` | type: security, priority: high, os: linux, area: installer, needs real test | Phase 6 · Installer | F6-U01, F6-U02b |
| F6-U02c | install.sh: escritorio, GNOME 48 y RAM con `dayana --detect` | type: feature, priority: medium, os: linux, desktop: gnome, area: installer | Multi-OS | **#51 (W-13a)**, F6-U03a |
| F6-U03b | install.sh: PipeWire, servicio, extensión de la isla y README | type: feature, priority: high, os: linux, desktop: gnome, area: installer, needs real test | Phase 6 · Installer | F6-U03a, F6-U02c (#51) |
| F6-U04 | install.sh --uninstall | type: security, priority: medium, os: linux, desktop: gnome, area: installer, needs real test | Phase 6 · Installer | F6-U03b |
| F6-cierre | Cierre de la fase 6 y G3 en el PC con Linux | type: chore, priority: medium, os: linux, desktop: gnome, area: installer, needs real test | Phase 6 · Installer | F6-U04 |
