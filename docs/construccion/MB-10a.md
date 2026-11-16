# MB-10a · Cuenta de Google en el demonio: `google.rs`, login en dos pasos, permisos y revocar (mejora de PC, carril 1)

**Fecha:** 2026-11-16 · **Fase:** mejora de PC, carril 1 (sesión `ef`) · **Plan:** `docs/planes/mejoras-pc-plan.md` (ficha MB-10a) · **Decisiones:** ADR-44 y ADR-49 (con V-2) en `docs/arquitectura.md` · **Requisitos:** RF-06.7 y RF-08.10 · **Ventana:** 2a (carril 1), antes de MB-10b.

**Estado:** cambios en el worktree `.worktrees/MB-10a`, rama `mb-10a`. Sin commit: lo hace el orquestador. G1 y G2 pasados; G1 ×3 pendiente al fusionar en `main`; G3 pendiente en el PC.

## Qué se construyó y por qué

Calendar se conectaba con `dayana --calendar-login` en una terminal, y su token vivía dentro de `Calendar`. Para que Gmail y Drive (MC-02 y MC-03) compartan la misma cuenta, esta unidad saca la parte de Google a su propio módulo y deja el login en dos pasos. Es el núcleo sin D-Bus: los métodos de la ventana (`StartGoogleLogin`, `FinishGoogleLogin`, `DisconnectGoogle`, `AccountStatus`) van en MB-10b.

- **`google.rs` (nuevo):** `GoogleAuth` reúne el token, el cliente HTTP, la lectura acotada y el reintento tras un 401. Un solo `Arc<GoogleAuth>` lo comparten `Calendar` y, más adelante, Gmail y Drive. Los errores pasan de `CalendarError` a `GoogleError`, con textos genéricos que no llevan el cuerpo de Google.
- **Permisos concedidos:** `TokenReply` lee `scope` y `GoogleAuth` guarda lo concedido. Si Google no dice nada, quedan «ninguno» y se avisa, sin inventar permisos.
- **Falta de permiso:** un 403 `insufficientPermissions` o `ACCESS_TOKEN_SCOPE_INSUFFICIENT` da `MissingPermission`, con un texto fijo que pide reconectar. Un 403 de otra causa no se confunde con él.
- **Revocar:** `revoke()` hace POST a `oauth2.googleapis.com/revoke` solo con el *refresh token* y borra `gcal_refresh` pase lo que pase. Devuelve `false` si Google no confirma. Los permisos concedidos se borran a `None`.
- **Login en dos pasos (`calendar_login.rs`):** `prepare(json_o_nada, &[GoogleApp]) -> PendingLogin` comprueba el JSON y `secrets.toml`, abre el puerto y da la URL. `finish` espera la redirección en `spawn_blocking`, con un `poll` de 1 s, cancelación y un plazo de 5 min. El `run` del CLI llama a las dos.
  - Se cierra el `shortcut:` de «bloquea el hilo» de `calendar_login`.
  - Un login que falla deja `secrets.toml` igual. El que sale bien escribe el trío y `gcal_since`.
- **CLI:** `dayana --google-login [<cliente.json>] [calendar]`. `--calendar-login <json>` se mantiene como alias.
- **`secrets.rs`:** `gcal_since` sale de `keys()`; hay `gcal_since`, `save_google_since`, `remove_google` (borra `gcal_refresh` y `gcal_since`) y `google_client`. Se elimina `save_google`, que se quedó sin llamadores.
- **Pruebas de integración** ajustadas a los nuevos tipos: `alerts`, `calendar`, `dbus` (el contrato de `DaemonMode` pasa a `GoogleLogin { json, apps }`), `exec` y `settings_write`.

## Archivos

- `crates/dayana/src/google.rs` (nuevo) y `google_tests.rs` (nuevo).
- `crates/dayana/src/calendar.rs` y `calendar_tests.rs`: `Calendar` usa `Arc<GoogleAuth>`; `CalendarError` desaparece.
- `crates/dayana/src/calendar_login.rs` y `calendar_login_tests.rs`: `prepare`, `finish` y `run`; `LoginError::NoApps`.
- `crates/dayana/src/main.rs`: `--google-login`, con `--calendar-login` como alias.
- `crates/dayana/src/daemon.rs`: `DaemonMode::GoogleLogin { json, apps }` en lugar de `CalendarLogin`.
- `crates/dayana/src/alerts/calendar.rs`, `exec.rs`, `lib.rs`.
- `crates/dayana-common/src/secrets.rs`: `gcal_since`, `save_google_since`, `remove_google`, `google_client`.
- Pruebas: `crates/dayana/tests/{alerts,calendar,dbus,exec}.rs` y `crates/dayana-common/tests/settings_write.rs`.

No se toca `dbus.rs` ni `policy/`. Los secretos siguen en `~/.config/dayana/secrets.toml` con modo 600.

## Decisiones y desvíos

