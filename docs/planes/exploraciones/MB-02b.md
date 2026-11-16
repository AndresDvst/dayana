## Exploración: MB-02b, barrera Landlock para `run_command`

Todo es lectura del worktree `.worktrees/MB-02b`. No compilé nada, así que lo que digo de `landlock` y del núcleo sale de los documentos, no de una prueba.

### 1. `CmdSpec` y sus literales
- Definición en `crates/dayana/src/exec.rs:114-126`. Campos: `argv`, `arg0`, `pipe: Vec<Stage>`, `env: CmdEnv`, `workdir`, `timeout`, `mode`.
- Solo deriva `Debug, Clone, PartialEq, Eq`. **No hay `Default` ni constructor.** `CmdEnv` y `CmdMode` tampoco son `Default`, así que `..Default::default()` no es viable.
- La forma más pequeña es añadir `read_only: Vec::new()` a cada literal. Son **13 literales, no los 17 de la ficha**:

| Dónde | Línea | Valor de `read_only` |
|---|---|---|
| `tools/command.rs`, `run_sudo_in` | 288 | vacío |
| `tools/command.rs`, brazo `Free` | 399 | las dos rutas |
| `tools/command.rs`, brazo `Approved(..)` | 417 | las dos rutas |
| `tools/system.rs`, `fn spec` | 318 | vacío |
| `tools/fs.rs`, `trash_spec` | 405 | vacío |
| `alerts/pipelines.rs` | 295 | vacío |
| `meet/capture.rs` | 113 | vacío |
| `meet/factory.rs` (prueba) | 98 | vacío |
| `dbus_f5_tests.rs` (prueba) | 741 | vacío |
| `tests/exec.rs` | 35 y 56 | vacío |
| `tests/reaper.rs` | 178 | vacío |

- `desktop.rs:485` y `claude_code.rs:629` usan `..spec(...)`, o sea el `system::spec` de arriba. No hay que tocarlos, y heredan el campo vacío.
- `tests/alerts.rs:1970` es solo un comentario.
- Los dobles `FakeRunner` (`tests/common/fake_runner.rs`) guardan el `CmdSpec` entero. Les sirve tal cual, y las pruebas de cableado pueden mirar `calls()[i].read_only`.

### 2. `run_real` y `spawn_own`
- **Dónde se lanza.** `exec.rs:268-286`. Cada etapa se construye con `tokio::process::Command` y se lanza con `reaper::spawn_own(|| cmd.spawn(), Child::id)`. Esa llamada tiene un `#[allow(clippy::disallowed_methods)]` en `exec.rs:285`.
- **Hilo y runtime.**
  - `run_real` es `async`, así que corre dentro del runtime.
  - Los runtimes de `main.rs:102` y `:169` son `new_current_thread`, y tokio solo tiene la feature `rt` (`Cargo.toml:26`).
  - El `cmd.spawn()` de tokio necesita contexto de runtime. Por eso el hilo de un solo uso debe hacer `Handle::current().enter()` antes de lanzar, como dice el ADR.
  - `std::thread::scope` sirve: el `Command` no es `'static`, y el scope permite prestarlo.
  - Esto bloquea el único hilo del runtime durante el `scope`, igual que el `spawn` síncrono de hoy.
- **`spawn_own` (`reaper.rs:82-100`).**
  - Toma el candado del registro de hijos propios (`registry()`).
  - Llama a `mark_all_cloexec()` (ADR-22).
  - Ejecuta el cierre `spawn()`.
  - Apunta el pid en el registro y devuelve `Own`.
- **Cómo encaja.**
  - `spawn_confined` debe llamar a `spawn_own` desde dentro del hilo confinado.
  - Así el candado, el barrido de CLOEXEC y el registro siguen intactos.
  - Todo ocurre en el hilo restringido, y los fds de enumeración (`OwnedFd` de `O_PATH|O_CLOEXEC`) también.
  - El `Own` y el `Child` se devuelven por el valor de retorno del scope. `Own` es un tipo con `Drop` que toca el registro global, no depende de hilo.
- **Fallo cerrado.** Si `spawn_confined` falla, `run_real` debe poner `launch_error`. El `Err` actual del `match` en `exec.rs:288-294` ya hace eso con `cause(&e)`. Hay que fijar que el mensaje no lleve rutas. Hay que ver qué hace `cause` con un `io::Error::other`.
- **`unsafe`.** `allow(unsafe_code)` hoy es 3: `reaper.rs` 1 y `tests/command.rs` 2. Con el crate `landlock` no sube.

