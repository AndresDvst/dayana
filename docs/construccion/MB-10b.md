# MB-10b · Cuentas por D-Bus y estado de `gh`/`glab` (mejora de PC, carril 1)

**Fecha:** 2026-11-16 · **Fase:** mejora de PC, carril 1 (sesión `ef`) · **Plan:** `docs/planes/mejoras-pc-plan.md` (ficha MB-10b) · **Decisiones:** ADR-44 y las 10 decisiones del orquestador en `docs/planes/exploraciones/MB-10b.md` · **Requisitos:** RF-06.7, RF-08.10 y RF-05 · **Depende de:** MB-10a.

**Estado:** rama `mb-10b`, worktree `.worktrees/MB-10b`. Commits: `54ffe0b` (RED), `201267c` (merge de `main` con MB-04), `8a9df7c` (GREEN, con mensaje `wip`) y `bceced2` (arreglos de la G2). G1 y G2 pasados; G1 ×3 pendiente al fusionar en `main`; G3 pendiente en el PC, junto con MB-11.

## Qué se construyó y por qué

MB-10a dejó la cuenta de Google en el demonio. Esta unidad expone esa cuenta a la ventana por D-Bus, para conectar, reconectar, desconectar y ver el estado, sin que la ventana vea nunca el token. También muestra el estado de `gh` y `glab`. Es la cola de `dbus.rs` que necesita MB-11 y MB-16.

- **Cuatro métodos, solo para `Window`:** `StartGoogleLogin(s) → s` (URL de consentimiento), `FinishGoogleLogin()`, `DisconnectGoogle() → b` y `AccountStatus() → a(ssxas)`. En `policy/caller.rs` cada uno tiene su brazo en `allowed()`, sin `_ =>`.
- **Ranura de login** (`dbus/accounts.rs`): `Idle` → `Prepared` (guarda el instante de `Start`) → `Finishing`. Un guard `BackToIdle` (con `#[must_use]`) devuelve la ranura a `Idle` si el futuro de `Finish` se suelta. Un segundo `Start` da `LimitsExceeded`.
- **`busy_for_reload()`:** `ReloadConfig` da `LimitsExceeded` durante Meet, durante el estado ocupado y durante un login. MB-08b añadirá la descarga de voces a este mismo método.
- **`accounts.rs`:** `AccountState` (enum con `as_str`), `google_row` (`connected`, `disconnected`, `expired`, `partial`), `forge_row` (`connected`, `disconnected`, `missing_tool`, `unknown`) y el cruce de `concedidos` con `GoogleApp::scope`.
- **`google.rs`:** `GoogleApp::ALL`, `key` y `from_key`. Una sola lista de apps, para que MC-02 no tenga que repetirla.
- **`alerts/pipelines.rs`:** `minimal_env` se extrae de `PipelineMonitor::new`, que la sigue llamando igual.
- **`main.rs`:** `calendar_client` se construye antes de `Service::new` y se enlaza con `with_google(...)`, como Meet. Así `AccountStatus` y `DisconnectGoogle` ven la misma cuenta que Calendar.
- **`calendar_login::finish`:** devuelve los permisos concedidos. La CLI no cambia.

## Archivos

- Nuevos: `crates/dayana/src/accounts.rs`, `crates/dayana/src/dbus/accounts.rs`, `crates/dayana/src/dbus_mpc_tests.rs` y `crates/dayana/tests/accounts.rs`.
- Cambiados: `crates/dayana/src/dbus.rs` (cuatro métodos, `with_google`, `busy_for_reload`, `FreshLogin`), `policy/caller.rs` (un brazo por método y su tabla de pruebas), `google.rs`, `calendar.rs` (`auth()`), `calendar_login.rs`, `alerts/pipelines.rs`, `alerts/mod.rs`, `exec.rs` (comentario de `CmdSpec`), `lib.rs`, `main.rs` y `tests/security_callers.rs`.
- Sin cambios: `dayana-common/src/dbus_api.rs`.

## Decisiones y desvíos

