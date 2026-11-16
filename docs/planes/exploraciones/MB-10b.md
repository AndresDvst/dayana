# Exploración de MB-10b (C-11, con C-6)

> `code-explorer`, 2026-11-16, sobre `main` 66ebcba.

## Exploración: MB-10b (cuentas por D-Bus y estado de `gh`/`glab`)

Solo leí código. No tengo Bash en este encargo, así que no pude ejecutar nada ni mirar `git diff` de las ramas ajenas.

Dos cosas cambian el diseño del encargo, y van antes de lo demás:

1. **`serve` construye `Calendar` y `GoogleAuth` después de `Service::new`** (`main.rs:352`, con `Service::new` en `:310`). `Service` ya se movió a `serve_at`, así que no puede alcanzar el `Arc<GoogleAuth>`. Hay que subir `calendar_client` antes de `Service::new`. Sus entradas (`loaded`, `alerts`) existen desde `:271`. Después se enlaza con un builder `with_google(...)`, como `with_meet` (`dbus.rs:569`).
2. **C-6 no se puede cerrar leyendo código.** `gh` y `glab` son binarios externos. Mi conocimiento de `gh 2.46` es que `gh auth status` sale con 1 tanto «no hay sesión» como «no pude validar el token» (sin red). Si es así, el plan «0 = connected, 1 = disconnected» daría `disconnected` falso sin red. Ver «Dudas».

### 1. Patrón de un método D-Bus nuevo

- **Declaración.** Es un `async fn` dentro de `#[zbus::interface] impl Service` (`dbus.rs:127`). Los parámetros extra son `#[zbus(header)] hdr: Header<'_>` y `#[zbus(connection)] conn: &zbus::Connection`. Devuelve `fdo::Result<T>`. La primera línea del cuerpo es `self.check_caller(Method::X, &hdr, conn).await?;`. Modelo a copiar: `reload_config`, `dbus.rs:391-420`.
- **Tabla de quién llama.** `policy/caller.rs` tiene tres piezas:
  - El `enum Method` (`:390-411`): añadir `StartGoogleLogin`, `FinishGoogleLogin`, `DisconnectGoogle`, `AccountStatus`.
  - `allowed()` (`:463-507`), exhaustivo y sin `_ =>`. Copiar el bloque de `ReloadConfig` (`:491-495`): `(Method::A | Method::B | …, CallerClass::Window) => true` y `(…, Island | Terminal | SudoWindow(_)) => false`.
  - Actualizar el comentario de la tabla (`:457-461`).
- **Pruebas de la tabla.** Cuatro sitios, y el compilador obliga a todos por los `match` sin `_ =>`:
  - `fn expected` y los dos arrays de `Method` en `caller.rs` (`:1241-1282`, `:1286-1298`, `:1330-1340`).
  - En `tests/security_callers.rs`: `METHODS: [Method; 11]` (`:32`, pasa a 15) y el `match` de `terminal_can_only_send_text_and_cancel` (`:60-71`).
  - Una prueba nueva por método, copiando `reload_config_is_only_for_the_window` (`:528-551`).
- **Errores.**
  - `AccessDenied` sale solo de `check_caller` (`dbus.rs:642-704`, vía `denied_to_dbus`). No se fabrica a mano.
  - `LimitsExceeded` se hace así: `Err(fdo::Error::LimitsExceeded("…".into()))` (`:140`, `:407`, `:431`).
  - `InvalidArgs` es el de `validate_reload_files` (`:524`). Es el que toca para un nombre de app desconocido.
- **Cancelar si el llamador se va.** El patrón de `SendText` (`:172-182`) es un `tokio::select!` con `biased;`: una rama espera el trabajo y la otra es `self.sender_gone(&hdr, conn)`. En la rama de abandono se cancela y se devuelve `fdo::Error::Failed("el emisor se desconectó")`.
  - Para `FinishGoogleLogin`, el futuro de `calendar_login::finish(pending, TOKEN_URL, cancel, out)` ya tiene `CancelOnDrop` (`calendar_login.rs:364`, `:480-486`). Si el `select!` suelta ese futuro, la bandera sube y el puerto se libera. No hace falta cancelación extra.
  - En pruebas, `test_gone: Option<CancellationToken>` simula la desaparición (`dbus.rs:119-123`, `:588-593`).
