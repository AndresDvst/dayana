"""Convierte los JSON de referencia (models/entreno-oww/fixtures-mel/) a texto plano para Rust.

Uso: python -I convertir.py <carpeta_json> <carpeta_destino>
Formato: una línea por clave, `clave v1 v2 v3 ...` (matrices aplanadas por filas).
"""
import json, sys, pathlib

src, dst = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
flat = lambda m: [v for row in m for v in row] if m and isinstance(m[0], list) else m
fmt = lambda xs: " ".join(repr(x) for x in xs)
for f in sorted(src.glob("*.json")):
    d = json.loads(f.read_text())
    if "samples_i16" in d:
        lines = [("samples", d["samples_i16"]), ("before", flat(d["expected_before_db"])),
                 ("after", flat(d["expected_after"]))]
    elif "values" in d:
        lines = [("values", d["values"])]
    else:
        lines = [("rows", flat(d["rows"]))]
    (dst / (f.stem + ".txt")).write_text("".join(f"{k} {fmt(v)}\n" for k, v in lines))
