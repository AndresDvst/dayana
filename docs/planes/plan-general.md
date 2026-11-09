# Plan general de construcción de Dayana (v1)

> **Base:** `docs/arquitectura.md` (v1), `REQUERIMIENTOS.md` v0.6 y `CLAUDE.md`.
> **Destino:** `docs/planes/plan-general.md`.
> **Detalle:** la fase 1 está detallada aquí. Las fases 2 a 6 se detallan en `docs/planes/fase-N.md` al empezar cada una (CLAUDE.md §7), partiendo de las unidades de este plan.

---

## 1. Resumen y supuestos

En total son **61 unidades** en 7 fases. La fase 0 prepara el entorno y adelanta los riesgos baratos de comprobar: R-3, R-9 y R-1. Las fases 1 a 5 siguen CC-02. La fase 6 es el instalador (CC-05).

Cada unidad pasa por el mismo ciclo: `tdd-guide` → `gan-generator` → G1 → G2 → G3 → commit.

| Fase | Unidades | Al terminar funciona… |
|---|---|---|
| 0 | 2 | Workspace vacío que compila, `measure-ram.sh`, banco del detector (R-1) y R-3 comprobado a mano |
| 1 | 13 | Conversación real por texto con AI Studio → Groq → OpenRouter, con respaldo, desde la terminal (`dayana-ui --send`) |
| 2 | 16 | Las herramientas, la política de riesgo y las aprobaciones (terminal y ventana de `sudo`), y el registro de acciones |
| 3 | 8 | Voz completa en local, con ≤ 100 MB en reposo medidos |
| 4 | 8 | Isla en GNOME 48 y ventana principal |
| 5 | 10 | Avisos, Calendar, captura de pantalla, Meet y su resumen |
| 6 | 4 | `install.sh`, servicio systemd y `dayana --check` |

**Supuestos:**
- El repositorio git ya existe (`.git/`) y no tiene commits. El primer commit es F0-U01 junto con los documentos que ya hay.
- **La fase 1 entra en G0 con este plan.** Para las fases 2 a 6, `architect` solo revisa lo que cambie respecto a la arquitectura y `planner` detalla las unidades.
- **Una unidad Rust en curso a la vez** en el árbol de trabajo (ver §7).
- **Configuración por fases:** el esquema de `config.toml` crece en la unidad que consume cada sección. Las secciones `[voice]`, `[meet]`, `[alerts]` y `[calendar]` llegan en F3/F5.
- **Esquema SQLite completo en F1:** las 4 tablas van de una vez, con `user_version = 1`. Así no hay migraciones antes de la primera instalación.
- **Las mediciones de RAM se hacen con el binario `--release`,** dentro de un *scope* transitorio de systemd (ver F0-U01).
- **Fuera de este plan (ponytail):** CI, `cargo-deny`, `cargo llvm-cov`, `sccache`, `eslint` para la extensión y las preferencias de la extensión.

**Leyenda de revisores G2.** `silent-failure-hunter` y `pr-test-analyzer` van **siempre** y no se repiten en las tablas.

| Sigla | Revisor |
|---|---|
| R | `rust-reviewer` |
| GS | `gnome-shell-reviewer` |
| SH | `shell-reviewer` |
| SEC | `security-reviewer` |
| TD | `type-design-analyzer` |
| DB | `database-reviewer` (opcional; avisarle de que es SQLite) |

**G1, común a todas las unidades** (no se repite en cada criterio de aceptación):
```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
```

**Comprobación de enlaces prohibidos** (arquitectura §3). Se hace en G1 de toda unidad que añada dependencias, y al cerrar cada fase. Debe salir vacía:
```
cargo tree -p dayana -e normal --prefix none | grep -E '^(gtk4|libadwaita|gdk-pixbuf|image) v'
cargo tree -p dayana-voice -e normal --prefix none | grep -E '^(gtk4|libadwaita|gdk-pixbuf|image) v'
cargo tree -p dayana-ui -e normal --prefix none | grep -E '^(whisper-rs|ort|reqwest|dayana-voice) v'
```

---

## 2. FASE 0 — Preparación y validaciones tempranas

### 2.1 Entorno: lo que el USUARIO aprueba o ejecuta

**Nada se instala sin la aprobación del usuario.** El orquestador le presenta cada bloque tal cual.

**Bloque A — compilar todas las fases (antes de F0-U01):**
```
sudo apt-get install --no-install-recommends build-essential pkg-config cmake clang libclang-dev libgtk-4-dev libadwaita-1-dev rustup
rustup toolchain install stable --profile minimal --component rustfmt,clippy
rustc +stable --version
```
- **Para qué sirve cada paquete:**
  - `build-essential` y `cmake`: rusqlite `bundled`, rustls y whisper.cpp;
  - `clang` y `libclang-dev`: bindgen de `whisper-rs` (F3);
  - `libgtk-4-dev` y `libadwaita-1-dev`: la ventana de `sudo` (F2) y la principal (F4);
  - `pkg-config`: lo necesita gtk4-rs.
- **La versión de Rust:** la versión exacta que imprima `rustc --version` es la que se fija en `rust-toolchain.toml`. Nunca la 1.85.1 de Debian.
- **Revisar lo que apt propone quitar:** si el paquete `rustup` reemplaza `rustc` y `cargo` de Debian, es lo esperado. Si propone quitar algo más, hay que pararse.
- **Comprobación:** `rustc --version` dentro del proyecto debe dar la versión fijada.

**Bloque B — programas que usa Dayana (antes de F2):**
- `sudo apt-get install --no-install-recommends gh pipewire-bin`.
  - `pipewire-bin` trae `pw-record`, `pw-play` y `pw-dump`. Si ya está instalado, apt no hace nada.
- `glab`: comprobar `apt-cache policy glab` (R-12). Si no está en trixie, se pospone a F2-U05 o F6, con el `.deb` oficial y su sha256.
- `wl-clipboard` **no se instala a mano**: es la prueba real del flujo de `sudo` en el G3 de F2-U10 (instalar software, RF-05.7).

**Bloque C — opcional, revisión y validación:**
- `sudo apt-get install shellcheck jq`.
  - `shellcheck` lo usa SH desde F0-U01.
  - `jq` solo sirve para V-R3.
- `cargo install --locked cargo-audit`. Compila unos 10 minutos y descarga la base de avisos cada vez que se usa.

**Bloque D — solo si se usa Vertex o Calendar (F1-U12 manual / F5-U06):**
- `google-cloud-cli` **no está en Debian**. Las opciones son el repositorio apt de Google (añade una clave y un repositorio) o el tarball oficial con sha256. Lo decide el usuario en ese momento (R-12).

**Otras aprobaciones de la fase 0:**
1. **Dar la señal (P-23)** y aprobar este plan (G0 de F1), incluidas las decisiones de §5.
2. **Crear el archivo de secretos.** El usuario lo crea él mismo; el orquestador **no lo lee ni lo ve nunca**:
   ```
   install -d -m 700 ~/.config/dayana
   install -m 600 /dev/null ~/.config/dayana/secrets.toml
   ```
   Después lo edita con las líneas `ai_studio = "…"`, `groq = "…"` y `openrouter = "…"`.
3. **Crear `~/.config/dayana/config.toml`** con 3 entradas `[[providers]]` (arquitectura §6.5). Los modelos son los de **P-17**; el orquestador propone los nombres.
4. **Permitir que el demonio de desarrollo cree `~/.local/share/dayana/`** (la base de datos y, después, los modelos).
5. **Permitir que el orquestador use** `systemd-run --user --scope --collect --unit=dayana-dev <binario>` para medir la RAM en G3. Es una unidad transitoria: no escribe archivos.
6. **Opcional, cuando el usuario quiera (CC-04):** `gh auth login` y crear el repositorio privado. El `push` se hace solo con su aprobación al cerrar cada fase.

### 2.2 F0-U01 · Esqueleto del workspace — S · riesgo bajo

- **Objetivo:** un workspace con los 4 crates vacíos que compila, más el script de medición de RAM.
- **Requisitos:** CC-03.1, CC-03.4, CC-03.5 (`.gitignore`), CC-01.5.
- **Archivos:**
  - `Cargo.toml`:
    - `[workspace]` con `members = ["crates/*"]`, `resolver = "3"` y `edition = "2024"` en `[workspace.package]`;
    - `[workspace.lints.clippy]` con `unwrap_used`, `expect_used` y `let_underscore_must_use` en `warn`, que se vuelven error con `-D warnings`.
  - `clippy.toml`, con `allow-unwrap-in-tests` y `allow-expect-in-tests`.
  - `rust-toolchain.toml`: versión exacta del bloque A, `rustfmt` y `clippy`, perfil `minimal`.
  - `.gitignore`: `target/`, `*.onnx`, `*.bin`, `models/`, `secrets*`, `.env*`, `*.wav`.
  - `crates/{dayana-common,dayana-voice,dayana,dayana-ui}/Cargo.toml` (`lints.workspace = true`), `crates/dayana-common/src/lib.rs`, `crates/dayana-voice/src/lib.rs`, `crates/dayana/src/{lib.rs,main.rs}` y `crates/dayana-ui/src/main.rs`. Dependencias internas como en §3 de la arquitectura.
  - `scripts/measure-ram.sh [unidad] [límite_MB]`:
    - la unidad por defecto es `dayana.service`;
    - con `systemctl --user show -p ControlGroup --value`, lee `cgroup.procs`;
    - suma `VmRSS` y `Pss` (de `smaps_rollup`) e imprime el detalle por PID y el total en MB;
    - termina con código 1 si el RSS supera el límite.
  - `README.md` mínimo (qué es y cómo se compila), que escribe `doc-updater`.
- **Depende de:** bloque A.
- **Pruebas primero:** ninguna en Rust, porque no hay lógica. La comprobación del script es su propio criterio de aceptación.
- **Aceptación:**
  - G1 en verde y las 3 comprobaciones de `cargo tree` vacías.
  - `bash -n scripts/measure-ram.sh` y `shellcheck scripts/measure-ram.sh` (si está instalado) limpios.
  - `systemd-run --user --scope --collect --unit=ram-test sleep 30 &` y después `scripts/measure-ram.sh ram-test.scope 5` → imprime el total y termina con código 0.
  - `scripts/measure-ram.sh no-existe.service` → error claro y código distinto de 0.
- **G2:** R, SH.

### 2.3 Validaciones tempranas

**V-R3 · Firmas de Gemini por el endpoint OpenAI de AI Studio (a mano, sin código)**
- **Lo prepara el orquestador:** dos cuerpos JSON y los comandos `curl`. La clave se lee del archivo de secretos con sustitución de procesos, así que no aparece en `argv` ni en el historial.
- **Lo ejecuta el usuario** en su terminal. La clave nunca pasa por el chat.
- **Llamada 1:** el modelo de AI Studio de P-17, con una herramienta `get_time` y un mensaje que obligue a usarla. Se mira si existe `choices[0].message.tool_calls[0].extra_content` (la firma).
- **Llamada 2:** el historial con ese `message` **tal cual**, más el resultado de la herramienta. Se espera un 200.
- **Llamada 2′:** igual, pero sin `extra_content`. Se espera un 400, lo que demuestra que la firma importa.
- **Resultado:**
  - 2 da 200 → **R-3 superado**; F1 no cambia.
  - 2 da 400 aun con el mensaje intacto → **R-3 falla**. Se añade **F1-U05b, adaptador nativo de Gemini** (`providers/gemini.rs`, unos 300 líneas), al que pasan AI Studio y Vertex, y `architect` actualiza ADR-06.
- **La comprobación definitiva** con el adaptador real se hace en el G3 de F2-U06: dos herramientas seguidas con AI Studio sin ningún 400.

**V-R9 · Presupuesto de tokens (prompt + herramientas < 1 500)**
- **Estimación en papel:** 7 herramientas con descripciones de una línea y una acción `enum` dan unos 900–1 100 tokens. Con un *system prompt* de unos 250–350 tokens, el total es de **unos 1 150–1 450**. El margen es escaso.
- **Por qué no hace falta más ahora:** si se supera, el arreglo es recortar textos, no cambiar la arquitectura.
- **Comprobación vinculante:**
  - una prueba permanente en **F1-U13** (estimación);
  - el número real `usage.prompt_tokens` de los 3 proveedores en el G3 de **F2-U06**.

**V-R1 · Banco del detector de activación — F0-U02 · M · riesgo alto**
- **Objetivo:** medir los candidatos de CC-01.6 con la voz del usuario para decidir P-20.
- **Candidatos:**
  - `rustpotter` y `sherpa-onnx` KWS.
  - **openWakeWord solo si los dos fallan**, porque exige entrenar un modelo fuera de Rust.
  - **Vosk queda descartado** por RAM (CC-01.6).
- **Requisitos:** CC-01.6, P-20, R-1.
- **Cambio del 2026-11-04:** se descarta sherpa-onnx (no hay modelo de palabras clave en español; descarga binarios y escribe en `~/.cache`). **Solo queda rustpotter.** Plan B si no cumple: openWakeWord con un modelo propio. Ver REQUERIMIENTOS CC-01.6.
- **Archivos:** `crates/dayana-voice/src/{lib.rs, wake.rs}` (solo el trait `WakeDetector`, que es definitivo), `crates/dayana-voice/examples/wake_bench.rs`, las dependencias de desarrollo de los candidatos en `crates/dayana-voice/Cargo.toml` y `Cargo.lock`.
- **Depende de:** F0-U01. Va **en serie** en el árbol, pero la **grabación y la hora de prueba del usuario se solapan con F1**.
- **Pruebas primero:**
  - el conteo de activaciones con ventana refractaria: dos detecciones a menos de 2 s cuentan como una;
  - la lectura de `VmHWM` de `/proc/self/status`;
  - el cálculo de la tasa de detección y de falsas activaciones por hora.
- **Aceptación:**
  - `cargo run --release -p dayana-voice --example wake_bench -- <carpeta>` imprime, por candidato: `VmHWM` en MB, segundos de CPU por hora de audio (cota superior, sin VAD delante), porcentaje de detección sobre las grabaciones de prueba y falsas activaciones por hora en el audio ambiente.
- **G2:** R, SEC (dependencias nuevas; `sherpa-rs` puede descargar binarios al compilar).
- **Lo que hace el usuario:** ver §6.
  - Las grabaciones se guardan **fuera del repositorio**, en una carpeta que él elige.
  - Las de `rustpotter` se separan en entrenamiento y prueba.

### 2.4 Fase 0 terminada

**Desvíos registrados al cerrar la fase (2026-11-04):**
- **`config.toml` pasa a F1-U01.** Se crea cuando exista su esquema validado (3 `[[providers]]`, modelos P-17) y así no hay que rehacerlo. `secrets.toml` ya existe (600).
- **P-20 va en paralelo con la fase 1.** Solo bloquea F3-U04. El usuario tiene los comandos de grabación (`~/dayana-grabaciones/`).
- **Criterios para elegir el detector** en P-20 (**aprobados por el usuario el 2026-11-04**):

  | Medida | Umbral |
  |---|---|
  | Detección en `positivos/` | ≥ 90 % |
  | Falsas activaciones en `ambiente/` | ≤ 1 por hora (con ≥ 1 h real) |
  | Activaciones en `parecidas/` | ≤ 10 % de los archivos |
  | VmHWM del detector | ≤ 30 MB (deja sitio en los 100 MB del reposo) |
  | CPU | ≤ 180 s por hora de audio (≈ 5 % de un núcleo) |

  Si rustpotter no los cumple ajustando el umbral, se pasa al plan B, openWakeWord.

**Criterios originales de cierre:**
- Bloque A instalado y `rust-toolchain.toml` fijado.
- F0-U01 y F0-U02 con commit.
- V-R3 anotado (superado o falla, y el ajuste de F1 si falla).
- Archivos de configuración y secretos creados por el usuario.
- Grabaciones de R-1 programadas.

---

## 3. FASE 1 — Núcleo: 3 proveedores con respaldo + modo texto (detallada)

**Cómo se prueba el modo texto sin la ventana GTK:**
- El demonio expone `SendText` y la señal `Message` (arquitectura §4).
- El binario `dayana-ui` tiene desde F1 un **modo de terminal permanente**: `dayana-ui --send [--new] "<texto>"`.
  - Como es el ejecutable `dayana-ui` hermano del demonio, la verificación del emisor lo clasifica como **Ventana**, sin abrir ningún agujero.
  - En F2 se amplía para responder a las aprobaciones con s/N. Es la única forma de probar F2 antes de que existan la voz y la isla.
- **No se tira nada:** en F4 sigue siendo el modo texto sin GTK (ver Observaciones).

**Orden y dependencias.** Primero el camino mínimo, para tener cuanto antes una conversación real:
```
F0-U01 ─┬─ U01 config/secretos ───────────────┐
        ├─ U02 BD ─ U03 sesión ─ U04 trait ───┴─ U05 OpenAI-compat ─ U06 router ─ U07 turno ─┐
        └─ U08 emisor D-Bus ──────────────────────────────────────────────────────────────────┴─ U09 D-Bus+main ─ U10 --send
   Después: U11 Anthropic (tras U04) · U12 Vertex/ADC (tras U05) · U13 herramientas + R-9 (tras U07)
```