- **Constructor.** `ServiceInit` se construye literal en 7 sitios: `dbus_tests.rs:87`, `dbus_f4_tests.rs:117` y `:623`, `dbus_f5_tests.rs:111` y `:804`, `rf05_e2e_tests.rs:69` y `main.rs:310`. Un campo nuevo ahí los rompería todos. Usar `with_google()` evita tocarlos.

### 2. `ReloadConfig` durante un login

- **Dónde.** En `reload_config`, `dbus.rs:391-420`. La comprobación va junto a la de Meet y el estado ocupado (`:403-408`), antes del `swap` de `reloading` (`:410`). Si es un login, `Err(LimitsExceeded("Dayana está ocupada"))` (el texto de `dbus_f5_tests.rs:1197`).
- **Dónde guardar «hay un login».** No existe nada reutilizable:
  - `CloseSlot` (`dbus/close.rs`) es un hueco de petición y respuesta de `close_app`. No encaja.
  - La cola de Meet es `MeetLink::is_on()`, ligada a su rama.
  - `Voices` tiene su propio `busy: AtomicBool` (`voices.rs:169`, `:274`), pero es de MB-08b.
- **Recomendación.** Una ranura nueva en `Service`, por ejemplo `login: Mutex<LoginSlot>`, con los estados `Idle`, `Prepared(PendingLogin)` y `Finishing`:
  - `PendingLogin` es `Send`: tiene `TcpListener`, `String`s y `ApiKey`. Tiene `Debug` manual que omite secretos.
  - Usar `daemon::lock_recovering` (visto en `dbus.rs:583`).
  - `Start` hace `Idle` → `Prepared`, o `LimitsExceeded` si no es `Idle`.
  - `Finish` hace `take()` y deja `Finishing`. Un guard vuelve a `Idle` al soltarse, incluso cuando se suelta el futuro.
  - `reload_config` mira `!matches!(slot, Idle)`.
- **Con MB-08b.** Esa unidad añade «`ReloadConfig` da `LimitsExceeded` durante una descarga». Mejor un único método privado `fn busy_for_reload(&self) -> bool` que sume ambas condiciones. Así no se pisan las dos ediciones del mismo bloque.
- **Hueco de MB-10a que debe cubrir el guard.** Si `Start` prepara pero la ventana nunca llama a `Finish`, el puerto queda abierto y la ranura en `Prepared`, bloqueando para siempre `Start` y `ReloadConfig`. Hace falta un plazo o un vigilante: `sender_gone` en `Start` ya no sirve, porque `Start` ya respondió. Opciones:
  - Un `tokio::time::sleep(WAIT)` que limpie la ranura.
  - Que el siguiente `Start` reemplace un `Prepared` viejo. Esto es lo más barato, pero el plan dice «un segundo `Start` → `LimitsExceeded`».

  Decisión del orquestador.

### 3. Cómo encajan MB-10a, `GoogleAuth` y `AccountStatus`

- **Start.** `calendar_login::prepare(json: Option<&Path>, &paths.secrets_file, &[GoogleApp]) -> Result<PendingLogin, LoginError>` (`:283`). Ya hace `read_small_file` con tope de 64 KiB y archivo normal (`:336-351`), `NoApps` y la deduplicación. Con `""` se pasa `None`, y usa el cliente guardado (`NoClient` si no hay). `pending.url()` es la URL.
  - La conversión `as apps → GoogleApp` no existe: `GoogleApp` solo tiene `Calendar` y ni `key` ni `from_key` (`google.rs:40-58`). MB-10a dejó `from_key` y `ALL` a MC-02.
  - MB-10b necesita al menos un `match` local de nombre a `GoogleApp` que dé `InvalidArgs`. Es el mismo sitio donde hay que decidir si `from_key` nace ya.
- **Finish.** `finish(pending, TOKEN_URL, cancel, &mut out)` escribe en un `impl Write`. Para D-Bus basta un `Vec<u8>` que se descarta. Hay que mapear `LoginError` a `fdo::Error`:
  - `Cancelled` y `Timeout` a `Failed`.
  - `NoRefreshToken` y similares a `Failed` con el texto ya sin secretos.
