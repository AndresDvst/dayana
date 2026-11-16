## Exploración: MB-10a, cuenta de Google en el demonio

Solo pude leer con Read, Grep y Glob, porque no tengo Bash. No he ejecutado `git worktree list` ni `git diff --stat`. El punto 7 es una inferencia por estructura de archivos. Todas las rutas son relativas a `/home/<usuario>/Documentos/Proyecto Dayana/.worktrees/MB-10a/crates/`.

### 1. `dayana/src/calendar.rs`

**Autenticación, que pasa a `GoogleAuth`:**
- Constantes de transporte: `TOKEN_URL` (:27), `RENEW_BEFORE` (:32), `MAX_TOKEN_LIFE` (:34) y `MAX_TOKEN_BODY` (:38).
- Campos de `Calendar`: `http`, `token_url`, `creds`, `token: Mutex<Option<(ApiKey, Instant)>>` y `revoked: AtomicBool` (:134-143). `api_base`, `zone` y el `FIELDS` de eventos se quedan en `Calendar`.
- `access_token()` (:189-227):
  - mira `revoked` antes y después del candado;
  - hace la caché con renovación 60 s antes;
  - pide el token con `refresh_token`;
  - ante `invalid_grant` pone `revoked` y devuelve `Revoked`.
- Reintento tras un 401 (:251-273):
  - está dentro de `events()`: vacía la caché y reintenta una vez;
  - hay que sacarlo a un método de `GoogleAuth`, por ejemplo `get_authed(url)`, para que Gmail y Drive lo reutilicen. Esa decisión es de MB-10a.
- `api_reason` (:290), `post_token` (:313-352), `google_code` y `short_code` (:355-366), `read_capped` (:369) y `network` (:384).
- `TokenReply` (:305-309) está `pub(crate)` y lleva `access_token`, `expires_in` y `refresh_token`. Falta añadirle `scope`.
- `CalendarError` (:55-71) pasa a `GoogleError`, con las variantes `Revoked`, `Google(String)`, `Status{code,reason}`, `Network(&'static str)` e `Invalid`. `is_transient()` está en :83. Los textos de `Revoked` (:57) y `CALENDAR_RECONNECT` (:49) nombran `dayana --calendar-login`.
- El 403 por falta de permiso hoy sale como `Status{403, reason}`. El texto fijo es nuevo.

**Calendar puro, que se queda:**
- `Event`, `When`, `Reply`.
- `Calendar::events()` sin el bucle de 401.
- `parse_events`, `clean_title`, `format_events`, `should_alert`, `ALERT_AHEAD`.
- `zone_from_link` y `API_BASE`.

**Quién usa los tipos públicos:**

| Archivo | Uso |
|---|---|
| `dayana/src/main.rs:17,207-225,344,442,551-559` | `Calendar::google(creds, zone)` en `calendar_client`; `Arc<Calendar>` hacia `build_executor` y `CalendarMonitor` |
| `dayana/src/exec.rs:30,977,1011` | `Calendar`, `CalendarError`, `format_events`; `CALENDAR_RECONNECT` se reexporta en :977 y se usa en `Err(CalendarError::Revoked)` |
| `dayana/src/alerts/calendar.rs:12,28,46,106,117` | `CalendarMonitor` guarda `Arc<Calendar>`. Usa `events()`, `CalendarError::Invalid` y `CalendarError::Revoked` |
| `dayana/src/calendar_login.rs:24,98,106-109` | `CalendarError`, `google_code`, `post_token`; `LoginError::Token(#[from] CalendarError)` y `exchange_error` |
| `dayana/tests/calendar.rs`, `calendar_tests.rs`, `calendar_login_tests.rs:457` | pruebas |

### 2. `dayana/src/calendar_login.rs`

- **`run`** (:219-324) hace todo de una vez:
  - comprueba root con `check_uid`;
  - lee el JSON con `read_small_file` (tope de 64 KiB) y llama a `parse_client_json`;
  - hace `ensure_private_dir` y `Secrets::load` previos (:241-248), para no gastar el consentimiento;
  - genera `state` y `verifier` con `urandom()`, que lee `/dev/urandom`;
  - abre el puerto con `listen()`: `TcpListener::bind((Ipv4Addr::LOCALHOST,0))` (:332);
  - imprime la URL;
  - espera la redirección con `accept_one` (:360), que usa `poll` con el plazo restante (hoy no hay `poll` de 1 s ni bandera);
  - canjea el código con `post_token` y guarda con `save_google`.
