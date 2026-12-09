"""Genera los modelos de juguete de las pruebas de OwwDetector (T1c, #146).

Uso, desde la raíz del proyecto (con el venv de entrenamiento, que ya trae onnx y numpy):

    models/entreno-oww/venv/bin/python -I crates/dayana-voice/tests/fixtures/oww/generar.py

Escribe los `.mdl` junto a este script. Son modelos ONNX de verdad con otra extensión, porque
`.gitignore` ignora `*.onnx`. No tienen nada que ver con los modelos reales de «Dayana».
"""

import pathlib

import numpy as np
import onnx
from onnx import TensorProto as T
from onnx import helper as h
from onnx import numpy_helper as nh

OUT = pathlib.Path(__file__).resolve().parent
F32, F64 = T.FLOAT, T.DOUBLE


def const(name, arr):
    return nh.from_array(np.asarray(arr), name)


def save(name, nodes, inp, out, inits):
    graph = h.make_graph(nodes, name, [inp], [out], inits)
    model = h.make_model(graph, opset_imports=[h.make_opsetid("", 13)])
    model.ir_version = 8  # lo lee también ONNX Runtime 1.21 (el de Debian)
    onnx.checker.check_model(model)
    (OUT / f"{name}.mdl").write_bytes(model.SerializeToString())


def embedding(name, in_shape=(1, 76, 32, 1), out_len=96, dtype=F32, nan=False, batch=None, nan_below=None):
    """[1,76,32,1] -> [1,1,1,out_len]: media de cada banda en el tiempo, repetida hasta out_len.

    Con `nan_below`, los valores por debajo de ese umbral salen NaN (con ceros pasa la carga, con silencio falla).
    """
    shape = list(in_shape)
    if batch:
        shape[0] = batch  # dimensión de lote dinámica (nombre simbólico)
    n_t, n_b = in_shape[1], in_shape[2]
    reps = out_len // n_b
    nodes, x = [], "x"
    if dtype == F64:
        nodes.append(h.make_node("Cast", ["x"], ["xf"], to=F32))
        x = "xf"
    nodes += [
        h.make_node("Reshape", [x, "s_in"], ["flat"]),
        h.make_node("ReduceMean", ["flat"], ["mean"], axes=[0], keepdims=0),
        h.make_node("Concat", ["mean"] * reps, ["rep"], axis=0),
        h.make_node("Reshape", ["rep", "s_out"], ["y0"]),
    ]
    last = "y0"
    inits = [
        const("s_in", np.array([n_t, n_b], dtype=np.int64)),
        const("s_out", np.array([1, 1, 1, out_len], dtype=np.int64)),
    ]
    if nan:
        nodes.append(h.make_node("Add", [last, "nan"], ["y1"]))
        inits.append(const("nan", np.array([np.nan], dtype=np.float32)))
        last = "y1"
    if nan_below is not None:
        nodes += [
            h.make_node("Less", [last, "thr"], ["lt"]),
            h.make_node("Where", ["lt", "nan", last], ["y2"]),
        ]
        inits += [
            const("thr", np.array([nan_below], dtype=np.float32)),
            const("nan", np.array([np.nan], dtype=np.float32)),
        ]
        last = "y2"
    if dtype == F64:
        nodes.append(h.make_node("Cast", [last], ["y"], to=F64))
    else:
        nodes.append(h.make_node("Identity", [last], ["y"]))
    save(
        name,
        nodes,
        h.make_tensor_value_info("x", dtype, shape),
        h.make_tensor_value_info("y", dtype, [1, 1, 1, out_len]),
        inits,
    )


def classifier(name, weights, in_shape=(1, 16, 96), out_len=1, dtype=F32, nan=False, shift=0.0, batch=None):
    """[1,16,96] -> [1,out_len]: sigmoide(suma ponderada de los embeddings) (+ shift)."""
    shape = list(in_shape)
    if batch:
        shape[0] = batch
    n = in_shape[1] * in_shape[2]
    w = np.tile(np.asarray(weights, dtype=np.float32).reshape(n, 1), (1, out_len))
    nodes, x = [], "x"
    if dtype == F64:
        nodes.append(h.make_node("Cast", ["x"], ["xf"], to=F32))
        x = "xf"
    nodes += [
        h.make_node("Reshape", [x, "s_in"], ["flat"]),
        h.make_node("MatMul", ["flat", "w"], ["dot"]),
        h.make_node("Sigmoid", ["dot"], ["s0"]),
    ]
    inits = [
        const("s_in", np.array([-1, n], dtype=np.int64)),
        const("w", w),
    ]
    last = "s0"
    if shift:
        nodes.append(h.make_node("Add", [last, "shift"], ["s1"]))
        inits.append(const("shift", np.array([shift], dtype=np.float32)))
        last = "s1"
    if nan:
        nodes.append(h.make_node("Add", [last, "nan"], ["s2"]))
        inits.append(const("nan", np.array([np.nan], dtype=np.float32)))
        last = "s2"
    if dtype == F64:
        nodes.append(h.make_node("Cast", [last], ["y"], to=F64))
    else:
        nodes.append(h.make_node("Identity", [last], ["y"]))
    save(
        name,
        nodes,
        h.make_tensor_value_info("x", dtype, shape),
        h.make_tensor_value_info("y", dtype, [1, out_len]),
        inits,
    )


uniform = np.full(16 * 96, 0.001, dtype=np.float32)
# Pesos antisimétricos en el tiempo: un flujo constante da exactamente 0,5 y pesa más lo reciente.
ordered = np.repeat((np.arange(16, dtype=np.float32) - 7.5) * 0.002, 96)

# Válidos.
embedding("embedding_ok")
embedding("embedding_batch_dinamico", batch="N")
classifier("clasificador_ok", uniform)
classifier("clasificador_ordenado", ordered)
classifier("clasificador_batch_dinamico", uniform, batch="N")
# Rotos.
embedding("embedding_entrada_mala", in_shape=(1, 60, 32, 1))
embedding("embedding_salida_mala", out_len=64)
embedding("embedding_f64", dtype=F64)
embedding("embedding_nan", nan=True)
embedding("embedding_nan_con_silencio", nan_below=-1.0)
classifier("clasificador_entrada_mala", np.full(8 * 96, 0.001), in_shape=(1, 8, 96))
classifier("clasificador_salida_mala", uniform, out_len=2)
classifier("clasificador_f64", uniform, dtype=F64)
classifier("clasificador_fuera_de_rango", uniform, shift=2.0)
classifier("clasificador_nan", uniform, nan=True)
(OUT / "basura.mdl").write_bytes(b"esto no es un modelo ONNX")
print("listo")