- **Disconnect.**
  - `GoogleAuth::revoke() -> bool` (`google.rs:289-313`) ya pone `revoked`, borra `granted` y el token de caché, y hace el POST con el *refresh token*. No borra `secrets.toml`.
  - Después, siempre: `dayana_common::secrets::remove_google(&paths.secrets_file)` (`secrets.rs:295`). Borra `gcal_refresh` y `gcal_since`, y conserva el cliente (§0.2.2). No hay `gcal_since` sin el refresh.
  - Pone el cliente en `gcal_partial = [id, secret, None]`, que `has_partial_google()` no cuenta como fallo.
  - Si el borrado falla (permisos de `secrets.toml` inseguros, porque `rewrite` carga estricto), el error tiene que llegar a la ventana. «Borra pase lo que pase» no cubre un fallo de E/S.
  - La prueba de red caída que pasó a MB-10b: `GoogleAuth::new` con `revoke_url` a un puerto cerrado, `revoke()` da `false`, y `secrets.toml` queda sin `gcal_refresh` ni `gcal_since`. Hay servidor simulado en `google_tests.rs`.
- **El `Arc<GoogleAuth>` hoy.**
  - Solo existe dentro de `Arc<Calendar>`, creado en `calendar_client` (`main.rs:211-233`) y solo si `secrets.google()` es `Some`. Si el trío no está completo, no hay `GoogleAuth`.
  - `Calendar` tiene el auth privado. Habrá que ver si `Calendar` expone un `auth()`. Si no, es mejor que `calendar_client` devuelva el par `(Arc<GoogleAuth>, Arc<Calendar>)`.
- **Duda de diseño de `Disconnect`.** Los *refresh tokens* están en `GoogleAuth.creds` (privado) y en disco.
  - Si el usuario hizo `Finish` y aún no `ReloadConfig`, el auth del demonio es el viejo o `None`, y el disco tiene el nuevo.
  - Para revocar lo correcto: leer `Secrets::load(&paths.secrets_file)`, tomar `.google()`, construir un `GoogleAuth::google(creds)` fresco y llamar a `revoke()`.
  - Además, llamar a `revoke()` del compartido (si existe) para apagar el monitor de Calendar. Ese POST sobra pero es inocuo (`invalid_token` cuenta como `true`).
- **`AccountStatus` → `a(ssxas)`** (§0.2.1 del plan, que cambia el `a(ssx)` de ADR-44). Fuente de cada estado:
  - **Leer `Secrets::load(&paths.secrets_file)` en cada llamada**, no el snapshot de `Loaded`: tras `Finish` el snapshot está desfasado hasta el re-exec.
  - `connected`: `secrets.google().is_some()`.
  - `partial`: `secrets.has_partial_google()` (`secrets.rs:201`). El plan lo define además como «falta un permiso de una app encendida». Eso hay que cruzarlo con `GoogleAuth::granted()` (`google.rs:174`) y `GoogleApp::scope()`, y es lo que pide SEC B2.
  - `expired`: `GoogleAuth::is_revoked()` (`:167`). Hay un riesgo: si el usuario ya reconectó (disco con token nuevo) pero aún no recargó, el auth viejo sigue `revoked` y diría `expired` con datos nuevos en disco.
  - `disconnected`: ninguno de los anteriores. Incluye el cliente guardado sin refresh.
  - `desde`: `secrets.gcal_since()` (`secrets.rs:195`) como `i64`, con 0 si no hay. El `x` del cable es `i64`.
  - `concedidos`: los `granted()` filtrados contra `GoogleApp::scope` de las apps conocidas. Es el cruce de SEC B2: no publicar *scopes* arbitrarios de Google por D-Bus.

### 4. `gh` y `glab auth status`

