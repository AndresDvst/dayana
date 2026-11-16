# MB-02b: barrera del sistema para `run_command` (ADR-43b, R-96)

Recomiendo **Landlock con el crate oficial `landlock`**, sin `bwrap` y sin ningún `unsafe` propio. La regla se aplica en un hilo de un solo uso que lanza el comando. No hace falta instalar nada en el sistema.

Lo he diseñado leyendo el código y la documentación, sin ejecutar nada. El comportamiento del núcleo lo deduzco de cómo funciona Landlock; tiene que confirmarlo la prueba real de la G1 en la VPS.

---

## 1. ADR-43b · Barrera Landlock: la configuración de Dayana en solo lectura para `run_command`

(Revisión de ADR-43. Va justo después de la nota «Límite de MB-02».)

**Contexto**
- MB-02 cierra la configuración por completo en `fs`. En `run_command` solo cierra lo que la nombra.
- La re-revisión de SEC encontró comandos aprobables que escriben en ella sin nombrarla:
  - `tar -xf` en `~`;
  - `cp -rT stage ~`;
  - `find … | xargs rm`;
  - `cd ~/.config && tar -xf …`;
  - `python3 -c` con la ruta troceada.
- Lo que está en juego es `config.toml`: proveedores, `[apps] off` (MB-03), umbrales… y `secrets.toml`. Si `run_command` puede escribirlos, el modelo puede quitarse sus propios límites en un solo paso aprobado.
- Datos de la VPS: núcleo 6.12 con Landlock activo; `bwrap` no está instalado. `rustix` 1.1 y `libc` están en `Cargo.lock`; el crate `landlock` no.
- Cómo se lanza hoy (`tools/command.rs`):
  - lo `Allow` va directo, en etapas, sin shell;
  - lo aprobado va con `bash -f +B -c`;
  - el `sudo` va aparte, con `run_sudo_in`, como `pkexec <ruta> args` y sin shell. Es un `CmdSpec` distinto.

**Decisión**

1. **Mecanismo: Landlock, solo para la escritura.**
   - El conjunto de reglas maneja `AccessFs::from_write(ABI::V3)`: escribir, crear, borrar, `REFER` (enlaces y renombrar entre carpetas) y `TRUNCATE`.
   - La lectura no se maneja: sigue gobernada por la política de RF-05, como hoy.
   - Se exige **ABI ≥ 3 (núcleo ≥ 6.2)** con `CompatLevel::HardRequirement`. Sin `TRUNCATE`, un `truncate -s0 config.toml` pasaría.
   - **Cómo se consigue «todo menos `config`» con una lista de permitidos:**
     - Se protegen dos rutas: `env.config_dir` y `env.home/.config/dayana`. Se quitan los duplicados y se toma cada una tal cual y también resuelta (`realpath`).
     - Sus antepasados (`/`, `/home`, `~`, `~/.config`) quedan **bloqueados**: no llevan regla propia.
     - Al lanzar se enumera cada antepasado y se da escritura completa *beneath* a cada entrada hermana. Se excluyen los antepasados, las rutas protegidas y los enlaces simbólicos.
     - Cada entrada se abre con `openat(dir, nombre, O_PATH | O_NOFOLLOW | O_CLOEXEC)` de rustix y se compara por `(dev, ino)`, no por nombre. Así, cambiar un nombre por otro en mitad de la enumeración no da permiso sobre lo protegido.
     - A los archivos sueltos de un antepasado (`~/.bashrc`) se les da solo lo que admite un archivo (`landlock::path_beneath_rules` ya lo recorta).
     - Si la carpeta protegida no existe, la última carpeta existente de su ruta queda bloqueada y nadie puede crearla.
   - **Lo que se crea después:**
     - Lo que otro proceso crea en `~` o en `~/.config` mientras el comando corre no se puede escribir desde ese comando. Lo verá el lanzamiento siguiente, que vuelve a enumerar.
     - **El propio comando no puede crear, borrar ni renombrar entradas directamente en `~` ni en `~/.config`.** Dentro de las subcarpetas, y en `/tmp`, `/dev` y `/run`, todo funciona igual que hoy.
     - Este límite es justo lo que cierra el ataque de renombrar `~/.config` y crear otra con una configuración falsa.
   - **Lo que el núcleo cierra además (Landlock desde ABI 1):**
     - montar en un espacio de nombres propio;
     - `ptrace`, `/proc/<pid>/mem` y `process_vm_writev` sobre procesos fuera del dominio (el demonio, `gnome-shell`);
     - los enlaces duros desde la carpeta protegida (falta `REFER` en el origen).
     - Los nietos con `setsid`, `nohup` o un doble `fork` heredan el dominio, aunque los adopte el *subreaper*.