Atajo conocido hasta U11 y U12: la fábrica de proveedores responde con un error claro de configuración para `anthropic` y `vertex` ("aún no disponible"). Lleva un comentario `// shortcut:`, son 2 líneas y se borran en esas dos unidades.

---

#### F1-U01 · Configuración, secretos y rutas — M · riesgo medio
- **Objetivo:**
  - cargar y validar `config.toml` (solo `[[providers]]`, `deny_unknown_fields`) y `secrets.toml`, comprobando sus permisos;
  - resolver las rutas XDG;
  - tipo `ApiKey`.
- **Requisitos:** RF-01.2, RF-01.4, RF-01.5, RNF-05, CC-03.5, CLAUDE.md §3.4.
- **Archivos:** `crates/dayana-common/src/{lib.rs, paths.rs, config.rs, secrets.rs}`, `crates/dayana-common/Cargo.toml` (`serde`, `toml`, `thiserror`), `Cargo.lock`.
  - `ProviderKind` vive aquí, en `config.rs` (ver Observaciones).
- **Depende de:** F0-U01.
- **Pruebas primero** (con `tempfile`, sin tocar `$HOME`):
  - **Configuración:**
    - 1, 2 y 3 proveedores → carga y conserva el orden;
    - 0 o 4 proveedores → error que dice "entre 1 y 3";
    - campo desconocido o `kind` desconocido → error con el nombre;
    - `vertex` sin `project` o sin `location` → error;
    - `project` en un proveedor que no es Vertex → error;
    - `model` vacío → error.
  - **Secretos:**
    - modo 600 → carga;
    - modo 640, 644 o 604 → error "permisos inseguros", **y el mensaje no contiene ningún valor**;
    - archivo inexistente → error con la ruta;
    - un proveedor sin clave → `None`, no un error (el enrutador lo marca "sin clave");
    - un nombre de clave desconocido o con otras mayúsculas (`IA_STUDIO`, `Groq`…) → error que **lista los nombres válidos** (`nvidia`, `openrouter`, `ai_studio`, `vertex`, `openai`, `anthropic`, `groq`), sin mostrar ningún valor. *(Añadido el 2026-11-04: el usuario escribió `IA_STUDIO` y la clave se ignoró en silencio durante V-R3)*;
    - `format!("{:?}", clave)` da `***`.
  - **Rutas:** función pura de `home` + `XDG_*`, con y sin las variables definidas.
- **Aceptación:** `cargo test -p dayana-common`.
- **G2:** R, SEC (frontera de confianza y dependencias nuevas), TD (`Config`, `ProviderKind`, `ApiKey`).
- **Decisiones de la G2 de F1-U01** (2026-11-04):
  - **Se puede repetir un proveedor** en `config.toml`, por ejemplo Groq con dos modelos: el enrutador enfría por **posición** (§6.3).
  - **Pasan a F1-U09:**
    - `main.rs` falla si `HOME` falta, está vacía o es relativa, antes de llamar a `Paths::resolve`.
    - Valorar `prctl(PR_SET_DUMPABLE, 0)` para que la memoria del demonio no acabe en volcados. No se usa `zeroize`: hay un `shortcut:` en `ApiKey`.
    - El demonio **no se ejecuta como root**. La comprobación del modo 600 da por hecho un usuario normal.

#### F1-U02 · Base de datos SQLite — M · riesgo bajo
- **Objetivo:** abrir o crear `dayana.db` con:
  - WAL, `busy_timeout = 2000` y `foreign_keys`;
  - el **esquema completo** de la arquitectura §9, con sus triggers de solo añadir y `user_version = 1`;
  - las funciones `insert_session` e `insert_turn`.
- **Requisitos:** RF-04.4, RF-08.3 (tabla `actions`), CLAUDE.md §9 (solo añadir).
- **Archivos:** `crates/dayana-common/src/{db.rs, schema.sql, lib.rs}`, `crates/dayana-common/Cargo.toml` (`rusqlite` con `bundled`), `Cargo.lock`.
- **Depende de:** F0-U01.
- **Pruebas primero** (en `db.rs`, con una BD temporal):
  - una BD vacía queda con `user_version = 1` y las 4 tablas; abrirla otra vez no falla;
  - `UPDATE` o `DELETE` sobre `turns` → error "solo añadir";
  - `seq` duplicado en la misma sesión → error;
  - valores fuera de las listas `CHECK` de `channel`, `approval`, `outcome` y `source` → error;
  - `journal_mode = wal` y `busy_timeout = 2000`;
  - un turno de una sesión inexistente → error.
- **Aceptación:** `cargo test -p dayana-common db::`.
- **G2:** R, DB, SEC (dependencia nueva), TD (API pública de `db`).
- **Decidido (G0, CC-07.5):** opción (b) de RF-04.4, así que se añade la columna `notes.about_user`.
- **Decisiones de la G2 de F1-U02** (2026-11-04):
  - **`actions` es de solo añadir:** una fila por acción, con su estado final (§5.5). Se protege con triggers contra UPDATE, DELETE y REPLACE.
  - **Tampoco se pueden modificar:**
    - `sessions`, salvo `ended_at`;
    - `turns`, incluido `INSERT OR REPLACE`.
  - **Pasan a otras unidades:**
    - **F1-U03:**
      - `dayana::agent` reutiliza `dayana_common::db::Channel` con `pub use`; no se define otro.
      - `Role` aporta un `as_str()` que coincide con el CHECK (`user`/`assistant`/`tool`).
      - Las fechas, en ISO-8601 UTC con sufijo `Z`.
    - **F2-U06:**
      - Se escribe la fila de `actions` cuando la acción **termina**. Si una acción larga necesita constancia de que empezó, se añade una segunda fila; la primera no se edita.
      - Si el demonio cae a mitad de una acción, esa acción no queda registrada. Se acepta y se dirá en la bitácora de F2-U06.
    - **F2-U16:** `remind_at` siempre con el mismo formato (UTC, segundos, `Z`), porque se compara como texto.
    - **F4 (ventana):**
      - Necesita su propio constructor de solo lectura (`SQLITE_OPEN_READ_ONLY`).
      - Para editar notas, una transacción `IMMEDIATE`. Con una DEFERRED, al pasar de leer a escribir puede dar `SQLITE_BUSY` sin respetar `busy_timeout`.
    - **F1-U09:** crear `~/.local/share/dayana` con modo 0700 antes de llamar a `Db::open`.

#### F1-U03 · Tipos del agente y sesión de solo añadir — M · riesgo medio
- **Objetivo:**
  - los tipos de §5.1;
  - `Session::new`, que congela el *system prompt* y las herramientas y guarda la fila;
  - `push`, que guarda el turno;
  - el tipo `ToolSpec`.
- **Requisitos:** RF-01.3 (la base del respaldo), CLAUDE.md §9 (formato neutro + nativo, solo añadir, congelado por sesión).
- **Archivos:** `crates/dayana/src/{lib.rs, agent/mod.rs, agent/session.rs, tools/mod.rs}` (en `tools/mod.rs`, solo `ToolSpec`) y `crates/dayana/Cargo.toml` (`serde`, `serde_json`, `thiserror`; en pruebas, `tempfile` y `rusqlite`). *`chrono` se aplazó: las fechas llegan como texto ISO-8601 UTC.*
- **Depende de:** F1-U02.
- **Pruebas primero:**
  - `push` asigna `seq` 0, 1, 2… seguidos y los guarda;
  - `new` guarda `system_prompt` y `tools_json` congelados;
  - `Part::Image` se guarda como `"[imagen]"` y el resto de `Part` se recupera igual (ida y vuelta con serde);
  - `native` se guarda en sus 3 columnas, o como NULL si es `None`.
- **Por revisión:** no existe ninguna API de edición.
- **Aceptación:** `cargo test -p dayana session`.
- **G2:** R, TD.
- **Decisiones de la G2 de F1-U03** (2026-11-04):
  - **Formato de `parts_json`:** etiqueta adyacente, `{"type":"text","data":"hola"}`. Lo fijan pruebas doradas. `Part::Image` no se puede serializar ni deserializar y en la BD se guarda como `"[imagen]"` (§5.1). La imagen y su `mime` no se guardan, a propósito, por privacidad y tamaño.
  - **`Native.raw` es un `serde_json::Value`:** se reenvía con el mismo **valor**, no con los mismos bytes. Las claves se ordenan, pero las firmas son cadenas y no cambian (V-R3). No se activa `preserve_order`, porque es global para todo el workspace.
  - **`Session::new` recibe `compacted_from`**, para F1-U07.
  - **Sin rehidratación:** `seq` sale de la memoria, así que tras un reinicio siempre se crea una sesión nueva.
  - **Pasan a otras unidades:**
    - **F1-U05:** una prueba por adaptador que pase un `message` real (fixtures de V-R3) por `push` y por la BD y compruebe que las firmas quedan intactas. Valorar `Native::is_from(proveedor, modelo)`, para que U05 y U06 comparen igual. Ser tolerante con turnos sin partes o con combinaciones de rol y parte poco habituales.
    - **F1-U07:** la compactación crea la sesión con `compacted_from = Some(id)`.
    - **F1-U09:** `Db` es síncrona. Llamarla sin retener un `Mutex` a través de `.await` y valorar `spawn_blocking`. Soltar la `Session` al terminar para que la RAM vuelva al reposo; se mide en G3.

#### F1-U04 · Interfaz de proveedor y clasificación de errores — M · riesgo medio
- **Objetivo:** el trait `Provider`, `AssistantTurn`, `Stop`, `ProviderError` y `classify_error`, una función pura con *fixtures*.
- **Antes del encargo:** el orquestador carga la skill `claude-api` y pasa las señales de error de Anthropic. También investiga los cuerpos de error documentados de Gemini, Groq, OpenRouter y OpenAI.
- **Requisitos:** RF-01.3, CLAUDE.md §9 (distinguir el límite por minuto de la cuota agotada), CC-03.3.
- **Archivos:** `crates/dayana/src/providers/{mod.rs, errors.rs}` y `crates/dayana/tests/fixtures/errors/*.json`. En cada *fixture* se anota su origen ("documentación" o "real").
- **Depende de:** F1-U03.
- **Pruebas primero** (la tabla de §6.3, una fila por *fixture*):

  | Respuesta | Clase |
  |---|---|
  | Gemini 429 con `PerDay` | `QuotaExhausted` |
  | Otro 429 de Gemini | `RateLimited` |
  | Groq 429 con `retry-after: 20` | `RateLimited(20 s)` |
  | Groq con "tokens per day" | `QuotaExhausted` |
  | Groq 413 | `RequestTooLarge` |
  | OpenRouter 429 "per-day" | `QuotaExhausted` |
  | 401 / 403 | `Auth` |
  | 402 | `Payment` |
  | 500 / 502 / 503 / 529 | `Transient` |
  | 400 de contexto demasiado largo (OpenAI, Groq, Gemini y Anthropic, "prompt is too long") | `ContextTooLong` |
  | Otro 400 | `Invalid` |

  Además:
  - un cuerpo que no es JSON no provoca pánico;
  - sin `retry-after` → `None`.
- **Aceptación:** `cargo test -p dayana errors`.
- **G2:** R, SEC, TD.
- **Decisiones de la G2 de F1-U04** (2026-11-04):
  - **Nueva variante `ModelNotFound`**, para el 404. El enrutador la trata igual que `Auth`, pero el aviso cambia.
  - **El 403 solo es `Auth` si trae JSON de error.** Si no, es `Transient`, para que una página HTML de un CDN o un bloqueo de región no apaguen el proveedor.
  - **Credenciales y saldo que llegan en un 400:** Gemini "API key not valid" (real, V-R3) es `Auth`; Anthropic "credit balance is too low" es `Payment`, y "usage limits" es `QuotaExhausted`.
  - **Moderación de OpenRouter:** el texto es fijo, para no copiar lo que dijo el usuario.
  - **Texto que viene de la red:** se sanea (caracteres de control y bidi) y se recorta a 200 caracteres.
  - **`AssistantTurn`:** tiene campos privados y un constructor que valida las partes y el `Stop`.
  - **Pasan a otras unidades:**
    - **F1-U05 y F1-U11 (adaptadores):**
      - Leer como mucho 64 KiB del cuerpo de error antes de `classify_error`.
      - En `Transient`, no poner nunca el `Display` de `reqwest`, porque puede llevar la URL: usar un texto fijo o el tipo de error.
      - Una razón de fin desconocida es `Invalid`, nunca `EndTurn`. `content_filter` es `Refusal`.
      - Comprobar los mensajes marcados "a verificar" en `ORIGEN.md` con respuestas reales cuando se pueda.
    - **F1-U06 (enrutador):**
      - `retry_after` con un mínimo de 1 s. Valorar que un `RateLimited` de más de 1 h se trate como enfriamiento largo.
      - Registrar siempre `Invalid` con el proveedor y el estado, para que un fallo que se repite no pase desapercibido.
      - `Auth`, `Payment` y `ModelNotFound` se desactivan hasta `ReloadConfig`. Un único 401 espurio no debe apagar el proveedor para siempre: basta con recargar.
      - `Cancelled` no enfría ni pasa a la siguiente posición.
    - **F4 (isla y Ajustes):** los textos de estado serán "clave inválida o sin permiso", "sin saldo", "modelo no encontrado" y "cuota agotada, vuelve a las HH:MM".

#### F1-U05 · Adaptador compatible con OpenAI (con API key) — L · riesgo alto
- **Objetivo:** el adaptador de NVIDIA, OpenRouter, Groq, OpenAI y AI Studio.
  - **Funciones puras:** construir el cuerpo de la petición a partir de la sesión y leer el `message` de la respuesta.
  - **Capa HTTP fina:**
    - tiempos límite de 10 s para conectar y 60 s en total;
    - la cancelación con `select!` da `Cancelled`;
    - un estado distinto de 2xx pasa por `classify_error`;
    - registra **solo el número** `usage.prompt_tokens` en `debug`, para R-9.
  - La fábrica `providers::build(config, secretos)`.
- **Requisitos:** RF-01.1, RF-01.3, CLAUDE.md §9 (reenvío del nativo sin cambios), ADR-06, ADR-07.
- **Archivos:** `crates/dayana/src/providers/{openai_compat.rs, mod.rs}`, `crates/dayana/tests/history.rs`, `crates/dayana/tests/fixtures/openai/*.json` y `crates/dayana/Cargo.toml` (`reqwest` con `rustls-tls` y `json`, sin las *features* por defecto; `tokio` con `rt`, `macros` y `time`; `tokio-util`; `base64`).
- **Depende de:** F1-U01 y F1-U04.
- **Pruebas primero:**
  - con el mismo (proveedor, modelo), el `raw` del turno del asistente se envía **byte a byte**, `extra_content` incluido (`tests/history.rs`);
  - con otro modelo → se convierte desde `parts`, sin `extra_content`;
  - un `ToolCall` ajeno → se escribe como texto `[Dayana ejecutó X → resultado]` y sin `tool_calls`;
  - un `ToolResult` propio → mensaje con `role: "tool"` y su `tool_call_id`;
  - `Image` → `image_url` con una URL `data:` en base64;
  - el *system prompt* va primero; una sesión sin herramientas no lleva el campo `tools`;
  - lectura de la respuesta:
    - el texto pasa a `Part::Text`;
    - `tool_calls` pasa a `Part::ToolCall`, y si los `arguments` no son JSON da `Invalid`, sin pánico;
    - `finish_reason` pasa a `Stop`;
    - `raw` es el `message` completo;
  - tabla de la URL base de cada proveedor.
- **Aceptación:** `cargo test -p dayana --test history`.
- **G2:** R, SEC (red, la clave en la cabecera, dependencias), TD.
- **Si pasa de unas 400 líneas,** se parte en U05a (petición) y U05b (respuesta + HTTP).
- **Partida el 2026-11-04:**
  - **U05a:** solo las funciones puras, `build_request`, `parse_response` y `base_url`.
  - **U05b:** la capa HTTP y la fábrica `providers::build`.