- **Las 10 decisiones del orquestador se aplican**, con estos matices:
  1. **`gh`/`glab` (C-6):** código 0 → `connected`. Si la salida dice «not logged in» o «No token» → `disconnected`. Cualquier otro caso, incluido el plazo de 5 s o una señal → `unknown`. Sin el binario en `SYSTEM_PATH` → `missing_tool`. Sin red, `gh` sale con 1 y sin esas frases, así que da `unknown`.
  2. **`Prepared` huérfano:** pasado el plazo de 5 min, `Start` y `ReloadConfig` lo tratan como libre. El puerto se cierra con la siguiente llamada, no antes.
  3. **Revocar:** primero con el *refresh token* de disco (`Secrets::load` → `GoogleAuth` nuevo → `revoke()`), y además con el compartido, para apagar el monitor de Calendar. Después `remove_google` siempre. Si ese borrado falla, la ventana recibe `Failed`.
  4. **`expired` tras reconectar:** `Finish` que sale bien marca `FreshLogin`. `expired` solo si el compartido está revocado y no hay login nuevo. `Disconnect` lo limpia.
  5. **`from_key`:** nace en `google.rs` con solo `calendar`. Un nombre desconocido da `InvalidArgs`.
  6. **`AccountStatus`:** lee `Secrets::load` en cada llamada, no el snapshot de arranque. `concedidos` son los `granted()` cruzados con `GoogleApp::scope`.
  7. **Cable:** `a(ssxas)`, como en el plan. ADR-44 ya lo dice así.
  8. **Orden:** `policy/caller.rs` con un brazo por método. MB-08b va después, en `dbus.rs`.
  9. **`minimal_env`:** se extrae después de que MB-04 entrara en `main` (merge `201267c`).
  10. **`busy_for_reload()`:** un único método privado en `dbus.rs`.
- **Desvíos (cambios de la G2, no del plan):**
  - `Disconnect` durante un login o un reinicio da `LimitsExceeded`.
  - `Disconnect` limpia el login nuevo.
  - Las dos revocaciones van con `tokio::join!`.
  - `AccountStatus` tiene una sola consulta a la vez (un `Mutex`).
  - Los errores de la ventana son textos propios, sin «--google-login» ni secretos. El detalle va a `warn!`.
  - `accounts::Forge` reutiliza `dayana_common::config::Forge`.
- **`dbus_mpc_tests.rs`** no existía en el plan de la exploración. Se crea, con el patrón de `dbus_f5_tests.rs`.

## Pruebas y verificación

- **RED (`54ffe0b`):** pruebas primero. Después se cambió `let _ = read_to_end` por un `if let Err` con `eprintln!`, y el `join` del navegador pasó a `spawn_blocking`, porque bloqueaba el único hilo del runtime.
- **G1 tras GREEN (`8a9df7c`):** 3 444 pruebas, 0 fallos.
- **G1 tras los arreglos de la G2 (`bceced2`):** `cargo test --workspace`, 3 461 pruebas, 0 fallos. `cargo clippy --all-targets --all-features -- -D warnings` ✅. `cargo deny check` ✅. `grep -rn "allow(unsafe_code)" crates` da solo las tres excepciones conocidas. `expose()` sin sitios nuevos. El resumen de G1 no incluye `cargo fmt --all -- --check`: se comprueba al fusionar.
- **Pendiente al fusionar:** G1 ×3 en `main`.
- **Cómo son las pruebas:** plazo de la ranura con reloj pausado; `gh`/`glab` con un `FakeRunner`; Google con un servidor simulado; sin red real. El `GH_TOKEN` se prueba con un `lookup` inyectado, sin `set_var`.

## Hallazgos de la revisión y cómo se resolvieron

G2 con 5 revisores: `security-reviewer` (**APTO**, 3 MEDIO y 3 BAJO), `rust-reviewer` (aprobado con cambios, sin ALTO), `silent-failure-hunter` (1 ALTO y 4 MEDIO), `pr-test-analyzer` (1 ALTO y 5 MEDIO) y `type-design-analyzer` (sin ALTO). **0 CRÍTICO.**

