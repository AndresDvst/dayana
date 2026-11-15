# Bitácora · Cierre de la fase 1

**Fecha:** 2026-11-09 · **Fase:** 1 · **Commits:** `7ee569e`..`8309d69` (el último, `8309d69`, son los arreglos de la G2 de toda la fase) · **Plan:** `docs/planes/plan-general.md`, "Cierre de la fase 1 · G2 de toda la fase".

## Qué se construyó y por qué

La fase 1 deja el núcleo del agente de texto: configuración y secretos, base SQLite de solo añadir, conversación con compactación, 3 posiciones de proveedores con respaldo y enfriamiento, adaptadores (compatible con OpenAI, con Vertex por clave API, y Anthropic), demonio con D-Bus y cliente de terminal `dayana-ui --send`. Cubre RF-01.1 a RF-01.5, RF-04.4, RF-08.3, RF-08.4, RNF-04, RNF-05, RNF-07, CC-01, CC-03.3 y R-9.

Lo que no hay: herramientas del PC (fase 2), voz (fase 3), isla y ventana (fase 4).

## Archivos

Cambios de cierre (`8309d69`, 116 archivos en `7ee569e^..8309d69`, incluida la documentación):
- `crates/dayana/src/providers/http.rs` y `convert.rs`: ayudas compartidas que antes estaban en `openai_compat/`.
- `crates/dayana/src/dbus.rs`: `check_sender` y `SenderDenied` (antes `authorize` y `DenyReason`); pruebas del cableado en el proceso.
- `crates/dayana/src/providers/router.rs`: posiciones `Disabled` que se reintentan, motivos en `NoneAvailable`, plazo de turno.
- `crates/dayana/src/agent/turn.rs` y `session.rs`: plazo por turno, espera tras un resumen fallido, sesión diaria.
- `crates/dayana-common/src/config.rs` y `secrets.rs`: tope de 64 KiB, claves con ASCII visible seguro, `is_unsafe_char` compartido.
- `crates/dayana-common/src/dbus_api.rs`: roles, nombres y `REPLY_TIMEOUT` compartidos entre demonio y cliente.
- `crates/dayana-ui/src/main.rs` y `lib.rs`: saneado de rutas y errores impresos.

## Decisiones y desvíos

- **Posición `Disabled`:** se vuelve a probar a los 30 min. Antes un 401/403/404 la desactivaba hasta reiniciar.
- **Plazo por turno:** 190 s (`TURN_BUDGET`), con `TurnError::TimedOut`. Un `Transient` lento (10 s, `SLOW_FAILURE`) no se reintenta, para que el respaldo llegue a la posición siguiente. Aserción en compilación: más de 3 × `TOTAL_TIMEOUT` y menos que `REPLY_TIMEOUT`.
  - **Nota del 2026-11-15 (corrección M6):** la parte «y menos que `REPLY_TIMEOUT`» ya no existe. `REPLY_TIMEOUT` y `ClientError::Timeout` se quitaron en F2-U05b (ADR-20, 2026-11-09), así que `dbus_api.rs` tampoco lo define (la línea 19 queda igual de desfasada). Hoy `TURN_BUDGET` sigue en 190 s (`crates/dayana/src/agent/turn.rs:43`), y la única aserción en compilación es `TURN_BUDGET > 3 × TOTAL_TIMEOUT` (`turn.rs:44-47`, con `TOTAL_TIMEOUT` = 60 s en `crates/dayana/src/providers/http.rs:21`). El resto de la decisión sigue vigente.
- **Resumen fallido:** espera de 10 min antes de volver a intentarlo.
- **Sesión diaria (ADR-08):** al cambiar el día local se abre una sesión nueva, sin resumen. La memoria entre días irá en las notas (F2-U16).
- **Textos según `Stop`:** `Refusal` y `MaxTokens` ya no dan el mismo "reformula".
- **Renombrado:** `authorize` pasa a `check_sender` y `DenyReason` a `SenderDenied`, para no chocar con ADR-12.

## Pruebas y verificación

