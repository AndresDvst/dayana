# MB-08b · Voces por D-Bus, solo para la ventana (`VoiceCatalog`, `DownloadVoice`, `DeleteVoice`)

**Fecha:** 2026-11-16 · **Fase:** mejora del PC (voz) · **Plan:** `docs/planes/mejoras-pc-plan.md`, fila MB-08 (partida en MB-08a y MB-08b). **Requisitos:** RF-06.7 y RF-05. **Decisiones:** ADR-45, D-35 y D-36. **Exploración:** `docs/planes/exploraciones/MB-08b.md`.

**Estado:** commits RED `f8f0018`, GREEN `ad4a74d` y arreglos de la G2 `3b8202a`, fusionados en `main` con `3621be7`. G1 ×3 con `main` dentro: 3 837 ×3, 0 fallos, `cargo deny check` ✅, `unsafe` = 3. G2 completa (SEC, R, PT y SF): APTO en los cuatro, sin CRÍTICO ni ALTO. La ventana (MB-09) y la G3, pendientes.

## Qué se construyó y por qué

La conexión por D-Bus del núcleo de voces de MB-08a. Tres métodos, solo para la ventana (`Window`): `VoiceCatalog() -> a(sst)`, `DownloadVoice(s)` y `DeleteVoice(s)`. Así la ventana de ajustes puede listar, descargar y borrar voces de Piper (RF-06.7). Un modelo no puede llamarlos (RF-05): el filtro de quién llama los deja fuera.

## Archivos

Según `git show --stat 3621be7`:

- **`crates/dayana/src/dbus/voices.rs`** (nuevo): los tres métodos, cada uno con `check_caller` al principio, y `voice_error_to_dbus`.
- **`crates/dayana/src/dbus.rs`:** `busy_for_reload` tiene en cuenta las voces ocupadas.
- **`crates/dayana/src/policy/caller.rs`:** los tres métodos en las tablas, solo `Window`.
- **`crates/dayana/src/voices.rs`, `daemon.rs` y `main.rs`:** API mínima de `Voices`, instancia en `serve` y preparación de la carpeta al arrancar.
- **`crates/dayana-common/src/dbus_api.rs`:** los tres métodos en el proxy, con pruebas de contrato.
- **`crates/dayana/tests/security_callers.rs`:** lista `METHODS` con los tres métodos.
- **`crates/dayana/src/dbus_voices_tests.rs`** (nuevo): 25 pruebas.

## Decisiones y desvíos

- **Instancia:** un `Arc<Voices>` que llega con `with_voices(arc, voz_de_arranque)`, igual que `with_google`. Sin `with_voices`, los tres métodos dan `Failed`.
- **Catálogo:** uno a la vez (`try_lock`); un segundo da `LimitsExceeded`. Se cancela si la ventana se va o si el demonio se apaga.
- **Errores:** `voice_error_to_dbus(op, …)` da textos fijos por operación (catálogo, descarga o borrado), sin la clave, la URL ni la ruta. Es el único sitio que registra.
- **Descarga:** con `reloading` da `LimitsExceeded`. Se cancela si la ventana se va (`sender_gone`) o al apagar (un `child_token` de `shutdown`), esperando a que `Staged` limpie.
- **Borrado:** no borra la voz en uso ni la de `config.toml`, que se lee en cada borrado. Si `config.toml` es ilegible, da `Failed` sin borrar. Con `reloading` da `LimitsExceeded`.
- **`ReloadConfig`:** con una descarga o un borrado en curso da `LimitsExceeded`.
- **Al arrancar:** `prepare_models_dir` crea la carpeta con permisos 0700 y borra los `.part` viejos. Va después de tomar el nombre del bus, para que un segundo Dayana no borre la descarga viva del primero. No es fatal.
- **Borrado fuera de `actions`:** por coherencia. Ningún método de la ventana escribe en esa tabla (ver hallazgos).

## Pruebas y verificación

- **25 pruebas** en `src/dbus_voices_tests.rs`, más `tests/security_callers.rs` y las tablas de `caller.rs`.
- **RED `f8f0018`** antes del GREEN `ad4a74d`.
- **G1 ×3 con `main` dentro:** 3 837 ×3, 0 fallos, `cargo deny check` ✅, `unsafe` = 3.

## Hallazgos de la revisión y cómo se resolvieron

Revisores: SEC, R, PT y SF. Ninguno encontró CRÍTICO ni ALTO.

- **SEC:** «solo `Window`» basta como barrera del borrado. La confirmación de MB-09 es una ayuda de uso, no la barrera. No se limitan las descargas con Meet.
- **PT:** 13 de 15 mutaciones detectadas. Una era equivalente (soltar el futuro, porque `Staged` limpia en el `Drop`) y otra se cubrió con una prueba de fuente.
- **Arreglos en `3b8202a`:**
  - prueba del orden de arranque;
  - textos de error fijos por operación;
  - catálogo cancelable;
  - el borrado mira `reloading`;
  - un `shortcut:` en el caso límite de `ReloadConfig` justo al empezar una descarga;
  - comentario de cabecera corregido.
- **Justificado por escrito en el plan:**
  - la confirmación la pide la ventana, y MB-09 tiene que probar que el botón Eliminar pasa siempre por el `AdwAlertDialog`;
  - el borrado no va a `actions`, porque ningún método de la ventana escribe ahí; queda en `tracing` con la clave validada;
  - la E/S síncrona al borrar: lecturas de 64 KiB como mucho y dos `unlinkat`, en disco local, solo a petición de la ventana;
  - las descargas con Meet no se limitan. Límite conocido: el ancho de banda compite con un Whisper remoto en Meet.

## Atajos (`shortcut:`) y pendientes

- **Un `shortcut:`:** el caso límite de `ReloadConfig` justo al empezar una descarga.
- **MB-09 (la ventana):** pondrá un plazo de 15 minutos a la descarga y la confirmación en el `AdwAlertDialog`.
- **G3 en la VPS:** RSS en reposo tras el catálogo y tras una descarga (TLS puede subirlo; límite CC-01 de 100 MB).
- **G3 en el PC:** desde la ventana, descargar y borrar `es_ES-davefx-medium`, y cerrar la ventana a mitad de una descarga sin dejar `.part`.

## Cómo comprobarlo a mano

1. Hasta MB-09 no hay ventana. Desde la terminal, los tres métodos dan `AccessDenied`, porque solo acepta `Window`.
2. En la VPS, tras el catálogo y tras una descarga: RSS en reposo por debajo de 100 MB.
3. En el PC, desde la ventana de MB-09: descargar `es_ES-davefx-medium`, borrarla (con la confirmación) y comprobar que no queda ningún `.part` si se cierra la ventana a mitad de la descarga.
