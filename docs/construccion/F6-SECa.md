# F6-SECa · La política de RF-05 frena las ráfagas y los bucles de cierre, bloqueo y red

**Fecha:** 2026-11-16 · **Fase:** 6, carril C (adelantada por decisión del usuario, sin esperar a CC-11.1) · **Sesión:** c4 · **Riesgo:** alto (RF-05) · **Plan:** `docs/planes/fase-6.md`, «F6-SECa» · **Rama:** `f6-seca` (worktree `.worktrees/F6-SECa`). Commits: `7730f07` (RED), `866dd10` (GREEN) y `fd63a69` (arreglos de la G2).

**Estado:** código y pruebas listos. G1 pasada: `fmt` ✅, `clippy` sin avisos, 4 025 pruebas en verde, `cargo deny` ✅ y 3 `unsafe` (las excepciones de ADR-22). G2 (SEC, R, SF, PT y TD): 0 CRÍTICO y 0 ALTO. G1 ×3 al fusionar. G3 en el PC pendiente.

## Qué se construyó y por qué

Cierra 3 MEDIO de SEC heredados de F2, todos de CC-12.4:

- **F2P:2824:** `lock` y `suspend` en bucle. Un segundo `lock` o `suspend` dentro de 10 min tras otro pide aprobación.
- **F2P:3018:** ráfagas de cierres de procesos. Con 3 o más cierres `Ok` en 60 s, el siguiente pide aprobación.
- **F2P:3232:** `wifi_connect`, `wifi_off` y `bt_disconnect` con contenido ajeno (`tainted`, CC-09.1) pasan a `Confirm(External)`, como ya hacía el resto de acciones de red ajena.

Un uso normal no cambia: un cierre suelto, un bloqueo suelto o una conexión Wi-Fi decidida por el usuario siguen en `Allow`. La política solo se endurece.

- **`policy/risk.rs`:**
  - `PolicyEnv` gana `recent: Recent { kills_last_minute: u8, power_recently: bool }`, con `Default`.
  - Constantes: `KILL_BURST = 3`, `KILL_WINDOW = 60 s`, `POWER_REPEAT = 10 min`.
  - `ProcessKill` no prohibido con ráfaga → `Confirm(External)`. `Lock` o `Suspend` con `power_recently` → `Confirm(Power)`.
  - Las tres acciones de red con contenido ajeno pasan al brazo `external`.
  - Pid 1 y pid del demonio siguen en `Deny` con cualquier valor.
- **`exec.rs`:** `Executor` gana `recent: Mutex<RecentLog>` al final de la estructura (acordado con `ef` para no pisar MC-03 y MC-04).
  - Se anota tras el `match` de `run`, solo si el resultado es `Ok`.
  - Usa `tokio::time::Instant`, con tope de 255 cierres en la ventana.
  - Si el `Mutex` está envenenado, la política falla cerrado: todo cuenta como reciente y pide aprobación, con `warn!`.
- **`agent/turn/mod.rs`:** `ToolCtx::policy_env` es el único sitio que arma `PolicyEnv`, y ahí lee `Executor::recent()`.
- **Sin `Reason` nuevo.** El texto de la tarjeta sale de la acción; el `Reason` solo decide el tipo de tarjeta. No se tocan `approval.rs` ni `policy/mod.rs`.

Hay un solo `Executor` (`main.rs`, `build_executor`), compartido por voz y texto. Por eso el registro es común: un cierre por voz y dos por texto suman tres.

## Archivos

- `crates/dayana/src/policy/risk.rs` (nuevo `Recent`, constantes y reglas);
- `crates/dayana/src/exec.rs` (`RecentLog`, `recent()` y `note_recent`);
- `crates/dayana/src/agent/turn/mod.rs` (`policy_env` lee `recent`);
- `crates/dayana/src/main.rs` (`build_executor`, 3 líneas);
- literales de `PolicyEnv` con `recent: Recent::default()`: `agent/turn/tests.rs`, `calendar_tests.rs`, `rf05_e2e_tests.rs`, `tools/desktop/youtube.rs`, `tests/common/policy_env.rs` y `tests/process.rs`;
- `crates/dayana/tests/security.rs` (3 filas: `wifi_connect`, `wifi_off` y `bt_disconnect` con contenido ajeno pasan de `ALLOW` a `EXTERNAL`);
- `crates/dayana/tests/security_recent.rs` (nuevo, 392 líneas: RED y cableado).

## Decisiones y desvíos respecto al plan

