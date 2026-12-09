# Fixtures del melspectrograma (T1a, #146, ADR-78 §2)

Valores de referencia del melspectrograma de openWakeWord, calculados con `torchlibrosa` + `librosa`
(NO con el `melspectrogram.onnx` de openWakeWord, por su licencia). Los lee `crates/dayana-voice/src/mel.rs`.

## Formato

Texto plano, una línea por clave: `clave v1 v2 v3 ...` (las matrices van aplanadas por filas).

| Archivo | Claves |
|---|---|
| `<caso>_1760.txt` (10 casos) | `samples` (1760 int16), `before` (8×32, dB antes de `x/10+2`), `after` (8×32, tras `x/10+2`) |
| `hann_400.txt` | `values` (400, Hann periódica) |
| `mel_bank_32x257.txt` | `rows` (32×257, banco Slaney 60-3800 Hz) |

## Regenerar

Los orígenes (JSON) están en `models/entreno-oww/fixtures-mel/`, fuera de git. Si hay que regenerarlos:

```
cd models/entreno-oww && nice -n 10 venv/bin/python scripts/gen_fixtures.py      # genera los JSON
venv/bin/python -I ../../crates/dayana-voice/tests/fixtures/mel/convertir.py \
    fixtures-mel ../../crates/dayana-voice/tests/fixtures/mel                    # los pasa a texto
```

Detalle de los parámetros y de las versiones usadas: `models/entreno-oww/fixtures-mel/PARAMS.md`.
