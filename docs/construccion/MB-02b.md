# MB-02b · Barrera Landlock para `run_command` (mejora de PC, carril 1)

**Fecha:** 2026-11-16 · **Fase:** mejora de PC, carril 1 (sesión `ef`) · **Plan:** `docs/planes/mejoras-pc-plan.md` (ficha MB-02b) · **Decisiones:** ADR-43b, R-96 y R-97 (`docs/arquitectura.md`), y `docs/planes/exploraciones/MB-02b.md` y `MB-02b-diseno.md` · **Requisitos:** RF-05, CC-11.11 y CC-11.12 · **Depende de:** MB-02 (ya en `main`).

**Estado:** rama `mb-02b`, worktree `.worktrees/MB-02b`. Commits propios: `5ebe653` (WIP, RED e implementación escritos sin compilar), `68e9668` (GREEN), `544ca92` (arreglos de la G2) y `dd3129c` (retoque de la re-revisión). Trae `main` con `4ae5034`. G1 pasado; G2 cerrada, sin CRÍTICO ni ALTO abiertos; **G1 ×3 pendiente al fusionar en `main`**; G3 pendiente (VPS y PC).

## Qué se construyó y por qué

MB-02 cerró la configuración de Dayana en `fs`, pero `run_command` seguía pudiendo escribirla sin nombrarla (`tar -xf` en `~`, `cp -rT stage ~`, `find ~/.config … | xargs rm`, `python3 -c` con la ruta troceada). Con esa escritura, el modelo podía quitarse sus propios límites (`[apps] off`, proveedores, umbrales, `secrets.toml`) en un solo paso aprobado. La barrera pone `config.toml` y el resto de `~/.config/dayana` en **solo lectura** para el proceso del comando (CC-11.11, R-96).

- **Mecanismo:** Landlock, solo para escritura (`AccessFs::from_write(ABI::V3)`: escribir, crear, borrar, `Refer` y `Truncate`). La lectura sigue gobernada por RF-05. Se exige ABI ≥ 3 con `CompatLevel::HardRequirement`, y `no_new_privs`. Sin `TRUNCATE`, `truncate -s0` pasaría.
- **Cómo se consigue «todo menos la configuración»:** Landlock solo admite listas de permitidos. Se da escritura a cada entrada hermana de la cadena de antepasados de cada ruta protegida. Los antepasados (`/`, `/home`, `~`, `~/.config`) y la propia carpeta protegida no llevan regla. Las entradas se abren con `O_PATH | O_NOFOLLOW` y se comparan por `(dev, ino)`. Los enlaces simbólicos nunca reciben permiso. Si la carpeta protegida no existe, su último antepasado existente queda bloqueado.
- **Dónde se aplica:** en un hilo de un solo uso (`dayana-barrera`) que restringe, lanza y muere. El demonio nunca queda restringido. El hijo hereda la barrera, también sus nietos (`setsid`, doble `fork`).
- **Alcance:** solo `run_command`, en sus dos brazos (el directo `Allow` y el aprobado con `bash`). `CmdSpec` gana `read_only: Vec<PathBuf>`: vacío significa sin barrera.
- **Crate nuevo:** `landlock 0.4.7` (y `enumflags2`). Es de la organización `landlock-lsm`, con licencia MIT OR Apache-2.0, y sus `unsafe` van dentro del crate. El número de `allow(unsafe_code)` sigue en 3 (ADR-22). `tokio` gana `rt-multi-thread` solo en dev-dependencies, para las pruebas.

## Archivos

- **Producción:**
  - `crates/dayana/src/barrier.rs` (nuevo): reglas, `enforced`, `prepare`, `off_thread`, `Failure`, el tope de hilos y el grupo del hijo tardío.
  - `crates/dayana/src/exec.rs`: el campo `read_only`; en `run_real`, `prepare` una vez antes de las etapas y el lanzamiento dentro del hilo; `launch_error` con `BARRIER_FAILED`.
  - `crates/dayana/src/tools/command.rs`: `protected(env)` y los dos brazos de `run` con `read_only`. `run_sudo_in` lo deja vacío, con su motivo escrito.
  - `crates/dayana/src/tools/mod.rs`: la frase de D-67 en la descripción de `run_command`.
  - `crates/dayana/src/lib.rs`: `mod barrier`.
  - `crates/dayana/Cargo.toml` y `Cargo.lock`: `landlock`.
  - Literales `CmdSpec` con `read_only: Vec::new()`: `tools/system.rs`, `tools/fs.rs`, `alerts/pipelines.rs`, `meet/capture.rs`, `meet/factory.rs`, `dbus_f5_tests.rs`, `accounts.rs` y `tests/{exec,reaper,desktop,sudo}.rs`.