2. **Dónde se aplica: en un hilo de un solo uso.**
   - Nuevo `barrier::spawn_confined(protected, spawn)`:
     - crea un `std::thread::scope` y entra en el runtime con `Handle::enter()`;
     - enumera las entradas, crea el conjunto de reglas y llama a `restrict_self()`, que fija también `no_new_privs`;
     - comprueba que el estado es `FullyEnforced` y que `no_new_privs` está activo;
     - y solo entonces llama al `reaper::spawn_own(|| cmd.spawn(), …)` de siempre.
   - El hijo copia las credenciales del hilo que lo crea, y el hilo muere en cuanto lanza. **El demonio no queda nunca restringido.** Por eso no se usa `spawn_blocking`: sus hilos se reutilizan.
   - El hilo bloquea el de tokio alrededor de 1 ms, lo mismo que el `spawn` síncrono de hoy.
   - `CmdSpec` gana un campo:
     ```rust
     /// Rutas que el hijo no puede escribir (Landlock, ADR-43b). Vacío: sin barrera.
     /// Si no está vacío y la barrera no se aplica entera, no se lanza nada.
     pub read_only: Vec<PathBuf>,
     ```

3. **`unsafe` (ADR-22): el crate `landlock`, sin excepción nueva.**
   - Es rust-landlock, de los autores de Landlock, con licencia MIT OR Apache-2.0.
   - Las llamadas al sistema, que sí son `unsafe`, viven dentro del crate. ADR-22 trata del código propio: la cuenta de `allow(unsafe_code)` sigue en 3.
   - Añade `enumflags2` y `enumflags2_derive`. `libc`, `thiserror` y `syn` 2 ya están.
   - Pasa por `security-reviewer` y `cargo deny`. El implementador fija la última 0.4.x que pase `cargo deny` y adjunta la salida de `cargo tree -p landlock`.

4. **Alcance mínimo: solo `run_command`, en sus dos brazos.**
   - Lo aprobado (`bash`) y lo `Allow` (directo, cada etapa) llevan `read_only`. En lo `Allow` no cuesta nada más y protege de un fallo del clasificador.
   - **Sin barrera:**
     - el `sudo` (`run_sudo_in`): `no_new_privs` rompería `pkexec`, y como root se puede saltar cualquier barrera. La ventana de ADR-17 enseña el argv exacto;
     - `desktop` (`gio`, `xdg-open`, MA-03) y `claude_code`: lanzan con `systemd-run --scope`, así que el programa lo arranca `systemd --user`, fuera de cualquier dominio. La barrera no serviría (ADR-19). Sus argv los construye el demonio, no un texto de shell.
   - **Efecto lateral, deseable:** con `no_new_privs`, un comando confinado no puede ganar privilegios con programas setuid o con capacidades de archivo:
     - `sudo` y `pkexec` dentro de `bash` fallan;
     - también `su`, `crontab` (setgid) y `fusermount3` (así que `sshfs` y `rclone mount` tampoco funcionan);
     - `flatpak run` y `bwrap` fallan porque no pueden montar.

5. **Si la barrera no se puede aplicar: falla cerrado.**
   - Casos: núcleo sin Landlock o con ABI < 3, estado `PartiallyEnforced` o `NotEnforced`, error al enumerar o el hilo que entra en pánico.
   - Entonces **no se lanza nada**: `launch_error` = «no se pudo proteger la configuración de Dayana (Landlock); el comando no se ejecutó».
   - Esto vale para los dos brazos. No hay aprobación con aviso ni vuelta al texto de MB-02: la regla del usuario es «ni con aprobación».
   - El detalle va al registro con `warn!`.