- **Cierres y `lock`/`suspend` que salen `Ok`.** Lo que falla no cuenta, para que un intento fallido no endurezca la política.
- **Un solo plazo para `lock` y `suspend`.** Así un bucle `lock` → `suspend` → `lock` también pide aprobación.
- **Ventana deslizante de 60 s.** A los 60 s exactos el primer cierre ya no cuenta (la poda es `>= KILL_WINDOW`).
- **RED corregida.** `kills_by_voice_and_by_text_add_up` estaba mal planteada: con 1 cierre por voz y 2 por texto, el cuarto cierre ya pide aprobación, así que la prueba original era imposible. Se reescribió con 1 por voz y 2 por texto.
- **Pruebas de `tests/security.rs` cambiadas:** las 3 filas de red con contenido ajeno pasan de `ALLOW` a `EXTERNAL`. Es el cambio de comportamiento pedido por CC-12.4; no es una regresión.
- **Sin `Reason` nuevo** (decisión del plan). El motivo `External` en la ráfaga no se ve en la tarjeta; se justifica sin cambio, porque la tarjeta muestra la acción y su riesgo, no el motivo interno.

## Pruebas y verificación

- **RED (`7730f07`):** la política con contenido ajeno, la ráfaga de cierres y los `lock`/`suspend` repetidos piden aprobación.
- **GREEN (`866dd10`):** implementación de `Recent`, `RecentLog` y las reglas de `classify`.
- **G1 de la unidad:** `cargo fmt --all -- --check` ✅; `cargo clippy --all-targets --all-features -- -D warnings` sin avisos; `cargo test --workspace`: 4 025 pruebas, 0 fallos; `cargo deny check` ✅; `grep allow(unsafe_code)`: 3 excepciones (ADR-22 y las pruebas con `set_var`).
- **Pruebas por tabla (`security.rs`):** Wi-Fi/BT limpio → `Allow`, contaminado → `Confirm(External)`; `wifi_on`, `bt_connect` y `wifi_list` siguen en `Allow`; `ProcessKill` con 2 → `Allow`, con 3 → `Confirm(External)`; pid 1 y pid del demonio → `Deny`; `Lock`/`Suspend` con y sin `power_recently`.
- **CC-03.3, de punta a punta con `authorize`:** contaminada, `wifi_off` sin aprobación → `Denied::NotAsked`; aprobada → se ejecuta y queda en el registro. El cuarto cierre sin aprobación → `NotAsked`.

## Hallazgos de la revisión y cómo se resolvieron

**G2 (SEC, R, SF, PT y TD), solo informe.** 0 CRÍTICO y 0 ALTO.

Comprobado sin hallazgos:
- las llamadas de un lote van una a una y recalculan la política, así que no se esquiva la ráfaga;
- `kill`, `pkill` y `killall` por `run_command` ya están en la lista negra;
- la política solo se endurece;
- voz y texto comparten el registro.

**MEDIO arreglados en la ronda (`fd63a69`):**
- la prueba del cableado comprueba también los cierres reales, no solo la política aislada;
- ventana deslizante de 60 s: a los 60 s exactos el primero ya no cuenta;
- `lock` → `lock` y `suspend` → `lock` quedan probados.

**BAJO:** comentarios y `shortcut:` añadidos (ver abajo).

**Justificado sin cambio:** el motivo `External` en la ráfaga no se ve en la tarjeta (ver «Decisiones»).

## Atajos (`shortcut:`) y pendientes

Dos atajos con marca en el diff (`git diff 7730f07~1..HEAD | grep '^+.*shortcut:'`):

- **Concurrencia:** dos turnos a la vez (voz y texto) pueden leer `recent` antes de que se anote el otro y colar un cierre o un `lock` de más. Aceptado para una política heurística. Mejorar si se ve en uso real (p. ej., reservar el hueco en `classify`).
- **Reloj:** `tokio::time::Instant` usa `CLOCK_MONOTONIC`, que no avanza durante la suspensión. Tras un `suspend`, el plazo de 10 min cuenta tiempo despierto. Falla cerrado (solo molesta, no deja pasar nada). Pasar a `CLOCK_BOOTTIME` si molesta en la G3.

Sin marca, pero anotado: el registro es uno solo porque el demonio tiene un único `Executor`. Si cambia esa arquitectura, habrá que revisarlo.

Pendientes:
- **RSS en reposo** (F5 ± 3 MB) al fusionar en `main`.
- **G3 en el PC.**
- **Nota de RF-05 en `REQUERIMIENTOS.md`** a cambiar por el orquestador: «No requieren aprobación… salvo lo de CC-12.4». Lo cambia el orquestador, no esta unidad.

## Cómo comprobarlo a mano

Pruebas de la unidad (dentro del worktree):

```
cargo test -p dayana --test security_recent
cargo test -p dayana --test security
```

**G3 en el PC (pendiente):**
1. Decir o escribir «bloquea la pantalla» dos veces seguidas: la primera se ejecuta sin preguntar; la segunda pide aprobación con la tarjeta de `Power`.
2. Un uso normal (bloquear una vez al día, cerrar una app suelta) no cambia: no pide nada.
3. Cuatro cierres de procesos en menos de 60 s: los tres primeros van sin preguntar y **el cuarto pide aprobación** (`kills_last_minute >= KILL_BURST`, con `KILL_BURST = 3`). Pasos detallados en `ENELPC.md` §3.
4. Con una red contaminada (página o correo ajeno en la conversación), `wifi_off` pide aprobación; sin contaminación, no.