- **Pruebas:** `crates/dayana/tests/barrier.rs` (nuevo, con los ataques y los controles), `tests/command.rs` (cableado de los dos brazos), `tests/sudo.rs` (el `sudo` sin barrera) y las pruebas puras de `barrier.rs`.

## Decisiones y desvíos

- **`prepare` y `Prepared::spawn`, en vez de un `spawn_confined` único:** las reglas se preparan una sola vez antes del bucle de etapas. Cada etapa solo hace `try_clone` de las reglas y lanza en el hilo confinado. Así una tubería no lanza la etapa 1 si la barrera de la 2 ya falló (MEDIO de SF).
- **Enumeración fuera del hilo del runtime:** la primera versión bloqueaba el hilo `current_thread` del demonio durante la enumeración, sin tiempo límite (ALTO de SF). Ahora `off_thread` espera con `oneshot` y `tokio::time::timeout` de 10 s (`STEP_TIMEOUT`). Un paso que vence no lanza nada.
- **`visit` partido en tres funciones:** `chains`, `blocked_and_dirs` y `list_dir` (MEDIO de R). No cambia el comportamiento.
- **Sin barrera a propósito:**
  - `sudo` (`run_sudo_in`): como root se salta cualquier barrera, y `no_new_privs` rompería `pkexec`. La ventana de ADR-17 enseña el argv exacto.
  - `desktop` (`gio`, `xdg-open`, MA-03) y `claude_code`: los lanza `systemd --user` con `systemd-run --scope`, fuera de cualquier dominio. Sus argv los construye el demonio.
  - Los literales de argv fijo que construye Dayana (`gh`, `glab`, `pw-dump`, `gio trash`, `systemd-run` de `system`) no reciben texto del modelo, así que tampoco llevan barrera.
- **Efecto deseado de `no_new_privs`:** dentro de un comando confinado fallan `sudo` y `pkexec` dentro de `bash`, `su`, `crontab`, `fusermount3` (`sshfs`, `rclone mount`), `flatpak run` y `bwrap`.
- **Falla cerrado:** cualquier fallo (núcleo sin Landlock o con ABI < 3, estado parcial, antepasado ilegible, más de 4096 entradas, plazo vencido o pánico del hilo) hace que no se lance nada. El modelo recibe `BARRIER_FAILED` con una categoría sin rutas; el registro recibe la causa completa.
- **Nota para el modelo:** si un comando con barrera falla con «Permission denied», la respuesta lleva una nota fija sobre los permisos (SF, MEDIO).
- **Límite de `visit` en `~`:** crear, borrar o renombrar entradas directamente en `~` y `~/.config` no se puede desde `run_command`. Es el límite aceptado en CC-11.12 y queda fijado en una prueba (`creating_an_entry_directly_in_home_is_the_documented_limit`).
- **Enumeración y descriptores:** `visit` abre las entradas de una en una y cierra cada descriptor al dar el permiso. El número de descriptores abiertos no crece con el tamaño de `~`.

## Pruebas y verificación