- **`shortcut:` a cerrar** (:262): "espera bloqueando el hilo". Hay que pasar `finish` a `spawn_blocking`, con `poll` de 1 s y una bandera `AtomicBool`.
- **`LoginError`** (:74-103): `Root`, `ReadJson`, `ClientJson`, `Secrets(SaveKeyError)`, `Io`, `Timeout`, `ExchangeTimeout` (:94, de M12), `Redirect`, `Token(CalendarError)` y `NoRefreshToken`. Los textos citan `dayana --calendar-login` en :75, :88, :92 y :100, y hay que cambiarlos. `exchange_error` (:106) convierte `Network(MSG_TIMEOUT)` en `ExchangeTimeout`.
- **Scope:** una sola constante, `SCOPE = calendar.events.readonly` (:31). `auth_url(client_id, port, state, challenge)` (:155-170) añade `access_type=offline`, `prompt=consent`, PKCE S256 y `state`. No hay `include_granted_scopes`. Con `apps` el scope pasa a ser la lista unida con espacios de los permisos de cada `GoogleApp`.
- **`parse_redirect`** (:178) comprueba `state`, rechaza parámetros repetidos y filtra `error` con `google_code`.
- **Guardado:** `save_google(secrets_path, GoogleCreds{client_id,secret,refresh})` en :305. Hay que añadir `gcal_since`.
- **El cliente HTTP** del canje usa `http_client(..., !cfg!(test))` (:292). Las pruebas hablan en claro.
- **Nueva forma:** `prepare` hace lo previo al puerto (:225-260) y devuelve `PendingLogin`, con listener, `state`, `verifier`, `client_id`, `secret` y `port`. `finish` es :263-324. Si no hay JSON, `prepare` toma el cliente de `Secrets::google()`. Ese método exige el trío completo, así que tras desconectar (que deja solo el cliente) no sirve. Hace falta un acceso al cliente solo.

### 3. `dayana-common/src/secrets.rs`

- `GCAL_NAMES: [&str;3]` (:72) y `GoogleCreds{client_id,secret,refresh}` (:76).
- `Secrets` guarda `google: Option<GoogleCreds>` y `gcal_partial: [Option<ApiKey>;3]` (:83-90).
- `load` (:94-163) reconoce `gcal_*` y valida con `is_valid_key`. Una clave desconocida da `UnknownKey`, y su lista de nombres válidos sale de `GCAL_NAMES` (:134). `gcal_since` tendría que ser un nombre válido sin ser clave. Un trío incompleto va a `gcal_partial` (:160), y `has_partial_google` (:176) hace que el demonio avise (`daemon.rs:608`).
- Hoy tras desconectar quedaría el cliente solo, y `load` lo pone en `gcal_partial`. Entonces `has_partial_google` avisa "Faltan claves de Google Calendar". Hay que decidir el tratamiento de "solo cliente, sin refresh", que ahora es "desconectada" y no "parcial".
- `keys()` (:166) encadena `gcal()` (:187), que son las tres `gcal_*`. Es lo que tapa el registro con `***`. `gcal_since` no es secreto y debe quedar fuera.
- `render` (:207) escribe `nombre = "valor"` con los proveedores primero y las `gcal_*` después. Todos los valores son texto entre comillas y `load` exige `is_valid_key`: un `gcal_since` numérico se guarda como texto (`"1789..."`) y se lee con `parse`.
- `save_google` (:253) valida el trío y llama a `rewrite` (:266). `rewrite` carga todo, aplica el cambio, escribe con `write_atomic(path, bytes, 0o600, …)` y recarga el temporal para comprobar que las claves son las esperadas (:276-291). Esa verificación compara `gcal()`, así que cualquier campo nuevo debe entrar ahí también. Un login que falla deja el archivo igual porque nunca se llama a `rewrite`.
- `remove_google` no existe. Debe ir con `rewrite`, borrando `gcal_refresh` y `gcal_since` y conservando el cliente.
- Hay 17 pruebas de `dayana-common/tests/settings_write.rs` (:873-1106) que dependen de `GoogleCreds`, `set_google` y `save_google`. Hay que mantener las firmas o actualizarlas. Hay otra prueba en `dayana/tests/alerts.rs:702,713`.

### 4. `main.rs` y `daemon.rs`

- **El análisis de argumentos no está en `main.rs`**, sino en `daemon.rs`:
  - `UsageError` (:127) con el texto `uso: dayana [--muted | --calendar-login <client_secret.json>]`;
  - `DaemonMode::CalendarLogin(PathBuf)` (:136);
  - `parse_daemon_args` (:141-154), que acepta `--calendar-login` con exactamente una ruta no vacía y sin `-` inicial.