- **Decisiones de la G2 de U05a** (2026-11-04):
  - **ADR-07 se mantiene, con el texto endurecido:** datos marcados, cadena JSON escapada, recorte a 2 000 caracteres y `ERROR` marcado. Ver arquitectura §5.1.
  - **Una llamada propia sin resultado** (ejecución interrumpida) recibe un `tool` sintético: "ERROR: la ejecución no terminó".
  - **Un resultado sin llamada da `Invalid`:** es un fallo de nuestro código.
  - **`tool_calls` se valida:**
    - `id` no vacío y sin duplicados;
    - nombre `[A-Za-z0-9_-]{1,64}`;
    - argumentos que sean un objeto JSON; los vacíos cuentan como `{}`;
    - como mucho 16 llamadas.
  - **Un objeto `error` en un 200** se clasifica por `error.code`.
  - **`raw` se guarda entero**, pero exigiendo `role: "assistant"`.
  - **Pasan a otras unidades:**
    - **U05b:** limitar el cuerpo de la respuesta, a 64 KiB en los errores y con un tope razonable en las respuestas buenas.
    - **U05b y F1-U10, con llamadas reales:**
      - comprobar que Groq y OpenRouter aceptan de vuelta su propio `message`, incluidos campos como `reasoning` y `reasoning_details`; si no, una lista blanca de campos por proveedor;
      - comprobar que Gemini no pone firmas fuera de `tool_calls`.
    - **F2-U06:** el bucle comprueba que cada `ToolCall` nombra una herramienta de la lista congelada de la sesión antes de evaluar su riesgo. El modelo puede inventar nombres.
  - **Rondas 2 y 3 de la G2 de U05a:** `Session::push` valida cada turno según su rol antes de guardarlo (`SessionError::Invalid`), así que un turno mal formado no inutiliza la sesión para siempre.
    - **Para F1-U07 y F2-U06 (el bucle):**
      - Guardar los resultados de las herramientas **antes** del siguiente turno de usuario. Un resultado tardío se rechaza; la llamada que se quede sin resultado recibe "la ejecución no terminó".
      - Filtrar los textos vacíos antes de llamar a `push`.
      - Tratar `SessionError::Invalid` como un fallo de programación visible, no como algo que se reintenta.
      - Definir la alternancia: nada de dos turnos de usuario seguidos ni de empezar con un turno del asistente. Gemini exige que se alternen.
- **Decisiones de la G2 de U05b** (2026-11-04):
  - **Cliente HTTP:**
    - sin redirecciones y solo `https` en producción;
    - como mucho 1 conexión inactiva por proveedor, que se cierra a los 30 s (CC-01);
    - **se respeta el proxy del sistema** (`HTTPS_PROXY`): con TLS de extremo a extremo, el proxy no ve la clave;
    - TLS con rustls y aws-lc-rs, con los certificados del sistema.
  - **Un cuerpo de error cortado** se clasifica por su estado; nunca se convierte en `Transient`.
  - **La clave repetida por el proveedor** en un error se cambia por `***` antes de clasificar.
  - **Los fallos de red y de TLS se registran sin la URL.** El fallo de TLS tiene su propio texto.
  - **Pasan a otras unidades:**
    - **F1-U06:**
      - Emparejar el resultado de `build` con `config.providers()` por posición.
      - Registrar cada `Err` de `build`.
      - `retry_after` con un mínimo de 1 s.
    - **F1-U09:**
      - Medir el RSS en reposo con los clientes HTTP ya creados (G3 de CC-01).
      - El registro de acciones (RF-08.3) y los logs filtran cualquier texto que coincida con una clave conocida.
    - **F1-U12 (Vertex):**
      - La URL se calcula con `project` y `location`.
      - El token de ADC caduca, así que hace falta una credencial renovable y no una `ApiKey` fija; cambiarán `OpenAiCompat::new` y `base_url`.
      - Nueva variante de `BuildError` para "ADC no disponible".
    - **F6 (instalador):**
      - `aws-lc-sys` necesita `cmake` y un compilador de C para compilar.
      - El README dirá que Dayana respeta `HTTPS_PROXY`, `NO_PROXY` y `SSL_CERT_FILE`/`SSL_CERT_DIR`.
  - **Re-revisión tras la ronda 1:**
    - Ningún CRÍTICO ni ALTO. Los 3 ALTO quedan resueltos.
    - Los 2 MEDIO se arreglan en la ronda 2:
      - `biased;` solo se detectaba a veces;
      - la rama TLS no tenía prueba. Ahora un `io::Error` `InvalidData` dentro de un fallo de conexión cuenta como TLS.
    - **BAJO aceptados sin prueba**, con justificación:
      - `connect_timeout`: no se puede probar de forma determinista sin una IP que no responda. La prueba de constantes fija su valor.
      - `without_url()`: el `ProviderError` ya lleva textos fijos, así que la URL solo podría acabar en el log. Es defensa en profundidad.
      - La creación perezosa del cliente no se puede observar desde fuera.
      - El doble `warn` ante un cuerpo cortado es intencionado, porque cada uno aporta un dato distinto.
      - `https_only = true` en `build()`: solo se prueba `build_with`. Queda como `shortcut:`.
    - **Pasan a otras unidades:**
      - Un esquema que no sea `https` da `Transient`. Hoy no puede pasar, porque las URL son fijas. Si alguna vez las URL las pone el usuario (F1-U12 o ajustes), debe dar `Invalid`.
      - El enmascarado de la clave es textual (`shortcut:`). Se resuelve del todo al filtrar las claves en el registro (F1-U09).
- **V-R3 superado el 2026-11-04** (`docs/construccion/V-R3.md`):
  - autenticación con `Authorization: Bearer`, porque `x-goog-api-key` da 400 en este endpoint;
  - **fixtures reales** en `docs/construccion/V-R3/`;
  - los errores de Gemini llegan como **array** `[{"error":…}]`, y eso afecta a F1-U04.

#### F1-U06 · Enrutador de 3 posiciones — M · riesgo medio
- **Objetivo:** el enrutador de §6.3: enfriamientos en memoria, máximo de intentos, salto de proveedores por imágenes, el estado de cada posición para la propiedad `Providers` y el estado "sin clave".
- **Requisitos:** RF-01.2, RF-01.3, CC-03.3.
- **Archivos:** `crates/dayana/src/providers/router.rs`, `crates/dayana/tests/router.rs` y `crates/dayana/tests/common/fake_provider.rs`.
- **Depende de:** F1-U04.
- **Pruebas primero** (con `tokio::time::pause` y `advance`):
  - cada petición empieza por la posición 1 si ya no está enfriándose;
  - `RateLimited(20 s)` enfría 20 s; `RateLimited(None)` enfría 60 s;
  - `QuotaExhausted` enfría 1 h y después vuelve a probar;
  - `Auth` o `Payment` → desactivado, con el estado "clave inválida" o "sin saldo";
  - `RequestTooLarge` → salta **sin enfriar** (la siguiente petición vuelve a probarlo);
  - `Transient` → 1 reintento a los 2 s y después 30 s de enfriamiento;
  - `Invalid` → salta solo en esa petición;
  - una sesión con `Image` salta los proveedores con `images = false`;
  - todos caídos → error con la hora de vuelta más temprana ("vuelve AI Studio a las HH:MM");
  - el contador del doble de prueba muestra ≤ 2 intentos por posición;
  - `Refusal` no pasa al siguiente proveedor;
  - una cancelación da `Cancelled` sin tocar más posiciones;
  - un proveedor "sin clave" se salta.
- **Aceptación:** `cargo test -p dayana --test router`.
- **G2:** R, TD.
- **Decisiones del orquestador antes de RED** (2026-11-04, en modo ponytail):
  - **Construcción:**
    - `Router::new(Vec<(ProviderConfig, Result<Box<dyn Provider>, BuildError>)>)` lo usan las pruebas, con dobles.
    - `Router::from_config(config, secrets)` empareja `config.providers()` con `build` por posición. `build` garantiza la misma longitud, que se probó en F1-U05b.
    - Cada `Err` de `build` se registra y su posición queda como "sin clave" o "no disponible".
  - **"Hasta `ReloadConfig`"** significa que dura lo que vive el `Router`: al recargar se crea uno nuevo (F1-U09). No hay método para reactivar.
  - **Tiempos:** se usa `tokio::time::Instant`, para poder probarlo con `pause` y `advance`.
    - Cuando todos están caídos, el error dice **qué proveedor vuelve antes y cuánto falta**.
    - El texto "a las HH:MM" lo forma la interfaz: F1-U10 y F4.
    - `shortcut:` sin la hora local en el enrutador, porque daría una dependencia de zona horaria.
  - **`ContextTooLong`:** se devuelve enseguida, sin enfriar ni saltar. Compacta y reintenta F1-U07.
  - **Sesión con imagen y ningún proveedor que acepte imágenes:** error propio ("ningún proveedor activo acepta imágenes").
  - **Varios turnos a la vez:** el estado va en un `std::sync::Mutex` que nunca se mantiene a través de un `.await`.
  - **La espera de 2 s del reintento transitorio se puede cancelar.**
- **Descartado:** reactivar a mano, persistir los enfriamientos y métricas.
- **Tras RED** (22 pruebas, 2026-11-04):
  - Un `RateLimited` de más de 1 h no tiene trato especial: se enfría lo que diga, con el tope de 24 h de `classify_error`.
  - Los 30 s del `Transient` cuentan desde el fallo del reintento.
  - `SlotState::Disabled` lleva el `ProviderError` original. Lo valora `type-design-analyzer` en la G2.
  - El registro de `Invalid` no tiene prueba, porque haría falta capturar `tracing`; se comprueba en la revisión.
- **G2 de F1-U06** (2026-11-04): 5 revisores. Ninguno encuentra nada CRÍTICO ni ALTO. pr-test-analyzer aplicó 43 mutaciones y murieron 34.
  - **Ronda 1, MEDIO:**
    - **Tope del enfriamiento:** 24 h también en el enrutador, para que un `retry_after` enorme no provoque un pánico.
    - **`NoImageProvider`:** solo cuando ningún proveedor utilizable tiene visión. Si el que tiene visión está enfriándose, se avisa de cuándo vuelve.
    - **`NoneAvailable`:** lleva el último error, para no culpar a las claves cuando la petición fue rechazada.
    - **`DisableReason`:** tipo propio de 3 variantes (clave, saldo y modelo).
    - **`Unavailable`:** se separa en `NotImplemented` y `Failed`.
    - **`from_config`:** comprueba que las dos listas tienen la misma longitud.
    - **Registro:** queda constancia de cada salto, y las desactivaciones salen como `warn`.
    - **Pruebas de unidad de las guardas de `cool()`.**
  - **Ronda 1, BAJO:**
    - se comprueba la cancelación entre posiciones;
    - pruebas en el instante exacto del enfriamiento;
    - sin comodines sobre `Health`;
    - documentación `///` de la API pública.
  - **Aceptado sin cambio:**
    - El enrutador no tiene tiempo límite propio, porque delega en los 60 s del adaptador.
    - Quitar `biased;` no cambia nada en la espera de 2 s.
    - Los registros no tienen prueba.
    - Recuperar un lock envenenado no deja registro.
    - No se comprueba que `config.kind` coincida con `provider.kind()`, porque solo pueden no coincidir en las pruebas.
    - `Slot` y `next` siguen como tuplas.
  - **Pasan a otras unidades:**
    - **F1-U09:** el filtro de logs. El texto de `Invalid` podría citar la sesión.
    - **F1-U10 y F4:** el texto "a las HH:MM".

#### F1-U07 · Turno y compactación, sin herramientas — M · riesgo medio
- **Objetivo:** el bucle de §5.3 **sin la rama de herramientas** (llega en F2-U06):
  - entrada → sesión de texto actual o nueva → `push(User)`;
  - compactar si hace falta → `router.complete` → `push(Assistant)` → entregar el texto.
  - **Compactación:** si la estimación (caracteres / 4) pasa de 4 000 tokens, se crea una sesión nueva con `compacted_from` y el resumen como primer turno.
  - **`ContextTooLong`:** se compacta y se reintenta una vez.
  - Un *token* de cancelación por turno.
- **Requisitos:** RF-01.3, RF-08.4, CLAUDE.md §9 (resumir todo, nunca recortar el medio), ADR-08.
- **Archivos:** `crates/dayana/src/agent/{turn.rs, compact.rs}`, `crates/dayana/prompts/{system_text.md, compact.md}` y `crates/dayana/tests/history.rs`.
- **Depende de:** F1-U03 y F1-U06.
- **Pruebas primero** (con `FakeProvider` y una BD temporal):
  - el primer texto crea una sesión `Text` cuyo prompt lleva la fecha y la hora (`now` se inyecta);
  - con `nueva_sesión = false` se reutiliza la sesión; con `true`, se crea otra;
  - **al superar el umbral:**
    - la petición de resumen usa `compact.md` y va sin herramientas;
    - la sesión nueva tiene `compacted_from` y el resumen como primer turno;
    - la sesión anterior queda con el mismo número de turnos;
  - con `ContextTooLong` se compacta y reintenta una vez; si vuelve a fallar, el usuario recibe un mensaje claro;
  - un `Refusal` llega como texto al usuario;
  - si se cancela, no se añade ningún turno del asistente;
  - si todos los proveedores están caídos, llega el mensaje del enrutador.
- **Aceptación:** `cargo test -p dayana --test turn`, que va en un archivo propio, no en `history`.
- **G2:** R (y TD si cambian tipos públicos).
- **Decisiones del orquestador antes de RED** (2026-11-04, en modo ponytail):
  - **Cuándo se compacta:** antes de añadir la entrada.
    - Si `estimar(sesión) + estimar(entrada)` supera `COMPACT_AT = 4000`, se compacta primero.
    - La sesión nueva empieza con **un solo** turno de usuario: el bloque de resumen seguido de la entrada literal. Así se mantiene la alternancia y no se pierden las palabras exactas del usuario.
    - La sesión anterior queda intacta.
  - **`ContextTooLong`:** la entrada ya está en la sesión. Se compacta esa sesión, la nueva empieza con resumen + entrada y se reintenta **una vez**. Si vuelve a fallar, el usuario recibe un mensaje claro.
  - **La petición de resumen es una sesión propia:**
    - en la BD, con el canal nuevo `Channel::Compaction` (`'compaction'`);
    - con `compact.md` como *system prompt*, sin herramientas;
    - con un solo turno de usuario: la transcripción en texto (`Usuario:` / `Dayana:`, la imagen como `[imagen]` y las herramientas como texto, igual que ADR-07).
    - Así la historia de F4-U06 la puede ocultar por canal.
    - Esto toca `dayana-common`: `Channel`, `schema.sql` (el `CHECK`) y sus pruebas. El esquema v1 todavía no está instalado en ningún equipo.
  - **Alternancia:** si se cancela o falla el enrutador después de añadir la entrada, se añade un turno de asistente **marcador**, sin `native`: `[respuesta cancelada]` o `[sin respuesta]`. Así nunca quedan dos turnos de usuario seguidos. No es una respuesta del modelo, porque no tiene `native`.
    - Esto sustituye a la prueba "si se cancela, no se añade ningún turno del asistente". Ahora es "no se guarda ninguna respuesta del modelo".
  - **Una respuesta con `ToolCall`** (en F1 la sesión no tiene herramientas) se trata como no válida:
    - marcador `[respuesta no válida]`;
    - mensaje claro al usuario;
    - `warn!` en el registro.
    - El caso completo llega en F2-U06.
  - **Entradas y textos:**
    - Una entrada vacía o solo con espacios se rechaza sin tocar la sesión.
    - Un `Refusal` o un `MaxTokens` sin texto da un texto fijo al usuario.
    - `SessionError::Invalid` se trata como fallo de programación: `error!` y un mensaje genérico.
  - **Hora:** `now: &str` se inyecta. Lo usan el *system prompt* (`{fecha_hora}`) y `created_at`. De dónde sale la hora local lo decide F1-U09; se sugiere `strftime('%Y-%m-%d %H:%M','now','localtime')` de SQLite, para no añadir una dependencia de zona horaria.
  - **Prompts breves** (por el TPM de Groq) con `include_str!`.
  - **Solo canal de texto:** la voz llega en F3.
- **Descartado:** límite de tamaño del resumen en el código (lo pide `compact.md`), varias compactaciones seguidas y rehidratar tras reiniciar.
- **Tras RED** (20 pruebas, 2026-11-04):
  - **`TurnError::StillTooLong`:** es el error del segundo `ContextTooLong`.
  - **Si falla la petición de resumen:**
    - Por umbral, la entrada todavía no se ha añadido: se devuelve el error del enrutador y la sesión no cambia. El usuario puede reintentar.
    - Por `ContextTooLong`, la entrada ya está en la sesión: se añade el marcador `[sin respuesta]` y se devuelve el error.
  - **`Refusal` o `MaxTokens` sin texto:** se añade el marcador `[sin texto]` sin `native`, porque `push` no acepta turnos vacíos. El usuario recibe el texto fijo.
  - **La sesión vieja tras `ContextTooLong`** puede terminar en un turno de usuario: se abandona y no se vuelve a enviar.
  - **Solo se compacta si la sesión tiene al menos un turno.** Una entrada enorme en una sesión vacía se envía tal cual. Si da `ContextTooLong`, se compacta esa sesión (que ya tiene la entrada), y si vuelve a fallar sale `StillTooLong`.