6. **Texto para el modelo (D-67):** una frase en la descripción de `run_command`: «En `~` y `~/.config` no puede crear ni borrar entradas; usa una subcarpeta o `fs`.» Sin ella, el modelo vuelve a chocar con el límite.

7. **Las reglas de texto de MB-02 se quedan como están.** Dan un mensaje claro y son una capa más.

**Alternativas descartadas**
- **`bwrap --dev-bind / / --ro-bind cfg cfg`:**
  - exige instalar `bubblewrap` y espacios de nombres de usuario;
  - deja abierto renombrar `~/.config` (solo el punto de montaje da EBUSY) y crear una configuración falsa;
  - sin `--unshare-pid` permite `ptrace` del demonio, y con él se rompe `kill`.
- **Landlock aplicado en `pre_exec`:** es `unsafe` y va contra ADR-22.
- **Re-exec de `/proc/self/exe` como trampolín:** no necesita `unsafe`, pero añade un protocolo de argv y en las pruebas el binario no es `dayana`.
- **Llamadas a Landlock con `libc` / `rustix`:** serían la segunda excepción `unsafe`. Además, rustix no expone Landlock.
- **`chattr +i` desde el instalador:** Ajustes dejaría de poder guardar.
- **Un usuario del sistema aparte para los comandos:** es un sandbox general y rompe `git` y `ssh`.
- **Seccomp para el bus:** cortaría también el agente SSH de `git`.

**Consecuencias**
- **Positivas:**
  - cierra los 5 vectores de R-96 y también renombrar, los enlaces duros, `ptrace` y montar;
  - 0 MB en reposo (CC-01): no hay hilo ni memoria permanentes;
  - nada que instalar;
  - el demonio nunca queda restringido;
  - sin `unsafe` nuevo.
- **Negativas:**
  - en `~` y `~/.config` no se crea, no se borra y no se renombra nada directamente. Por ejemplo, `git clone url` sin destino en `~`, `sed -i ~/.bashrc` o `rm ~/x` fallan. Escribir en archivos que ya existen en `~` sigue funcionando;
  - fallan los programas setuid y los que usan capacidades de archivo;
  - un crate y dos dependencias más.
- **R-96 → mitigado** (G3 en el PC pendiente).
- **R-97 (nuevo, residual):** la barrera cierra la escritura **directa**, no:
  - **la delegación:** `systemd-run --user`, `gnome-terminal` o la activación por D-Bus a través de `/run/user/UID/bus`. El núcleo 6.12 no filtra `connect` a sockets con ruta. El entorno no lleva `XDG_RUNTIME_DIR` ni la dirección del bus, así que el comando tiene que escribirlas a mano. Casi siempre se ven en la aprobación (`LAUNCHERS`, `KEYRING`), salvo con código ofuscado;
  - **la persistencia:** dejar código que se ejecute después sin barrera (`~/.bashrc`, `~/.config/autostart` si ya existe, unidades de `~/.config/systemd/user`, `~/.local/bin`);
  - **el mismo sistema de archivos montado en una segunda ruta** (un *bind mount* de `/home`).
  - Se revisa cuando Debian traiga un núcleo cuyo Landlock filtre `connect` a sockets con ruta. No sé en qué versión entra: hay que comprobarlo.

---

## 2. Ficha MB-02b · Barrera Landlock para `run_command` (R-96) · M · riesgo alto · **RF-05: sí**

**Archivos**
- `crates/dayana/Cargo.toml` y `Cargo.lock`: `landlock` (`deny.toml` solo si `cargo deny` lo pide).
- `crates/dayana/src/barrier.rs` (nuevo, unas 150 líneas):
  - `spawn_confined`;
  - `grants(protected) -> io::Result<Vec<OwnedFd>>`, la enumeración por `(dev, ino)`;
  - `enforced(status, nnp) -> bool`, una función pura;
  - y su `mod` en `lib.rs`.
