# MB-08a · Núcleo de voces de Piper: catálogo, descarga verificada y borrado (mejora de F5, RF-06.7)

**Fecha:** 2026-11-16 · **Fase:** mejora de la fase 5 (carril 1) · **Plan:** `docs/planes/mejoras-pc-plan.md`, fila MB-08 (partida en MB-08a y MB-08b). **Requisitos:** RF-06.7, RF-05. **Decisiones:** ADR-45, D-35 y D-36.

**Estado:** commits RED `fc3c061`, GREEN `52a00fa` y arreglos `5227152`, fusionados en `main` con `f5aa20e`. G1 de la unidad: 3 186 pruebas. G1 ×3 antes de fusionar (con main dentro): 3 241 ×3, 0 fallos, banco 219, fmt, clippy y deny ✅, `unsafe` = 3. G1 final, con MA-03 y la limpieza de F5 dentro: 3 274, 0 fallos. G2 completa (R, SEC, SF, PT y TD), por ser de riesgo alto: APTO en los cinco, sin CRÍTICO ni ALTO.

## Qué se construyó y por qué

El núcleo de las voces de Piper, sin D-Bus. Dayana puede listar voces del catálogo de Hugging Face, descargarlas con verificación y borrarlas. Así el usuario puede cambiar de voz sin tocar archivos a mano (RF-06.7). Un modelo no puede disparar la descarga ni el borrado por su cuenta: la acción pasa por aprobación (RF-05).

Piezas:

- **Catálogo:** `voices.json` de Hugging Face, con un tope de 4 MiB y un plazo de 30 s. Solo se listan voces de la familia `es`. Las etiquetas se sanean y se cortan a 60 caracteres.
- **Descarga verificada:** md5 a mano (RFC 1321) y comprobación de `size_bytes`. Las redirecciones se siguen a mano, hasta 5. Solo se acepta https hacia `huggingface.co` o `*.hf.co`, sin puerto explícito ni credenciales en la URL. Tope de 200 MB. `statvfs` exige el tamaño más un 10 %.
- **Escritura segura:** el `.part` se crea con modo 0600 con `openat` `O_EXCL|O_NOFOLLOW`, se sincroniza con `fsync` y se renombra con `renameat` `NOREPLACE`. Solo hay una descarga a la vez, con un plazo de 15 min y cancelación. El guardia `Staged` borra lo creado en cualquier fallo.
- **Borrado:** `unlinkat` sobre el descriptor de `models_dir`, sin seguir enlaces. La voz en uso o la de la configuración da `InUse`.

Archivos: `crates/dayana/src/voices.rs` (nuevo), con `pub mod voices;` en `crates/dayana/src/lib.rs`, y `crates/dayana/tests/voices.rs`.

## Decisiones y desvíos

- **D-35, md5 y tamaño, sin sha256:** la huella viene de huggingface.co por TLS. Quien pudiera falsificar los bytes también podría cambiar el catálogo. SEC lo aceptó. Queda como límite conocido.
- **D-36:** los campos de `Options` son públicos porque las pruebas de integración los necesitan. En producción solo se usa `production()`.
- **Servidor de pruebas propio:** el `test_server` del crate es `#[cfg(test)]` y atiende una sola conexión. Por eso `tests/voices.rs` tiene su propio servidor local de varias conexiones.
- **Llamadas al sistema de archivos:** `openat`, `renameat` y `unlinkat` van en línea. Lo lento va en `spawn_blocking`, para que una cancelación no se cruce con un renombrado.
- **`remove_stale_parts` sin llamar:** la función existe, pero su llamada desde `main.rs` es de MB-08b.

## Archivos

- **`crates/dayana/src/voices.rs`:** nuevo, con el catálogo, la descarga, el borrado y `remove_stale_parts`.
- **`crates/dayana/src/lib.rs`:** `pub mod voices;`.
- **`crates/dayana/tests/voices.rs`:** 53 pruebas nuevas.

## Pruebas y verificación

- **Pruebas nuevas:** 53 en `tests/voices.rs`. Sin red real: el catálogo y las descargas se sirven desde un servidor local de pruebas.
- **G1 de la unidad:** 3 186 pruebas.
- **G1 ×3 antes de fusionar (con main dentro):** 3 241 ×3, 0 fallos, banco 219, fmt, clippy y deny ✅, `unsafe` = 3.
- **G1 final (con MA-03 y la limpieza de F5 dentro):** 3 274 pruebas, 0 fallos.
- **Mutaciones (PT):** 20 de 28 detectadas antes de los arreglos. Las que sobrevivían eran defensas dobles, más el comodín de hosts.

## Hallazgos de la revisión y cómo se resolvieron

Revisores: R, SEC, SF, PT y TD. Todos APTO, sin CRÍTICO ni ALTO.

- **MEDIO (los cuatro revisores), arreglado:** volver a bajar una voz instalada podía dejarla borrada. Ahora da `AlreadyInstalled` antes de usar la red, y `renameat` `NOREPLACE` cubre las carreras. Hay una prueba determinista de la carrera (`Route::Hook`).
- **MEDIO, arreglado:** un `.part` huérfano bloqueaba esa voz. Ahora se borra al empezar esa descarga.
- **MEDIO de TD, arreglado:** un comodín `*` o `*hf.co` aceptaba cualquier host. Ahora solo vale `*.`.
- **MEDIO de SF, arreglado:** los avisos no decían qué archivo fallaba. Ahora lo dicen.
- **MEDIO de PT, arreglado:** la mutación `contains` del comodín sobrevivía. Ahora hay hosts trampa y `file://` en las pruebas.
- **MEDIO de TD, justificado:** los campos públicos de `Options` (D-36).
- **BAJO, arreglados:**
  - borrar durante una descarga da `Busy`;
  - un `debug!` con las entradas del catálogo omitidas;
  - comentarios `///`;
  - pruebas de cuerpo corto, de `content-length` que miente y de `models_dir` enlazada.
- **Límite conocido:** `NOREPLACE` solo está probado en el sistema de archivos de la VPS.

## Pendientes para MB-08b

- Llamar a `remove_stale_parts` al arrancar.
- `ReloadConfig` → `LimitsExceeded` durante una descarga.
- Pasar `VoiceError` a errores D-Bus: `InvalidKey` → `InvalidArgs`; `Busy`, `TooLarge` y `NoSpace` → `LimitsExceeded`; el resto → `Failed`.
- Registrar los errores.
- Crear `models_dir` con permisos 700 si no existe (o que lo haga el instalador de F6).

## Cómo comprobarlo a mano

Hasta MB-08b no hay forma de llamarlo desde la ventana. La G3 en el PC (descargar `es_ES-davefx-medium`) va con MB-08b y MB-09.
