# Sesión de voz · Fase 3 de Dayana

**Fecha de la guía:** 2026-11-15 · **Para:** Andrés, en su PC (Debian 13, GNOME 48, Wayland) · **Fuentes:** `docs/construccion/F3-cierre.md` («Pendiente en el PC del usuario»), `docs/construccion/F3-U04c.md`, `docs/construccion/F3-U07b.md`, `docs/construccion/F3-U08.md`, `docs/planes/fase-3.md` §4 (puntos 6 y 7) y §4.1, y el código de `crates/dayana/src/voice/`.

Esta sesión es la prueba real (G3) de la voz en tu PC: el micrófono, la activación por «Dayana», Whisper, Piper, la pausa con la pantalla bloqueada y la memoria. En la VPS no se puede hacer porque no hay micrófono ni escritorio.

**Esta guía son pasos, no resultados.** Anota lo que oyes y lo que ves en cada casilla, y pásame la plantilla de la sección 9. Las marcas entre paréntesis indican lo que **no consta** en las fuentes del proyecto.

**Marcas:**
- **⚠ pide aprobación:** toca algo fuera de la carpeta del proyecto (tu configuración, un archivo en tu casa, un registro) o cambia algo de tu sesión. Antes de hacerlo, dime «sí» o hazlo tú a mano.
- Las frases entre comillas son las que dices **en voz alta** a Dayana. Escribe en el registro las que Dayana responde.

Para los comandos, define una vez la ruta del repositorio en la terminal:

```
REPO="/ruta/a/Proyecto Dayana"
```

---

## 0. Antes de empezar

- **Necesitas sesión gráfica** (tu escritorio GNOME), micrófono y, si puedes, **audífonos**. Con altavoces, Dayana puede oírse a sí misma (R-7). Las pruebas de eco son opcionales (sección 8).
- **Lo que se graba con `stt = "groq"` sale del PC:** después de «Dayana», lo que dices se envía a Groq para transcribirlo (`stt` por defecto). Para las pruebas de RAM y latencia usa `stt = "local"` (sección 1.3). Lo que se oye antes de «Dayana» **nunca** sale del PC.
- **Mientras el demonio corre, la voz escucha.** Cuando termines, para el demonio con Ctrl+C.
- **Terminales:**
  - **Terminal A:** el demonio. Sus registros salen aquí.
  - **Terminal B:** `dayana-ui --send` (solo si quieres escribir en vez de hablar) y `busctl`.
  - **Terminal C** (opcional): mirar la memoria con `grep` y procesos.
- **Herramienta de registro:** `sqlite3` **no** está instalado en tu PC (comprobado el 2026-11-15). Para ver la tabla `actions` usa la pestaña **Registro** de la ventana de Dayana (desde F4). Si quieres `sqlite3`, instálalo tú (⚠), pero no hace falta.

---

## 1. Preparación

### 1.1 Código y binarios

```
cd "$REPO"
git pull
git merge-base --is-ancestor 9cbeef6 HEAD && echo "F4 incluida: ok"
cargo build --release --workspace
ls -l target/release/dayana target/release/dayana-ui target/release/dayana-stt
```

Lo que debe pasar: `F4 incluida: ok` y los tres binarios. Si ya compilaste para la guía de F2, con `git pull` basta: `cargo` solo recompila lo que cambió.

### 1.2 Modelos y piezas de la voz

Son las piezas que el demonio comprueba al arrancar (`check_pieces`). Comprueba que están (solo lectura):

```
ls -l ~/.local/share/dayana/models/ ~/.local/share/dayana/models/wake/
ls -l ~/.local/share/dayana/piper/piper
command -v pw-record pw-play && echo "PipeWire: ok"
echo "XDG_RUNTIME_DIR=$XDG_RUNTIME_DIR"
```