- `tests/dbus.rs:736-756` prueba ese análisis, incluidos los casos rechazados. Habrá que cambiar el `DaemonMode`, porque `--google-login [json] [calendar]` lleva ruta opcional y lista de apps, y mantener el alias.
- **`main.rs`:**
  - :65 hace `CalendarLogin(json) => run_calendar_login(&json)`;
  - :161-193 es `run_calendar_login`: crea un runtime `current_thread` y llama a `calendar_login::run(json, &paths.secrets_file, TOKEN_URL, &mut out)`;
  - :207-225 es `calendar_client`: `loaded.secrets().google()?.clone()`, `zone_from_link` y `Calendar::google(creds, zone)`. Aquí hay que crear `Arc<GoogleAuth>` y pasárselo a `Calendar`;
  - :344 crea `Calendar` (llamada a `calendar_client`) y :442 crea `CalendarMonitor`;
  - :80 lee `keys()` para el filtro del registro.
- Avisos con el nombre del comando antiguo: `daemon.rs:608` ("Faltan claves… `dayana --calendar-login`"), `exec.rs:975`, `calendar.rs:50,58` y tres pruebas que fijan el texto: `calendar_tests.rs:1439`, `tests/exec.rs:710` y `calendar_login_tests.rs:462`.

### 5. Pruebas existentes

- **`dayana/src/calendar_tests.rs`** (1 400+ líneas) tiene su propio servidor local:
  - `serve(token, api)` sobre `tokio::net::TcpListener` (:136), con `Script`, `Seen` y `Reply1`;
  - `calendar(&Script, zone)` (:218) llama a `Calendar::new(http, token_url, api_base, creds, zone)`. **Es el primer punto que rompe**;
  - cubren renovación 60 s, `invalid_grant`, caché concurrente, 401 con reintento, tope de 1 MiB y errores sin eco;
  - `mod wired` (:858) cubre `exec` y los avisos, con `CalendarError::Revoked`.
- **`dayana/src/calendar_login_tests.rs`** usa `providers::test_server::{reply, serve}` (:39) y llama a `run(...)` (:38). `rig()` (:94), `browser`, `browser_after` y `assert_clean` son sus ayudas. Casi todas las pruebas llaman a `run`, así que hay que reescribirlas sobre `prepare` y `finish`: login completo (:214), `state` erróneo (:367), conexiones ajenas (:396), `access_denied` (:506), sin `refresh_token` (:528), errores del token (:564), JSON malo (:589), permisos inseguros (:631), directorio ausente (:660) y enlace simbólico (:691). La de `ExchangeTimeout` (:456) usa `CalendarError`.
- **`dayana/tests/calendar.rs`** (:289-290 usa `expose()`) y `dayana/tests/dbus.rs:736-756`.
- **Los `expose()` fuera de pruebas** son pocos: `calendar.rs:206-208,254` (pasan a `google.rs`), `calendar_login.rs:257,287-288`, `main.rs:80` y los de proveedores y voz. La prueba de `grep` de `expose()` del plan debe listar `google.rs` y `calendar_login.rs`.
- **Pruebas nuevas** (`google_tests.rs`): `revoke`, `scope`, el 403 y el servidor local. El plan dice que el HTTP local vive dentro del crate, porque `providers::test_server` es `pub(crate)`.

### 6. Revocación

No existe ninguna. En `crates/` no hay una URL de revocación ni un método `revoke`. Las coincidencias de "revoke" son la bandera `revoked` y `CalendarError::Revoked`. La URL es `https://oauth2.googleapis.com/revoke` (ADR-49, "Revocar"). Se envía un POST `x-www-form-urlencoded` con `token=<refresh>`. Google responde 200 si va bien y 400 `invalid_token` si ya estaba revocado (C-4 del plan). `post_token` no sirve tal cual, porque la respuesta 200 de `/revoke` no trae JSON. Hace falta un POST propio o parametrizar el parseo.

### 7. Otras sesiones

Sin Bash, no pude verificar con `git diff`. Esto es lo que se ve por la estructura:

- **MB-01 y MB-05** parten de una base anterior a la limpieza. Tienen `alerts.rs` en un solo archivo, y no `alerts/calendar.rs`. Cualquier fusión de MB-10a con ellos debe hacerse sobre `main` con la limpieza.
- **MB-08a** sí tiene `alerts/calendar.rs`, es decir, parte de la limpieza.
- Contando las menciones de `calendar|gcal|google`, los archivos de Calendar tienen el mismo recuento en todos los worktrees (`calendar.rs` 84, `calendar_tests.rs` 92, `calendar_login.rs` 29, `secrets.rs` 42). Eso es compatible con que nadie los haya tocado, pero no lo prueba. Conviene que tú ejecutes `git -C .worktrees/<MB-01|MB-05|MB-08a> diff main --stat -- crates/dayana/src/calendar* crates/dayana/src/alerts crates/dayana-common/src/secrets.rs crates/dayana/src/main.rs crates/dayana/src/daemon.rs`.
- **Riesgo de conflicto real:** `main.rs` y `daemon.rs`. Según el plan, son compartidos y MB-01, MB-05 y MB-08 tocan `main.rs` (las líneas 44, 168 y 636 del plan hablan de ello). MB-10a toca `main.rs` en `calendar_client`, `run_calendar_login` y el análisis de argumentos de `daemon.rs`. Pueden chocar con MB-01 (`AppSet`) y MB-08b.

