# Exploración de MB-08b: las voces por D-Bus (carril 2) · 2026-11-16

`code-explorer` hizo esta exploración solo leyendo código. Los números de línea son de `main` de ese día y pueden haber cambiado. **Va después de MB-17e-d**: las dos tocan `caller.rs` (el enum, `allowed` y `expected`), `dbus_api.rs`, `dbus.rs` y `METHODS` de `tests/security_callers.rs`. Los choques son triviales; quien fusione segundo recalcula `METHODS: [Method; N]`.

## Decisiones

- **Dónde va el código:** en un archivo nuevo, `dbus/voices.rs` (`impl Service`), siguiendo el patrón de `dbus/accounts.rs`. Los métodos de la interfaz son de una línea, van tras `preview_voice` y empiezan con `check_caller`.
  - `voice_catalog() -> a(sst)`
  - `download_voice(s)`
  - `delete_voice(s)`
  - También van al proxy de `dayana-common/src/dbus_api.rs`, con sus pruebas de contrato.
- **Quién llama:** solo `Window`, en las tres tablas de `caller.rs` y en `tests/security_callers.rs`.
- **Errores:** `voice_error_to_dbus(op, &VoiceError)` da textos FIJOS, distintos por variante y sin la clave, la URL ni la ruta.
  - `InvalidKey` → `InvalidArgs`.
  - `Busy`, `TooLarge` y `NoSpace` → `LimitsExceeded`.
  - El resto → `Failed`.
  - Es el único sitio que registra:
    - `warn!` para `Fetch`, `Mismatch`, `Io`, `TooLarge` y `NoSpace`;
    - `info!` para `Busy`, `InUse`, `AlreadyInstalled` y `Cancelled`;
    - nunca la clave cruda de un `InvalidKey`.
  - En los éxitos, `info!` con la clave ya validada.
- **La instancia:** un `Arc<Voices>` creado en `serve` (`Voices::new(models_dir, Options::production())`), que llega al servicio con `.with_voices(arc, voz_en_marcha)`, como `with_google`. Así no cambia `ServiceInit`. Sin `with_voices`, los tres métodos dan `Failed`.
  - Lleva además un `tokio::sync::Mutex<()>` para el catálogo con `try_lock`: un segundo catálogo a la vez da `LimitsExceeded`.
- **Borrar:**
  - `in_use` es la voz con la que arrancó el demonio;
  - `configured` sale de leer `config.toml` en cada borrado; si no se puede leer → `Failed` sin borrar (no `""`, que ocultaría el fallo).
- **Descargar:**
  - la voz activa no se rechaza aparte: `AlreadyInstalled` ya la cubre si está instalada, y si no lo está, descargarla la repara;
  - con `reloading` → `LimitsExceeded`.
- **Cancelar si la ventana se va:** con `sender_gone` (patrón de `send_text`) y un token `self.shutdown.child_token()`, para que un SIGTERM también corte la descarga. NO se suelta el futuro: `tokio::pin!` y `select!`; si la ventana se va, `cancel.cancel()` y luego se espera a `dl`. Así `download` acaba en `Cancelled` y `Staged` limpia.
- **`ReloadConfig`** durante una descarga o un borrado → `LimitsExceeded`. Basta añadir `|| self.voices_busy()` a `busy_for_reload` (`dbus.rs:~799`) y un `Voices::is_busy()` público. No se toca `daemon::may_reload`.
- **Al arrancar** (`main.rs`, en `serve`, después de quedarse con el nombre del bus y antes de `check_pieces`):
  - `daemon::ensure_private_dir(&paths.models_dir)` (0700); si falla, `warn!` y se sigue;
  - `remove_stale_parts`: `info!` si borró algo y `warn!` si falla.
  - Va DESPUÉS de tomar el nombre del bus: así un segundo Dayana no borra el `.part` de la descarga viva del primero.