- **Reutilizable.** La mayor parte de lo que se necesita está en `alerts/pipelines.rs` pero encapsulado:
  - `CommandRunner` (`exec.rs:159`) es `async fn run(CmdSpec, &CancellationToken) -> CmdOutput`. Es `#[doc(hidden)]`, el doble de prueba está en `tests/common`, y el real es `RealRunner` (`:173`). Lo que dice el comentario (`:110-112`): fuera de `exec` y `tools::*` se usa «solo el binario y las pruebas».
  - **El entorno mínimo** se construye dentro de `PipelineMonitor::new` (`pipelines.rs:229-240`): `HOME`, `PATH = SYSTEM_PATH.join(":")`, `LANG`/`XDG_RUNTIME_DIR`/`DBUS_SESSION_BUS_ADDRESS` si existen, y `GH_PROMPT_DISABLED`, `GH_NO_UPDATE_NOTIFIER`, `NO_COLOR` = `1`. No es una función suelta. Para reutilizarlo sin duplicar hay que extraerlo (p. ej. `pub fn minimal_env(home, lookup) -> Vec<(String, String)>`) y que `PipelineMonitor::new` lo llame. Eso toca `alerts/pipelines.rs`, que MB-04 de c4 también modifica.
  - `CmdSpec` (`:115`): `argv`, `arg0: None`, `pipe: vec![]`, `env: CmdEnv::Clean(...)`, `workdir: home`, `timeout: Duration::from_secs(5)`, `mode: CmdMode::CaptureUpTo(n)`. `CaptureUpTo` captura; con ese modo no se usa `Detached`.
- **`missing_tool`.** No hay variante con ese nombre en el código (solo aparece en docs). La detección existente es `find_in_dirs(program, &dirs)` (`policy/blacklist/mod.rs:580`) con `SYSTEM_PATH` (`:45`), que devuelve `Vec<PathBuf>` vacío si no está. Usarla antes de lanzar. Hay un caso aparte: `launch_error` con «no encontrado» también puede salir de `spawn` (`exec.rs:487-489`), pero ese camino es una carrera, no el normal.
- **Plazo.** `timed_out` (`CmdOutput`) a `unknown`. Orden de lectura de `CmdOutput` (`exec.rs:129-131`): `launch_error` > `left_running` > `cancelled` > `timed_out` > `signal` > `exit_code`. El `poll_failure` de `pipelines.rs:351-373` ya tiene esa cadena y se puede copiar adaptada.
- **C-6, la duda real.**
  - Las salidas posibles que conozco de `gh 2.46`: 0 si todas las cuentas son válidas, 1 si no hay sesión o si falla la validación del token.
  - Sin red, `gh auth status` intenta validar contra la API y falla con 1, igual que sin sesión.
  - Para `glab` creo que pasa lo mismo.
  - No lo puedo comprobar leyendo el repo. La regla del plan es `unknown` si es ambiguo. Propongo: `0` a `connected`; cualquier otro código a `unknown`, salvo que se quiera distinguir por el texto (frágil).
  - Alternativa sin red: comprobar si existe `~/.config/gh/hosts.yml` o el de `glab`. Eso lee ficheros con el token en claro, lo cual es peor.
  - Pruebas: los códigos 0 y 1 con el runner falso.
  - El doble de `CommandRunner` ya registra el `argv`. G3 en la VPS o en el PC de verdad: `gh auth status` con y sin cable, para confirmar.

### 5. Pruebas

- **`tests/security_callers.rs`.** Es la matriz de quién llama (`allowed` + `check_sender`) contra la tabla. Añadir los 4 métodos a `METHODS`, a `terminal_can_only_send_text_and_cancel` y una prueba por método, copiando `reload_config_is_only_for_the_window`.
- **`dbus_mpc_tests.rs` no existe.** El plan (§0.2.4) lo nombra, pero hoy los archivos son `dbus_tests.rs`, `dbus_f4_tests.rs`, `dbus_f5_tests.rs` y `rf05_e2e_tests.rs`, enlazados desde `dbus.rs:1399-1415` con `#[path]`.
  - Hay que crearlo y añadir otra línea `#[path = "dbus_mpc_tests.rs"] mod mpc_tests;`.
  - Patrón: `dbus_f5_tests.rs`. El `rig(caller, router)` (`:101-132`) construye el `Service` con `ServiceInit` y fija `service.test_caller = Some(caller)`. `connect()` (`:138`) levanta un par de sockets sin bus con `Pipe`. Los clientes llaman con `call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Método", &args)`.
  - Las comprobaciones de errores están en `denied()` (`:213`) y `limits_exceeded()` (`:1242`).
  - `ReloadConfig` durante Meet: `dbus_f5_tests.rs:1186-1203`, modelo para el de login.