1. **ALTO (SF y PT, el mismo):** tras conectar sin el permiso de Calendar, la fila salía `connected` y Calendar fallaba después con un 403 sin explicación. Arreglo: `FreshLogin` guarda los permisos del login nuevo, y `google_row` ignora lo concedido del token viejo. Pruebas nuevas en `tests/accounts.rs` y `dbus_mpc_tests.rs`. **Re-revisión de SF y PT: cerrado.** Las mutaciones revisadas mueren.
2. **MEDIO (SEC, R, SF):** `Disconnect` durante un login cruzaba la ranura. El borrado iba primero y `Finish` restauraba la cuenta. Arreglo: `LimitsExceeded` si hay login o reinicio.
3. **MEDIO (SF, R):** `Disconnect` dejaba vivo el login nuevo. Arreglo: se limpia `FreshLogin`.
4. **MEDIO (SF, R):** dos revocaciones en serie podían sumar 50 s, por encima del plazo de D-Bus. Arreglo: `tokio::join!`.
5. **MEDIO (SF):** `AccountStatus` apilaba procesos `gh` y `glab`. Arreglo: una consulta a la vez.
6. **MEDIO (SF, R):** los errores de login hablaban de la terminal («vuelve a ejecutar `dayana --google-login`»). Arreglo: textos propios para la ventana.
7. **MEDIO (TD):** los estados eran cadenas sueltas. Arreglo: `AccountState`.
8. **MEDIO (TD):** `accounts::Forge` duplicaba `config::Forge`. Arreglo: se reutiliza el de `config`.
9. **MEDIO (TD):** la lista de apps estaba en cuatro sitios. Arreglo: `GoogleApp::ALL`, `key` y `from_key`.
10. **MEDIO (R, SEC):** en `allowed()` y en el oráculo de la prueba, los cuatro métodos iban en un solo brazo. Arreglo: un brazo por método, en ambos sitios.
11. **PT M1–M6:** pruebas de la ranura (cierre tras `Finishing`, `Prepared` caducado), de una llamada denegada sin efecto, de un `Finish` fallido sin secretos en el error, de `Disconnect` sin token, `forge_row` con el entorno comprobado, y de `AccountStatus` sin archivo o con permisos 644.
12. **BAJO arreglados (verificados):** se borran `NOT_YET` y `real_error_text`, que eran restos del RED. El comentario de `exec.rs` ya no dice que solo lo usan el binario y las pruebas. `BackToIdle` lleva `#[must_use]`.

**Re-revisión (solo CRÍTICO y ALTO):** no quedan abiertos. SF encontró un MEDIO nuevo, aceptado (ver «Atajos»).

## Atajos (`shortcut:`) y pendientes

- **Texto de «sin sesión» de `gh` y `glab` (C-6):** `NO_SESSION` busca «not logged in» y «No token». Es una suposición, sobre todo para `glab`. Se confirma en la G3, con y sin red. Si el texto cambia, se ajusta.
- **`Prepared` huérfano:** si la ventana muere tras `Start`, el puerto y el secreto quedan en memoria hasta la siguiente llamada a `Start`, `ReloadConfig` o `Finish`. Mejorar con un `sleep(WAIT)` que lo suelte.
- **`expired` tras un login nuevo:** el token nuevo no se vigila hasta `ReloadConfig`. La ventana recarga justo después.
- **`FreshLogin` (MEDIO de SF en la re-revisión):** si la ventana se va entre guardar el token y terminar, la fila puede mostrar los permisos del token anterior. Ventana mínima; la ventana recarga.
- **Carrera Start/ReloadConfig:** entre comprobar `reloading` y poner `Prepared` no hay atomicidad. Solo puede perder un login en curso; nunca bloquea nada.
- **E/S síncrona dentro de `async`:** `prepare`, `Secrets::load` y `remove_google` leen o escriben archivos pequeños. Pasar a `spawn_blocking` si el JSON de cliente viene de un montaje lento.
- **Pasa a MB-11:** la ventana usa los cuatro métodos y pinta los textos por estado.
- **Sin cerrar (BAJO de la re-revisión):** falta una prueba de que `FinishGoogleLogin` cancelado por `sender_gone` no guarda `FreshLogin`. El código es correcto.

## Cómo comprobarlo a mano

- **VPS:** llamar a cualquiera de los cuatro métodos con `busctl` desde la terminal debe dar `Access denied`.
- **PC (con MB-11):**
  - conectar, reconectar y desconectar desde Ajustes;
  - tras desconectar, Dayana debe desaparecer de «Apps con acceso» en la cuenta de Google;
  - `gh auth status` y `glab auth status`, con y sin red, deben coincidir con la fila de cada forja (`connected`, `disconnected` o `unknown`).