- **RED y GREEN:** la primera versión se escribió con RED e implementación sin compilar (`5ebe653`, WIP). El implementador siguiente la retomó, trajo `main` y compiló. GREEN (`68e9668`): `cargo test --workspace`, 3 578 pasan y 0 fallos.
- **Tras la ronda 3 de la G2:** 3 666 pasan y 0 fallos.
- **Tras el retoque (`dd3129c`):** 3 667 pasan y 0 fallos. `cargo test -p dayana --test barrier` 21/21 ×3. `cargo test -p dayana --lib barrier` 14/14 ×3.
- **`cargo clippy --all-targets --all-features -- -D warnings`** ✅ y **`cargo deny check`** ✅ (con `landlock` añadido).
- **`grep -rn "allow(unsafe_code)" crates`:** solo las tres excepciones conocidas (`reaper.rs` y dos en `tests/command.rs`). El crate `landlock` no añade ninguna.
- **Landlock real en la VPS:** núcleo 6.12 con Landlock activo. Las pruebas reales no se saltan (`DAYANA_SKIP_LANDLOCK` no está puesta).
- **Pruebas que fijan la regla:**
  - **Ataques reales**, cada uno con un control sin barrera que exige que la configuración cambie (si no cambia, la prueba falla): `tar -xf` en `~`, `cp -rT`, `find | xargs rm`, `cd ~/.config && tar -xf`, la ruta troceada en bash y en python, `mv ~/.config` y recrearla, enlace duro, enlace simbólico, `truncate -s0` y `setsid` con un nieto que escribe.
  - **Montar en un espacio de nombres nuevo:** se rechaza.
  - **Lo normal sigue:** `mkdir`, `cp` y `git init` en subcarpetas de `~`, `> /dev/null`, anexar a un archivo existente y escribir en un hermano de `~`.
  - **El demonio queda libre:** el hilo del proceso de prueba escribe `config.toml` tras un lanzamiento confinado, y el hilo de un solo uso desaparece al volver.
  - **`NoNewPrivs`:** vale 1 en el hijo confinado y 0 sin barrera.
  - **Falla cerrado:** con un antepasado ilegible, hay `launch_error` y el comando no se ejecuta.
  - **Cableado:** con `FakeRunner`, los dos brazos de `run_command` llevan `read_only` no vacío. `run_sudo_in` y `desktop` lo llevan vacío. Con `RealRunner` y un `tar -xf` aprobado, la configuración no cambia.
  - **Puras:** `enforced` en 6 combinaciones; `grants` con un hermano que tiene el mismo nombre que la carpeta protegida (la comparación es por `(dev, ino)`); escritura en una hermana de `home`; 4097 entradas dan `Err` y 1500 dan `Ok`; ruta relativa da `Err`; el tope de hilos colgados; el hilo de un solo uso con runtime multihilo.

## Hallazgos de la revisión y cómo se resolvieron

G2 de 5 revisores: SEC, R, SF, PT y TD.

1. **SEC: APTO.** El crate `landlock 0.4.7` se audita (org `landlock-lsm`, MIT/Apache, `unsafe` solo en las llamadas al sistema). `enumflags2` es MIT/Apache. Sin ALTO ni CRÍTICO. Dos MEDIO quedan como residuales (metadatos y registro en `data_dir`).
2. **SF, ALTO (bloqueo del runtime):** la barrera corría en el hilo del runtime sin plazo, y un FUSE colgado congelaba el demonio. **Arreglado** con `off_thread` y plazo de 10 s. **Re-revisión: cerrado.**
3. **SF, MEDIO (hilos colgados):** cada paso vencido dejaba un hilo atascado, que retenía descriptores. **Arreglado** con un contador `STUCK` y tope de 4 (`MAX_STUCK`). Por encima, falla al momento. Un hilo colgado que nunca termina ocupa su hueco hasta reiniciar.
4. **SF, BAJO (nietos del hijo tardío):** un hijo lanzado después del plazo podía dejar nietos vivos. **Arreglado** con `killpg` del grupo del hijo tardío.
5. **SF, MEDIO (causa del fallo):** `BARRIER_FAILED` no decía qué pasó. **Arreglado:** categoría al modelo (`carpeta ilegible`, `demasiadas entradas`, `núcleo sin Landlock`, `tiempo agotado`, `fallo interno`) y detalle con rutas al registro.
6. **SF, MEDIO (tubería):** la etapa 1 podía lanzarse antes de que fallara la barrera de la 2. **Arreglado** con `prepare` antes del bucle.
7. **SF, MEDIO (permisos):** la barrera niega escritura en `~` y el modelo lo leía como error de permisos normal. **Arreglado** con la nota fija.
8. **R, MEDIO:** `visit` tenía 80 líneas y 5 niveles de anidación. **Arreglado:** partido en tres funciones.
9. **R, MEDIO (tope de 4096):** un `~` grande hace que todo `run_command` falle. Queda como residual aceptado (ver abajo).
10. **PT, MEDIO (pruebas sin cubrir):** hermano con el mismo nombre por `(dev, ino)`, hilo de un solo uso con runtime multihilo, escritura en una hermana de `home`, 4097 y 1500 entradas, ruta relativa y `NoNewPrivs`. **Arreglado** con pruebas nuevas.
11. **TD, MEDIO (`read_only` vacío):** la ausencia de barrera y «barrera con cero rutas» son el mismo `Vec` vacío. **Arreglado** con la garantía de que los dos brazos nunca dejan `read_only` vacío (prueba en `tests/command.rs`). El tipo se mantiene como `Vec`, porque un enum cambiaría unos 14 sitios sin ganar nada que el compilador no exija.
12. **BAJO abiertos (se aceptan):** `visit` cita `/tmp` en un comentario (no es antepasado), `barrier.rs` sin `tracing::error!` al capturar un pánico, texto de `BARRIER_FAILED` que cubre también «no hay runtime» y «no se pudo crear el hilo», nombres de los `read_only` por literales, y `tests/barrier.rs` con un `sleep` de 1 s (margen en la VPS cargada, R-6).