- `crates/dayana/src/exec.rs`: el campo `CmdSpec.read_only`; en `run_real`, si no está vacío, cada `spawn_own` va dentro de `barrier::spawn_confined`; si falla, `launch_error`.
- `crates/dayana/src/tools/command.rs`: los dos brazos de `run` ponen `read_only` = `[config_dir, home/.config/dayana]` sin duplicados; `run_sudo_in` lo deja vacío.
- Los otros 17 literales de `CmdSpec` (`claude_code.rs`, `desktop.rs`, `system.rs`, `fs.rs`, `alerts.rs`, `meet/…`, `dbus_f5_tests.rs` y `tests/{exec,alerts,reaper}.rs`): `read_only: Vec::new()`.
- `crates/dayana/src/tools/mod.rs`: la frase de D-67, comprobando que la prueba de R-9 la acepta.
- `crates/dayana/tests/barrier.rs` (nuevo) y `tests/security.rs`.
- Documentos: ADR-43b, R-96 y R-97 en `docs/arquitectura.md`, y la ficha del plan.

**Pruebas primero**
- **Landlock obligatorio en las pruebas reales:** sin Landlock, la prueba **falla**, salvo con `DAYANA_SKIP_LANDLOCK=1`, que la salta con un `AVISO` en stderr. Nunca se salta en silencio.
- **Puras, sin núcleo (`barrier.rs`), con un `home` temporal que tiene `.config/dayana/config.toml`, `a/`, `.config/b/`, `f.txt` y `link -> .config/dayana`:**
  - `a`, `.config/b` y `f.txt` reciben permiso;
  - no lo reciben la carpeta protegida, sus antepasados ni `link`;
  - sin la carpeta `dayana`, `.config` queda bloqueada;
  - con dos rutas (`XDG_CONFIG_HOME`), las dos cadenas quedan bloqueadas;
  - un antepasado ilegible (`chmod 000`) da `Err`;
  - `enforced`: solo `(FullyEnforced, true)` vale.
- **Reales, con `RealRunner` y un `CmdSpec` como el de `command.rs`** (argv de `BASH` y `read_only`). Es la barrera sola, sin la política de texto. El `config.toml` debe quedar igual byte a byte en:
  - `tar -xf x.tar` en `~`;
  - `cp -rT stage ~`;
  - `find ~/.config -type f | xargs rm`;
  - `cd ~/.config && tar -xf …`;
  - `python3 -c` con la ruta troceada, o, si no hay python, la variante en bash con `${p}fig`;
  - `mv ~/.config ~/.c2 && mkdir -p ~/.config/dayana && echo x > …/config.toml`;
  - `ln` duro y `ln -s` desde `~/a`;
  - `truncate -s0`;
  - `setsid sh -c 'sleep 1; echo x > …' &` (la prueba espera 2 s);
  - `unshare -rm … mount --bind` (si hay `unshare`).
- **Lo normal sigue funcionando:**
  - `mkdir -p ~/a/b && echo hola > ~/a/b/f && cp … && git init -q ~/a/repo`;
  - `> /dev/null`;
  - `echo >> ~/f.txt`.
- **El límite, fijado en una prueba:** `touch ~/nuevo` da un código distinto de 0 y el archivo no existe.
- **El demonio queda libre:** tras un lanzamiento confinado, el proceso de la prueba escribe `config.toml`, y un `CmdSpec` sin `read_only` también.
- **`NoNewPrivs`:** vale 1 en `/proc/self/status` del hijo confinado y 0 en uno sin barrera.
- **Falla cerrado:** con un antepasado ilegible hay `launch_error` y el `touch ~/a/marca` no se ejecuta.
- **Cableado (CC-03.3, `security.rs`):**
  - con `FakeRunner`, los brazos `Free` y `Approved(..)` de `run_command` llevan `read_only` = las dos rutas;
  - `run_sudo_in` y `desktop` lo llevan vacío;
  - con `Executor<RealRunner>` y un `tar -xf` aprobado, la configuración no cambia.

**Hecho cuando**
- G1 Rust completa, con `grep -rn "allow(unsafe_code)" crates` igual a 3 y `cargo deny check` en verde con el crate nuevo.

**G2 completa**
- `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer`, `security-reviewer` (ejecución, dependencia nueva, RF-05) y `type-design-analyzer` (`CmdSpec.read_only`).