- **G1 de toda la fase:** `cargo fmt --all -- --check` sin diferencias; `cargo clippy --all-targets --all-features -- -D warnings` sin avisos; `cargo test --workspace`: **535 pruebas en verde**, 3 veces seguidas. Sin `unwrap()`, `expect()` ni `let _ =` en producción.
- **Punta a punta del respaldo:** `Conversation` + `Router` con 2 y 3 proveedores falsos (cubre enfriamiento, vuelta tras `advance`, historial ajeno y `status()`).
- **Cableado D-Bus:** pruebas en el proceso con zbus sobre `UnixStream::pair()`, sin bus real. Un `#[cfg(test)] test_caller` nunca llega al binario.
- **Mutaciones:** en la ronda A se mataron R7 y T7. En la re-revisión, PT mató 17 de 17, incluidas D2 y P1.
- **G3 (RAM, CC-01):** demonio en reposo con la configuración y las claves reales del usuario (3 proveedores): VmRSS 9256 kB (**9,0 MB**, límite 100 MB), 1 hilo, `core = 0`, salida 0 con SIGTERM.

## Hallazgos de la revisión y cómo se resolvieron

**G2 de toda la fase, ronda 1** (5 revisores: R, SEC, SF, PT, TD). Sin CRÍTICO. Bloqueaban 3 ALTO:
- **R:** la desactivación era permanente hasta reiniciar. Arreglado (reintento a los 30 min).
- **PT-H1:** no había prueba de punta a punta del respaldo. Arreglado (3 proveedores falsos).
- **PT-H2:** cableado D-Bus sin probar; sobrevivían D2 y P1. Arreglado (pruebas en el proceso, matadas).
- **TD, ALTO-3:** renombrar `authorize` y `DenyReason`. Arreglado en la limpieza.
- **TD, ALTO-1 y ALTO-2** (`DaemonContext` mutable, "quién aprueba qué"): diferidos a F2, ver abajo.
- **MEDIO** de R, SF y SEC: arreglados en las rondas A y B, o justificados en el plan.

**Ronda A (comportamiento)** y **ronda B (seguridad y cableado)**: los puntos están en el commit `8309d69`.

**Limpieza (refactor-cleaner):** ayudas en `providers/{http,convert}.rs`, `check_sender` y `SenderDenied`, `shortcut:` al día, una sola constante de salida, un solo `ClientError::Usage`, `match` sobre `Part` sin comodín.

**Re-revisión (ronda 2):**
- TD, SEC y PT aprobaron sin hallazgos que bloqueen.
- **R, ALTO (regresión):** el plazo de 120 s anulaba el respaldo ante un proveedor colgado. Arreglado con `SLOW_FAILURE` y `TURN_BUDGET` = 190 s. R aprobó después.
- **Riesgo aceptado:** si las 3 posiciones fallan rápido justo por debajo de 10 s y luego se cuelgan en el reintento, el turno dura 216 s y no cabe en el plazo. Caso patológico; el usuario ve "tardó demasiado".

**Agente de evaluación:** nota **4,3/5** (corrección 4,5 · completitud 4,5 · código 4 · pruebas 4,5 · proceso 4). Puntos débiles: tipos de aprobación sin cerrar (va a F2); Anthropic y la cancelación de punta a punta sin verificar; cadena de suministro sin `cargo-audit` ni `cargo-deny`.

## Pasa a F2, F3 y F6

- **F2** (lo recibe el `architect` de F2):
  - `DaemonContext` mutable con registro de ventanas sudo, sin carrera (TD, ALTO-1);
  - "quién aprueba qué": `CallerClass` sin `Denied`, `approver(class)`, `SudoWindow(id)` (TD, ALTO-2);
  - tipos: `ApprovalId`, `SessionId` y `Role` en `dayana-common`, `Action::parse` contra `specs()`, `ToolResult` con tope de tamaño;
  - SIGTERM a mitad de turno y cancelación de punta a punta (`Cancel`, PT H3);
  - seguridad abierta: M-3 (el resumen vuelve como `user` y `open_url` sin aprobación), L-4 (`SendText` deserializa antes de `check_caller`), L-6 (propiedades legibles por cualquiera) y `LD_PRELOAD` sobre `dayana-ui`.