## Residuales aceptados

Son los límites que el usuario aceptó (CC-11.11 y CC-11.12) y los que R-97 deja escritos. Ninguno se arregla en esta unidad.

- **`chmod`, `chown`, `touch`, `utimes` y atributos extendidos:** Landlock ABI 3 no los cubre. `chmod 644 secrets.toml` o `chmod 000 config.toml` siguen funcionando. Lo cubre `Secrets::load`, que exige modo 600 y falla cerrado (R-97).
- **Registro en `data_dir` (D-66):** no se protege. Un `run_command` aprobado puede borrar filas de la auditoría (RF-08.3). Es decisión del usuario.
- **Delegación (R-97):** `systemd-run --user`, `gsettings`, `dconf`, `gio` y los servicios D-Bus escriben fuera de la barrera. El kernel 6.12 no filtra `connect` a sockets con ruta. Las rutas con texto del modelo son el brazo `bash` aprobado y el directo `Allow`, y casi siempre se ven en la aprobación.
- **Persistencia (R-97):** dejar código que se ejecute después (`~/.bashrc`, `~/.config/autostart` si existe, unidades de `~/.config/systemd/user`, `~/.local/bin`).
- **Enlace duro previo (R-97):** un enlace duro a `config.toml` que ya existía antes de la barrera se puede escribir, porque Landlock decide por ruta. La barrera solo impide crear enlaces nuevos.
- **Carpeta con más de 4096 entradas, o ilegible:** `run_command` falla cerrado (`BARRIER_FAILED`). Puede pasar en `~` o en `~/.config`.
- **Carpetas que son enlaces simbólicos:** pierden escritura (BAJO de SF).
- **Sin escritura directa en `~` ni `~/.config`:** crear, borrar o renombrar entradas directamente en esas carpetas no se puede desde `run_command` (CC-11.12).
- **Sin Landlock en el núcleo:** `run_command` no funciona. Es fallo cerrado por diseño.
- **Hilo colgado que no termina:** ocupa su hueco del contador hasta reiniciar el demonio. Con 4 huecos ocupados, `run_command` falla al momento (tope de 4).
- **Pánico en el hilo:** el hilo entra en pánico y no se registra el payload (BAJO de SF).

## Atajos (`shortcut:`) y pendientes

- **Pendiente G1 ×3** al fusionar en `main`, y `cargo test --workspace` una vez en la rama.
- **Pendiente G3** (VPS y PC), ver «Cómo comprobarlo a mano».
- **`shortcut:` del tope de 4096 entradas por antepasado** (`barrier.rs`): falla cerrado en un `~` grande. Mejorar cuando haya un caso real.
- **`shortcut:` del tope de 4 hilos colgados** (`MAX_STUCK`): un hilo que nunca termina ocupa su hueco hasta reiniciar. Mejorar si un FUSE colgado se vuelve frecuente.

## Cómo comprobarlo a mano

- **VPS:**
  - `cargo test -p dayana --test barrier` sin `DAYANA_SKIP_LANDLOCK`, todo en verde;
  - el RSS en reposo sigue en unos 12 MB (≤ 100 MB, CC-01).
- **PC (pendiente, G3):**
  - `cat /sys/kernel/security/lsm` incluye `landlock` y `uname -r` da 6.2 o más;
  - `findmnt` no muestra `/home` montado dos veces (R-97);
  - comparar `sha256sum ~/.config/dayana/config.toml` antes y después de aprobar un `tar -xf` de un archivo en `~`: tiene que salir igual;
  - `touch ~/x` falla con la nota de permisos, y Dayana se recupera usando una subcarpeta;
  - `git clone` en una subcarpeta de `~`, `cargo build` y `cp` siguen funcionando;
  - el `sudo` con su ventana sigue funcionando (sin barrera a propósito).