- **Doble de Google.** El servidor simulado de MB-10a está en `google_tests.rs` y `calendar_login_tests.rs`. Hay un `*_url` inyectable (`token_url`, `revoke_url` en `GoogleAuth::new`).
  - Para `Finish` por D-Bus, `finish` recibe `token_url` como argumento. El método real usa `TOKEN_URL`, y las pruebas necesitan una vía para cambiarlo, p. ej. un campo en el enlace de Google del `Service`.
- **`CommandRunner` falso.** Está en `crates/dayana/tests/common` (según el comentario de `exec.rs:157`). No lo abrí. Para `AccountStatus` hará falta un runner genérico, porque el `Service` tendría que ser genérico en `R` o guardar un `Box<dyn …>`. `CommandRunner` usa `impl Future` en el trait, así que no es objeto seguro. Lo más simple: un `async fn` libre `forge_status(runner: &impl CommandRunner, …)` que se prueba suelta, y el `Service` real llama con `RealRunner`.

### 6. Choques con unidades abiertas

Fusionadas ya en `main`: MB-10a y MB-08a (`voices.rs` existe, pero no hay nada de voces en `dbus.rs`).

| Unidad | Qué toca que pisa a MB-10b | Riesgo |
|---|---|---|
| **MB-04 (c4, rama `mb-04`)** | `main.rs`: en su worktree `calendar_client` está en `:207` y `Service::new` en `:306`; añade `apps_off`/`sources` y `battery_branch_if`. `alerts/pipelines.rs`: MB-10b extraería `minimal_env`. | Alto en `main.rs`. Hay que fusionar MB-04 antes y rebasar. El plan ya ordena MB-10b tras MB-04 y MB-08. |
| **MB-08b (aa)** | `dbus.rs`, `policy/caller.rs`, `dbus_api.rs`, `main.rs`, `daemon.rs` (`may_reload`). Espera a MB-07. | Medio, y el plan la pone antes que MB-10b. El conflicto está en los mismos `match` de `Method` y `allowed()`, y en `reload_config`. |
| **M7a / M7b (aa)** | `turn.rs`, `db.rs`, `voice/*`. Los worktrees contienen copias de `dbus.rs` y `caller.rs`, pero no sé si las modificaron. | Bajo según el plan. Confirmar con `git diff main...m7a -- crates/dayana/src/dbus.rs crates/dayana/src/policy/caller.rs`. |
| **MB-02b (ef)** | `tools/fs.rs`, `exec/CmdSpec`. | Bajo, pero si añade campos a `CmdSpec` (barrera bwrap/Landlock), el `CmdSpec` de `forge_status` hay que completarlo. |
| **MB-05, MB-11** | MB-11 consume los 4 métodos desde `window/dbus.rs`. `dayana-ui/examples/fake_daemon.rs` tiene 14 menciones de métodos. | Fuera del alcance de MB-10b. |

**Archivos que tocaría MB-10b**
- `crates/dayana/src/dbus.rs`: 4 métodos, `Service::with_google()`, `reload_config` y `busy_for_reload`. Más una línea `#[path]` para el módulo de pruebas nuevo.
- `crates/dayana/src/policy/caller.rs`: `Method`, `allowed()` y las tres tablas de pruebas.
- `crates/dayana-common/src/dbus_api.rs`: solo si hay constantes de estado (`connected`, etc.).
- `crates/dayana/src/main.rs`: subir `calendar_client` antes de `Service::new` y `.with_google(...)`.
- `crates/dayana/src/daemon.rs`: no hace falta si el chequeo de `ReloadConfig` queda en `dbus.rs`. Si el plan lo exige, `may_reload`.
- Nuevo módulo para `forge_status` y el estado de cuentas (`crates/dayana/src/accounts.rs`) y `lib.rs`.
- `crates/dayana/src/alerts/pipelines.rs`: extraer `minimal_env`.
- Pruebas: `crates/dayana/tests/security_callers.rs`, `dbus_mpc_tests.rs` (nuevo) y, quizá, algo en `google_tests.rs`.
- Posible `calendar.rs`, si hay que exponer el `Arc<GoogleAuth>`.
- `GoogleApp`: `key`/`from_key`, o un `match` local.