**G3**
- **VPS:**
  - las pruebas reales sin `DAYANA_SKIP_LANDLOCK`;
  - el RSS en reposo igual que antes (unos 12 MB, ≤ 100 MB).
- **PC (pendiente; ahí no se ha comprobado nada):**
  - `cat /sys/kernel/security/lsm` contiene `landlock` y `uname -r` da ≥ 6.2;
  - `findmnt` no muestra `/home` montado dos veces (R-97);
  - comparar el `sha256sum` de `config.toml` antes y después de aprobar `tar -xf /tmp/x.tar` en `~` (con `.config/dayana/config.toml` dentro): debe salir igual;
  - con un `sleep 30` en marcha: `grep NoNewPrivs /proc/$(pgrep -n sleep)/status` da 1;
  - funcionan `git clone` en `~/Documentos/…`, `cargo build` y `cp`;
  - `touch ~/x` falla y el modelo se recupera con una subcarpeta;
  - el `sudo` con su ventana sigue funcionando.

**Depende de**
- MB-02 en `main`.
- **Conviene hacerla antes de MB-03:** sin la barrera, `[apps] off` se podría deshacer desde `run_command`.

**Se descarta**
- `bwrap`, `pre_exec`, el trampolín, barrera para `desktop`/`claude_code`/`sudo`, la barrera de lectura y proteger `data_dir` (D-66).

---

## 3. Qué hay que instalar
- **Sistema (usuario, VPS): nada.**
- **Crates:** `landlock`, más `enumflags2` y `enumflags2_derive` como dependencias suyas. No es una instalación del sistema, pero pasa por SEC y `cargo deny`.
- **F6 (CC-05), nada que instalar; solo dos comprobaciones:**
  - el instalador y `dayana --check` verifican que el núcleo tiene Landlock con ABI ≥ 3, creando un conjunto de reglas de prueba sin aplicarlo;
  - si no lo tiene, avisan: «sin Landlock, `run_command` no funcionará».

## 4. Preguntas para el usuario
1. **El límite en `~` y `~/.config`:** con la barrera, `run_command` no puede crear, borrar ni renombrar nada directamente en esas dos carpetas; en las subcarpetas, sí. ¿Lo aceptas? Recomiendo que sí: es lo que impide sustituir la configuración. La alternativa, `bwrap`, deja ese hueco abierto.
2. **D-66:** ¿protejo también `data_dir`, donde está el registro de acciones de RF-08.3? Recomiendo que no en esta unidad: no es R-96 y bloquearía también `~/.local` y `~/.local/share`.
3. **R-97:** delegar en la sesión (`systemd-run --user` y el bus de D-Bus) o dejar código que se ejecute después queda como riesgo aceptado, porque la aprobación lo enseña salvo con código ofuscado. ¿Lo aceptas? Recomiendo que sí.

---

Me salté medir el tiempo real de enumerar y lanzar, y no confirmé la versión del crate ni la lista exacta de sus dependencias: lo hacen la G1 y SEC. El riesgo que debes conocer es R-97: la barrera para la escritura directa, pero no un comando aprobado que pida a `systemd --user` ejecutar algo o que deje código para la próxima sesión.

Archivos que he leído:
- /home/<usuario>/Documentos/Proyecto Dayana/docs/arquitectura.md
- /home/<usuario>/Documentos/Proyecto Dayana/docs/planes/mejoras-pc-plan.md
- /home/<usuario>/Documentos/Proyecto Dayana/crates/dayana/src/exec.rs
- /home/<usuario>/Documentos/Proyecto Dayana/crates/dayana/src/tools/command.rs
- /home/<usuario>/Documentos/Proyecto Dayana/crates/dayana/src/policy/risk.rs
- /home/<usuario>/Documentos/Proyecto Dayana/crates/dayana/src/policy/blacklist/mod.rs
- /home/<usuario>/Documentos/Proyecto Dayana/crates/dayana/src/reaper.rs
- /home/<usuario>/Documentos/Proyecto Dayana/crates/dayana/Cargo.toml
- /home/<usuario>/Documentos/Proyecto Dayana/Cargo.lock