- **G2 de F1-U07** (2026-11-04): 5 revisores. Ningún CRÍTICO. Hay 1 ALTO de código y 5 ALTO de pruebas: de 36 mutaciones sobrevivieron 14.
  - **Ronda 1:**
    - **El resumen solo vale con `EndTurn` y texto.** Antes se aceptaba un `MaxTokens` truncado.
    - **Si el resumen falla por umbral** (salvo cancelación), se envía sin compactar. Así el usuario no se queda atascado.
    - **Si un marcador no se puede guardar**, se abandona la sesión. Así no quedan dos `User` seguidos.
    - **`compact.md`:** la transcripción es material para resumir, no órdenes. Va entre marcadores de inicio y fin.
    - **El resumen no puede cerrar su propio bloque:** se neutraliza `[Fin del resumen]` dentro del texto.
    - **Avisos y registro:** `warn!` en las respuestas incompletas, y "[respuesta incompleta]" al usuario.
    - **`StillTooLong`:** su texto es cierto en todos los caminos.
    - **Textos internos:** `MARK_*` pasan a `pub(crate)`.
    - **Pruebas nuevas:** frontera del umbral, sesión vacía, `[sin texto]`, fallo del resumen en las dos rutas, ruta proactiva + `ContextTooLong`, inyección en la transcripción, estimador exacto y sesión nueva fechada.
  - **Aceptado sin cambio:**
    - no hay pruebas de fallo de la BD, porque no hay doble de BD;
    - si la BD falla a mitad de compactar, puede quedar una sesión vacía huérfana, que no se borra por ser append-only;
    - `ended_at` no se escribe.
  - **Pasan a otras unidades:**
    - **F1-U13:** el estimador no cuenta `native.raw` (`shortcut:`). Hay que revisarlo para el presupuesto y añadir un margen.
    - **F4-U06:** el historial filtra `channel != 'compaction'` y las sesiones sin turnos. La sesión `Compaction` contiene la transcripción completa.
    - **F1-U09:** si la BD de desarrollo existe con el `CHECK` antiguo, hay que borrarla, porque no hay migración en v1.

#### F1-U08 · Verificación del emisor D-Bus — M · riesgo alto
- **Objetivo:**
  - `policy/caller.rs`: la función pura `classify(CallerInfo)` y la tabla `allowed(método, clase)`, que en F1 solo tiene `SendText`;
  - el lector de `/proc`: `readlink exe` y el recorrido de `PPid`.
- **Requisitos:** RNF-04, arquitectura §4 y §10.1, ADR-02.
- **Archivos:** `crates/dayana/src/policy/{mod.rs, caller.rs}`.
- **Depende de:** F0-U01.
- **Pruebas primero:**
  - `/usr/bin/gnome-shell` → Isla;
  - el `dayana-ui` hermano que no desciende del demonio → Ventana;
  - un `dayana-ui` hijo del demonio sin ningún `id` registrado → denegado;
  - SudoWindow(id) **solo** con el PID exacto registrado;
  - un ejecutable acabado en " (deleted)" → denegado;
  - `gdbus`, `busctl` o `python3` → denegado;
  - un error leyendo `/proc` → denegado;
  - el lector de `/proc` sobre el propio proceso de la prueba devuelve su ejecutable y su padre.
- **Aceptación:** `cargo test -p dayana caller`.
- **G2:** R, SEC, TD (`CallerClass`).
- **Lo que la G2 de F1-U08 deja a otras unidades** (2026-11-04). Son hallazgos MEDIO justificados aquí, no arreglados en F1-U08:
  - **F1-U09:**
    - **Un solo punto de entrada:** `authorize(método, pid, ctx)`, y cada manejador D-Bus lo llama **lo primero**. Así ningún método nuevo se queda sin verificar.
    - **Registrar cada denegación** con `tracing`: el PID y el motivo, nunca datos del mensaje. Hoy `classify_pid` convierte el error en `Denied` sin dejar rastro.
    - **Clasificar en cada llamada:** nunca guardar la clase por conexión.
    - **Usar `GetConnectionCredentials`:** pedir `ProcessFD` (pidfd) si el bus lo da, para reducir la carrera con `exec` o con un PID reutilizado.
    - **Valorar `PR_SET_CHILD_SUBREAPER`:** los procesos que lancen las herramientas y se desliguen con doble `fork` o `setsid` volverían a colgar del demonio, y así seguirían sin poder hacerse pasar por Ventana. Necesita `prctl` y hay que recoger los zombis. Si se descarta, decirlo en el ADR.
  - **F2-U03:** `ApprovalId(u64)` como tipo propio, en lugar de un `u64` suelto, en `sudo_windows` y en `SudoWindow`.
  - **F2-U04:**
    - `Approve`, `Reject` y `GetSudoRequest` deben comprobar que el id de `SudoWindow(id)` **es el de la petición**. Con su prueba.
    - **Tener en cuenta que "Ventana" es débil:** se define por *no* descender del demonio. La protección de fondo sigue siendo §4 (c): lanzar `gdbus`, `busctl` o un script ya pide aprobación.
  - **F2-U09:**
    - Quitar la entrada de `sudo_windows` cuando termine el hijo, y guardar junto al PID el pidfd o el `starttime`.
    - Lanzar `dayana-ui --sudo` sin `LD_*` heredado, con `env_remove` o `env_clear`.
  - **F6 (instalador):** los binarios en una carpeta de root, por ejemplo `/usr/lib/dayana` o `/opt/dayana`, y no en `~/.local/bin`. Si `dayana-ui` se puede escribir con el usuario normal, cualquier proceso del usuario puede reemplazarlo y pasar por Ventana. Se decide en P-21.

#### F1-U09 · Servidor D-Bus y arranque del demonio — M · riesgo medio
- **Objetivo:**
  - **En `dayana-common/dbus_api.rs`:** los nombres del bus, el objeto y la interfaz, y el *proxy* cliente.
  - **En `dbus.rs`:**
    - las propiedades `State` (`idle` / `thinking`) y `Providers`;
    - el método `SendText`, que verifica el emisor (cualquier otro recibe `AccessDenied`), rechaza el texto vacío y responde "Dayana está ocupada" si la cola de 4 está llena;
    - la señal `Message`.
  - **En `main.rs`:**
    - tokio en modo `current_thread` y `tracing` hacia stderr;
    - una configuración o unos secretos inválidos → código de salida distinto de 0 con un mensaje que no contiene claves;
    - si el nombre ya está ocupado → "ya hay un Dayana en marcha".
- **Requisitos:** RF-08.4, RNF-07, ADR-02.
- **Archivos:** `crates/dayana-common/src/dbus_api.rs`, `crates/dayana/src/{dbus.rs, main.rs}` y los `Cargo.toml` (`zbus`, `tracing`, `tracing-subscriber`, *feature* `sync` de tokio).
- **Depende de:** F1-U01, U05, U06, U07 y U08.
- **Decisión de esta unidad:** usar **el mismo ejecutor de `zbus`** en `dayana` y `dayana-ui`, porque las *features* se unifican en el workspace. Ver §8.
- **Pruebas primero:** la función de encolar (cola llena → `Busy`; texto vacío → error). El código de enlace con D-Bus se verifica a mano, porque CLAUDE.md prohíbe el D-Bus real en las pruebas.
- **Aceptación (G3, a mano):**
  - `busctl --user introspect io.github.andresdvst.Dayana /io/github/andresdvst/Dayana` muestra la interfaz;
  - `busctl --user call … SendText sb "hola" true` → `AccessDenied`;
  - un segundo `dayana` termina con el mensaje de "ya hay un Dayana";
  - **RAM:**
    ```
    systemd-run --user --scope --collect --unit=dayana-dev target/release/dayana
    scripts/measure-ram.sh dayana-dev.scope
    ```
    El valor se anota (ver §8).
- **G2:** R, SEC (D-Bus y dependencias), TD (`dbus_api`).
- **Partida el 2026-11-04** porque pasa de unas 400 líneas, como F1-U05:
  - **F1-U09a · Arranque del demonio, sin D-Bus:**
    - `main.rs` con tokio `current_thread`;
    - `tracing` hacia stderr con un *writer* que **cambia por `***` cualquier clave conocida**;
    - comprobaciones: no root, y `HOME` absoluta y no vacía;
    - el directorio de datos con modo 0700;
    - `PR_SET_DUMPABLE(0)`; **sustituido en F1-U10 por `RLIMIT_CORE=0`** (ver la decisión de F1-U10);
    - la configuración y los secretos, con errores sin claves y código de salida 2;
    - `Db::open` y `Router::from_config`;
    - la hora local con `Db::local_now()` (`strftime(...,'localtime')` de SQLite);
    - la **cola de 4** con su trabajador, que ejecuta `Conversation::send` en orden y publica el estado `idle` / `thinking`.
  - **F1-U09b · Servidor D-Bus:**
    - `dbus_api.rs` (nombres y *proxy*);
    - `dbus.rs`, con las propiedades `State` y `Providers`, `SendText` y la señal `Message`;
    - `authorize(método, pid, pidfd, ctx)` como **primera línea** de cada método, con cada denegación en el registro;
    - el pidfd de `GetConnectionCredentials` cuando el bus lo da;
    - el nombre pedido con `DoNotQueue`, y si está ocupado, "ya hay un Dayana en marcha";
    - G3 a mano con `busctl` y medición de la RAM.
- **Decisiones del orquestador** (2026-11-04, en modo ponytail):
  - **Ejecutor (riesgo §8.1):** **tokio en los dos**.
    - `zbus = 6.2.1` con `default-features = false` y `features = ["tokio", "proxy", "service"]`.
    - El demonio ya usa tokio `current_thread`, así que no hace falta un *runtime* aparte (CC-01).
    - `dayana-ui --send` (F1-U10) crea un tokio `current_thread`. La ventana GTK (F4) lo pondrá en un hilo aparte.
    - La rama 5.x de zbus está obsoleta; la 6.2 añade validación de mensajes.
  - **`tracing-subscriber = 0.3.23`**, con `default-features = false` y `features = ["fmt", "std"]`, sin `env-filter`. El nivel es INFO, o DEBUG si `DAYANA_DEBUG=1`.
  - **`rustix`** (ya en `Cargo.lock`, porque zbus lo trae) con la *feature* `process`. Lo usan `getuid` y, desde F1-U10, `setrlimit(RLIMIT_CORE)` (antes `set_dumpable_behavior`), sin `unsafe` ni `libc` directa.
  - **`tokio`:** se añade la *feature* `sync` (`mpsc` y `watch`).
  - **`PR_SET_CHILD_SUBREAPER`:** pasa a **F2-U02**, el ejecutor de comandos, que es donde aparecen los procesos hijos. Hacerlo antes obligaría a recoger los zombis y chocaría con el `tokio::process` que todavía no existe.
  - **`ReloadConfig`, `Cancel` y el resto de métodos:** en sus unidades. U09 solo hace `SendText`.
  - **Para el G3 de U09b,** el demonio se arranca con `XDG_CONFIG_HOME` y `XDG_DATA_HOME` en una carpeta temporal, con una configuración de prueba y un `secrets.toml` vacío (600). No se toca `~/.config`.
- **G2 de F1-U09a** (2026-11-04): 5 revisores. Ningún CRÍTICO ni ALTO. pr-test-analyzer: de 27 mutaciones murieron 22.
  - **Ronda 1:**
    - `ConfigError::Parse` ya no reenvía el mensaje de toml, que podía citar una clave pegada por error en `config.toml`.
    - Hook de pánico que pasa por el filtro del registro.
    - El filtro también tapa la forma escapada (`escape_debug`) de cada clave.
    - `ensure_private_dir` rechaza los enlaces simbólicos y las carpetas de otro dueño.
    - El mensaje de arranque dice que todavía no hay D-Bus.
    - El trabajador rechaza el texto vacío.
    - Un guard devuelve `State` a `Idle`.
    - Pruebas nuevas: `local_now` real y el cableado de `make_writer`, que comprueba que cada writer recibe las claves. No hay prueba de punta a punta pasando por `fmt`; queda abierto.
    - Atajos escritos: `Conversation` viva, SQLite en el hilo único y rama de `local_now` sin prueba.
    - Si es posible sin features nuevas, DEBUG solo para `dayana*`.
  - **Aceptado sin cambio:**
    - no hay prueba de zona horaria;
    - `DirBuilder` con 0700 es equivalente a `set_permissions`;
    - los campos de `Request` siguen públicos (la defensa está en el trabajador);
    - `exit_code()` se queda.
  - **Pasan a U09b:**
    - SIGTERM y cierre ordenado;
    - un `RecvError` del `oneshot` debe dar un error visible;
    - cancelar el turno si el que lo pidió se va (`reply.closed()`).

- **Decisiones del orquestador para U09b** (2026-11-04). API comprobada en docs.rs de zbus 6.2.1:
  - **`SendText(s, b) → t session_id`**, firma de la arquitectura §4:
    - El método **espera a que termine el turno**. Antes de responder emite `Message(session, "user", texto)` y `Message(session, "assistant", respuesta)`.
    - El cliente se suscribe a `Message` y luego llama a `SendText`. D-Bus conserva el orden de los mensajes del mismo emisor, así que la señal llega antes que la respuesta.
    - Para eso `Reply` pasa a `Result<(SessionId, String), TurnError>`.
    - **Errores D-Bus:**
      - emisor no permitido → `AccessDenied`;
      - texto vacío → `InvalidArgs`;
      - cola llena → `LimitsExceeded("Dayana está ocupada")`;
      - `TurnError` → `Failed(<Display en español>)`;
      - trabajador caído (`RecvError`) → `Failed("Dayana se detuvo")`.
  - **`authorize(método, pid, pidfd, clasificar)`** es lo primero de cada método:
    - el emisor sale de `Header::sender()`;
    - el PID y el pidfd, de `DBusProxy::get_connection_credentials`;
    - después `classify_pid` + `allowed`, y si hay pidfd se comprueba que su `Pid:` en `/proc/self/fdinfo/<fd>` coincide con el PID;
    - cualquier fallo es denegación, con `warn!(pid, motivo)` y sin datos del mensaje.
    - La función de clasificar se recibe como parámetro para poder probarla sin D-Bus.
  - **Propiedades** con `PropertiesChanged`:
    - `State` = `idle` / `thinking`, vigilando el `watch`;
    - `Providers` = `a(sss)` sacado de `Router::status()`. Los textos legibles son "ok", "enfriando (N min)", "clave inválida o sin permiso", "sin saldo", "modelo no encontrado", "sin clave" y "fallo interno" ("no implementado" se quitó en F1-U12, cuando ningún proveedor quedó sin adaptador). Se vuelve a emitir tras cada turno.
    - `shortcut:` sin "HH:MM" (F4).
  - **Nombre:** `connection::Builder::session().name(...)` usa siempre `DO_NOT_QUEUE`. **Además, hay que desactivar `allow_name_replacements(false)` y `replace_existing_names(false)`**, porque en zbus 6.2.1 `RequestNameFlags::default()` permite que otro proceso **le quite el nombre** al demonio, y eso sería una suplantación. Lo encontró el implementador. `Error::NameTaken` → "ya hay un Dayana en marcha", con código 2.
  - **SIGTERM/SIGINT:** cierre ordenado con la *feature* `signal` de tokio.
  - **`dbus_api.rs` en dayana-common:** nombres + `#[proxy]` para `dayana-ui` (F1-U10). dayana-common pasa a depender de zbus con `proxy`.
  - **Sin D-Bus real en las pruebas:** se prueban las funciones puras (`authorize`, la conversión de errores, los textos de `State` y de `Providers`, la lectura del pidfd y `NameTaken`). El cableado se comprueba en el G3 manual.
  - **Pasa a otras unidades:** cancelar el turno si el cliente se desconecta (con `Cancel`, F2-U04 / F3-U06).
- **G2 de F1-U09b** (2026-11-04 y 2026-11-07, 5 revisores): no hay CRÍTICO. Hay 2 ALTO de silent-failure-hunter. pr-test-analyzer aplicó 16 mutaciones y murieron 14.
  - **Ronda 1:**
    - **ALTO:** un cierre anómalo del trabajador o de `publish_changes` sale con código distinto de 0, para que systemd lo reinicie.
    - **ALTO:** se vigila la caída de la conexión D-Bus.
    - Si falla la emisión de `Message` con el turno ya guardado → `warn!` y `Ok(id)`, para que el cliente no reintente y duplique el turno.
    - El pidfd se vuelve a leer después de `classify_pid`.
    - Si falta `ProcessFD` → `warn!` + `shortcut:`, y se exigirá en F2.
    - Se registran los errores internos y las denegaciones con su causa (`debug!`).
    - Con `AlreadyRunning` se registra el PID del dueño actual del nombre.
    - `Service::new` con campos privados.
    - Pruebas del pidfd: valor -1 y un proceso hijo real.
    - Los `shortcut:` de `policy/caller.rs` quedan al día.
  - **Decisiones:**
    - **`Message` por difusión se mantiene en F1:** no amplía la exposición frente a un proceso del mismo usuario, que puede leer la BD o hacer `ptrace` (§10.1).
      - **Antes de F2** (las respuestas podrán llevar contenido de archivos aprobados), se enviará con destino a los clientes `Window`/`Island` registrados (`SignalEmitter::set_destination`).
    - **`State` y `Providers` sin `check_caller`:** se acepta. No contienen secretos.
    - **`DaemonContext` mutable** (para registrar `sudo_windows` en ejecución): se decide antes de F2-U03.
    - **La identidad del emisor es la del proceso que hizo `connect()`:** está asumido por §10.1. `SendText` nunca será la puerta de una aprobación crítica (RF-05).
    - **`zruntime` y `zcheapstr`:** dependencias de zbus del mismo autor, sin auditoría línea a línea. Hay que ejecutar `cargo audit` antes del push, si el usuario lo instala.
  - **Para F1-U10:** antes de enviar nada, el cliente comprueba que el dueño de `io.github.andresdvst.Dayana` es el binario `dayana` hermano de `dayana-ui` (uid propio, `/proc/<pid>/exe` vía pidfd) y vuelve a comprobarlo con `NameOwnerChanged`. Esto mitiga que otro proceso ocupe el nombre antes que Dayana.

