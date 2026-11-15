# Sesión R-4: llamada de prueba de Meet (C1 y C2)

Hay que hacerla en **tu PC**, con Debian 13, GNOME 48, PipeWire y Microsoft Edge. Dura entre 10 y 15 minutos.

Sirve para confirmar con datos reales lo que el núcleo de Meet (F5-U07) supone con datos inventados. Mientras no esté hecha, U07 no pasa su G2 ni se fusiona, y U08a, U08b y U10 esperan detrás.

Ninguna de estas órdenes instala ni cambia nada del sistema. Solo leen PipeWire y escriben en `/tmp`. Al final se borra todo.

## Antes de empezar

- Una llamada de Meet de prueba **abierta en Edge**. Vale una reunión tuya a solas, con el micrófono y el sonido del sistema activos.
- Algo que suene en la llamada: tu propia voz con el eco de otra pestaña, un vídeo compartido o una segunda persona.
- Una terminal.

## 1. El volcado de PipeWire durante la llamada (C1 y C2)

Con la llamada en marcha y sonando:

```bash
time pw-dump > /tmp/pw-dump-meet.json
ls -l /tmp/pw-dump-meet.json
```

Anota dos datos para C2:

- el **tiempo real** que dice `time`;
- el **tamaño** del archivo.

El límite previsto es de 4 MiB y 5 s.

Después busca los nodos de salida de audio de las aplicaciones:

```bash
python3 - /tmp/pw-dump-meet.json <<'PY'
import json, sys
for o in json.load(open(sys.argv[1])):
    if o.get("type") != "PipeWire:Interface:Node":
        continue
    p = (o.get("info") or {}).get("props") or {}
    if p.get("media.class", "").startswith("Stream/"):
        print(p.get("media.class"), "|", p.get("application.name"), "|",
              "serial =", repr(p.get("object.serial")), "|", p.get("node.name"))
PY
```

Anota para C1:

1. El **`application.name` exacto de Edge**. El código supone ahora `Microsoft Edge`.
2. **Cuántos** nodos `Stream/Output/Audio` tiene Edge durante la llamada.
3. Si `object.serial` sale como **número** (por ejemplo `612`) o como **texto** (por ejemplo `'612'`).

## 2. Grabar unos segundos de lo que suena en Edge (C1)

Toma el serial de Edge del paso anterior. Si hay varios, usa el más alto.

```bash
SERIAL=612   # cámbialo por el tuyo
timeout 10 pw-record --target="$SERIAL" -P '{ node.dont-reconnect = true }' \
  --rate 16000 --channels 1 --format f32 /tmp/prueba-edge.wav
echo "salida: $?"
ls -l /tmp/prueba-edge.wav
```

Anota:

- si **acepta** `--target=<serial>` y `-P '{ node.dont-reconnect = true }'`, o qué error da;
- si el archivo tiene datos: debería pesar unos 640 KB en 10 s;
- *(opcional)* escúchalo con `pw-play /tmp/prueba-edge.wav`. Tiene que oírse **la llamada**, no tu micrófono.

## 3. Silencios y colgar (C1)

1. Repite la grabación del paso 2 **con la llamada en silencio** 10 segundos. Anota si `pw-record` sigue grabando o termina solo, lo que significaría que Edge cierra el stream en los silencios.
2. Lanza la grabación sin `timeout` y **cuelga la llamada** a mitad:

   ```bash
   pw-record --target="$SERIAL" -P '{ node.dont-reconnect = true }' \
     --rate 16000 --channels 1 --format f32 /tmp/prueba-colgar.wav
   ```

   Anota si `pw-record` **termina solo** al colgar, y con qué código (`echo $?`), o si se queda esperando. Si se queda esperando, ciérralo con Ctrl+C.

## 4. Limpieza

```bash
rm -f /tmp/pw-dump-meet.json /tmp/prueba-edge.wav /tmp/prueba-colgar.wav
```

## Qué me tienes que pasar

Basta con un mensaje con estas líneas, sin el volcado ni el audio:

```
C2: pw-dump tardó ___ s y pesa ___ KB
C1: application.name de Edge = "_____"
C1: nodos Stream/Output/Audio de Edge en la llamada = ___
C1: object.serial es número / texto
C1: --target y -P aceptados: sí / no (error: ___)
C1: la grabación tiene audio de la llamada: sí / no
C1: en silencio, pw-record sigue / termina solo
C1: al colgar, pw-record termina solo (código ___) / se queda esperando
```

Con eso cierro C1 y C2:

- ajusto `EDGE_APP` y los topes si hace falta;
- lanzo la G2 de U07 y la fusiono;
- sigo con U08a, U08b y U10.

Si `--target` no acepta el serial o no existe `dont-reconnect`, el diseño vuelve al `architect` (R-47).
