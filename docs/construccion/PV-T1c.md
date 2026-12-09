# PV-T1c · Detector openWakeWord propio en Rust (T1c del plan de voz, #146)

## Qué se construyó y por qué
T1c del plan de voz (#146, ADR-78): `OwwDetector`, el detector de «Dayana» con openWakeWord propio, sin grabaciones del usuario. Encadena el mel de T1a, un *embedding* ONNX y el clasificador `dayana.onnx`. **Nada lo usa todavía**: el cableado es de T2. Lo implementaron subagentes de Claude (`tdd-guide` en RED y `gan-generator` en GREEN; no opencode ni Grok).

## Archivos
- `crates/dayana-voice/src/oww.rs` (nuevo): `OwwDetector` y `OwwMeta::parse` de `dayana.json`.
- `crates/dayana-voice/src/vad/mod.rs`: `shared_environment`, el mismo entorno ONNX y la misma `check_library` que usa el VAD.
- `crates/dayana-voice/Cargo.toml` y `Cargo.lock`: `serde_json = "1"` (ya estaba en el árbol; solo +1 línea en el lock).
- Pruebas: 15 de integración (`tests/oww.rs`) y 7 unitarias, con modelos de juguete `.mdl` generados con `generar.py`. La extensión es `.mdl` porque `.gitignore` ignora `*.onnx` y `*.bin`.

## Flujo
- `FRAME_SAMPLES` = 512; se acumulan bloques de 1280 muestras.
- Ventana mel de 1760 muestras (480 de contexto), 76 tramas.
- Un *embedding* cada 8 tramas; el clasificador mira los últimos 16 *embeddings*.
- Primer score en la trama 64; evaluaciones en la 66, etc. (en la 67 no se evalúa).
- El filtro de 2 aciertos seguidos lo hace `VoiceGated`, no el detector.
- Sin prefijo de ruido: era solo del entrenamiento.

## Decisiones
- La carga usa `commit_from_memory` con bytes ya verificados. La verificación sha256 contra `PINNED`, `check_user_dir`, la descarga y `detector()` son de T2.
- Una aserción del RED se corrigió en GREEN (trama 67 sin evaluación); `pr-test-analyzer` confirmó que es correcta.
- En Windows las 18 pruebas de integración van con `ignore`: necesitan `onnxruntime.dll` del PC y se prueban en T2.

## Pruebas y verificación (G1 ligera)
- `cargo fmt` ✅, clippy Linux ✅, clippy Windows ✅, `cargo deny check` ✅.
- `cargo test -p dayana-voice`: 305 lib + 18 oww ✅; con `--features bench`, además 29 del banco ✅.
- Wine `-p dayana-voice`: 308 ok, 18 ignoradas ✅.

## Hallazgos de la revisión (G2)
Revisores: `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer`, `security-reviewer` y `type-design-analyzer`. Sin CRÍTICO.
- **ALTO** (`silent-failure-hunter`): un modelo que falla siempre dejaba al detector mudo con un solo aviso. Arreglado con `consecutive_failures` (accesor público; aviso en el primer fallo y cada 250; causas separadas; `last_score = None` y cola vaciada tras un error) y 3 pruebas con `embedding_nan_con_silencio.mdl`.
- Re-revisión (silent-failure-hunter): ALTO resuelto, sin CRÍTICO ni ALTO nuevos. Cuatro BAJO más (el contador sigue >0 durante los 16 bloques de recalentamiento, una trama de longitud incorrecta persistente no lo sube, `reset` repite el aviso, falta una prueba de la cola vaciada) fueron a #154.
- 12 MEDIO/BAJO, como subtareas en la lista de deuda de voz (#154).

## Pendiente para T2
- sha256 contra `PINNED` también del JSON, y topes de lectura.
- `check_user_dir` en `models/wake-oww/`.
- Canal de salud del detector hasta `VoiceGated` y la isla.
- Prueba `#[ignore]` con los modelos reales (formas `[1,76,32,1]→[1,1,1,96]` y `[1,16,96]→[1,1]`).
- Medir RAM y CPU en el i5-7300U (CC-01).

## Cómo comprobarlo a mano
`CARGO_BUILD_JOBS=3 cargo test -p dayana-voice --test oww` (Linux; necesita `/usr/lib/x86_64-linux-gnu/libonnxruntime.so.1.21`).