#### F1-U10 · Cliente de terminal `dayana-ui --send` — S · riesgo bajo
- **Objetivo:** `dayana-ui --send [--new] "<texto>"`:
  - llama a `SendText`, espera el primer `Message` del asistente, lo imprime y termina con código 0;
  - si el demonio no está → "Dayana no está activa" y código 1;
  - espera como máximo 5 min;
  - sin argumentos o con argumentos inválidos → muestra el uso y termina con código 2.
  - Lleva un `// shortcut:` porque acepta el primer `Message` del asistente de cualquier sesión: tras una compactación cambia el id (ver Observaciones).
- **Requisitos:** RF-08.4 (vía de pruebas hasta F4).
- **Archivos:** `crates/dayana-ui/src/main.rs` y `crates/dayana-ui/Cargo.toml` (`zbus`, `dayana-common`).
- **Depende de:** F1-U09.
- **Pruebas primero:** el análisis de argumentos (`--send hola`, `--send --new hola`, sin texto → error de uso, texto vacío → error).
- **Aceptación:**
  - `cargo tree` de `dayana-ui` sin dependencias prohibidas;
  - G3 con las claves reales: `dayana-ui --send --new "hola, ¿qué día es hoy?"` → respuesta en español; `dayana-ui --send "¿qué te pregunté antes?"` → recuerda la pregunta (misma sesión).
- **G2:** R, SEC.
- **Decisiones del orquestador** (2026-11-07, modo ponytail), que ajustan el plan después de U09b:
  - **Correlación sin `shortcut:`.** `SendText` devuelve el id de sesión **después** del turno, y las señales `Message` llegan antes que la respuesta. El cliente se suscribe a `Message`, llama a `SendText` y, cuando recibe el id, imprime el `Message` del asistente con **esa** sesión. Tras una compactación el id ya es el de la sesión nueva.
  - **Verificar al dueño del nombre** (riesgo de suplantación, G2 de U09b), antes de enviar nada:
    1. `GetNameOwner(BUS_NAME)` → nombre único;
    2. `GetConnectionCredentials(nombre único)`: uid igual al propio, y `/proc/<pid>/exe` igual a `current_exe().parent()/dayana`;
    3. si hay pidfd, su `Pid:` tiene que coincidir con el PID antes y después de leer `exe`.
    - Si algo no cuadra → "el proceso que responde como Dayana no es el binario de Dayana", con código 1.
    - **`SendText` se llama al nombre único verificado**, no al nombre conocido, y solo se aceptan las `Message` cuyo emisor sea ese nombre único. Así ni la respuesta ni las señales pueden venir de otro proceso aunque el nombre cambie de dueño a mitad.
  - **`pidfd_pid` se mueve a `dayana-common`** para no duplicarlo; `dayana::dbus` lo reutiliza.
  - **Argumentos:** se analizan con la biblioteca estándar, sin crate de argumentos.
  - **Códigos de salida:**
    - 0 si todo va bien;
    - 1 si Dayana no está, si el dueño del nombre no es Dayana, si hay un error D-Bus o si se agota el tiempo (5 min);
    - 2 si el uso es incorrecto.
  - **Errores D-Bus:** se imprimen en stderr en español. `AccessDenied` sale como "Dayana rechazó la petición".
  - **Dependencias de `dayana-ui`:** zbus con las mismas features, tokio (`rt`, `macros`, `time`), `dayana-common` y `rustix` (`process`, `fs` si hace falta). Todavía sin GTK.
  - **G3 con claves reales:** necesita tu `config.toml` (con los modelos de P-17) y las claves de Groq y OpenRouter en `secrets.toml`.
- **Choque encontrado en GREEN** (2026-11-07):
  - `PR_SET_DUMPABLE(0)` (F1-U09a) hace que el kernel niegue `readlink /proc/<pid>/exe` del demonio a cualquier proceso sin privilegios.
  - Por eso el cliente rechazaba también al Dayana auténtico.
- **Decisión del orquestador: opción (a).** El demonio usa `setrlimit(RLIMIT_CORE, 0)` en lugar de `PR_SET_DUMPABLE(0)`.
  - **Se mantiene** que no haya volcados de memoria en disco, que podrían llevar claves. Hay que verificar que systemd-coredump respeta el límite.
  - **Se pierde** la protección frente a `ptrace` de un proceso del mismo usuario. Ese atacante está fuera del modelo de amenazas (§10.1) y ya puede leer `secrets.toml` y la BD.
  - **Se gana** la verificación del ejecutable del dueño del nombre, que sí defiende frente a una suplantación del nombre del bus.
  - **Descartadas:**
    - (b) comprobar solo el uid, porque se pierde esa defensa;
    - (c) una etiqueta AppArmor, porque es pesado.
  - **Revisión:** SEC en la G2 de U10.
- **G2 de F1-U10** (2026-11-07, 5 revisores): no hay CRÍTICO. Hay 1 ALTO de silent-failure-hunter. pr-test-analyzer aplicó 14 mutaciones y murieron 12.
  - **Ronda 1:**
    - **El ALTO:** sin la señal `user` no se devuelve la respuesta de otro cliente.
    - `ClientError::NoReply` propio.
    - Aviso al descartar una señal ilegible.
    - Las causas de los fallos de verificación se escriben en stderr.
    - **Se quitan los caracteres de control de la respuesta del modelo** (ANSI y OSC).
    - **El demonio limita el texto a 32 KiB** (CC-01 y coste).
    - `Signal` pasa a ser un struct y desaparece `OwnerError`.
    - Pruebas de `reply_to` con dos `user` en la misma sesión.
  - **Riesgo aceptado (`RLIMIT_CORE` en lugar de `PR_SET_DUMPABLE`):** un proceso del mismo usuario puede leer la RAM del demonio con `ptrace` (`ptrace_scope=0`), incluidos el historial y las claves cargadas. Está anotado en arquitectura §10.1.
  - **Pasan a otras unidades:**
    - **F4:**
      - un id por turno en `Message`, para separar a dos clientes que mandan el mismo texto;
      - un constructor de `Command`;
      - texto por stdin, para que no quede en `argv`;
      - *features* en `dayana-common`, para que el cliente no arrastre `rusqlite` ni `toml`.
    - **F6:** en `dayana.service`, `LimitCORE=0` como segunda capa. Valorar `ProtectProc=invisible`/`ProcSubset=pid` probando antes que no rompen la verificación del cliente.
  - **Proceso:** un revisor mutó el árbol real porque falló la copia (no hay `rsync`). Lo restauró y se verificó. En adelante, la copia se hace con `cp -a` y el revisor se para si no se crea.

#### F1-U11 · Adaptador de Anthropic — M · riesgo medio
- **Antes del encargo:** el orquestador carga la skill `claude-api` y pasa los formatos exactos.
- **Objetivo:** HTTP directo a la API Messages, según CLAUDE.md §9.
- **Requisitos:** RF-01.1, CLAUDE.md §9 (Anthropic).
- **Archivos:** `crates/dayana/src/providers/{anthropic.rs, mod.rs}`, `crates/dayana/tests/fixtures/anthropic/*.json` y `crates/dayana/tests/history.rs`.
- **Depende de:** F1-U04 (y quita el atajo de F1-U05).
- **Pruebas primero:**
  - **La petición:**
    - lleva `model`, `max_tokens`, `thinking: {type: "adaptive"}`, `output_config.effort` y `system`, más las herramientas con `input_schema`;
    - **no lleva** `temperature`, `top_p`, `tool_choice` ni la cabecera `anthropic-beta`;
    - lleva las cabeceras `x-api-key` y `anthropic-version`.
  - **El historial:**
    - con el mismo modelo, el `content` del asistente va byte a byte, con sus bloques *thinking* y su `signature`;
    - una herramienta ajena se escribe como texto;
    - `ToolResult` va como bloque `tool_result` en un mensaje del usuario;
    - `Image` va como bloque `image` en base64.
  - **La respuesta:** `stop_reason` se traduce así: `refusal` → `Stop::Refusal`, `tool_use` → `ToolUse`, `max_tokens` → `MaxTokens`.
- **Aceptación:** `cargo test -p dayana anthropic` y `--test history`. A mano, solo si el usuario configura una clave de Anthropic.
- **G2:** R, SEC, TD.
- **Decisiones del orquestador antes del encargo** (2026-11-09, con la skill `claude-api`):
  - **Petición:** `POST https://api.anthropic.com/v1/messages`, con las cabeceras `x-api-key`, `anthropic-version: 2026-10-21` (la versión actual; con ella `temperature`, `top_p` y `top_k` dan 400) y `content-type: application/json`. Sin `anthropic-beta` ni `Authorization`.
  - **Cuerpo:**
    - `model`;
    - `max_tokens: 16000`: sin *streaming*, y el *thinking* cuenta dentro;
    - `thinking: {"type": "adaptive"}`;
    - `output_config: {"effort": "low"}`, porque en un asistente de voz manda la latencia. Es un `shortcut:` que se mide en F2-U06 con herramientas;
    - `system` como texto;
    - `messages`;
    - `tools` solo si hay, con `name`, `description` e `input_schema`.
    - **Nunca:** `temperature`, `top_p`, `top_k`, `tool_choice` ni `stream`.
  - **Historial:**
    - Con el mismo (proveedor, modelo), el nativo `{"role": "assistant", "content": [...]}` se reenvía sin tocar, con sus bloques `thinking` y su `signature`.
    - Un turno ajeno se escribe como texto, con el mismo formato que el adaptador de OpenAI.
    - Los `ToolResult` van como bloques `tool_result` (`tool_use_id`, `content`, `is_error`), todos en un único mensaje `user` y al principio. Una ejecución sin resultado va con `is_error: true`.
    - La API exige que los roles se alternen: los mensajes seguidos del mismo rol se funden (primero los resultados, después el texto).
    - Nunca un bloque de texto vacío.
  - **Respuesta:**
    - `text` → `Text`. `tool_use` → `ToolCall`.
    - `thinking`, `redacted_thinking` y los tipos desconocidos solo van en el nativo.
    - `stop_reason`:
      - `end_turn` o `stop_sequence` → `EndTurn`;
      - `tool_use` → `ToolUse`;
      - `max_tokens` o `model_context_window_exceeded` → `MaxTokens`;
      - `refusal` → `Refusal`, **descartando las partes**: la salida parcial no es fiable y sus herramientas nunca se ejecutan;
      - otro valor o ninguno → `Invalid`.
    - `usage.input_tokens` se registra en `debug`, solo el número.
  - **Errores:**
    - La capa HTTP del adaptador de OpenAI (topes, tiempos límite, cancelación, clave enmascarada) se **extrae para compartirla**, sin duplicarla.
    - `classify_error` ya reconoce los textos de Anthropic.
  - **Preserved thinking:** el historial ya lo cumple. El *system prompt* y las herramientas se congelan por sesión, solo se añade y se resume la sesión entera. La conversión tiene que ser **determinista**: en las cuentas creadas desde el 2026-08-31, un prefijo cambiado da 400.
  - **Se descarta:**
    - *streaming*;
    - `display: "summarized"` o `"updates"`;
    - *prompt caching*;
    - los *fallbacks* del servidor ante un `refusal`, que exigen cabecera beta;
    - `block_binding`.
- **Decisiones de la G2 de F1-U11** (2026-11-09, 5 revisores, ronda 1):
  - **Se arregla:**
    - **(SF, ALTO; para el orquestador, MEDIO)** Un `end_turn` vacío pasa a `Invalid`, igual que en OpenAI.
      - No ensuciaba el historial: `turn.rs` guarda un marcador sin nativo.
      - Pero impedía el respaldo.
    - **(SF, SEC, TD, R y PT)** Un `refusal` deja de guardar los `tool_use` en el nativo, y un nativo vacío va por la vía del turno ajeno. Es defensa en profundidad para F2-U06.
    - **(SF)** Un bloque sin `type` pasa a `Invalid`.
    - **(R y SEC)** La cabecera `x-api-key` se marca como sensible.
    - **(R)** Se añade un `shortcut:` para los 16 000 tokens con 60 s de tiempo total.
    - **(PT, ALTO)** Se prueba con servidor local la rama de Anthropic en `build_with`.
    - **(PT)** Se añaden pruebas de:
      - `tool_use` mal formado;
      - `text` sin texto;
      - `check_assistant` y `check_claimed` por la vía de Anthropic;
      - `image/jpeg`;
      - un 401.
  - **Se justifica y no se arregla:**
    - **(TD, MEDIO)** Las ayudas compartidas (`post`, `foreign_text`, `take_result` y demás) viven en `openai_compat`.
      - Moverlas a `providers/http.rs` y `providers/convert.rs` no cambia el comportamiento.
      - Se hace en la limpieza del cierre de la fase 1 (`refactor-cleaner`).
  - **Pasan a otras unidades:**
    - **F2-U06:**
      - medir `effort: low`, y si los 60 s bastan para 16 000 tokens sin *streaming*;
      - comprobar si la API acepta un `tool_result` con `content: ""`;
      - recortar los resultados propios en el ejecutor (SEC, BAJO);
      - mantener que un `Refusal` nunca se guarda con su nativo.
  - **BAJO, no se hacen:**
    - el aviso cuando falta un resultado en `take_result`;
    - el orden de `check_calls`;
    - un tipo con nombre para la tupla de `take_result`;
    - el nombre de `user_before_assistant`.

#### F1-U12 · ADC de Google y Vertex — S/M · riesgo medio
- **Objetivo:**
  - `google_adc.rs` lee el ADC de tipo `authorized_user`, cambia el *refresh token* por un *access token* y lo guarda en memoria hasta su caducidad menos 60 s;
  - `Auth::GoogleAdc` y la URL de Vertex en `openai_compat.rs`.
- **Requisitos:** RF-01.1, ADR-11.
- **Archivos:** `crates/dayana/src/providers/{google_adc.rs, openai_compat.rs, mod.rs}`.
- **Depende de:** F1-U05 (y quita el atajo de F1-U05).
- **Pruebas primero:**
  - un ADC `authorized_user` válido se lee bien;
  - `service_account`, otro tipo o la falta de `refresh_token` → error claro;
  - el *token* se reutiliza hasta su caducidad (con `tokio::time::pause`) y después se renueva;
  - `invalid_grant` → `ProviderError::Auth`;
  - la URL de Vertex lleva `project` y `location`;
  - el contenido del ADC no aparece en ningún error ni en `Debug`.
- **Aceptación:** pruebas en verde.
  - Para la prueba a mano hace falta el bloque D y `gcloud auth application-default login`.
  - Si el usuario no lo configura, el informe dice "Vertex verificado solo con pruebas".
- **G2:** R, SEC (credenciales), TD.
- **Cambio en estudio** (2026-11-09, por el usuario): en su máquina, la sesión de Google Cloud caduca cada 48 h. La fija el administrador de Workspace, en "Session length for Google Cloud services", y afecta a `gcloud` y a ADC. Así, Dayana perdería Vertex cada dos días.
  - **Propuesta:** usar una **clave API estándar de Vertex**, ligada a una cuenta de servicio. No le afecta la duración de sesión. Se guarda como `vertex = "…"` en `secrets.toml`, un nombre que ya es válido.
  - **Falta confirmar:** la documentación no dice si el endpoint compatible con OpenAI (`…/endpoints/openapi/chat/completions`) acepta la clave en `x-goog-api-key`. El usuario lo comprueba con un `curl` que solo imprime el código HTTP.
  - **Según el resultado:**
    - **200 en el endpoint OpenAI:** F1-U12 se queda en la URL de Vertex y la clave en el adaptador que ya existe. Sobran `google_adc.rs` y `gcloud`.
    - **Solo responde el nativo `generateContent`:** hace falta un adaptador Gemini nativo, que ADR-06 descartó. Hay que replantearlo con el usuario.
  - **Descartadas:**
    - eximir el cliente OAuth como "app de confianza", porque exige ser administrador de Workspace;
    - el JSON de cuenta de servicio, porque es un secreto de larga duración, la organización puede bloquearlo y necesita un crate para JWT.
  - **ADR-11:** se revisará cuando llegue el resultado. Calendar (F5-U05) seguirá necesitando OAuth.