Lo que debe pasar:
- En `models/`: `ggml-small-q5_1.bin` (Whisper), `silero_vad.onnx`, `es_MX-claude-high.onnx` y su `.onnx.json` (Piper).
- En `models/wake/`: cuatro archivos `dayana_3.wav` a `dayana_6.wav` (las referencias de «Dayana»).
- `piper/piper` existe y es ejecutable.
- `pw-record` y `pw-play` existen y `XDG_RUNTIME_DIR` es `/run/user/<tu uid>`. Sin eso, `pw-record` no encuentra PipeWire.

Los permisos de `models/` deben ser de tu usuario, sin escritura de otros (ya están en `700`). Si el demonio dice «la voz no arrancó: falta …», la pieza que nombra es la que falta.

### 1.3 Configuración de la voz

Tu `config.toml` **no tiene** sección `[voice]` (comprobado el 2026-11-15). Eso significa valores por defecto: `stt = "groq"`, Whisper `ggml-small-q5_1.bin`, Piper `es_MX-claude-high` y el umbral del detector de 0,70.

> Nota (MA-09, 2026-11-15): desde MA-09 el valor por defecto de Piper es Daniela (`es_AR-daniela-high`), no `es_MX-claude-high`. Esta sección describe el estado del 2026-11-15 antes del cambio.
>
> Nota (AR-15, 2026-11-23): el umbral de serie del detector es **0,55** (decisión de Andrés del 2026-11-17), no 0,70. Donde esta guía dice 0,70, lee 0,55.

Para las pruebas de RAM y latencia, quieres Whisper **local**. ⚠ Pide aprobación: esto cambia tu configuración. Antes, mira el archivo (solo lectura):

```
grep -n "^\[voice\]" -A6 ~/.config/dayana/config.toml || echo "sin [voice]"
```

Después, añade al final de `~/.config/dayana/config.toml` (con tu editor):

```
[voice]
stt = "local"
```

Campos válidos de `[voice]`: `stt` (`groq`, `local`, `nvidia`, `openrouter`), `whisper_model`, `piper_voice` y `wake_threshold`. Un campo que no sea de esa lista hace que `config.toml` sea inválido, y el demonio dice «config.toml inválido» con la línea (por confirmar: que no arranque). Para volver al remoto, pon `stt = "groq"` o borra la sección.

**Importante:** si editas el archivo a mano, hay que **reiniciar el demonio** (Ctrl+C y volver a arrancar). Ajustes de la ventana sí recarga sin reiniciar, pero aquí no lo usamos.

Permisos del archivo (solo lectura): `stat -c '%a %n' ~/.config/dayana/config.toml` (debe seguir siendo `600`).

---

## 2. Arrancar la voz

### 2.1 Terminal A: el demonio

```
cd "$REPO"
./target/release/dayana
```

Lo que debe pasar, en el registro (terminal A):

- Aparece `voz: detector de "Dayana" con 4 referencias y umbral 0.55` (antes de AR-15 decía `0.7`). Es la línea clave de P-20: el detector cargó sus referencias y el umbral es el de `[voice]` o el de serie (0,55).
- **No** aparece `la voz no arrancó: falta …`. Si aparece, anota el nombre de la pieza que falta, y sigue con el modo texto (`--send`), que no depende de la voz.
- En la isla (si la extensión está activa), el estado es **«Dayana»**, el de escuchar en reposo.

Anota las primeras líneas del arranque que tengan `voz`. Si hay un `error` de la voz, no bloquea la sesión: el modo texto sigue.

### 2.2 Primera frase

Di, con voz clara y a un metro del micrófono:

> «Dayana, ¿qué hora es?»

Lo que debe pasar: la isla pasa a «Escuchando», luego «Pensando» y «Hablando», y Dayana responde con la hora en voz alta. Después vuelve a «Dayana».

---

## 3. Pruebas de punta a punta (plan §4, puntos 6 y 7)

Son las cuatro frases del criterio de la fase 3. Úsalas con la voz activa.

### 3.1 «Dayana, ¿qué hora es?»

- [ ] Responde en voz alta con la hora. Anota si tarda mucho (la latencia se mide en la sección 7).

### 3.2 «Dayana, borra ~/prueba-dayana.txt» → «sí» → a la papelera

Crea el archivo de prueba ⚠ (fuera del proyecto):