### 8. Cambio mínimo y lista de archivos

**Crear**
- `dayana/src/google.rs` y `google_tests.rs`, con:
  - `GoogleAuth { http, token_url, creds, token, revoked, granted scopes }`;
  - `access_token`, un `get_authed` para el 401 y `revoke`;
  - `GoogleError` (la antigua `CalendarError`, con textos genéricos) y `is_transient`;
  - `TokenReply` con `scope`;
  - `post_token`, `read_capped`, `network`, `api_reason` y `google_code` movidos tal cual;
  - el texto fijo del 403 por permiso;
  - `GoogleApp::Calendar` con su scope.

**Modificar**
- `dayana/src/lib.rs`: `pub mod google;`.
- `dayana/src/calendar.rs`: `Calendar { auth: Arc<GoogleAuth>, api_base, zone }`. Se quita lo movido. `CALENDAR_RECONNECT` y los textos cambian al comando nuevo. Si se prefiere minimizar el cambio, `pub use` de `GoogleError` como `CalendarError`. Descartaría el alias para no dejar dos nombres.
- `dayana/src/calendar_tests.rs`: `calendar()` construye un `Arc<GoogleAuth>`.
- `dayana/src/calendar_login.rs` y `calendar_login_tests.rs`:
  - `prepare`/`finish`, `PendingLogin`, `spawn_blocking` y `poll` de 1 s;
  - bandera de cancelación y plazo de 5 min;
  - lista completa de permisos y cliente guardado si no hay JSON;
  - `gcal_since` e impresión de lo concedido y lo que falta;
  - textos con el comando nuevo.
- `dayana/src/alerts/calendar.rs`: solo el tipo del error si cambia (`Revoked` e `Invalid` en :106 y :117).
- `dayana/src/exec.rs`: :30, :977 y :1011 (importaciones y el `match` del error), más el texto de :975.
- `dayana/src/daemon.rs`: `DaemonMode::GoogleLogin { json: Option<PathBuf>, apps }`, `parse_daemon_args` con el alias, `UsageError` y el aviso de :608. `dayana/tests/dbus.rs:736-756` se actualiza.
- `dayana/src/main.rs`: `run_calendar_login` pasa a `run_google_login`, `calendar_client` crea `Arc<GoogleAuth>`.
- `dayana-common/src/secrets.rs`: `gcal_since` (nombre válido, fuera de `keys()`, dentro de `rewrite` y su comprobación), `remove_google`, acceso al cliente sin refresh y `has_partial_google` a revisar. Actualizar `dayana-common/tests/settings_write.rs`.
- `dayana/tests/calendar.rs`, `tests/exec.rs:710` y `tests/alerts.rs:702,713` solo si cambian textos o firmas.

**Sin dependencias nuevas.**

**Riesgos y huecos**
- Con el cliente solo (tras desconectar) `Secrets::load` hoy lo trata como trío incompleto, y `daemon.rs:608` avisa. Hay que definir el estado "desconectada con cliente guardado".
- `post_token` no sirve para `/revoke`.
- Un 403 por permiso no se distingue hoy de otros: hay que leer el `reason` (`insufficientPermissions` y `ACCESS_TOKEN_SCOPE_INSUFFICIENT`).
- `scope` solo se guarda en memoria. Tras reiniciar no se conoce hasta renovar, salvo que `gcal_since` o el login lo anoten.
- Sin Bash, no ejecuté nada ni verifiqué la compilación. Los números de línea son del worktree MB-10a (rama `mb-10a`).
---
DECISIONES DEL ORQUESTADOR (2026-11-16):
1. Solo el cliente OAuth en secrets.toml (gcal_client_id + gcal_secret, sin gcal_refresh) = estado «desconectada»: NO es «parcial» y no avisa. `has_partial_google` solo avisa si falta una parte del cliente o hay refresh sin cliente.
2. Los permisos concedidos (`scope`) viven solo en memoria, en `GoogleAuth`. Tras reiniciar se conocen en la primera renovación del token.
3. Sin alias de tipo: `CalendarError` desaparece y todo usa `GoogleError`.
4. `/revoke` lleva su propio POST (la respuesta 200 no trae JSON); 200 o 400 `invalid_token` cuentan como revocado.