- **RESULTADO (2026-11-09): `openai: 200` y `nativo: 200`.** El usuario hizo la prueba con su clave estándar ligada a una cuenta de servicio, contra `gemini-2.5-flash` en `global`. **F1-U12 se rehace con la clave API, y todo lo anterior de esta unidad (ADC, `google_adc.rs`, `gcloud`) queda sustituido:**
  - **Objetivo:** Vertex por el adaptador `OpenAiCompat` que ya existe, con dos diferencias:
    - **URL:** `https://aiplatform.googleapis.com/v1/projects/{project}/locations/{location}/endpoints/openapi` cuando `location == "global"`; si no, `https://{location}-aiplatform.googleapis.com/...`.
    - **Cabecera:** la clave va en `x-goog-api-key`, marcada como sensible, y no como `Authorization: Bearer`.
  - **Configuración:** Vertex **exige** `project` y `location`. Ya no se acepta "ninguno". La validación de caracteres ya existe en `config.rs`.
  - **Clave:** `vertex = "…"` en `secrets.toml`, igual que los demás proveedores. Sin clave → `MissingKey`.
  - **Modelo:** el de la config, en el formato del endpoint OpenAI de Vertex (`google/gemini-…`).
  - **Archivos:**
    - `crates/dayana/src/providers/{build.rs, openai_compat/*}`;
    - `crates/dayana-common/src/config.rs` (Vertex obligatorio);
    - las pruebas que esperaban `NotYet(Vertex)`.
  - **Pruebas primero:**
    - la URL de Vertex lleva `project` y `location`, también en una región distinta de `global`;
    - la petición lleva `x-goog-api-key` y no `authorization`;
    - Vertex sin `project` o sin `location` da error de config;
    - Vertex sin clave da `MissingKey`;
    - con servidor local, la rama de Vertex de `build_with` llega a `POST …/chat/completions` con la cabecera correcta;
    - la clave no aparece en errores ni en `Debug`.
  - **Aceptación:** pruebas en verde. Prueba a mano: el usuario añade Vertex a `config.toml`, arranca el demonio y prueba con `dayana-ui --send`.
  - **G2:** R, SEC (credenciales y URL), TD, SF y PT.
  - **Se descarta:** el adaptador Gemini nativo, que no hace falta, y el ADC para Vertex. `google_adc.rs` se replantea en F5-U05 (Calendar).
  - **Decisiones de la G2 de F1-U12** (2026-11-09, 5 revisores, todos aprobados, sin CRÍTICO ni ALTO):
    - **Se arregla:**
      - **(SF y PT)** La URL que monta `build_with` para Vertex no tenía prueba: la mutación que intercambia `project` y `location` sobrevivía. Se extrae a una función pura y se prueba con la URL completa.
      - **(R y SEC)** `project` y `location` deben empezar por una minúscula o una cifra. Así `"."` o `".."` ya no cambian la ruta dentro del host. El host siempre queda en `*.googleapis.com`, porque `location` no admite `.` ni `/`.
      - **(TD, SF y R)** `BuildError::Client` pasa a un texto genérico, "cliente HTTP o URL base". La rama "sin URL base" no puede ocurrir: `Config::parse` lo impide. **No se crea una variante nueva** ni se cambia el tipo de `ProviderConfig`, porque el coste no compensa (análisis de TD).
      - **(TD, BAJO)** La URL de Vertex solo se usa si `kind == Vertex`.
      - **(PT, BAJO)** Prueba de `set_sensitive`.
    - **Cambio de contrato:**
      - `Providers` por D-Bus deja de emitir "no implementado". Ningún cliente lo usaba.
      - Una `config.toml` con Vertex sin `project` o sin `location` ahora falla al cargar. Antes daba `NotYet` y nunca funcionó.

#### F1-U13 · Especificación de las 7 herramientas y presupuesto de tokens (R-9) — S/M · riesgo bajo
- **Objetivo:**
  - `tools::specs()` con las 7 herramientas de la arquitectura §7: descripción de una línea y una `action` de tipo `enum`;
  - una prueba permanente del presupuesto.
  - **En F1 no se adjuntan a las sesiones:** se adjuntan en F2-U06, que es cuando existe la rama de herramientas.
- **Requisitos:** R-9, CLAUDE.md §9 (ahorro de tokens).
- **Archivos:** `crates/dayana/src/tools/mod.rs`.
- **Depende de:** F1-U03 y F1-U07 (el estimador de `compact.rs`).
- **Pruebas primero:**
  - hay 7 nombres únicos;
  - cada `parameters` es un objeto JSON Schema válido;
  - cada descripción tiene ≤ 120 caracteres y ningún salto de línea;
  - la estimación de `system_text.md` más el JSON de las herramientas es < 1 500. En F3 se añade `system_voice.md`, y con la opción (b) de RF-04.4, el tope de las notas "sobre ti".
- **Aceptación:** `cargo test -p dayana tools::`.
- **G2:** R, TD.
- **Decisiones de la G2 de F1-U13** (2026-11-09, 4 revisores, todos aprobados, sin CRÍTICO ni ALTO):
  - **Se arregla:**
    - **(SF y PT)** `check_subset` deja de saltarse nodos:
      - cada propiedad tiene que tener `type`;
      - un `array` tiene que tener `items`;
      - `required` y `enum` tienen que ser listas de cadenas.
    - **(SF)** Las 7 herramientas tienen que tener `required`.
    - **(R, TD y PT)** El presupuesto se mide con el factor 1,3 sobre `chars/4`. Es un `shortcut:` que se contrasta con `usage.prompt_tokens` en F2-U06. Medido tras la ronda, sin el factor: 842 de 1500, que son 1094 con el factor.
    - **(R)** La descripción de `run_command` dice "sin contraseñas".
  - **Pasa a la fase 2:**
    - **F2-U01 y F2-U04 a U06:**
      - el esquema es plano y solo exige `action`, así que el despachador valida qué parámetros pide cada acción;
      - si falta uno, devuelve un error claro al modelo. Nunca un valor por defecto (`""`, `0` o la carpeta actual);
      - una `action` que no está en el `enum` se rechaza en el propio manejador;
      - el riesgo (RF-05) se calcula con la acción ya analizada, nunca por el nombre de la herramienta: `system` mezcla `lock`, que es Act, con `poweroff`, que es Confirm;
      - se añaden pruebas negativas por acción;
      - cuando exista `Action`, la tabla `ACCIONES` de las pruebas se sustituye por una comparación del `enum` del esquema con las variantes de `Action`.
    - **F2-U13:**
      - `process_kill` exige un `pid > 1` que sea del propio usuario;
      - `volume_set` acota `value` entre 0 y 100 en Rust, porque el esquema no tiene `minimum`.
    - **F2-U14:** `wifi_connect` solo conecta a redes ya guardadas en `nmcli`, y su error no invita a dar la contraseña.
    - **F2-U16:** decidir si la marca de nota "sobre ti" (RF-04.4, opción b) la pone el modelo, y en ese caso añadir el parámetro, o la pone el sistema.
    - **F3:** el presupuesto suma también `system_voice.md` y el tope de las notas "sobre ti".
    - **Siempre:** no activar la *feature* `preserve_order` de `serde_json`. Cambiaría el orden del JSON de las herramientas y, con él, el prefijo que se cachea y el *preserved thinking*.

#### Cierre de la fase 1 · G2 de toda la fase (2026-11-09)
Revisaron 5 agentes: R, SEC, SF, PT y TD, sobre `efc99f7..HEAD`. **No hay CRÍTICO. Bloquean 3 ALTO.**

- **Se arregla ahora: ronda A, comportamiento y pruebas.**
  1. **(R, ALTO)** Hoy, un 401/403/404 desactiva la posición hasta reiniciar, y en F1 no hay recarga. **Decisión:** una posición `Disabled` se vuelve a probar a los 30 min. Se conserva el motivo, y el texto dice "se reintenta en N min; si cambiaste la clave, reinicia Dayana".
  2. **(R y SF, MEDIO)** Con `NoneAvailable` sin enfriadas, el usuario no ve el motivo. Se listan `proveedor: motivo` con un único formateador, que también comparte el redondeo de minutos con D-Bus (PT H8).
  3. **(R y SF, MEDIO)** Un turno no tiene plazo global: en el peor caso, unos 6 a 12 min, frente a los 5 min del cliente. Se pone un presupuesto por turno de 120 s con un token de cancelación, y el error y el marcador son propios. En el cliente, `NoReply` deja de decir "se cerró".
  4. **(R, MEDIO)** Un resumen fallido se reintenta en cada turno y deja sesiones `Compaction` huérfanas. Tras un fallo, no se reintenta durante un tiempo, y se prueba.
  5. **(R, MEDIO)** La sesión vive días con la `{fecha_hora}` del primer día. **Decisión (ADR-08, "sesión diaria continua"):** al cambiar el día local se abre una sesión nueva, sin resumen. La memoria entre días está en las notas.
  6. **(SF, MEDIO)** `Refusal` y `MaxTokens` sin texto dan el mismo "reformula". Cada uno tendrá su texto.
  7. **(SF, BAJO)**
     - Si el resumen falla con un `Stop` distinto de `EndTurn` porque el contexto es largo, se devuelve `StillTooLong`.
     - Los bloques desconocidos de Anthropic pasan a `warn`.
  8. **(PT, ALTO, H1)** Prueba de punta a punta: `Conversation` + `Router` con 2 o 3 proveedores falsos. Cubre el respaldo, el enfriamiento, la vuelta tras `advance`, el historial ajeno y `status()`.
  9. **(PT, MEDIO, H4 y H5)** Dos mutaciones sobreviven y hay que matarlas:
     - R7: la cancelación dentro del bucle de posiciones;
     - T7: `current = None` tras `Internal`.
- **Se arregla ahora: ronda B, seguridad y cableado.**
  1. **(SEC, MEDIO, M-1)** Un nombre de clave mal puesto en `secrets.toml` no se muestra si no parece un nombre.
  2. **(SEC, MEDIO, M-2)** Las claves solo admiten ASCII visible seguro (`[A-Za-z0-9._~+/=-]`). Así, la sustitución por `***` es correcta por construcción.
  3. **(SEC, BAJO)**
     - L-1/L-2: `dayana-ui` sanea las rutas y los errores que imprime;
     - L-3: `strip_controls` quita también los caracteres bidi, con una lista compartida;
     - L-5: `Config::load` con tope y comprobación de que el archivo es normal.
  4. **(PT, ALTO, H2, y H7)**
     - Pruebas del cableado del servicio, que deben matar las mutaciones D2 (`Message` del usuario) y P1 (`Providers` al volver a `Idle`). Las pruebas no pueden usar un D-Bus real (CLAUDE.md §4).
     - Los literales de rol, nombre y ruta se comprueban entre el demonio y `dayana-ui`.
- **Se arregla ahora: limpieza (refactor-cleaner).**
  - Mover las ayudas compartidas de `openai_compat` a `providers/`.
  - Renombrar `dbus::authorize` a `check_sender` y `DenyReason` a `SenderDenied`, para que no choquen con ADR-12 (TD, ALTO-3).
  - Actualizar los `shortcut:` cuyo disparador ya pasó: `compact.rs:15`, `daemon.rs:90`, `router.rs:95` y `build.rs:27`.
  - Una sola constante para el código de salida.
  - `UsageError` y `ClientError::Usage`: dejar uno.
  - Los `match` sobre `Part` sin `_ =>` (SF, BAJO).
- **Pasa a la fase 2** (lo recibe el `architect` de F2):
  - **(TD, ALTO-1)** `DaemonContext` mutable con un registro de ventanas sudo, sin carrera entre `spawn` y el registro. Ya estaba aplazado: antes de F2-U03.
  - **(TD, ALTO-2)** "Quién aprueba qué":
    - `CallerClass` sin `Denied`;
    - `approver(class) -> Option<ApprovedBy>`;
    - `SudoWindow(id)` solo para su aprobación.
  - **(TD, MEDIO)**
    - `ApprovalId` con tipo propio;
    - `SessionId` y `Role` movidos a `dayana-common`, para que la BD reciba tipos y no `&str`/`i64`;
    - `Action::parse` validado contra `specs()`;
    - `Request` con constructor;
    - `RouterError` partido;
    - el estado "esperando aprobación";
    - un tope de tamaño en `ToolResult` dentro del tipo.
  - **(R)**
    - SIGTERM a mitad de un turno: se resuelve con el `Cancel` de F2;
    - la señal `Message` solo lleva texto de la conversación, nunca salida cruda de herramientas;
    - en F4, la señal va a un único destinatario.
  - **(SEC, M-3)** El resumen de la compactación vuelve como `user`. En F2-U06:
    - el resumen no copia el contenido de los `ToolResult`;
    - hay que decidir si `open_url` sin aprobación se mantiene, porque es un canal de exfiltración.
  - **(SEC)**
    - L-4: `SendText` deserializa antes de `check_caller`;
    - L-6: las propiedades son legibles por cualquiera;
    - el `LD_PRELOAD` sobre `dayana-ui` como `Window`: decidirlo en el modelo de amenazas de F2-U04.
  - **(PT)** H3: la cancelación de punta a punta, en F2-U04/F3-U06.
- **Pasa a F3:** **(SEC, M-4)** Sacar `wake_bench` y las dependencias de `rustpotter` fuera de `cargo test --workspace`. Pedir al usuario `cargo-audit` o `cargo-deny`, y añadir `deny.toml`.
- **Re-revisión (ronda 2):**
  - **Aprobado sin hallazgos que bloqueen:** TD, SEC y PT. PT: H1 a H8 cerrados, con 17 de 17 mutaciones muertas, incluidas R7, T7, D2 y P1.
  - **(R, ALTO, regresión de la ronda A)** `TURN_BUDGET` (120 s) anulaba el respaldo con un proveedor colgado: 60 s de tiempo agotado, 2 s de espera y un reintento que acababa en 122 s.
    - **Arreglo:** un `Transient` lento ya no se reintenta; se enfría la posición y se pasa a la siguiente. El plazo sube a unas 3 × `TOTAL_TIMEOUT`, siempre por debajo de los 300 s del cliente.
    - **Aplicado:**
      - `SLOW_FAILURE` = 10 s y `TURN_BUDGET` = 190 s;
      - una aserción en compilación: más de 3 × `TOTAL_TIMEOUT` y menos que `REPLY_TIMEOUT`, ahora compartida en `dbus_api`;
      - pruebas de 1 y de 2 proveedores colgados, y de la frontera de 10 s.
    - **Riesgo aceptado:** si las 3 posiciones fallan rápido justo por debajo de 10 s y luego se cuelgan en el reintento, son 216 s y no caben en el plazo. Con 2 así, la tercera aún tiene unos 46 s. Es un caso patológico, y el usuario ve "tardó demasiado".
  - **(R, MEDIO) Se justifica:** un `TimedOut` durante el resumen activa `COMPACT_BACKOFF`. Si no, cada turno volvería a gastar el plazo entero. Mientras dura la espera, un `ContextTooLong` se muestra como `StillTooLong`, con su texto.
  - **(R, BAJO)** El comentario de `Session::started_at` se corrige para indicar que el formato es local, `AAAA-MM-DD HH:MM`.
  - **(R, BAJO)** El cambio de día abre una sesión nueva sin resumen: la conversación del día anterior no pasa al siguiente. Se dice en la bitácora y al usuario (ADR-08).
  - **(TD, MEDIO) Se justifica:** solo `Router::down()` rellena `NoneAvailable.down`, y filtra a `Disabled`/`MissingKey`/`Failed`. Por eso la invariante "nunca `Ready`/`CoolingDown`" se cumple por convención. Si F2 lo extiende, se pasará a un tipo propio.
  - **(SEC, BAJO)** Se aceptan dos riesgos menores:
    - una clave con `/` que el proveedor escriba como `\/` escapa a la sustitución;
    - no se filtran los caracteres de ancho cero (U+200B–200D, U+2060, U+FEFF). Pasa a F4.
- **Pasa a F6:**
  - **(PT, H6)** Medición de RAM reproducible del demonio: `dayana --check` y `measure-ram.sh` sobre la unidad de systemd.
  - **(SEC, L-7)** `dayana --check` comprueba `RLIMIT_CORE`.
  - La unidad de systemd fija el entorno, sin `SSL_CERT_FILE` heredado.

---

## 4. FASES 2 a 6 (se detallan al empezar cada fase)

Todas las unidades cumplen G1. Los revisores que se indican se suman a SF y PT.

### FASE 2 — Herramientas del PC con aprobaciones

Antes de empezar: bloque B instalado. Hasta F3/F4, las aprobaciones se responden desde `dayana-ui --send`.