```
echo "prueba" > ~/prueba-dayana.txt
```

Di:

> «Dayana, borra ~/prueba-dayana.txt»

Lo que debe pasar:
- Dayana **no borra nada** todavía. Aparece la aprobación en la **isla** o en la **ventana**, y Dayana hace la pregunta **en voz alta**.
- Espera a que la pregunta acabe de sonar entera. Entonces di:

> «sí»

- El archivo va a la papelera: `ls ~/prueba-dayana.txt` falla, y `ls ~/.local/share/Trash/files/ | grep prueba-dayana` lo muestra.
- En la pestaña **Registro** de la ventana, la fila dice que la aprobó la voz.

**Caso «no» (opcional):** repite con el archivo otra vez, y di «no» cuando acabe la pregunta. El archivo debe seguir ahí.

Si la pregunta **no** llega a sonar entera (corte, error de Piper o de `pw-play`), un «sí» **no** debe aprobar nada. Si aprueba algo que no sonó entero, es un fallo de RF-05.4: anótalo y avísame.

- [ ] Caso «sí»: el archivo a la papelera, y la aprobación queda por la voz.
- [ ] Caso «no» (opcional): el archivo sigue.

### 3.3 «Dayana, para» a mitad de una respuesta

Di una pregunta que dé una respuesta larga:

> «Dayana, cuéntame con detalle la historia de Roma»

Cuando Dayana **ya esté hablando**, di:

> «Dayana, para»

Lo que debe pasar: la voz se corta **al instante**. El criterio del plan es menos de 0,3 s, medido a ojo: si lo oyes cortarse de golpe, es suficiente. En el registro con `DAYANA_DEBUG=1` (sección 5), aparece la marca `para`.

- [ ] La voz se corta al instante. Anota el tiempo que te parece.

### 3.4 «Dayana, instala glab» → ventana de `sudo`, y la voz dice «Te abrí una ventana para revisarlo»

> «Dayana, instala glab»

Lo que debe pasar:
- Dayana dice en voz alta: **«Te abrí una ventana para revisarlo»**. Es el texto de la voz; la isla dice «Te abrí una ventana para que lo revises».
- Se abre **la ventana de `sudo`**, con el comando exacto (`apt-get install -y glab`) y la explicación.
- **La voz no aprueba `sudo`.** Mientras la ventana está abierta, di «sí». **Nada debe instalarse.** La ventana sigue abierta.
- Pulsa **Cancelar** en la ventana de `sudo`. No instales nada desde aquí.

**Ojo:** `glab` ya está instalado en tu PC (comprobado el 2026-11-15). Puede que Dayana diga que ya está y no proponga `sudo`. Si es así, anótalo tal cual; no pasa nada. Lo que se prueba es que, si se abre la ventana, la voz no la aprueba.

- [ ] La voz dice «Te abrí una ventana para revisarlo» (o anota lo que dijo).
- [ ] El «sí» por voz no aprueba `sudo`. Cancelas la ventana.

---

## 4. Pantalla bloqueada, silencio y pausa (D-6, RF-05.4)

### 4.1 Pantalla bloqueada: la voz se pausa

1. Bloquea la pantalla (Super+L, o el botón de GNOME).
2. Di, con la pantalla bloqueada:

   > «Dayana, ¿qué hora es?»

Lo que debe pasar: **no responde.** La isla dice **«En pausa»** (si está la extensión). El micrófono está cerrado mientras la pantalla está bloqueada (D-6).

3. Desbloquea escribiendo la contraseña de **tu sesión en el diálogo de GNOME**. **Nunca la escribas en Dayana.**
4. Di otra vez «Dayana, ¿qué hora es?». Lo que debe pasar: vuelve a responder. La isla vuelve a «Dayana».

- [ ] Con la pantalla bloqueada no responde. La isla dice «En pausa» (o anota lo que ves).
- [ ] Al desbloquear vuelve a escuchar.

### 4.2 «sí» con la pantalla bloqueada no aprueba nada

Con una aprobación pendiente (repite 3.2: crea de nuevo `~/prueba-dayana.txt` y di «Dayana, borra ~/prueba-dayana.txt»):

