# PV-T1a · Melspectrograma de openWakeWord en Rust (T1a del plan de voz, #146)

## Qué se construyó y por qué
T1a del plan de voz (#146, ADR-78 §2, `docs/adr/ADR-78-openwakeword.md`): el melspectrograma de openWakeWord en Rust puro, sin FFT externa ni dependencias nuevas. Sirve para detectar «Dayana» sin grabaciones del usuario (openWakeWord propio), y por eso debe coincidir con el mel del entrenamiento. Lo implementaron subagentes de Claude (`tdd-guide` en RED, 5aefe5ea, y `gan-generator` en GREEN, dc6a2d8d).

API en `crates/dayana-voice/src/mel.rs`: `Mel::new`, `compute_db`, `compute` y `MelError::TooShort`.

Parámetros:
- sr 16000, n_fft 512, ventana Hann periódica de 400, hop 160, 32 bandas Slaney de 60 a 3800 Hz, potencia.
- 10·log10 con suelo 1e-10 y recorte `top_db` 80 sobre el máximo de TODA la llamada.
- Salida `x/10 + 2`.
- Tramas = (N−512)/160 + 1; la trama t usa las muestras [160t+56, 160t+456).

## Archivos
- `crates/dayana-voice/src/mel.rs` (nuevo) y `crates/dayana-voice/src/lib.rs` (1 línea).
- `crates/dayana-voice/tests/fixtures/mel/`: 10 casos de 1760 muestras, `hann_400.txt`, `mel_bank_32x257.txt`, `convertir.py` y `LEEME.md`. Texto plano, generados con torchlibrosa, NO con el `.onnx` de openWakeWord. `voz0..4` son senoides sintéticas, sin datos personales.

## Decisiones
- DFT directa de 257 bins, con tablas f32 (~0,86 MB) y acumulación en f64. Marcado en el código: `// shortcut: DFT directa O(N·K), mejorar solo si el perfil lo pide`.
- Sin dependencias nuevas.

## Pruebas y verificación
- 9 pruebas en `mel.rs`. Tolerancias: ≤ 0,05 dB antes de `x/10+2`, ≤ 5e-3 después y ≤ 1e-6 en las tablas.
- G1 ligera con `origin/main` fusionado: fmt ✅, clippy-L ✅, clippy-W ✅, `test -p dayana-voice` Linux 298/0 ✅, banco (`--features bench`) 327/0 ✅, Wine `-p dayana-voice` 301/0 ✅.
- G2: `rust-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`, sin CRÍTICO ni ALTO.

## Hallazgos de la G2
Los 11 MEDIO/BAJO van a la lista de deuda de voz (#154). Ejemplos:
- las muestras sobrantes se descartan sin avisar;
- la prueba de Hann mira una tabla que el cálculo no usa;
- solo hay valores de referencia con 1760 muestras;
- `LEEME.md` no permite regenerar desde un clon.

## Pendiente (no comprobado)
- Comparar este mel con el log-mel interno de Google (`referencia.npz`).
- Medir CPU y RAM reales en el i5-7300U.

## Cómo comprobarlo a mano
`cargo test -p dayana-voice --lib mel`