| ID | Objetivo | Requisitos | Depende | G2 | Riesgo | Aceptación breve |
|---|---|---|---|---|---|---|
| F2-U01 | `Action`, `Risk` / `Reason`, `Authorized` (constructor privado), `authorize`, `Decision`, `ApprovedBy`, `Denied`, y la base de `tests/security.rs` | RF-05.1–05.4, ADR-12 | F1 | R, SEC, TD | alto | `Confirm` sin `Approved` → `Denied`. `Sudo` aprobado por Voice, Island o Window → `Denied`; por SudoWindow → Ok. Rejected, Expired o Cancelled → `Denied`. Un *doctest* `compile_fail` que intenta construir `Authorized` fuera de `policy` |
| F2-U02 | `exec.rs`: `Executor::run(Authorized)`, el trait `CommandRunner` y el ejecutor real (stdin cerrado, 30 s / 15 min, salida ≤ 8 KB, grupo de procesos con SIGTERM y SIGKILL a los 2 s, entorno sin `DAYANA_*`) | RF-07.1, §5.6 | U01 | R, SEC | alto | Pruebas con `sleep` y `printf` (inocuos): el tiempo límite mata el grupo, la salida se recorta, `DAYANA_X` no llega, cancelar → SIGTERM y después SIGKILL |
| F2-U03 | Máquina de aprobaciones (`policy/approval.rs`) | RF-05.1, 05.3, 05.4, D-4, D-5 | U01 | R, SEC, TD | alto | `tests/approval.rs`: una sola pendiente a la vez; con Approve y Reject a la vez, solo una transición; un id distinto se ignora; 2 min (`sudo`: 5 min) → Expired; cancelar → Cancelled |
| F2-U04 | Aprobaciones por D-Bus: propiedad `Approval`, `Approve` / `Reject` con verificación del emisor; `--send` muestra la petición y pregunta s/N; SIGTERM → Cancelled (*feature* `signal` de tokio) | RF-05.4, §4 | U03, F1-U08–U10 | R, SEC | alto | `busctl … Approve t <id>` → `AccessDenied`. A mano: aprobar y rechazar desde la terminal |
| F2-U05 | `run_command` y la lista de solo lectura (`tools/command.rs`, `policy/allowlist.rs`): `shlex`, tuberías montadas en Rust, metacaracteres → `UnverifiedCommand`, instaladores → `Install` con los paquetes del comando, lectura de `gh` / `glab` frente a `GitForge` (también `git push`), comando aprobado → `bash -c` | RF-04.1, 05.5–05.9, 07.1, 07.6, 07.7, 07.11, **D-1**, ADR-09 | U01, U02 | R, SEC | alto | Filas en `tests/security.rs`: todo §10.3 → ReadOnly. `find -delete` y `-exec`, `journalctl --vacuum-size`, `ls; rm`, `cat $(…)`, `ls > x`, `curl` y `rm` → `Confirm`. `apt install x` → `Install(["x"])`. `sudo …` → `Sudo` |
| F2-U06 | Bucle con herramientas: 8 pasos, `ToolResult` ≤ 8 KB marcado como datos; `log.rs` escribe en `actions`; las sesiones nuevas llevan `tools::specs()` | RF-05.1–05.3, RF-08.3, §5.7 | U02–U05 | R, SEC | alto | Con FakeProvider y FakeRunner: `ls` sin aprobación queda registrado (`no_requerida` / `ok`); `rm` rechazado no llega nunca al runner; la 9.ª llamada → "Me detuve…". **G3:** dos herramientas seguidas con AI Studio sin 400 (cierra R-3) y `prompt_tokens` < 1 500 en los 3 proveedores (cierra R-9) |
| F2-U07 | `policy/paths.rs` (compara por componentes, `canonicalize` del padre si el archivo no existe, enlaces simbólicos, "confirmar" frente a "nunca") y `fs{search, read, list}` (profundidad y 50 resultados) | RF-07.2, D-14 | U05, U06 | R, SEC | alto | Con un `TempDir` como `home`: un enlace a `.ssh` → `Confirm`; `secrets.toml` y `~/.config/gcloud` → denegados aunque se aprueben; `.env.local` → `Confirm`; `rg token ~` → `Confirm` |
| F2-U08 | `fs{mkdir, move, copy}` sin sobrescribir (`Act`); `write` atómico con el diff de `similar` en la aprobación (`WriteFile`); `trash` con `gio trash` (`Delete`) | RF-05.6, 05.8, 07.2, 07.10, **D-2** | U07 | R, SEC | alto | Destino existente → error al modelo; un `write` sin aprobar no toca el disco; el diff +/− es correcto; `gio trash` solo tras `Approved` |
| F2-U09 | `sudo` en el demonio (§10.2): rechaza metacaracteres y opciones de `sudo`, ruta absoluta, paquetes de `apt`, `Pending{Sudo}`, lanza `dayana-ui --sudo <id>` y guarda su PID, `GetSudoRequest` solo para ese PID, `pkexec`, 126/127 → `auth_cancelada` | RF-05.5, 05.7, ADR-10 | U04, U05 | R, SEC | alto | `sudo -u root x` o `sudo ls \| sh` → error al modelo; `GetSudoRequest` desde otro PID → `AccessDenied`; el runner solo ve `pkexec /usr/bin/apt-get …` tras `Approved(SudoWindow)` |
| F2-U10 | Ventana de `sudo` (`dayana-ui/src/sudo_window.rs`): los bloques del mockup §16, "Ejecutar" activo a los 1,5 s, foco en "Cancelar", cerrar = rechazar, se cierra cuando cambia `Approval` | RF-05.5 | U09 | R, SEC | alto | `cargo tree` limpio. **G3 real:** "instala wl-clipboard" → ventana → polkit → instalado y registrado. R-10: `systemctl --user show-environment` |
| F2-U11 | `desktop`: `wallpaper`, `open_url` / `web_search` (solo http/https; más de 256 caracteres → `Confirm`), `open_app` / `list_apps` y `clipboard_read` / `clipboard_write` | RF-07.3, 07.4, 07.9 (abrir), 08.8 | U06, U10 | R, SEC | medio | argv exactos en el runner; `file:` o `javascript:` → error |
| F2-U12 | `desktop{media_*}` por MPRIS (`select_player` puro y llamadas zbus) | RF-07.5 | U06 | R | bajo | Gana el que está en Playing; si no, el último en Paused; si no hay ninguno → error claro |
| F2-U13 | `system`: `wpctl`; `lock` y `suspend` (`Act`); `poweroff`, `reboot` y `logout` (`Power`); `process_list` / `process_kill` con la lista protegida; `battery` | RF-07.9 (procesos), 08.5, 08.7, 05.10, D-3 | U06 | R, SEC | medio | `process_kill` sobre `gnome-shell`, `pipewire` o `dayana` → rechazado; `poweroff` sin aprobación no llega al runner |
| F2-U14 | `system`: Wi-Fi (`nmcli -t`) y Bluetooth (`bluetoothctl`, del nombre a la MAC) | RF-08.6 | U06 | R | medio | Lectura con *fixtures*; un nombre ambiguo → error con los candidatos |
| F2-U15 | `claude_code` (R-13: el orquestador mira antes `ls ~/.claude/projects`) | RF-07.8 | U06 | R, SEC | medio | argv fijo de `gnome-terminal … -- claude [--continue\|--resume <id>]`; un id inválido → error; `list_sessions` con *fixtures* `.jsonl` |
| F2-U16 | `notes{add, list, search}` con `remind_at` (sin borrar) | RF-07.12, 04.4, D-8 | U06 | R | bajo | Guardar y buscar en una BD temporal; `remind_at` inválido → error. **+ RF-04.4 (b)** si se elige |

### FASE 3 — Voz

Antes de empezar: P-20 decidido.

**Cambio del 2026-11-04 (RF-02.1 ampliado):**
- **Whisper configurable:** local, Groq, NVIDIA u OpenRouter. Hay respaldo local y la misma elección vale para Meet.
- **Al empezar la fase, `architect` actualiza la arquitectura:**
  - dónde vive el `Transcriber` remoto, que necesita HTTP y gRPC; probablemente en `dayana`, no en `dayana-voice`;
  - la configuración `[voice].stt`;
  - la RAM: con un Whisper remoto no se carga el modelo local.
- **Se añaden** F3-U01b y F3-U01c.
- **También cambian** F4-U08 (el selector de Whisper en Ajustes) y F6-U02 (la pregunta del instalador).

| ID | Objetivo | Requisitos | Depende | G2 | Riesgo | Aceptación breve |
|---|---|---|---|---|---|---|
| F3-U01 | Trait `Transcriber` + Whisper **local** bajo demanda (`whisper-rs`, Drop + `malloc_trim`), `[voice].stt` y `[voice].whisper_model` | RF-02.1, 02.1a, 02.2, CC-01.3 | F2 | R, SEC (FFI), TD | alto (R-5, R-6) | Pruebas `#[ignore]` reales: 10 ciclos de cargar, transcribir y soltar → `VmRSS` vuelve a la base + ≤ 10 MB; una frase de 5 s se transcribe en < 3 s (si no, `base`) |
| F3-U01b | Whisper **remoto compatible con OpenAI**: Groq (`whisper-large-v3`) y OpenRouter (`openai/whisper-1`). Audio a WAV en memoria; errores con `classify_error`; **respaldo local** (RF-02.1a) | RF-02.1, 02.1a, 02.1b, 02.1c | U01, F1-U04 | R, SEC | medio | Peticiones construidas con *fixtures*; un error remoto → se usa el local; el audio **anterior** a la activación nunca se envía. OpenRouter: comprobar si usa multipart o JSON en base64 (las fuentes se contradicen) |
| F3-U01c | Whisper de **NVIDIA** por gRPC (Riva, `grpc.nvcf.nvidia.com:443`, *metadata* `function-id` + `Bearer`): adaptador propio | RF-02.1, 02.1a | U01b | R, SEC (dependencias gRPC nuevas: `tonic` / `prost` y los *protos* de Riva; puede necesitar `protoc`) | alto | Petición gRPC con un doble de prueba; respaldo local si falla. A mano: una frase con la clave de NVIDIA |
| F3-U02 | `audio.rs` (`pw-record` como hijo, tramas de 32 ms, se relanza a los 3 s si muere) y `ring.rs` (anillo de 10 s) | RF-03.1, ADR-03 | F2 | R | medio | Anillo con señales sintéticas; lector falso de tramas |
| F3-U03 | `vad.rs`: Silero con `ort` (o el VAD de sherpa si gana P-20) y segmentador puro (0,8 s de silencio; frases de 0,4 a 30 s) | CC-01.2 | U02, P-20 | R, SEC (`ort` puede descargar binarios) | medio | Segmentación con un VAD falso |
| F3-U04 | `wake.rs` con el detector ganador; se quitan los perdedores del banco y de las dependencias | CC-01.6, RF-03.2, ADR-15 | F0-U02, U03 | R, SEC | alto (R-1) | `FakeWakeDetector` en las pruebas; el banco con la voz del usuario cumple lo aceptado en P-20 |
| F3-U05 | `tts.rs`: Piper como hijo, frase a frase, `pw-play`, corte instantáneo matando `pw-play`, `[voice].piper_voice` | RF-02.3, 08.1 | U02 | R, SEC (binario descargado) | medio (R-8) | Partir en frases (pura); argv; la voz de P-18 suena a mano |
| F3-U06 | `voice_loop.rs` puro, más `prompts/system_voice.md`: estados de §8.1, seguimiento de 8 s, filtros de alucinaciones, "¿estás ahí?", "para", aprobación por voz (≤ 3 palabras, nunca `sudo`), autoactivación | RF-03.2, 03.3, 03.5, 05.4, 08.1, D-4, D-7 | U01–U05 | R, SEC | alto | Tabla de transiciones; "sí, claro que no" no aprueba; "sí" con un `sudo` pendiente no aprueba; la prueba de R-9 incluye `system_voice` |
| F3-U07 | Integración: hilos, carga y liberación, `State` / `Transcript`, `SetMuted`, `Cancel()` y la cola compartida con el texto | RF-03.1–03.5, 08.1, 08.2, CC-01.2–01.5 | U01–U06 | R, SEC | alto | **G3 de RAM** (§8). "Dayana, para" corta en < 0,3 s. Prueba de eco con altavoces (R-7) |
| F3-U08 | Pausa con la pantalla bloqueada: señal de bloqueo → `paused_locked`, sin `pw-record` | **D-6**, RF-05.4 | U07 | R, SEC | medio | Función pura (eventos → estado); a mano: bloquear, hablar y que no reaccione |

### FASE 4 — Isla y ventana

Las unidades GJS (U01–U03) y las de la ventana (U05–U08) se pueden hacer en paralelo (§7).

| ID | Objetivo | Requisitos | Depende | G2 | Riesgo | Aceptación breve |
|---|---|---|---|---|---|---|
| F4-U01 | Isla mínima (R-2): `metadata.json` (48, sin `session-modes`), `extension.js`, `daemon.js` (*proxy* + `bus_watch_name`), `island.js` (píldora con el color del estado y "desconectada") y el `stylesheet.css` base | RF-03.4, 06.2, RNF-03 | F3 | GS, SEC | alto (R-2) | En una sesión anidada; `enable` / `disable` ×10 sin errores en el journal; gnome-shell ≤ +5 MB; CPU sin cambios en reposo |
| F4-U02 | Isla expandida: *hover*, `Transcript`, proveedor activo, Silenciar, Detener, estados del mockup §16, animaciones solo al cambiar de estado | RF-06.2, 06.4, 08.2 | U01 | GS | medio | Todos los estados se ven con el demonio real |
| F4-U03 | Tarjeta de aprobación (foco en Rechazar, `sudo` sin botón, barra de caducidad, se expande sola) | RF-05.4, 05.5 | U02, F2-U04 | GS, SEC | alto | Todo el texto pasa por `markup_escape_text`; no existe ningún camino que apruebe un `sudo` |
| F4-U04 | `desktop{close_app}` + `CloseAppRequested` / `CloseAppDone` (`request_quit`) | RF-07.9, ADR-14 | U01, F2-U06 | R, GS, SEC | medio | Sin la isla → error claro; la isla no ejecuta nada más |
| F4-U05 | Ventana: GApplication `…Window`, `window.rs`, página Conversación (aprobación con diff, Detener, Nueva conversación), `data/…Window.desktop`; la isla abre la ventana | RF-06.1, 06.3, 08.4 | F2-U04 | R, GS, SEC | medio | `cargo tree` limpio; al cerrar la ventana, el proceso muere |
| F4-U06 | Historial y Registro (consultas de solo lectura en `db.rs`, filtro "solo críticas") | RF-06.1, 08.3 | U05 | R, DB | bajo | Las consultas se prueban sobre una BD temporal |
| F4-U07 | Notas: crear, editar y borrar | RF-06.1, 07.12 | U05 | R, DB | medio | Dos escritores con `busy_timeout` sin errores |
| F4-U08 | Ajustes + `ReloadConfig`: escritura atómica de `config.toml` y de `secrets.toml` (600); `PasswordEntry` que nunca muestra la clave | RF-01.4, 06.1, RNF-05, CC-03.5 | U05 | R, SEC, TD | alto | Tras guardar, el archivo sigue en 600; la clave no aparece nunca; `ReloadConfig` reactiva un proveedor en `Auth` |

### FASE 5 — Meet, Calendar y avisos

| ID | Objetivo | Requisitos | Depende | G2 | Riesgo | Aceptación breve |
|---|---|---|---|---|---|---|
| F5-U01 | `Alerts` (FIFO de 5), `DismissAlert` y `[alerts]`; arranque degradado con aviso si la configuración o los secretos fallan; aviso de proveedores en `Auth` / `Payment` | RF-08.11, §9 | F4 | R, SEC | medio | Con secretos en 644, el demonio arranca y avisa, sin bucle de reinicios |
| F5-U02 | Isla: insignia y lista de avisos con × | RF-06.2, 08.11 | U01 | GS | bajo | Descartar llama a `DismissAlert` |
| F5-U03 | Batería y cargador (UPower, `battery_alerts` puro), disco (`statvfs` cada 10 min) y recordatorios (`remind_at`, `reminded = 1`) | RF-08.11, 08.13, D-8, **D-12** | U01 | R | bajo | Desenchufar → 1 aviso; al 29 %, 1 aviso por descarga; el reloj se simula con `tokio::time::pause` |
| F5-U04 | Pipelines de `watch_repos` (`gh run list` / `glab ci list`, solo fallos nuevos) | RF-08.11, D-9 | U01 | R, SEC | medio | El mismo fallo visto dos veces → un solo aviso (*fixtures*) |
| F5-U05 | `calendar{today, range}` (REST v3 con ADC) + avisos 10 min antes (sondeo cada 15 min) y `[calendar]` | RF-08.10, ADR-11 | U01, F1-U12 | R, SEC | medio (R-12) | *Fixtures* de eventos; a mano: "¿qué reuniones tengo hoy?" |
| F5-U06 | `desktop{screenshot}` por el portal, PNG en memoria, se borra el temporal, aviso "Capturé la pantalla" | RF-08.12, D-13 | F2-U06 | R, SEC | medio (R-11) | No queda el temporal en disco; los proveedores sin imágenes se saltan |
| F5-U07 | `meet_capture.rs`: el nodo de Edge en `pw-dump`, 2 `pw-record`, VAD → segmentos ≤ 30 s, cola ordenada con tope de 200 MB | RF-07.13 | F3-U02/U03, R-4 | R | alto | `pw-dump` con *fixture*; con la cola llena aparece la marca de "audio no transcrito" |
| F5-U08 | `meet.rs`: `StartMeet` / `StopMeet` (solo la isla), propiedad `Meet`, Whisper compartido, prioridad a la conversación, escritura con `fsync`, fin tras 60 s sin el nodo | RF-07.13, 06.5, D-10 | U07 | R, SEC | alto | Solo se escribe el `.md`, nunca audio; G3 con una llamada real |
| F5-U09 | Resumen: sesión `MeetSummary` sin herramientas (`meet_summary.md`) → nota con la ruta; si falla, "resumen pendiente" | RF-08.9 | U08, F2-U16 | R, SEC | medio | Con el doble del proveedor: nota creada; si falla, nota "pendiente" |
| F5-U10 | Isla: botón Meet, punto rojo, "Procesando · N partes" y recordatorio de avisar a los participantes | RF-06.5, 07.13 | U08, F4-U02 | GS | medio | Los estados de Meet del mockup |

### FASE 6 — Instalador

Antes de empezar: el usuario confirma P-21.