1. Mientras la aprobación está pendiente, **bloquea la pantalla**.
2. Di «sí». Lo que debe pasar: nada. La voz no oye, o no aprueba.
3. Desbloquea. El archivo **sigue ahí**. La aprobación puede caducar (2 min) o puedes rechazarla en la isla o la ventana.

- [ ] Con la pantalla bloqueada, el «sí» no aprueba. El archivo sigue en su sitio.

### 4.3 Silenciar y quitar el silencio

Lo puedes hacer de dos formas:

- **Con la isla:** en el panel, **Silenciar** → la isla dice **«Silenciada»**. Di «Dayana, ¿qué hora es?»: no responde. Después, **Activar escucha** → vuelve a «Dayana», y la frase vuelve a funcionar.
- **Sin isla, con D-Bus** (solo si la isla no está):

  ```
  busctl --user call io.github.andresdvst.Dayana /io/github/andresdvst/Dayana io.github.andresdvst.Dayana1 SetMuted b true
  busctl --user call io.github.andresdvst.Dayana /io/github/andresdvst/Dayana io.github.andresdvst.Dayana1 SetMuted b false
  ```

Lo que debe pasar: con `true`, no responde; con `false`, vuelve a responder.

**Aviso:** «silencia» o «sube el volumen» en voz son del **sonido del sistema** (volumen de PipeWire), no de la voz de Dayana. Para silenciar la voz, usa la isla o el `busctl`.

- [ ] Silenciar: no responde. Quitar el silencio: vuelve a responder.

---

## 5. Falsas activaciones (P-20: como mucho 1 por hora)

Sin decir «Dayana», cada activación falsa es un fallo. Para contarlas, usa el registro de depuración:

1. Para el demonio (Ctrl+C) y arráncalo con el registro de depuración, guardado en un archivo ⚠ (en tu casa):

   ```
   cd "$REPO"
   DAYANA_DEBUG=1 ./target/release/dayana 2>&1 | tee ~/dayana-voz-registro.log
   ```

   Las claves salen como `***`. El registro de la voz **no** guarda texto ni audio.

2. Deja la voz encendida **una hora** con ruido normal: música a volumen normal, conversaciones sin decir «Dayana», la tele si la tienes, teclado. **No digas «Dayana»** en esa hora.
3. Cuenta las activaciones. Cada una deja una línea `voz: latencia` con la marca `detección`. En otra terminal:

   ```
   grep -c 'detección' ~/dayana-voz-registro.log
   ```

   (Por confirmar: el formato exacto de la línea; si no sale `detección`, busca `latencia` y mira la marca.)

Criterio: **como mucho 1 por hora.** Si hay más:
- Sube el umbral en `[voice]` de `config.toml` de 0,05 en 0,05 desde 0,55 (`wake_threshold = 0.60`), reinicia el demonio y repite la hora.
- Si sigue habiendo muchas, prueba `0.65`.
- **Cuidado:** subir el umbral también hace que te cueste más activarla. En el banco de F3-U04c, con 0,72 la detección baja a unos 80 % y con 0,74 a unos 70 %. Quédate con el **más bajo** que cumpla las falsas.

- [ ] Falsas activaciones en 1 h: ___ (criterio: ≤ 1).
- [ ] Umbral final: ___ (0,55, 0,60 o 0,65).

---

## 6. Memoria (CC-01)

El criterio de CC-01 es **≤ 100 MB en reposo** (solo escuchando). Con el detector cargado, en la VPS se midieron unos 12,6 MB. En tu PC hay que medirlo con voz real.

La forma sencilla (solo lectura, en la terminal C), con el demonio arrancado:

```
grep -E 'VmRSS|VmHWM' /proc/$(pgrep -x dayana)/status
```

- `VmRSS` es la memoria **ahora**.
- `VmHWM` es el **pico** desde que arrancó el demonio.

Mide en estos momentos:

