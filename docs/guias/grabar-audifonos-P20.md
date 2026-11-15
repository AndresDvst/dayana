# Grabar «Dayana» con los audífonos (recalibrar P-20)

**Fecha:** 2026-11-15 · **Para:** Andrés, en su PC · **Por qué:** con el micrófono interno hay un zumbido de unos 290 Hz y la voz apenas sale del ruido (unos 1,3 dB), así que la frase nunca termina. Con los audífonos de 3,5 mm la voz se ve bien (unos 7,9 dB), pero las referencias actuales se grabaron con el micro interno y no detectan. Ver `docs/planes/fase-3.md` §4.2 y la unidad M9 de `docs/planes/mejora-f1-f3.md`.

Son unos **15 minutos de voz y 30 minutos de ambiente**. Las grabaciones se quedan en tu PC, en `~/dayana-grabaciones-audifonos/`, y **no van al repositorio**. No se toca `~/.local/share/dayana/models/wake/` hasta que el banco diga que las nuevas valen.

## 1. Preparar

1. Conecta los audífonos y, en **Configuración → Sonido → Entrada**, elige su micrófono.
2. Comprueba que es la entrada por defecto:
   ```
   wpctl inspect @DEFAULT_AUDIO_SOURCE@ | grep -E 'node.description|node.name'
   ```
   Debe salir la entrada de los audífonos (`headset`), no `internal`.
3. **Usa el mismo volumen de entrada para grabar y para el uso diario.** Si luego lo cambias mucho, hay que recalibrar.
4. Crea las carpetas y una función para grabar (pégalo en la terminal):
   ```
   D=~/dayana-grabaciones-audifonos
   mkdir -p "$D"/{entrenamiento,positivos,parecidas,ambiente}
   rec() { timeout --signal=INT "$2" pw-record --rate 16000 --channels 1 --format s16 "$1"; }
   nivel() { python3 -I -c 'import wave,array,sys;w=wave.open(sys.argv[1]);a=array.array("h",w.readframes(w.getnframes()));p=max(abs(x) for x in a)/32768;c=sum(abs(x)>=32000 for x in a)/len(a);print(f"pico {p:.2f} · recortado {100*c:.1f} %")' "$1"; }
   ```

## 2. Prueba de nivel

```
rec "$D/prueba.wav" 4; nivel "$D/prueba.wav"
```
Di «Dayana» con tu voz normal, a la distancia habitual. **Lo bueno:** pico entre 0,30 y 0,90 y recortado 0,0 %. Si el pico pasa de 0,9 o hay recorte, baja el volumen de entrada y repite. Si el pico no llega a 0,2, súbelo.

## 3. Grabar

En cada paso, la grabación empieza al pulsar Intro. Espera medio segundo y habla.

**8 referencias (2,5 s cada una):** di solo «Dayana», como lo dirías de verdad. Varía un poco el tono.
```
for i in 1 2 3 4 5 6 7 8; do read -p "Referencia $i: Intro y di «Dayana»"; rec "$D/entrenamiento/dayana_$i.wav" 2.5; done
```

**10 positivos (4 s cada uno):** alterna «Dayana», «Dayana, ¿estás ahí?» y «Dayana, ¿qué hora es?».
```
for i in $(seq 1 10); do read -p "Positivo $i: Intro y di la frase"; rec "$D/positivos/pos_$i.wav" 4; done
```

**10 parecidas (2,5 s cada una):** «Diana», «Daniela», «mañana», «ya está», «dame una», «Mariana», «Dayanara», «la llama», «ya va», «día uno». Una por archivo.
```
for i in $(seq 1 10); do read -p "Parecida $i: Intro y di una palabra"; rec "$D/parecidas/par_$i.wav" 2.5; done
```

**Ambiente (30 min):** deja los audífonos puestos o cerca, haciendo vida normal (teclear, tele, alguien hablando). No digas «Dayana».
```
rec "$D/ambiente/ambiente_30min.wav" 1800
```

## 4. Comprobar

```
for f in "$D"/entrenamiento/*.wav; do printf "%s: " "$(basename "$f")"; nivel "$f"; done
```
Ninguna debe tener recorte. Cuando acabes, dímelo («listo, grabé con los audífonos»). Yo paso el banco en tu PC, te enseño los resultados y, con tu aprobación, instalo las referencias nuevas y ajusto `wake_threshold`.

**Reglas de oro:** no pegues claves en el chat. Las grabaciones son tuyas y no salen de tu PC.