| ID | Objetivo | Requisitos | Depende | G2 | Riesgo | Aceptación breve |
|---|---|---|---|---|---|---|
| F6-U01 | `dayana --check` (configuración, permisos de los secretos, modelos) + `data/dayana.service` | CC-05, RF-06.6 | F5 | R, SEC | bajo | Configuración mala o secretos en 644 → código distinto de 0 con un mensaje claro |
| F6-U02 | `install.sh` (1): `set -Eeuo pipefail`, se niega a correr como root, comprueba Debian 13 y GNOME 48, preguntas (claves con `read -rs`), lista exacta + confirmación, apt, rustup, `cargo build --release --locked` y los binarios | CC-05, CC-03.5 | U01 | SH, SEC | alto | `shellcheck` limpio; ejecutarlo dos veces no cambia nada |
| F6-U03 | `install.sh` (2): modelos y Piper con sha256 fijo, configuración y secretos (pregunta antes de sobrescribir), ADC de gcloud, systemd, `.desktop`, extensión, `--check` y resumen | CC-05, RF-06.6 | U02 | SH, SEC | alto | Un sha256 distinto aborta la instalación; avisa de que hay que cerrar sesión |
| F6-U04 | `install.sh --uninstall` (**opcional**, ver Observaciones) | — | U03 | SH, SEC | medio | Por defecto conserva la configuración, los datos, los modelos y las reuniones |

---

## 5. Decisiones pendientes y unidades que cambian

| Decisión | Propuesta del arquitecto (la que se planifica) | Si el usuario elige otra cosa |
|---|---|---|
| **D-1** | Fuera de la lista de solo lectura, todo pide aprobación | **F2-U05** cambia: clasificador o lista negra, filas nuevas en `tests/security.rs` y ADR-09 nuevo (`architect`). Sube el riesgo |
| **D-2** | Toda escritura de contenido pide aprobación y muestra el diff | **F2-U08** cambia: aprobación solo para código, decidida por la extensión del archivo. Hay que fijar la lista y probarla |
| **D-6** | Se pausa la escucha con la pantalla bloqueada | **F3-U08** se queda, pero solo bloquea las aprobaciones por voz mientras está bloqueada: sigue necesitando detectar el bloqueo |
| **D-12** | Avisos solo visuales | **F5-U03**: los de batería y cargador se dicen en voz alta. Carga Piper si está en reposo, espera a que no haya conversación y lo suelta. Unos 60 líneas; depende de F3-U07 |
| **RF-04.4** "recordar datos del usuario" | No está cubierto | **(a) Sin código:** el *prompt* pide guardar los datos personales como notas y buscarlas con `notes.search` (una petición más cada vez que se pregunta). **(b) Recomendada:** una columna `notes.about_user` y, al crear la sesión, las notas "sobre ti" se añaden al *system prompt* con un tope de unos 300 tokens. Cambian **F1-U02** (columna), **F1-U13** (presupuesto), **F2-U16** (parámetro e inyección) y **F4-U07** (casilla). **Conviene decidir antes de F1-U02**; si no, hace falta una migración v2 |

### Decisiones tomadas por el usuario en G0 (2026-11-04) → REQUERIMIENTOS CC-07

| Decisión | Elección | Unidades que cambian |
|---|---|---|
| **D-1** | **Lista negra**, no la propuesta del arquitecto | **F2-U05** y ADR-09: lo rehace `architect` al empezar la fase 2 |
| **D-2** | Toda escritura pide aprobación (la propuesta) | Sin cambios |
| **D-6** | Pausar la escucha con la pantalla bloqueada (la propuesta) | Sin cambios |
| **D-12** | **Todos los avisos se dicen en voz alta**; durante Meet o una conversación esperan o solo se ven | **F5-U03**, que depende de F3-U07 |
| **RF-04.4** | **Opción (b), notas "sobre ti"** | **F1-U02** (columna `notes.about_user`), **F1-U13**, F2-U16 y F4-U07 |

---

## 6. Puntos donde se necesita al USUARIO

| Cuándo | Qué hace el usuario |
|---|---|
| Antes de F0 | Señal P-23. Aprobar este plan (G0 de F1) y las decisiones de §5, sobre todo RF-04.4 |
| F0, antes de F0-U01 | Aprobar el bloque A (y el C si quiere) y ejecutar los comandos de `rustup` |
| F0 | Crear `secrets.toml` (600) y `config.toml`. Elegir **P-17** (al menos el modelo de AI Studio). Permitir `~/.local/share/dayana/` y el `systemd-run --scope` para medir |
| F0, V-R3 | Ejecutar las 3 llamadas `curl` y pegar las respuestas (no contienen la clave) |
| F0-U02 / durante F1 | **Grabaciones** (16 kHz mono, fuera del repositorio): unos 30 "Dayana" (voz normal, baja, a 1 m y a 3 m, algunas con música), 10 "Dayana, ¿estás ahí?", 20 palabras parecidas ("Diana", "Daniela", "mañana", "ya está"…) y **1 h de ambiente con un vídeo en español de fondo**. Después, elegir **P-20** con la tabla del banco |
| Cuando quiera | `gh auth login` y crear el repositorio privado (CC-04). Aprobar el `push` al cerrar cada fase |
| Final de F1 | P-17 de Groq y OpenRouter. Prueba del respaldo: poner a propósito una clave de AI Studio mala en `secrets.toml` y después restaurarla |
| F1-U11 / U12 (opcional) | Clave de Anthropic. Bloque D y `gcloud auth application-default login` para Vertex |
| Antes de F2 | Bloque B. `glab`: decidir entre apt y el `.deb` (R-12) |
| F2-U10 (G3) | Revisar la ventana de `sudo` y escribir la contraseña en el diálogo de polkit (instala `wl-clipboard`) |
| Final de F2 | `gh auth login` y `glab auth login` para probar las herramientas de forja |
| F3-U01 / U03 / U05 | Aprobar las descargas a `~/.local/share/dayana/models/`: Whisper `small-q5_1`, Silero VAD y el binario de Piper, cada uno con sha256. **P-18:** escuchar las voces y elegir una (R-8) |
| F3-U07 / U08 | Pruebas de voz reales, eco con altavoces (R-7), 10 conversaciones (R-5) y prueba de bloqueo de pantalla |
| F4-U01 | Aprobar que la extensión se instale en `~/.local/share/gnome-shell/extensions`. Probar en una sesión anidada (en GNOME 48, `dbus-run-session -- gnome-shell --nested --wayland`; comprobarlo) y **cerrar sesión y volver a entrar** |
| F4-U05 | Aprobar el `.desktop` en `~/.local/share/applications` (sirve para abrir la ventana desde la isla) |
| Antes de F5-U05 | Crear un cliente OAuth "Escritorio" en Google Cloud, instalar `gcloud` (bloque D) y hacer el login ADC con `calendar.readonly` |
| F5-U04 | Rellenar `watch_repos` |
| F5-U06 | Conceder el permiso del portal de capturas la primera vez (R-11) |
| Antes de F5-U07 | **R-4:** una llamada real de Meet en Edge mientras el orquestador mira `pw-dump` y hace una prueba con `pw-record --target` |
| Antes de F6 / F6 | Confirmar P-21 (y si quiere `--uninstall`). Ejecutar `install.sh`, aprobar la lista y cerrar sesión |

---

## 7. Paralelismo

**Regla:** una sola unidad **Rust** en curso a la vez en el árbol de trabajo. Hay tres motivos:
- las pruebas en rojo de una unidad rompen el G1 de la otra;
- `target/` y los `Cargo.toml`, `lib.rs` y `mod.rs` son compartidos;
- con 2 núcleos, dos compilaciones a la vez van cada una a la mitad de velocidad.

El paralelismo real está en otra parte:
1. **Dentro de cada unidad,** los 3 a 6 revisores de G2 se lanzan en el mismo mensaje.
2. **Tareas del usuario con cualquier unidad:**
   - grabaciones y hora de ambiente de R-1, durante F1;
   - P-17 y P-18;
   - cliente OAuth y `gcloud`, durante F3–F4;
   - prueba de Meet (R-4), durante F4.
3. **Unidades que no son Rust frente a Rust, en carpetas distintas:**
   - F4-U01–U03 (`extension/`) ∥ F4-U05–U08 (`crates/dayana-ui/`);
   - F5-U02 y F5-U10 (GJS) ∥ F5-U03–U09 (Rust);
   - F6-U02–U04 (`install.sh`) ∥ F6-U01.
   - En F4 hay que respetar el orden: U03 necesita F2-U04; U04 es mixta y va sola.
4. **Rust ∥ Rust solo si compensa:** con `git worktree add .worktrees/<id>` (añadir `.worktrees/` al `.gitignore`) y sin tocar el mismo `Cargo.toml` ni el mismo `mod.rs`.
   - Único candidato razonable: **F1-U08** (`policy/`) ∥ F1-U02–U07.
   - **No** se paralelizan las herramientas de F2: todas tocan `tools/mod.rs`, `risk.rs` y `tests/security.rs`.

---

## 8. Riesgos del plan y criterio de "fase terminada"

### 8.1 Riesgos y mitigaciones

| Riesgo | Mitigación |
|---|---|
| **Compilación lenta en 2 núcleos** (whisper.cpp, `ort` / sherpa, gtk4) | Crates aislados (como en la arquitectura). Durante la unidad, `cargo test -p <crate>`; G1 completo antes del commit. No borrar `target/`. `--release` solo para medir RAM |
| **R-3 falla** | +1 unidad, F1-U05b (adaptador nativo de Gemini). No invalida nada de lo hecho |
| **R-1: ningún detector cumple** | Escalar al usuario antes de F3: entrenar openWakeWord o aceptar más falsas activaciones con un umbral más alto |
| **Fixtures de errores no reales:** la regla impide guardar cuerpos HTTP | Fixtures de la documentación. El enrutador registra el estado y la clase que eligió (sin el cuerpo), para detectar errores mal clasificados |
| **`zbus`: unificación de *features*** entre `dayana` y `dayana-ui` | Elegir un solo ejecutor en F1-U09: el interno `async-io` en los dos, o `tokio` en los dos con un hilo aparte en GTK. Revisa R |
| **Dependencias que descargan binarios al compilar** (`ort`, `sherpa-rs`) | SEC en F0-U02 y F3-U03. Versiones fijadas en `Cargo.lock`. Se valora usar el ONNX Runtime del sistema |
| **Unidades de más de unas 400 líneas** | Ya están marcadas las candidatas a partir: F1-U05, F2-U08, F5-U08. Se parten al detallar la fase |
| **El usuario se convierte en el cuello de botella** (claves, voz, Meet, OAuth) | Las peticiones de §6 se agrupan y se piden con antelación |
| **El paquete `rustup` de Debian frente a `rustc` / `cargo`** | Revisar lo que apt propone quitar y comprobar `rustc --version` en el proyecto |
| **GTK hace falta ya en F2** (ventana de `sudo`) | El bloque A ya incluye `libgtk-4-dev` y `libadwaita-1-dev` |
| **Groq: TPM de unos 8K** con `COMPACT_AT = 4000` más 1 500 de *prompt* | Medir en el G3 de F2. El respaldo lo absorbe; si molesta, se baja `COMPACT_AT` (ver Observaciones) |

### 8.2 Cuándo se da por terminada cada fase

**Para todas las fases:** G1 + G2 sobre la fase entera, `refactor-cleaner`, `agent-evaluator`, `/ponytail-debt` e informe al usuario.

| Fase | Criterio específico |
|---|---|
| 0 | Ver §2.4 |
| 1 | `tests/router.rs` y `tests/history.rs` en verde (CC-03.3). Conversación real por `--send` con AI Studio. Clave de AI Studio mala → responde Groq y `busctl --user get-property … Providers` dice "clave inválida". Con Groq también mal → responde OpenRouter. `cargo tree` limpio. **RAM:** base del demonio sin voz anotada con `measure-ram.sh dayana-dev.scope` (la arquitectura estima unos 12 MB); **si pasa de 30 MB, se investiga antes de F3**, porque la voz necesita 25–60 MB |
| 2 | `tests/security.rs` y `tests/approval.rs` cubren todas las categorías de RF-05 y prueban que **ninguna acción crítica llega al ejecutor sin `Approved`**. R-3 y R-9 cerrados con datos reales. Flujo de `sudo` real. Todo queda en `actions`. **RAM** en reposo igual que en F1 (± 3 MB): las herramientas son bajo demanda |
| 3 | **`scripts/measure-ram.sh dayana-dev.scope 100` sale con código 0** tras 5 min en reposo, con `pw-record` dentro del cgroup. Durante una conversación queda por debajo de unos 0,75 GB. **10 conversaciones seguidas → 60 s después vuelve al reposo ± 5 MB** (R-5). Latencia (R-6) y falsas por hora (R-1) anotadas. "Para" corta al instante. Ningún `sudo` se aprueba por voz |
| 4 | **`measure-ram.sh org.gnome.Shell@wayland.service`** con la extensión activada y sin ella: **≤ +5 MB**. `enable` / `disable` ×10 sin errores. CPU de gnome-shell en reposo sin cambios. Al cerrar la ventana, su RAM vuelve a 0 (el proceso muere). La RAM del demonio en reposo no cambia |
| 5 | Llamada de Meet real: `.md` con líneas "Tú" / "Otros" y nota de resumen. Calendar, avisos y captura de pantalla funcionan a mano. **RAM:** reposo ≤ 100 MB con los avisos activos; durante Meet por debajo de `MemoryMax`; tras `StopMeet` y el resumen, vuelve al reposo ± 5 MB |
| 6 | Instalación real y una segunda ejecución sin cambios. `shellcheck` limpio. Tras iniciar sesión, la isla aparece y escucha (RF-06.6). **`scripts/measure-ram.sh dayana.service 100` sale con código 0** 5 min después de entrar. README final |

---

## 9. Observaciones sobre la arquitectura (no la cambio)

1. **`ProviderKind`** tiene que vivir en `dayana-common::config`: lo leen la configuración y los ajustes de la ventana. No puede estar en `dayana::agent`.
2. **Modo de terminal `dayana-ui --send`:** no está en la arquitectura. Es necesario para probar F1 y F2 sin GTK. Propuesta: mantenerlo (unas 100 líneas, usa la misma API D-Bus que la ventana).
3. **Tras compactar, el id de la sesión cambia.** `Message(session, …)` no permite seguir la conversación. La ventana (F4-U05) debería seguir el canal de texto, o el demonio emitir un aviso de "continúa en <id>".
4. **`Approval (tsss)` no lleva la hora de caducidad.** La isla (barra de 2 min) y la ventana de `sudo` ("Caduca en 4:59") no pueden mostrarla bien tras reconectarse. Propuesta: `(tsssx)` con `expires_at`. Cambiarían F2-U04, F2-U10 y F4-U03.
5. **Faltan *features* de tokio** en §3: `sync`, `signal` (SIGTERM → aprobaciones `Cancelled`, §5.5) e `io-util` (leer la salida de `pw-record`). Se añaden en la unidad que las usa.
6. **La ventana de `sudo` va en F2** porque RF-05.5 es de esa fase. Por eso GTK se necesita antes de F4.
7. **`close_app` pasa a F4** (necesita la isla). **`screenshot` va en F5** (R-11). La serialización de imágenes en los adaptadores se hace ya en F1, para que el `match` de `Part` esté completo.
8. **RF-04.4:** la memoria del usuario no está cubierta más allá de las notas (ver §5).
9. **`measure-ram.sh`** tiene que funcionar sin el servicio instalado. Se resuelve con el *scope* transitorio de `systemd-run`, sin cambiar el script.
10. **"Fixtures reales anonimizados" choca con "nunca se registran cuerpos HTTP".** En la práctica serán *fixtures* de la documentación.
11. **`COMPACT_AT = 4000`** más unos 1 500 de *prompt* da unos 5,5K tokens por petición. Dos peticiones en un minuto superan el TPM gratuito de Groq (unos 8K). Conviene medirlo en F2 y quizá bajarlo.
12. **`install.sh --uninstall` no lo pide CC-05.** Se planifica como unidad opcional, F6-U04.
13. **`docs/adr/` duplicaría la tabla de §13.** Propuesta: los 15 ADR se quedan en §13 y en `docs/adr/` solo van los nuevos.
14. **"`ApiKey` solo viaja en `Authorization`":** Anthropic usa la cabecera `x-api-key`. Sería "solo en la cabecera de autenticación".
15. **El `.desktop` de la ventana** se necesita en desarrollo en F4 (la isla abre la ventana por su id), no solo en el instalador.
16. **La propiedad `Providers` necesita el estado "sin clave"**, que no está entre los estados de §4.

---

**Lo que no he comprobado:**
- No he consultado documentación externa: los nombres de los paquetes de trixie (`rustup`, `glab`), cómo se lanza la sesión anidada de GNOME 48, la versión estable de Rust actual y los formatos de error de cada proveedor.
- Las cifras de tokens y de RAM son estimaciones.

**Riesgos que debe conocer el usuario:**
- Hay que decidir RF-04.4 **antes de F1-U02**; si no, hace falta una migración más adelante.
- Si R-3 falla, la fase 1 tiene una unidad más.