| Momento | VmRSS (MB) | VmHWM (MB) | Criterio |
|---|---|---|---|
| **a.** En reposo, tras 5 min sin hablar | ___ | ___ | ≤ 100 MB |
| **b.** Tras **1 conversación** (unos 4-5 turnos con preguntas) | ___ | ___ | Pico (VmHWM) bajo ~750 MB |
| **c.** 60 s después de la conversación | ___ | — | Vuelve a **a** ± 5 MB |
| **d.** Tras **10 conversaciones** seguidas | ___ | ___ | — |
| **e.** 60 s después de la 10.ª | ___ | — | Vuelve a **a** ± 5 MB, sin crecer de forma sostenida |

Notas:
- **a → e**: la diferencia entre el reposo inicial y el final debe ser de ±5 MB. Si sube sin parar, anótalo: es una fuga.
- La estimación del plan §4.1 era de 50–55 MB con Silero cargado tras una conversación real. Si lo que mides en **b** o **d** pasa de eso, anótalo; no es un fallo por sí mismo si vuelve al reposo.
- Si VmRSS en reposo pasa de 100 MB, para y avísame.

**Opcional, criterio exacto del plan** (`scripts/measure-ram.sh`): (a comprobar, no consta que se haya probado con el demonio en un ámbito de `systemd-run`) arranca el demonio dentro de un ámbito con nombre y mídelo con el script:

```
systemd-run --user --scope --unit=dayana-dev ./target/release/dayana
scripts/measure-ram.sh dayana-dev.scope 100
```

El script sale con código `0` si el reposo cumple el límite de 100 MB, `1` si lo supera. Debe salir `0` tras 5 minutos en reposo, con `pw-record` dentro del ámbito.

- [ ] Reposo inicial: ___ MB. Criterio ≤ 100 MB.
- [ ] Tras 1 conversación: pico ___ MB; 60 s después ___ MB.
- [ ] Tras 10 conversaciones: ___ MB; 60 s después ___ MB (±5 MB de a).

---

## 7. Latencia de Whisper local (R-6)

El criterio de R-6: **una frase de 5 segundos se transcribe en menos de 3 segundos** en el i5. Con `stt = "local"` (sección 1.3) y el demonio arrancado con `DAYANA_DEBUG=1` (sección 5):

1. Di una frase de unos **5 segundos**, después de «Dayana»:

   > «Dayana, ¿qué hora es en este momento exactamente?»

2. En el registro, busca las dos marcas de latencia de esa frase:
   - `marca = "fin de frase"`: el momento en que terminas de hablar, según el VAD.
   - `marca = "texto"`: el momento en que llega la transcripción de Whisper.

   ```
   grep 'latencia' ~/dayana-voz-registro.log | tail -6
   ```

   Lo que cuentas es la diferencia de **hora** entre `fin de frase` y `texto`. El registro tiene la hora al principio de cada línea.

3. Repite **5 veces**. Anota las diferencias.

Criterio: **menos de 3 s** en cada una (o de media, si una sale algo más alta). Si falla:
- La bitácora de F3 prevé `ggml-base-q5_1.bin` (unos 60 MB, acierta menos). **No lo descargues tú ahora:** dímelo y lo decidimos.

Para comparar, si tienes clave de Groq en tu `secrets.toml`, prueba `stt = "groq"` y anota la latencia. Recuerda que con Groq, lo que dices sale del PC.

- [ ] Diferencias (s): ___ · ___ · ___ · ___ · ___ (criterio < 3 s).
- [ ] Con `stt = "groq"` (opcional): ___ s.

---

## 8. Otras comprobaciones (opcionales)

### 8.1 P-18: la voz

La voz instalada es `es_MX-claude-high`, provisional. Escúchala en varias frases («Dayana, ¿qué hora es?», una respuesta larga). Dime si te gusta. Si no, dime cuál quieres: en tu PC **no hay otra voz instalada**, y la instalaríamos juntos.

> Nota (MA-09, 2026-11-15): desde MA-09 el valor por defecto es Daniela (`es_AR-daniela-high`). Si `config.toml` no fija `piper_voice`, se usa Daniela; la antigua sigue instalada.