### 3. `tools/command.rs`
- **`run`** (`:323-432`).
  - Se clasifica de nuevo, se limpia el entorno con `clean_env(env, ssh)` y se arma el `CmdSpec`.
  - Brazo `Clearance::Free` (`:383-408`): etapas directas sin shell, con `pipe: stages.collect()` y `DIRECT_TIMEOUT`.
  - Brazo `Approved(Reason::Sudo,_)` (`:410-416`): rechaza con "falta lo que mostró la ventana". No lanza nada.
  - Brazo `Approved(..)` (`:417-429`): `BASH` (`bash -f +B -c`) más el comando, con `APPROVED_TIMEOUT`.
  - Los dos brazos terminan en `runner.run(spec, cancel)` (`:431`).
- **`run_sudo_in`** (`:288-296`): `pkexec` más el argv. **Aquí `read_only` queda vacío.**
- **`config_dir` y `home`.** Los trae `a.env()`, un `PolicyEnv` (`policy/risk.rs:78-89`) con `home`, `config_dir` (puede estar fuera de `~/.config` por `XDG_CONFIG_HOME`), `data_dir`, `uid`, `daemon_pid` y `tainted`.
  - En `run`, `env` es `a.env()` (`:335`) y `workdir` ya usa `env.home` (`:404`).
  - `read_only` sería `[env.config_dir.clone(), env.home.join(".config/dayana")]`, sin duplicados.
  - El helper `for_tests` está en `risk.rs:95`.
- **Falta decidir.** Dónde se calcula el vector, para no repetirlo en los dos brazos. Una pequeña `fn protected(env: &PolicyEnv) -> Vec<PathBuf>` en `command.rs`, o calcularlo una vez antes del `match`.

### 4. Dependencias
- **`landlock` no está en el registro local.** No hay ningún `landlock-0.4.*` en `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`. Solo salen archivos `landlock.rs` de `linux-raw-sys-0.12.1`. Quien implemente necesita red para bajarlo (`cargo fetch`, que no instala nada del sistema).
- **`Cargo.lock`:** no hay `enumflags2`, `enumflags2_derive` ni `landlock`.
  - `libc` está en 0.2.191 (`:1138`).
  - `rustix` en 1.1.6 (`:1658`).
  - `thiserror` en 2.0.21.
  - `syn` en 2.0.119 y también en 3.0.9.
- **`crates/dayana/Cargo.toml`:**
  - `rustix` (`:36`) ya trae las features `process`, `std`, `fs`, `event` y `time`. Alcanzan para `openat` con `O_PATH|O_NOFOLLOW` y para `stat`.
  - `tokio` (`:26`) tiene `rt`, `process` y `macros`.
- **`deny.toml`:**
  - Licencias permitidas: Apache-2.0, Apache-2.0 WITH LLVM-exception, BSD-3-Clause, CC0-1.0, CDLA-Permissive-2.0, ISC, MIT, MIT-0, Unicode-3.0 y Unlicense. `landlock` es `MIT OR Apache-2.0`, y `enumflags2` es `MIT OR Apache-2.0`. Ambas entran, pero no lo he podido comprobar sin el crate.
  - Fuentes: solo crates.io, sin git.
  - `multiple-versions = "warn"`.
  - Avisos de RustSec: ninguno ignorado.

### 5. Pruebas
- **Con `CmdSpec` literal:** `tests/exec.rs` (helpers `spec` en `:34` y `sh` en `:53`) y `tests/reaper.rs` (`sh_spec` en `:175`).
- **`RealRunner` real:**
  - Ambos archivos corren procesos reales con `sh -c`, `PATH=/usr/bin:/bin` y `workdir: /`.
  - `tests/reaper.rs` tiene una función `start()` y comprueba `waitpid`, el subreaper, los pids y CLOEXEC.
  - Los `FakeRunner` de `tests/common/fake_runner.rs` solo registran.
- **`DAYANA_SKIP_*`:** **no existe ningún mecanismo.** El único `DAYANA_SKIP_LANDLOCK` aparece solo en el plan, en `mejoras-pc-plan.md:467` y en `MB-02b-diseno.md:141`. Hay que crearlo en `tests/barrier.rs`: comprobar el soporte, fallar si falta, y con la variable saltar con `eprintln!("AVISO …")`.
- **Detalle de las pruebas reales:** cuidado con `unshare` y `python3` en la VPS, la ficha ya prevé las variantes.
- **Importante:** la prueba real de `Landlock` sobre `RealRunner` restringe el hilo, no el proceso de prueba. Por eso el test "el demonio queda libre" es posible.