- **RF-05:** borrar es crítico. Lo cubren el «solo `Window`» (un `dayana-ui` lanzado desde una terminal es `Terminal` y se deniega) y el `AdwAlertDialog` de MB-09. El demonio no puede forzar la confirmación (ADR-45, D-36). Lo confirma SEC. No hay fila en `actions`: solo `tracing`.

## Pruebas RED (en `src/dbus_voices_tests.rs`, siguiendo el modelo de `dbus_preview_tests.rs`)

- **Dobles:** `Voices` con `Options` locales, y `providers/test_server::serve` con `Reply` para el catálogo y `Hang` para colgar la descarga.
- **Quién llama:** `Island`, `Terminal` y `SudoWindow` → `AccessDenied` sin llegar a `Voices`; `Window` pasa.
- **El catálogo:** solo voces `es`; un segundo catálogo a la vez → `LimitsExceeded`.
- **Errores:** el mapeo de cada variante, con textos que no citan la clave, la URL ni la ruta.
- **Borrar:**
  - la voz en uso o la de `config.toml` → `Failed`, y los archivos siguen;
  - con `config.toml` ilegible → `Failed` sin borrar;
  - una voz libre se borra;
  - durante una descarga → `LimitsExceeded`.
- **Cancelar:** si la ventana se va durante una descarga colgada, no queda `.part`, `is_busy()` vuelve a falso y la siguiente descarga arranca.
- **`ReloadConfig`:** con una descarga colgada → `LimitsExceeded`; `DownloadVoice` con `reloading` → `LimitsExceeded`.
- **Sin `with_voices`:** `Failed`.
- **Al arrancar:** la carpeta queda en 0700 y se borran los `.part`.
- **RF-05:** el `grep` de `voices::` en `tools`, `agent` y `policy` sigue vacío, y una prueba comprueba que ni `tools` ni `agent` llegan a `Method::DownloadVoice` ni a `Method::DeleteVoice`.

## Riesgos

- **CC-01:** medir el RSS después del catálogo y después de una descarga, porque TLS puede subirlo.
- **El plazo de la llamada:** la ventana (MB-09) tiene que poner uno de 15 minutos para la descarga.
- **SEC tiene que decidir:** si se permite descargar durante una conversación o con Meet.

## G2 de MB-08b: lo aceptado por escrito (2026-11-16)

- **La confirmación del borrado la pide la ventana, no el demonio** (MEDIO de SEC). Se acepta, como dicen ADR-45 y D-36:
  - las voces se pueden volver a descargar;
  - nunca se borran la voz en uso ni la configurada;
  - solo `Window` puede llamar al método.
  - **MB-09 tiene que llevar una prueba** de que el botón Eliminar pasa SIEMPRE por el `AdwAlertDialog` antes de llamar a `DeleteVoice`.
- **Descargas durante una conversación o con Meet:** no se limitan (decisión de SEC). La descarga va a disco con un tope de 200 MB, y solo hay una a la vez. Límite conocido: el ancho de banda compite con un Whisper remoto en Meet.
- **`DeleteVoice` hace E/S síncrona dentro del manejador async** (MEDIO de R): se acepta. Son lecturas de 64 KiB como mucho más dos `unlinkat`, en disco local, y solo las pide la ventana.
- **Soltar el futuro de la descarga sin esperarlo** (M9 de PT): es equivalente, porque `Staged` y `BusyGuard` limpian en el `Drop`. Se espera a la descarga para garantizar el orden de la respuesta, no la limpieza.
- **El borrado no queda en la tabla `actions`** (MEDIO de SEC, RF-08.3). Se justifica por coherencia: ningún método de la ventana (`ReloadConfig`, `DismissAlert`, `PreviewVoice`, `SendText`, …) escribe en `actions`. Solo lo hace la ruta de las herramientas del modelo (`agent/turn/steps.rs`), que es lo que cubre RF-08.3. El borrado queda en `tracing` con la clave validada.