- [ ] La voz: me gusta / no me gusta. Motivo: ___

### 8.2 Eco con altavoces (R-7)

Solo si quieres comprobarlo, con **altavoces** a volumen bajo y medio:

> «Dayana, cuéntame con detalle la historia de Roma»

Mientras habla, ¿Dayana se oye a sí misma y responde a su propia voz (una activación falsa, o una orden que no diste)? Anótalo. Si pasa, usa audífonos.

- [ ] Eco: no / sí. Detalle: ___

### 8.3 Pitido al oír «Dayana»: no hay

En la fase 4 se quitó el pitido (CC-10.3, RF-03.4). **Decir «Dayana» no suena ningún pitido.** Si lo oyes, anótalo: no es lo esperado.

### 8.4 Grabar 10 frases «parecidas» (opcional, para calibrar después)

Son frases que suenan parecido a «Dayana» con **tu voz**. Sirven para calibrar después el detector (F3-U04c, con el banco). Con el demonio arrancado, cada una que active a Dayana cuenta como falsa activación.

Frases: «Diana», «Daniela», «mañana», «ya está», «dame una», y cinco más que se te ocurran (de 1 a 2 palabras, con sonido parecido).

Crea la carpeta ⚠ (en tu casa):

```
mkdir -p ~/dayana-grabaciones/parecidas
```

Graba cada frase en WAV, 16 kHz, mono, 16 bits (la sintaxis está comprobada en `pw-record --help`, `--rate`, `--channels` y `--format s16`):

```
pw-record --rate 16000 --channels 1 --format s16 ~/dayana-grabaciones/parecidas/parecida_01.wav
```

Di la frase, espera un segundo y pulsa **Ctrl+C**. Repite con `parecida_02.wav`, `parecida_03.wav`… hasta 10.

Comprueba un archivo (solo lectura, si está el programa `file`):

```
file ~/dayana-grabaciones/parecidas/parecida_01.wav
```

Lo que debe pasar: sale algo como `WAVE audio, Microsoft PCM, 16 bit, mono 16000 Hz`. (Por confirmar: el texto exacto depende de `file`.)

- [ ] 10 grabaciones en `~/dayana-grabaciones/parecidas/`.
- [ ] Activaciones falsas durante las grabaciones: ___ de 10.

---

## 9. Qué devolverme

Cuando termines, pega esta plantilla en el chat y rellénala. **No pegues claves, tokens, contraseñas ni el contenido de `secrets.toml`.** Si una respuesta contiene una ruta personal o un nombre que no quieres que salga, sustitúyelo por `<...>`.

```
## Sesión de voz F3

Fecha:
Equipo: Debian 13, GNOME 48, Wayland (sí/no)
cargo build --release --workspace: (ok / error: último mensaje)
Demonio arranca con voz: (sí/no; línea `voz: detector de "Dayana"…`; si hay error de voz, pega la línea)
[voice] en config.toml: (stt = …)

### 3. Punta a punta
- 3.1 hora: (ok / no; tardó: ___)
- 3.2 borrar, «sí» → papelera: (ok / no) · «no» (opcional): (ok / no / no probado)
- 3.3 «para»: (corta al instante / tarda: ___ s)
- 3.4 «instala glab»: (dijo «Te abrí una ventana…» / dijo otra cosa: ___) · «sí» no aprobó: (sí/no)

### 4. Pantalla y silencio
- 4.1 bloqueada, no responde, isla «En pausa»: (sí/no) · desbloqueada, vuelve a escuchar: (sí/no)
- 4.2 «sí» con pantalla bloqueada no aprueba: (sí/no)
- 4.3 silenciar / quitar silencio: (ok / no)

### 5. Falsas activaciones (1 h)
- Número: ___ · Umbral final: ___

### 6. Memoria (VmRSS / VmHWM, MB)
- a reposo: ___ / ___ · b 1 conversación: ___ / ___ · c 60 s: ___
- d 10 conversaciones: ___ / ___ · e 60 s: ___
- (opcional) measure-ram.sh dayana-dev.scope 100: código ___

### 7. Latencia (fin de frase → texto, s)
- ___ · ___ · ___ · ___ · ___

### 8. Otras (opcional)
- P-18 (voz): ___ · Eco: ___ · Pitido: (no suena / sí suena)
- Parecidas: ___ grabadas, ___ falsas durante la grabación

### Dudas y problemas
-
```