### 6. Presupuesto R-9
- **Descripción de `run_command`:** `tools/mod.rs:860`. Hoy es "Comando: solo lectura va directo; lo demás pide aprobación; lo prohibido se deniega. Clave de sudo: la pide el sistema."
- **Pruebas del presupuesto:**
  - `mod.rs:1188-1207` (texto) y `:1210-1223` (voz).
  - Fórmula: `(estimate_tokens(prompt) + estimate_tokens(json_de_specs)) * 13/10 + ABOUT_USER_MAX_TOKENS + marcos < 1600`.
  - `estimate_tokens` es chars/4.
- **Margen según el tablero (`tablero.md:108`, de MA-04): 42 tokens en voz.** La última medida de M13 en `mod.rs:1191` es 1552, es decir 48 de margen, antes de MA-04. El margen ya es corto.
- **Coste de la frase de D-67:**
  - Son unos 85 caracteres, o sea unos 21 tokens estimados.
  - Con el factor 1,3 son unos 28 tokens, lo que deja unos 14 de margen.
  - Cabe, pero ajustado. Hay que medirlo con la prueba. Si no cabe, acortar a "En ~ y ~/.config no crea ni borra; usa subcarpeta o fs."
- **Pruebas que pueden tocarse:** `run_command_describe_la_aprobacion_y_lo_que_se_deniega` (`mod.rs:1146`) comprueba palabras de la descripción en minúsculas. La frase nueva no debe romperla.

### Archivos que tocaría MB-02b
**Nuevos:**
- `crates/dayana/src/barrier.rs`
- `crates/dayana/tests/barrier.rs`

**Cambios:**
- `crates/dayana/Cargo.toml` y `Cargo.lock` (`landlock`).
- `crates/dayana/src/lib.rs` (`mod barrier`).
- `crates/dayana/src/exec.rs` (campo, y en `run_real` la llamada a `spawn_confined` si `read_only` no está vacío).
- `crates/dayana/src/tools/command.rs` (3 literales y el cálculo de las rutas).
- `crates/dayana/src/tools/system.rs`
- `crates/dayana/src/tools/fs.rs`
- `crates/dayana/src/alerts/pipelines.rs`
- `crates/dayana/src/meet/capture.rs`
- `crates/dayana/src/meet/factory.rs`
- `crates/dayana/src/dbus_f5_tests.rs`
- `crates/dayana/src/tools/mod.rs` (la frase de D-67).
- `crates/dayana/tests/exec.rs`
- `crates/dayana/tests/reaper.rs`
- `crates/dayana/tests/security.rs` (cableado).
- `deny.toml`, solo si `cargo deny` lo pide.
- Documentos: `docs/arquitectura.md` (ADR-43b, R-96 y R-97), `docs/planes/mejoras-pc-plan.md`, `docs/planes/tablero.md` y `docs/construccion/MB-02b.md`.

### Recomendaciones y avisos para el encargo
- **Corregir la cuenta:** son 13 literales, no 17. `desktop.rs`, `claude_code.rs` y `tests/alerts.rs` no necesitan cambio.
- **Contexto de tokio:** decir al implementador que el runtime es `current_thread` y que el hilo debe entrar con `Handle::current().enter()`. Sin eso, `Command::spawn` de tokio entra en pánico por falta de reactor.
- **Orden dentro del hilo:** primero Landlock con `restrict_self()`, luego `spawn_own`. `spawn_own` también recorre `/proc/self/fd`, y eso no se bloquea porque Landlock aquí solo maneja escritura.
- **Cuidado con una condición de carrera con `Own`.** El `spawn_own` hecho dentro de un hilo no cambia el registro, pero el padre debe esperar a que el hilo termine antes de seguir. El `scope` lo garantiza.
- **Enumeración con `rustix`:** el plan pide `openat` con `O_PATH|O_NOFOLLOW` y comparar `(dev, ino)`. Con la feature `fs` de `rustix` basta, sin `unsafe`.
- **`RealRunner` se usa también con `Detached`** (`systemd-run`) desde `desktop`/`claude_code`: esos llevan `read_only` vacío. Hay que dejar clara la rama "vacío = sin barrera".
- **Obtener el crate** requiere red, y `cargo deny check` hay que correrlo con él ya añadido.

No comprobé: la ABI real del núcleo de la VPS, la compilación, ni si `cargo deny` acepta `landlock`. El mayor riesgo es el presupuesto de la voz, con solo 42 tokens de margen y unos 28 de coste.