- **Núcleo sin D-Bus.** Los métodos de la ventana van en MB-10b. Por eso el demonio todavía no los expone.
- **Desconectar aún no existe en el demonio.** `remove_google` está listo para MB-10b, que decidirá si se conserva el cliente (`gcal_client_id` y `gcal_secret`), como dice el plan (§0.2, punto 2).
- **Reconectar sin `ReloadConfig` en caliente.** La revisión marcó como ALTO que no se puede reconectar sin crear otro `GoogleAuth` (A1, de TD). **No aplica:** ADR-44 reconecta con `ReloadConfig` y el re-exec (ADR-31), y el proceso nuevo arranca con su propio `GoogleAuth`. Se justifica aquí y en la ficha del plan.
- **`include_granted_scopes` no se usa.** Cada login pide la lista completa de las apps elegidas (V-2 ❌, plan §0.1). El token nuevo sustituye al anterior solo si llega bien.
- **`GoogleApp` nace solo con `Calendar`.** Gmail y Drive entran en MC-02 y MC-03. Un token por app se descarta.
- **`is_transient`:** los 4xx permanentes no se reintentan, salvo 408 y 429. Así un permiso caducado no hace bucles de reintento.
- **Guard de `finish`:** si `finish` se aborta, el guard cancela el login y libera el puerto.

## Pruebas y verificación

- **Pruebas primero (RED):** al escribirlas, tres líneas de las pruebas RED se corrigieron: dos `.err().expect` pasaron a `.expect_err` por clippy, y el orden esperado openai/groq se ajustó porque `render` sigue `ProviderKind::ALL`. El PT las confirmó como sin pérdida de cobertura.
- **G1 inicial:** 3 253 pruebas, 0 fallos.
- **G1 tras la ronda de arreglos y traer `main`:** `cargo fmt --all -- --check` ✅; `cargo clippy --all-targets --all-features -- -D warnings` ✅; `cargo test --workspace` **3 353 pasan, 0 fallan** (incluidas las de tiempo de `calendar_login`, con la carga cerca de 11); `cargo deny check` ✅; `grep -rn "allow(unsafe_code)" crates` solo da las tres excepciones conocidas.
- **Comprobaciones fijas:** `expose()` solo aparece en el cuerpo del token, en la cabecera `Authorization` y en el render de secretos; `include_granted_scopes` no aparece; los `Debug` de `GoogleAuth` y `PendingLogin` omiten los secretos.
- **Pruebas nuevas de la ronda:** login bueno sobre cuenta vieja; `MissingPermission` en la herramienta y en el monitor; `insufficientPermissions` fuera de un 403 no cuenta; `gcal_since` no numérico; `NoApps`; permisos a `None` tras revocar y tras `invalid_grant`.

## Hallazgos de la revisión y cómo se resolvieron

Revisores (G2, 5): `security-reviewer` (**APTO**), `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y `type-design-analyzer`. **0 CRÍTICO.** Una ronda de arreglos (`30397c7`).

1. **ALTO (TD, A1):** no se puede reconectar sin crear otro `GoogleAuth`. **No aplica** (ver «Decisiones»).
2. **MEDIO (SF y R):** los permisos seguían tras revocar y tras `invalid_grant`. Ahora pasan a `None`.
3. **MEDIO (SF):** un `finish` abortado dejaba el puerto abierto. Ahora un guard cancela el login.
4. **MEDIO (SEC y PT):** un 4xx permanente se reintentaba. Ahora solo se reintentan 408 y 429. La prueba `two_401s_in_a_row_…` cambia: el monitor avisa al primer fallo y sigue sondeando.
5. **MEDIO (SF):** un token sin `scope` daba permisos inventados. Ahora da `None`, un `warn` y la CLI dice «Google no dijo qué permisos concedió».
6. **BAJO, arreglados:** `warn` sin `expires_in`; `LoginError::NoApps` y sin repetidos en `prepare`; `accept` ignora `ConnectionAborted` e `Interrupted`; textos «Google» al navegador; pruebas nuevas de los casos anteriores.

Re-revisión: solo de los CRÍTICO y ALTO. No quedan abiertos.

## Atajos (`shortcut:`) y pendientes

- **Cerrado:** el `shortcut:` de `calendar_login` («bloquea el hilo»). La espera pasó a `spawn_blocking`.
- **Límite conocido:** si al abortar se está leyendo una conexión ajena, el puerto tarda hasta 10 s en liberarse. Solo retrasa; no pierde datos.
- **Aceptado:** el loopback lento solo retrasa el login. `GoogleAuth::new` queda `pub`.
- **Pasa a otras unidades (ficha del plan):**
  - MB-10b: `Disconnect` con la red caída, y el cruce de alcance con `GoogleApp::scope`.
  - MB-11: `PendingLogin::apps` y `has_scope`.
  - MC-02: `GoogleApp::ALL` y `from_key`; el *bearer* solo a `https://*.googleapis.com`.
- **Pendiente:** G1 ×3 al fusionar en `main`, y G3 en el PC.

## Cómo comprobarlo a mano

- En el PC, con el cliente JSON: `dayana --google-login /ruta/cliente.json` (o con el alias `--calendar-login`). Debe abrir el navegador, y al terminar sale «Concedido: Calendar».
- Después, preguntar por texto «¿qué reuniones tengo hoy?». Debe responder con las reuniones.
- Guía ligada: `docs/guias/google-produccion-MC-P.md`, parte 2.