---

## 10. Seguridad

- **No pegues claves en el chat.** Ni API keys ni el contenido de `secrets.toml`.
- **La contraseña de `sudo` no se escribe en Dayana.** Va solo al diálogo de polkit. Y la contraseña de desbloqueo de la pantalla va solo al diálogo de GNOME.
- **La voz no aprueba `sudo` nunca.** Si la voz aprueba algo que no es `sudo` y no pediste, es un fallo: para el demonio (Ctrl+C), anota la frase y avísame.
- **Rechaza lo que no esperabas**, por voz («no»), en la isla o en la ventana.
- **Si Dayana dice algo raro o pide algo que no pediste:** no contestes «sí», para el demonio (Ctrl+C), y pásame la frase exacta y la línea del registro.
- **Las preguntas de aprobación se dicen en voz alta.** Si una pregunta contiene datos que no quieres que oiga nadie cerca, rechaza.
- **Al terminar:** para el demonio (Ctrl+C). Si tienes `stt = "local"` y no lo quieres, quita la sección `[voice]` de `config.toml` (⚠) o cámbiala a `groq`.

---

## 11. Si algo falla

| Lo que ves | Qué significa | Qué hacer |
|---|---|---|
| `la voz no arrancó: falta …` en el registro | Falta una pieza de voz (modelos, Piper, ONNX Runtime, `dayana-stt`) | Anota la pieza. El modo texto sigue. Comprueba la sección 1.2. |
| `voz: el micrófono no da audio; se relanza pw-record` | El micrófono no da audio | Revisa `pw-record` y PipeWire (`systemctl --user status pipewire`). |
| La isla dice «Micrófono sin audio» | El hilo de audio se cayó | Copia el registro. No reinicies PipeWire por tu cuenta. |
| La isla dice «Voz no disponible» | La voz no arrancó | Mira el registro (la pieza que falta). |
| Responde a todo, sin que digas «Dayana» | Umbral demasiado bajo o eco | Sube `wake_threshold` (sección 5) o usa audífonos (sección 8.2). |
| No responde nunca a «Dayana» | Umbral demasiado alto o micrófono mal elegido | Baja a `0.68` como prueba, o revisa el micrófono (es un fallo de calibración, avísame). |
| `stt = "local"` falla y no transcribe | Whisper local no arrancó | Mira el registro, pega el error. |
| `config.toml inválido` al arrancar | Campo de `[voice]` no válido | Quita el campo que no sea `stt`, `whisper_model`, `piper_voice` o `wake_threshold`. |

Si algo no aparece en la tabla, copia el mensaje entero (sin secretos) y pégalo.

---

## 12. Orden recomendado (en 2-3 ratos)

Esta guía es una de cuatro. El orden recomendado para hacerlo todo es:

1. **F4, sesión 1 (anidada)**, `docs/guias/sesion-escritorio-F4.md`, secciones 1 y 2. Es la más segura: corre en una ventana.
2. **F2**, `docs/guias/sesion-escritorio-F2.md`.
3. **Esta guía (voz de F3).** Necesita micrófono y tu sesión de escritorio. Empieza por la sección 2 y la 3; la 5, la 6 y la 7 (una hora de ruido y las medidas) son las largas.
4. **F4, sesión 2 (real)**, `docs/guias/sesion-escritorio-F4.md`, sección 3. Incluye RF-05 de punta a punta.

Si solo tienes un rato: haz las secciones 2 y 3 de esta guía. Son la prueba de punta a punta del criterio de la fase.

---

*Guía creada el 2026-11-15, a partir de la bitácora de cierre de F3 y de las bitácoras de F3-U04c, F3-U07b y F3-U08. Si cambia algo de la voz, actualízala junto con la bitácora de la unidad.*