### Dudas abiertas para el orquestador

1. **C-6 no resuelto por lectura.** Hay que decidir `0 → connected`, resto `→ unknown` (mi recomendación) o aceptar `1 → disconnected` del plan sabiendo que sin red da falso. Pedirlo a G3 con `gh auth status` sin cable.
2. **Plazo del `Prepared` huérfano.** Si la ventana llama a `Start` y nunca a `Finish`, la ranura y el puerto quedan tomados (sección 2).
3. **Revocar con el refresh token de disco o el del demonio.** Mi propuesta es el de disco, con un `GoogleAuth` fresco.
4. **`expired` con disco ya reconectado y demonio sin recargar.** Puede dar un `expired` falso (sección 3).
5. **`Start` de `apps` desconocidas.** Si `from_key` no entra en MB-10b, el `match` local vive en `dbus.rs` o `accounts.rs`, y MC-02 lo reemplaza luego.
6. **El tipo del cable.** El plan fusionó `a(ssxas)`, pero ADR-44 sigue diciendo `a(ssx)`. Conviene alinear el ADR.

No verifiqué: el contenido de `tests/common` (doble de `CommandRunner`), `Calendar` por dentro (si expone el auth), ni si M7a/M7b tocan `dbus.rs` o `caller.rs`.

---

## Decisiones del orquestador (2026-11-16)
1. **C-6 (`gh`/`glab auth status`):** salida 0 → `connected`. Distinto de 0: `disconnected` solo si la salida dice que no hay sesión (`not logged in` en `gh`; el equivalente de `glab`); cualquier otro caso → `unknown` (sin red sale 1 igual). Plazo → `unknown`; sin el binario en `SYSTEM_PATH` (`find_in_dirs`) → `missing_tool`. Se confirma en la G3 con y sin red. `shortcut:` por leer el texto.
2. **`Prepared` huérfano:** la ranura guarda el `Instant` de `Start`. Pasado el plazo de `finish` (5 min), `Start` y `ReloadConfig` la tratan como libre y la sueltan (se cierra el puerto). Dentro del plazo, un segundo `Start` → `LimitsExceeded` (como dice el plan).
3. **Revocar:** con el *refresh token* de **disco** (`Secrets::load` → `google()` → `GoogleAuth` nuevo → `revoke()`), y además `revoke()` del compartido si existe, para apagar el monitor de Calendar. Después `remove_google` siempre; si ese borrado falla, el error llega a la ventana (`Failed`), no se traga.
4. **`expired` falso tras reconectar sin recargar:** el `Service` guarda una bandera «login nuevo hecho» que pone `Finish` al salir bien; `expired` = compartido revocado **y** sin login nuevo.
5. **Apps de `StartGoogleLogin`:** `GoogleApp::from_key(&str) -> Option<GoogleApp>` nace en `google.rs` en MB-10b (solo `"calendar"`); un nombre desconocido → `InvalidArgs`. `GoogleApp::ALL` sigue para MC-02.
6. **`AccountStatus` lee `Secrets::load` en cada llamada** (no el `Loaded` del arranque). `concedidos` = `granted()` cruzado con `GoogleApp::scope` de las apps conocidas (SEC B2 de MB-10a); nunca *scopes* sin filtrar.
7. **Cable:** `a(ssxas)` del plan §0.2.1; ADR-44 corregido.
8. **Orden:** MB-10b va antes que MB-08b en `dbus.rs` (acordado con aa); `policy/caller.rs` con un brazo por método y los 4 nuevos en un bloque al final. **Choque alto con MB-04 (c4) en `main.rs`:** las pruebas RED pueden empezar ya (no tocan `main.rs`); el GREEN trae `main` cuando MB-04 esté fusionada.
9. **`minimal_env`:** se extrae de `PipelineMonitor::new` a una función en `alerts/pipelines.rs` **después** de que MB-04 esté en `main` (también toca ese archivo).
10. **`ReloadConfig` ocupado:** un método privado `busy_for_reload()` en `dbus.rs` que hoy suma Meet, el estado ocupado y el login; MB-08b le añadirá la descarga.