- **F3:** sacar `wake_bench` y las dependencias de `rustpotter` de `cargo test --workspace` (SEC, M-4) (hecho en F2-U00); pedir `cargo-audit` o `cargo-deny` y añadir `deny.toml` (hecho en F2-U00 con `cargo-deny`).
- **F4:** la señal `Message` va a un único destinatario; caracteres de ancho cero (U+200B–200D, U+2060, U+FEFF) en la sanitización.
- **F6:** medición de RAM reproducible (`dayana --check` y `measure-ram.sh`), `RLIMIT_CORE` en `--check` (L-7), y la unidad de systemd sin `SSL_CERT_FILE` heredado.

## Atajos (`shortcut:`) y pendientes

**30 marcas** `shortcut:` en `crates/`, todas con disparador. Por destino:
- **F2 (8):** `dbus.rs:71` y `daemon.rs:98` (`Cancel`, F2-U04); `dbus.rs:155` y `dayana-ui/main.rs:153` (pidfd, exigido en F2); `tools/mod.rs:401` (estimador chars/4, contrastar con `usage.prompt_tokens`); `anthropic.rs:29` y `:103` (16000 tokens sin streaming, `effort` fijo, medir en F2-U06); `turn.rs:348` (rama de herramientas, F2-U06).
- **F4 (3):** `dayana-ui/main.rs:77` (espera de una sola llamada), `dayana-ui/lib.rs:20` (constructor de texto), `dayana-ui/lib.rs:103` (cruce de respuestas entre clientes, id por turno).
- **Condicionales (19):** `secrets.rs:15` (sin zeroize, **riesgo aceptado**, fuera del modelo de amenazas); `db.rs:123` y `:131` (VFS de pruebas, relectura IMMEDIATE); `config.rs:216` y `daemon.rs:220` (carrera metadata/open, `O_NONBLOCK` o `O_NOFOLLOW` si se usa `libc`/`rustix`); `daemon.rs:90` (soltar la `Conversation` si la RAM en reposo supera ~50 MB); `daemon.rs:93` (SQLite síncrona en el hilo: `spawn_blocking` si la latencia se nota); `daemon.rs:115` (sin doble de BD); `errors.rs:117` (403 por región/WAF); `errors.rs:160` (`retryDelay` con decimales); `build.rs:25` (`https_only` y URL de Anthropic sin prueba directa); `router.rs:88` (minutos en vez de "a las HH:MM"); `caller.rs:131` y `:171` (exec a mitad de la lectura de `/proc`); `compact.rs:15` (no cuenta `native.raw`); `compact.rs:73` (imagen contada como marcador); `http.rs:109` (`retry-after` con fecha HTTP); `http.rs:133` (clave con `\/`); `session.rs:115` (`seq` desde memoria: al reanudar una sesión, partir de `MAX(seq)+1`).

**Riesgos que hay que decir al usuario:**
- **Anthropic sin verificación real:** solo pruebas, sin clave real.
- **401/403/404:** desactivan una posición 30 min. Si se cambia la clave, hay que reiniciar Dayana.
- **Cambio de día:** se pierde la conversación anterior (la memoria entre días llega en F2-U16).
- **Plazo:** el peor caso aceptado es de 216 s.
- **RAM:** una sola medida, en reposo. No hay medida durante una conversación.
- **Seguridad abierta para F2:** M-3, L-4, L-6 y `LD_PRELOAD`.
- **Cadena de suministro:** sin `cargo-audit` ni `cargo-deny` (pedir al usuario en F3).

**Push:** pendiente de aprobación del usuario.

## Cómo comprobarlo a mano

1. Pruebas automáticas: `cargo test --workspace` (535 en verde).
2. Arrancar el demonio (`./target/release/dayana`) y, en otra terminal, enviar una conversación:

   ```
   ./target/release/dayana-ui --send --new "hola"
   ```

   Lo esperado: una respuesta del modelo. Si ninguna posición está disponible, el aviso lista `proveedor: motivo`.
