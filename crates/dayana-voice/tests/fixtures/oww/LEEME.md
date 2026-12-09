# Fixtures de `OwwDetector` (T1c, #146, ADR-78)

Modelos ONNX diminutos hechos a propósito para las pruebas de `crates/dayana-voice/src/oww.rs` y
`crates/dayana-voice/tests/oww.rs`. **No son los modelos reales de «Dayana»** (esos viven en `models/`,
fuera de git). Tienen la extensión `.mdl` porque `.gitignore` ignora `*.onnx` y `*.bin`.

## Cómo se hicieron

```
models/entreno-oww/venv/bin/python -I crates/dayana-voice/tests/fixtures/oww/generar.py
```

Usa solo `onnx` y `numpy` del venv de entrenamiento; escribe los `.mdl` junto al script (opset 13, IR 8,
que lee también el ONNX Runtime 1.21 de Debian).

## Qué hace cada uno

Embedding de juguete: entrada `[1,76,32,1]` f32 → salida `[1,1,1,96]`: la media de cada una de las 32
bandas en el tiempo, repetida 3 veces.
Clasificador de juguete: entrada `[1,16,96]` → salida `[1,1]`: `sigmoide(suma ponderada)`.

| Archivo | Para qué |
|---|---|
| `embedding_ok`, `clasificador_ok` | válidos; pesos todos 0,001. Con silencio (mel = −8) puntúa 4,607e-6 (ONNX Runtime da 4,65e-6: sigmoide aproximada) |
| `clasificador_ordenado` | válido; pesos antisimétricos en el tiempo: pesa más lo reciente (comprueba el orden de los 16 embeddings) |
| `embedding_batch_dinamico`, `clasificador_batch_dinamico` | válidos con la dimensión de lote simbólica («N») |
| `embedding_entrada_mala` | entrada `[1,60,32,1]` |
| `embedding_salida_mala` | salida de 64 valores |
| `embedding_f64`, `clasificador_f64` | entrada y salida `double` |
| `embedding_nan` | salida NaN |
| `embedding_nan_con_silencio` | pasa la carga (con ceros), pero da NaN cuando el mel medio es menor que −1 (silencio): falla en marcha |
| `clasificador_entrada_mala` | entrada `[1,8,96]` |
| `clasificador_salida_mala` | salida `[1,2]` |
| `clasificador_fuera_de_rango` | salida en [2,3] |
| `clasificador_nan` | salida NaN |
| `basura.mdl` | bytes que no son ONNX |

`dayana.json` es una copia de los metadatos del modelo real (solo cifras, rutas y hashes; sin datos
personales), para probar `OwwMeta::parse`.
