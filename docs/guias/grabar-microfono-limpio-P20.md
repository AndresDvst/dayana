# Grabar «Dayana» por el micrófono limpio (recalibrar P-20)

**Fecha:** 2026-11-15 · **Para:** Andrés, en su PC · **Por qué:** el micrófono interno en crudo tiene mucho siseo de preamplificador (voz/ruido de unos 3,8 dB). Por el **«Micrófono limpio (WebRTC)»**, el mismo procesado que usa Meet, sube a unos 24 dB sin recorte. Las referencias se graban por la misma entrada que usará Dayana. Ver `docs/planes/fase-3.md` §4.2 y la unidad M9 de `docs/planes/mejora-f1-f3.md`.

**Sin audífonos.** Son unos **15 minutos de voz y 30 minutos de ambiente**. Las grabaciones se quedan en tu PC, en `~/dayana-grabaciones-limpias/`, y **no van al repositorio**. No se toca `~/.local/share/dayana/models/wake/` hasta que el banco diga que las nuevas valen.

## 1. Preparar

1. **Desenchufa los audífonos.** Con ellos puestos, la entrada pasa a «Micrófono acoplado a auriculares» y no vuelve sola.
2. En **Configuración → Sonido → Entrada**, el micrófono interno con el volumen en un **35-45 %**. Más alto, entra el refuerzo de +20 dB y satura.
3. Comprueba que existe la fuente limpia y que **no** es la entrada por defecto (AR-01: si lo es, el botón de micrófono de GNOME y Meet dependen del filtro de Dayana). La grabación usa `--target`, así que no hace falta que sea la de por defecto:
   ```
   wpctl status | grep -n "dayana_microfono_limpio\|Micrófono limpio"
   wpctl inspect @DEFAULT_AUDIO_SOURCE@ | grep -E 'node.description|node.name'
   ```
   Lo primero debe encontrar «Micrófono limpio (WebRTC)». Lo segundo debe ser el **micrófono real** (`alsa_input…`), nunca `dayana_microfono_limpio`. Si sale la limpia, sigue `docs/planes/exploraciones/AR-01.md`, paso A.
4. Crea las carpetas y las funciones de grabar (pégalo en la terminal):
   ```
   D=~/dayana-grabaciones-limpias
   mkdir -p "$D"/{entrenamiento,positivos,parecidas,ambiente}
   rec() { timeout --signal=INT "$2" pw-record --target dayana_microfono_limpio --rate 16000 --channels 1 --format s16 "$1"; }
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

**Ambiente (30 min):** deja el portátil donde lo usas, haciendo vida normal (teclear, tele, alguien hablando). No digas «Dayana».
```
rec "$D/ambiente/ambiente_30min.wav" 1800
```

## 4. Comprobar

```
for f in "$D"/entrenamiento/*.wav; do printf "%s: " "$(basename "$f")"; nivel "$f"; done
```
Ninguna debe tener recorte. Cuando acabes, dímelo («listo, grabé»). Yo paso el banco en tu PC, te enseño los resultados y, con tu aprobación, instalo las referencias nuevas y ajusto `wake_threshold`.

**Reglas de oro:** no pegues claves en el chat. Las grabaciones son tuyas y no salen de tu PC.
