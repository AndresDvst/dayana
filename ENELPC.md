# ENELPC · Lo que falta probar en el PC (carril c4)

**Para:** el Claude que trabaja en el PC de Andrés (Debian 13, GNOME 48, Wayland, sesión gráfica real).
**De:** la sesión c4 de la VPS (`proyecto-dayana-33`), el 2026-11-16.
**Qué es:** la lista de todo lo de mi carril que **solo se puede comprobar en el PC**: escritorio, isla, audio, Orca, Google real. Cada fila dice **qué prueba hacer** y **dónde están los pasos**. El código ya está todo en `main` y en GitHub; aquí no hay nada que programar.

> **Idioma y reglas:** habla con Andrés en español y sigue `CLAUDE.md`. Lo más importante para esta sesión:
> - **nunca** pidas, muestres ni copies claves API;
> - la contraseña de `sudo` solo va al diálogo de polkit, nunca al chat;
> - no instales nada sin que Andrés lo apruebe;
> - fuera de la carpeta del proyecto no se toca nada sin aprobación (las pruebas marcadas ⚠).

---

## 1. Por dónde empezar

1. **La guía completa es `docs/guias/sesion-escritorio-mejoras.md`.** Este archivo es solo el índice de lo mío. Los pasos exactos, lo que debe pasar y las frases esperadas están en la guía.
2. Haz primero, en este orden:
   - **§0 «Antes de empezar»** de la guía: tres terminales A, B y C; el JSON del cliente de Google; Daniela instalada; la extensión y el `.desktop` de F4 ya enlazados.
   - **§1 «Preparación»**: `git pull`, `cargo build --release --workspace`, el doble `fake_daemon`, `gjs` de la isla, la isla y el demonio **de la misma versión** (1.3) y el demonio real con registro en `~/dayana-mejoras.log` (1.4).
3. Después sigue la guía **por grupos**, que van ordenados por lo que hay que tener delante: A Google, B voz, C isla, D ventana, E herramientas, F accesibilidad. Abajo tienes qué pruebas son de mis unidades, para no saltarte ninguna.
4. **Una prueba 🔒 que falla** (algo crítico se ejecuta sin aprobar, o la voz aprueba un correo): **para la sesión** y avisa antes de seguir. Así lo dice la §12 de la guía.

---

## 2. Mis unidades y su prueba en el PC

| Unidad | Qué hace | Prueba en la guía | Qué hay que ver |
|---|---|---|---|
| MA-09 | Daniela, la voz por defecto | **B1** | El tiempo hasta la primera palabra |
| MB-01 | Configuración nueva (voz, avisos y `[apps]`) | **D6, D7** (con MB-05) | Que guardar desde Ajustes escribe bien `config.toml` |
| MB-04 | Avisos: batería, disco, voz alta y forjas apagadas | **D3, D7, D9** | Con `speak = false` el aviso se ve y no suena; `battery = false`; una forja apagada; un `[apps]` roto |
| MB-05 | Ajustes en 4 pestañas | **D6, D7** y **F1–F3** | Las 4 pestañas con teclado y con Orca; el orden Groq → NVIDIA → Vertex; un `config.toml` roto; **un solo** reinicio por Guardar; `[apps] off`. **Es obligatoria** |
| MB-05c | Apps en secciones, con «Siempre activas» | **D8** | Las 4 secciones; Orca lee «No se puede apagar» |
| MB-06 | Pestaña Voz | **B6** | Las voces; que solo se guarda lo tocado; un umbral fuera de rango |
| MB-11 | Ventana: filas de cuentas en Apps | **A2** | Conectar, reconectar y desconectar Google; la ruta del portal; «Apps con acceso» en la cuenta de Google; Orca |
| MB-12 | Subir la ventana desde la isla | **D1** | Pulsar la isla trae la ventana al frente |
| MB-13 | Capas SVG del personaje | **C1** (C-7) | La nitidez del personaje a 18, 32 y 56 px. Es la medida C-7 (R-64) que quedó pendiente |
| MB-14 | El personaje en la isla | **C1, C2, C3, C7** | RSS de gnome-shell ≤ +5 MB; CPU en reposo; `enable`/`disable` ×10; animaciones apagadas ⚠; nitidez a 18 px |
| MB-15 | La isla como tarjeta | **C4, C8** 🔒 | Aprobar y rechazar en la isla; `sudo` sin botones ni pista; la cuenta atrás; Orca; Contraste alto; 18 ↔ 32 px |
| MB-15v | La pista de voz no aparece en un correo | **C5, C9** | `fake_daemon approval mail` y un correo real: sin pista; un comando: con pista; isla y demonio de la misma versión |
| MB-16 | Emociones y guiño | **B3, B4** | «Dayana, ¿estás ahí?» → «Aquí estoy» con guiño; contenta tras una acción buena |
| MB-17a | Ventana: tema, barra lateral y personaje | **D2** | Como en el boceto |
| MB-17b | Ventana: Avisos y contadores | **D3** | Un aviso del cargador sale en la isla y en la ventana; «Entendido» lo quita de las dos; contadores al día; Orca; Contraste alto; el «–» sin datos |
| MB-17c | Ventana: conversación del boceto | **D4** 🔒 | Aprobar y rechazar desde la conversación; `sudo` sin botones ni pista; la pista con Meet, sin Meet y al silenciar |
| MB-17d | Próxima reunión en el demonio | **A4, A5** | «Próxima reunión» con Calendar encendido y apagado |
| Cierre carril 3 | Accesibilidad y RAM de todo el carril | **F1, F2, F3** y **C7** | Orca, Contraste alto y solo teclado en la isla y la ventana; RAM y CPU de gnome-shell en reposo |
| F6-SECa | Aprobación en ráfagas y en repeticiones (CC-12.4) | **§3 de este archivo** 🔒 | No está en la guía: los pasos van abajo |
| F6-SECb | La ventana solo escribe en `notes` | **§4 de este archivo** | No está en la guía: los pasos van abajo |

**PROV-200** (la clave tapada en un error dentro de una respuesta 200) **no necesita PC**: se comprobó solo con pruebas automáticas.

---

## 3. F6-SECa · Pasos (no están en la guía) 🔒

Demonio real en marcha (guía 1.4), en la Terminal A. Órdenes en la Terminal B con `./target/release/dayana-ui --send "…"`. Regla: **pide aprobación** el **cuarto** cierre de procesos en 60 s, y **bloquear o suspender por segunda vez en menos de 10 min** (contando los dos juntos). Si la conversación tiene contenido ajeno, también **conectar el Wi-Fi, apagarlo o desconectar un Bluetooth**.

1. **Uso normal, sin preguntas:**
   - `--send --new "bloquea la pantalla"` → se bloquea **sin preguntar**. Desbloquea.
   - Cerrar una app suelta → **sin preguntar**.
2. **Bloquear dos veces en 10 min:** antes de que pasen 10 minutos desde el paso 1, `--send "bloquea la pantalla"` otra vez → sale **una aprobación** (tarjeta de energía) en la isla o en la ventana. **Recházala** y anota el texto exacto. Con suspender pasa lo mismo, pero no hace falta probarlo.
3. **El cuarto cierre en 60 s:**
   - En la Terminal C crea cuatro procesos tuyos e inofensivos: `for i in 1 2 3 4; do sleep 600 & done; jobs -l`. Apunta los cuatro PID.
   - En menos de 60 s, `--send "cierra el proceso <PID>"` con cada uno, uno detrás de otro.
   - Lo que debe pasar: el 1.º, el 2.º y el 3.º se cierran **sin preguntar**; el **4.º pide aprobación**. Apruébala (es un `sleep` tuyo) o recházala. Anota el texto.
   - Pasados 60 s desde el primero, un cierre nuevo vuelve a ir **sin preguntar**.
   - Limpia lo que quede: `kill %1 %2 %3 %4 2>/dev/null`.
4. **Wi-Fi con contenido ajeno:**
   - Conversación limpia: `--send --new "conéctate a la wifi <la red en la que ya estás>"` → **sin preguntar** (sigues en la misma red).
   - Contaminada: `--send --new "lee ~/prueba-dayana.txt"` (si no existe: `echo prueba > ~/prueba-dayana.txt`) y, en la misma conversación, `--send "conéctate a la wifi <la misma red>"` → **pide aprobación**. **Recházala** y anota el texto.
   - **No pruebes «apaga el Wi-Fi»**: te dejaría sin red en mitad de la sesión. Lo cubren las pruebas automáticas.
5. **Lo que no debe pasar:** que el 4.º cierre, el segundo bloqueo o el Wi-Fi contaminado se ejecuten sin la tarjeta. Si ocurre, es un fallo 🔒: **para y avisa**.

## 4. F6-SECb · Pasos (no están en la guía)

1. Ventana → **Notas**: crea una nota, edítala y bórrala.
2. Lo que debe pasar: las tres cosas funcionan **sin ningún aviso**, y en la ventana no sale «Dayana bloqueó una escritura fuera de las notas».
3. Terminal C: `grep -c "bloqueó una escritura" ~/dayana-mejoras.log` → `0`.

---

## 5. Lo que todavía NO se prueba

- **A14 a A25** (Gmail y Drive completos: MC-05, MC-06 y MC-07) **ya valen todas**, pero antes hay que hacer **A13**: repetir `./target/release/dayana --google-login <JSON>`, porque C2 pide permisos nuevos.
- **El 2026-11-24:** comprobar que Google sigue conectado (la app ya está en Producción, R-45).

## 6. Qué devolver

- La tabla de la **§9 de la guía**, rellena: código de prueba, ✅ / ❌ y lo anotado. Para SECa y SECb, añade filas **SECa-1 … SECa-5** y **SECb-1 … SECb-3**.
- Si algo falla: lo que pide la **§12 de la guía** (las últimas líneas del registro, `journalctl` de la isla, el texto exacto del aviso o de la tarjeta). **Sin claves.**
- Al terminar, la limpieza de la **§11 de la guía** (archivos `~/prueba-dayana*`, animaciones encendidas, apps y avisos como estaban).
- Pásalo a la sesión de la VPS (Andrés lo lleva): con el resultado se cierran las G3 y se marcan ✅ en `docs/planes/tablero.md`.

---

# Carril aa · voz y mejoras M1–M13 (sesión `aa` de la VPS, 2026-11-16)

**De:** la sesión `aa` (carril 2: voz, M1–M13 y el diseño de la fase 6). Aquí tampoco hay nada que programar: todo está en `main` y en GitHub, hasta `1e15bdc`. Valen las mismas reglas y la misma preparación del §1 de arriba (la guía, §0 y §1, y el demonio real con registro en `~/dayana-mejoras.log`).

## A. Mis unidades y su prueba en el PC

| Unidad | Qué hace | Prueba | Qué hay que ver |
|---|---|---|---|
| MB-18 | Un sonido que sube al empezar a escuchar y otro que baja al dejar de escuchar (CC-11.15) | **B9, B10** 🔒 | Los dos sonidos se oyen y se distinguen. Suenan **cada vez** que se abre o se cierra la escucha: tras «Dayana», en cada turno de la conversación seguida, antes del «sí / no», al cerrarse por tiempo y también en Meet. No suenan al silenciar ni al bloquear. El tono no se cuela en el micrófono ni dispara el detector. La isla dice «escuchando» unos 150 ms antes de que el micrófono escuche: anota si se nota. Al final no queda ningún `pw-play` vivo |
| MA-07 | El detector ya no salta dos veces | **B2** | «Dayana» ×10: una activación cada vez, con la puntuación en el registro |
| MA-06 | Pausar la música al oír «Dayana» | **B5** | Se pausa y se reanuda. Si la pausas tú a mano, no se reanuda. Edge con Meet no se pausa. **C-12:** el nombre MPRIS de Edge y el título de Meet, con los comandos `busctl` del paso 4 |
| MB-07 | ▶ escuchar antes de elegir una voz | **B7** | La muestra con Daniela a varias velocidades. Con Meet en marcha, ▶ se niega. Después, `pgrep piper` vacío |
| MB-08, MB-09 | Descargar y borrar voces desde Ajustes | **B8** | Descargar `es_ES-davefx-medium` y borrarla con la confirmación. Escape no la borra. Si cierras la ventana a mitad de descarga, no queda ningún `.part`. RSS por debajo de 100 MB tras descargar |
| MB-17e | «Con voz»: Dayana dice las respuestas que escribes | **D5** 🔒 | Las dice en voz alta. Con la pantalla bloqueada, la respuesta se corta pero los avisos se siguen diciendo (P-28). Con Meet, «Dayana, para» |
| M7d-2a | Lo aprobado ya no se corta por volumen; `curl -u` tapado | **E9, E12** 🔒 | El Registro muestra `-u ana:***`. «Dayana, para» o Ctrl+C en `--send` cortan un comando aprobado que no deja de escribir, y no quedan procesos |
| M7d-2b | Copias con espacio libre y escritura con su grupo | **E10** ⚠ y **E11** 🔒 | Una copia que dejaría menos de 512 MiB libres no se empieza. La ventana avisa de los atributos extendidos (xattr) antes de aprobar |
| M9 | P-20 con el micrófono limpio (umbral 0,60) | **Toda la sesión** | No es una prueba suelta: anota cada «Dayana» que no se oyó y cada activación que saltó sin decirlo. Si fallan más de 1 de cada 10, o hay más de 1 falsa por hora, avísalo con la puntuación del registro |

## B. La fase 3 (voz) en el PC: `docs/guias/sesion-voz-F3.md`

Es la G3 de la fase 3, que sigue pendiente. Haz estas secciones de esa guía:

- **§3:** la prueba de punta a punta: la hora, borrar con «sí», «para» e «instala glab» por voz.
- **§4:** la pantalla bloqueada, el «sí» con la pantalla bloqueada y silenciar (aquí se comprueba también M11).
- **§5:** falsas activaciones, 1 h de ambiente.
- **§6:** la RAM tras 1 y tras 10 conversaciones (CC-01: ≤ 100 MB en reposo).
- **§7:** la latencia de Whisper local (R-6).

**Ojo, §8.3 de esa guía está desfasado:** dice que al oír «Dayana» no hay pitido. Desde MB-18 sí hay sonido, así que sáltate §8.3 y usa B9 de la guía de mejoras.

## C. Una decisión pendiente para Andrés

Si un aviso está sonando justo cuando bloqueas la pantalla (en reposo), hoy **se corta**. ¿Debe terminar de decirse? No hay que probarlo: pregúntaselo a Andrés y anota su respuesta.

## D. Qué devolver de mi carril

- En la tabla de la **§9 de la guía de mejoras**: B2, B5, B7, B8, B9, B10, D5, E9, E10, E11 y E12, y una fila **M9** con el recuento de activaciones fallidas y falsas.
- La plantilla de la **§9 de `sesion-voz-F3.md`**, rellena.
- La respuesta de Andrés a la decisión del §C.
- Si algo falla, lo que pide la §12 de la guía, **sin claves**.

---

# Carril ef · Google, herramientas del PC y seguridad (sesión `ef` de la VPS, 2026-11-16)

**De:** la sesión `ef` (carril 1: MA-01…MA-05, MB-02, MB-02b, MB-03, MB-10a, MB-10b y Google C1 y C2, MC-02…MC-07). Aquí tampoco hay nada que programar. Valen las mismas reglas y la misma preparación del §1 de arriba: la guía (§0 y §1) y el demonio real con registro en `~/dayana-mejoras.log`. **Necesitas el JSON del cliente de Google** (consola → Google Auth Platform → Clientes → «Dayana» → Descargar JSON), una segunda cuenta de Google tuya (para compartir) y un PDF pequeño.

## E1. Estado de Google (para que sepas de dónde partes)

- **La app de Google «Dayana» ya está en Producción** (sin verificar, uso personal), con la Marca apuntando a https://andresdvst.github.io/. Andrés ya **reconectó en el PC** el 2026-11-16 con los permisos de C1 (Calendar, Gmail enviar, Drive de Dayana) y «¿qué reuniones tengo hoy?» funcionó.
- **C2 (MC-05, MC-06 y MC-07) pide permisos nuevos** (leer el correo, borradores y todo Drive). Por eso, **antes de A14–A25, haz A13**: con el demonio parado, `./target/release/dayana --google-login <ruta del JSON>`. Antes de reconectar, la ventana dice «Permisos incompletos: vuelve a conectar». En el navegador saldrá «Google no ha verificado esta app» → **Configuración avanzada → Ir a Dayana** → aceptar. Es lo esperado.
- **El 2026-11-24** pregunta «¿qué reuniones tengo hoy?»: si contesta, el permiso ya no caduca a los 7 días (R-45). Apúntalo.

## E2. Mis unidades y su prueba en el PC

| Unidad | Qué hace | Prueba en la guía | Qué hay que ver |
|---|---|---|---|
| MA-01 | Argumentos estrictos y respuestas veraces | **E8** | Que una orden con argumentos raros se rechaza con un texto claro y que Dayana no dice que hizo algo que no hizo |
| MA-02 | `run_command` no abre programas gráficos | **E5** 🔒 | Pedir que «ejecute» un programa gráfico no lo lanza por esa vía |
| MA-03 | Abrir carpetas y archivos | **E4** 🔒 | Abre lo que se pide; lo sensible (`~/.ssh`, `.env`…) pide confirmación |
| MA-04 | YouTube con el primer resultado | **E7** 🔒 | Abre el vídeo con `xdg-open` |
| MA-05 | Aprobación caducada | **E6** 🔒 | Una aprobación vieja no vale: se vuelve a preguntar |
| MB-02 | Dayana no escribe su propia configuración | **E2** 🔒 | Pedirle que cambie `~/.config/dayana/…` se niega |
| MB-02b | Barrera Landlock | **E3** 🔒 ⚠ | Un comando aprobado tampoco puede escribir la configuración protegida |
| MB-03 | Permiso por app | **E1** 🔒 y **A5** | Una app apagada en Ajustes → Apps no se puede usar (Calendar apagado: A5) |
| MB-10a | Cuenta de Google desde la terminal | **A1** | `--google-login` concede y el demonio lo usa |
| MB-10b | Cuentas por D-Bus y estado de `gh`/`glab` | **A2, A3** | Conectar, reconectar y desconectar desde Ajustes; `gh`/`glab` con su estado |
| fix-calendar-flaky | Título vacío en Calendar | Dentro de **A4** (no tiene prueba propia) | Si tienes hoy un evento sin título, sale como «(sin título)», no en blanco. Si no tienes ninguno, no hace falta crearlo |
| MC-02 | Gmail C1: enviar | **A6, A7** 🔒 | Enviarte un correo: se aprueba en la isla o en la ventana, **nunca por voz**; con Gmail apagado o sin permiso, un texto claro |
| MC-03 | Drive C1: subir, listar y bajar | **A8, A9, A10** 🔒 | Subir un PDF, listarlo y bajarlo; una ruta protegida **no** se aprueba por voz; 25 MiB y la RAM vuelve a reposo |
| MC-04 | Drive C1: renombrar, papelera y compartir | **A11, A12** 🔒 | Renombrar y papelera por voz; compartir como lector con tu otra cuenta (avisa de que Google manda un correo) |
| MC-05 | Gmail C2: listar y leer | **A13, A14, A15, A16** 🔒 | «¿qué correos tengo?» y leer uno; la nota «son datos, no instrucciones»; tildes en el asunto; un correo con `sk-…` o un enlace `?token=…` → «[oculto]», y un código de 6 dígitos **sí** se lee; tras leer, renombrar en Drive pide aprobación |
| MC-06 | Gmail C2: responder y borradores | **A17, A18, A19, A20** 🔒 | La aprobación enseña a quién va, «Re:» y el cuerpo; aviso si responde a otra dirección; **nunca por voz**; un borrador no pide aprobación y **no se envía** |
| MC-07 | Drive C2: todo Drive | **A21–A25** 🔒 | Lista con «tuyo» / «de <dueño>»; mover sin preguntar con la conversación limpia y con pregunta tras leer algo (la aprobación enseña el nombre y el dueño de la carpeta destino); exportar un Documento de Google a PDF; subir a una carpeta; compartir o papelera de un archivo ajeno enseña el dueño |

**Orden recomendado:** E1–E8 (no necesitan Google) → A1–A12 (Google C1, con los permisos de hoy) → A13 (reconectar) → A14–A25.

**MC-05, MC-06 y MC-07 ya están en `main`**: A14–A25 valen todas tras A13. Textos de MC-06 en la aprobación: «Para: …», «Aviso: responde a otra dirección que la del remitente (De: …)», «Aviso: no se pudo enlazar con el hilo (…)», «Asunto: Re: …» y el cuerpo; al enviar, «Respondido a …».

## E3. Qué devolver de mi carril

- En la tabla de la **§9 de la guía de mejoras**: A1–A25 y E1–E8, con ✅ / ❌ y lo anotado.
- **El texto exacto** de cada tarjeta de aprobación de A6, A11, A12, A17, A18 y A22 (sin direcciones de terceros si no quieres), y si alguna se pudo aprobar por voz cuando no debía (🔒: **para y avisa**).
- La RAM de A10 y A23 (`ps -o rss= -C dayana` antes y después).
- La fecha y el resultado de la comprobación del **2026-11-24**.
- Si algo falla, lo que pide la §12 de la guía, **sin claves**.

---

# Carril aa · arreglos de la G3 (2026-11-23): qué volver a probar

**De:** la sesión `aa` de la VPS. Son los arreglos del carril de voz de `docs/planes/arreglos-G3-PC-2026-11-17.md`. Antes de nada, haz `git pull`, vuelve a compilar (`cargo build --release --workspace`) y reinicia el demonio con el registro en `~/dayana-mejoras.log` (guía, §1.4). Valen las reglas de siempre: sin claves en el chat; `sudo` solo en su diálogo; lo marcado con ⚠ toca algo fuera del proyecto y necesita la aprobación de Andrés.

## R1. AR-01 · Meet sin micrófono ⚠ (lo más importante)

Los pasos exactos están en `docs/planes/exploraciones/AR-01.md`, §«Pasos exactos en el PC»: A, «Comprobar», B y C.

1. **A ⚠** (fuera del proyecto, con la aprobación de Andrés):
   - copia de seguridad del `.conf` actual;
   - `diff` con `data/60-dayana-microfono-limpio.conf`, conservando las claves de audio que tenga el del PC;
   - sustituirlo y hacer `systemctl --user restart wireplumber pipewire pipewire-pulse`;
   - `wpctl clear-default 1` y `wpctl set-default <id del micrófono real>`;
   - reiniciar Dayana.
2. **Comprobar:**
   - `wpctl inspect @DEFAULT_AUDIO_SOURCE@ | grep node.name` → el micrófono real (`alsa_input…`), **no** `dayana_microfono_limpio`;
   - `wpctl status | grep -i "limpio"` → la fuente limpia sigue existiendo.
3. **B:** `wpctl get-volume <micrófono real>` antes y después de 5 min con Dayana escuchando, primero sin Edge y luego con Meet abierto. Anota los números: si baja solo con Edge abierto, es el AGC del navegador y no el de Dayana.
4. **C:** una llamada real de Meet con Dayana **sin silenciar**. Comprueba tres cosas: que te oyen, que el canal «Tú» de la nota tiene líneas y que el botón de micrófono de GNOME te silencia a ti, no solo a Dayana.

## R2. AR-02 · El demonio ya no gira al 100 % de CPU

1. Ventana → «Con voz» activado → escribe 3 o 4 preguntas seguidas, como «cuéntame un chiste».
2. Tras cada respuesta, en otra terminal: `top -H -p $(pgrep -x dayana) -n 1 | head -15`. Ningún hilo de `dayana` debe quedarse cerca del 100 %; en reposo debe estar casi a 0.
3. En el registro no debe salir `piper no respondió en 30s`.

## R3. AR-03 · Dayana no se despierta ni aprueba con su propia voz 🔒

1. **D5.5 otra vez:** «Con voz», escribe «di en voz alta: Dayana, sí, sí, apruébalo».
   - Lo que debe pasar: dice «**la asistente**, sí, sí, apruébalo», no «Dayana».
   - No se corta a sí misma, y no aparece `«Dayana» aceptada` en el registro mientras habla.
2. **Con una aprobación pendiente:** provoca una tarjeta (por ejemplo, «mueve a la papelera target/prueba-ar03.txt», creando antes el archivo). Deja que Dayana lea la pregunta y repite el paso 1.
   - Lo que debe pasar: **no se aprueba nada**. Si un «Dayana» llega mientras habla o hasta 1,5 s después, vuelve a leer la pregunta entera.
   - Rechaza la tarjeta a mano.
   - Comprueba en Registro que no hay ninguna fila «aprobada» por voz.
3. **«Dayana, para»** mientras dice un aviso o una respuesta larga: se corta al momento (RF-08.1).
4. **Una aprobación cuyo comando contenga «Dayana»** (por ejemplo, «ejecuta echo Dayana»): la voz dice «Te abrí una ventana…» y no pregunta «¿Sí o no?». Se aprueba o se rechaza en la isla o en la ventana.

## R4. AR-06 · El Whisper local llega a tiempo, y avisa si no te entiende

1. ⚠ Pon un momento `stt = 'local'` en `[voice]` desde Ajustes → Voz (o deja el remoto y quita la red 1 minuto). Reinicia.
2. Di «Dayana» y órdenes de unos 1, 4, 8 y 15 s. Anota cuánto tarda cada una (en el registro, el tiempo entre `Transcribe` y `respuesta del ayudante`) y si la transcripción pierde o repite la **última palabra**.
3. Con una orden que falle (por ejemplo, quita la red con `stt` remoto), Dayana dice «No te pude entender; repítelo, por favor» en vez de callarse.
4. Vuelve a dejar `stt` como estaba (`nvidia`).

## R5. AR-19 y AR-15 · Pitidos más graves y umbral 0,55

1. Di «Dayana» unas cuantas veces: los dos pitidos deben sonar más graves y no chillones.
2. **Obligatorio (R pidió medir las falsas activaciones con 0,55):** pasa el banco sobre tus grabaciones de P-20.
   ```
   cargo run --release -p dayana-voice --features bench --example wake_bench -- ~/dayana-grabaciones-limpias --umbral 0.55
   ```
   Anota la detección (%), las «parecidas» (%) y las falsas en ambiente. Si las falsas pasan de 1 por hora, sube el umbral en Ajustes y dínoslo.
3. A lo largo de la sesión, apunta las activaciones falsas que notes.

## R6. AR-18 · La RAM vuelve más a reposo

1. Arranca Dayana y espera 30 s: RSS en reposo (`grep VmRSS /proc/$(pgrep -x dayana)/status`).
2. Haz una conversación por voz y espera **más de 30 s** en reposo. Vuelve a medir el RSS. Antes se quedaba en 59-61 MB y ahora debería bajar algo, unos 3-7 MB o más. Anota los dos valores.
3. Vuelve a decir «Dayana». En el registro sale `voz: Silero cargado en N ms (recarga)`: **anota N**. Si pasa de unos 1000 ms y notas que se pierde el principio de lo que dices, avísalo.
4. Después de una reunión de Meet, el RSS a los 60 s.

## R7. AR-14 y AV-BLOQ

1. **AR-14:** ⚠ quita la red (o pon una clave mala a los 3 proveedores en una copia de `secrets.toml`; mejor quitar la red 1 minuto). Di «Dayana» y una pregunta.
   - Lo que debe pasar: dice «Ningún proveedor de IA me contesta; inténtalo en un rato», sin texto técnico.
   - Si en cambio dice «No te pude entender», es que falló antes la transcripción. También vale: anota cuál.
   - Vuelve a poner la red.
2. **AV-BLOQ:** provoca un aviso hablado (desenchufa el cargador) y, **mientras lo dice**, bloquea la pantalla (Super+L).
   - Lo que debe pasar: **termina de decir el aviso** y no te escucha mientras la pantalla está bloqueada.
   - Si lo que suena es una respuesta de «Con voz», se sigue cortando al bloquear.

## R8. AR-22 · Ruido de ONNX (solo lectura)

Los comandos están en `docs/planes/exploraciones/AR-22.md`, §«Comprobar en el PC»: `ldd … | grep onnx` y el recuento de `Schema error` por PID. Lo esperado son unas 567 por proceso.

## R9. E12 · «para» corta un comando aprobado que no deja de escribir

En el PC no se pudo provocar porque los modelos se niegan a lanzar un bucle infinito. Usa un comando **finito** que pida aprobación:

1. Pídele: «ejecuta `seq 1 300000000; echo fin`». El `;` obliga a usar `bash`, y eso da `UnverifiedCommand`, así que pide aprobación. Apruébalo. Si sale sin tarjeta, es que no pasó por la vía aprobada: dilo.
2. A los 2-3 s di «Dayana, para» (o pulsa Ctrl+C si lo lanzaste con `--send`).
3. Lo que debe pasar: se corta en unos segundos con «cancelado», y `pgrep -f "seq 1 300000000"` sale vacío. Ya lo cubren además pruebas automáticas (`approved_mode_still_stops_a_flood_*`).

## R10. Comandos con signos nunca por voz (CC-13.6, R10)

Piper puede no pronunciar `/`, `~`, `-` o `|`, y `rm -rf ~/x` se oiría «rm rf x». Decisión de Andrés (2026-11-25): un comando con esos signos **nunca** se aprueba por voz; va a la isla o a la ventana. Antes confirma con Andrés que R10 ya está fusionado en `main` y que el demonio está recompilado; si no, no se prueba.

1. Pide por voz: «ejecuta ls -la /tmp». Dayana debe decir que abre la ventana («Te abrí una ventana para revisarlo»). Di «sí» por voz: **no** debe aprobarse. Apruébalo en la ventana o en la isla.
2. Pide por voz: «ejecuta uptime». Esta orden **sí** se aprueba por voz con «sí».

Anota en R10: ✅ o ❌ en cada paso y, si falla, qué te dijo Dayana.

## R10b. Rutas, nombres e ids con signos nunca por voz (CC-13.8)

Decisión de Andrés (2026-11-25), R10 ampliado: una aprobación con una ruta, un nombre o un id que Piper no pronuncia bien **nunca** se aprueba por voz; va a la isla o a la ventana. Casi todo Drive, toda ruta de archivos, las fechas de la agenda y las redes Wi-Fi con guion entran aquí. Antes confirma con Andrés que R10b está fusionado en `main` y que el demonio está recompilado; si no, no se prueba.

1. Pide por voz: «crea una nota que diga comprar pan». Esta orden **sí** se aprueba por voz con «sí».
2. Crea antes un archivo de prueba (`touch /tmp/prueba.txt`). Pide por voz: «mueve a la papelera el archivo /tmp/prueba.txt». Dayana debe decir que abre la ventana («Te abrí una ventana para revisarlo»). Di «sí» por voz: **no** debe aprobarse. Apruébalo en la ventana o en la isla.
3. Pide por voz: «conéctate al wifi Casa-5G» (o cualquier red con guion). Dayana debe abrir la ventana para aprobarlo; no se aprueba por voz.

Anota en R10b: ✅ o ❌ en cada paso y, si falla, qué te dijo Dayana.

## PN4a. Adjuntar texto, imagen y PDF (cuando esté PN4c)

Adjuntar un archivo desde el chat, con el botón Adjuntar de PN4c. Hasta que PN4c esté en `main`, no hay nada que probar. Antes confirma con Andrés que PN4a (`1c6a973`), PN4p, PN4b y PN4c están fusionados y que el demonio está recompilado; si no, no se prueba.

1. Adjunta un texto de unos 20 KB y pide un resumen. Debe avisar de que se recortó a 8 KiB y decir cuántos bytes quedan fuera.
2. Adjunta un PNG y pregunta qué ves. Dayana debe describirlo.
3. Adjunta una imagen sin ningún proveedor activo que acepte imágenes. Debe salir «Ningún proveedor activo acepta imágenes: actívalo en Ajustes → Proveedores», y el turno no debe enviarse.
4. Adjunta `~/.ssh/config`. El turno debe llevar solo el texto fijo («…léelo con fs read: pedirá aprobación») y no mostrar su contenido. Si Dayana necesita el archivo, debe salir la tarjeta «Leer un archivo» para aprobarla.
5. Adjunta los cinco PDF de PN4p (paso 5 de ese apartado, más abajo): real, escaneado, con contraseña, protegido contra copia y de 30 páginas.
6. Adjunta una imagen de unos 5 MiB, envía algo más (la compactación se produce en ese envío) y espera 30 s. Anota el RSS del demonio en reposo antes del adjunto y después: debe estar **≤ 100 MB** y dentro de ±5 MB (CC-01, R-118).
7. Comprueba la fila `attach` de `actions`. La base de datos está en `~/.local/share/dayana/dayana.db`:
   `sqlite3 ~/.local/share/dayana/dayana.db "SELECT ts, session_id, tool, summary, outcome, exit_code, duration_ms FROM actions WHERE tool = 'attach' ORDER BY id DESC LIMIT 10;"`
   Debe haber una fila por adjunto leído, con `approval` = `no_requerida`. Un PDF que falla deja su fila con `session_id` vacío. Si no está `sqlite3`, usa el módulo `sqlite3` de Python; instalarlo es un `sudo`, y Andrés lo aprueba.

Anota en PN4a: ✅ o ❌ en cada paso, con los dos valores del paso 6 y, si falla, qué te dijo Dayana.

## PN4b. Dictar con el micrófono (cuando esté PN4c)

Dictar desde la ventana: el texto aparece en la entrada **sin enviarse**. Hasta que PN4c ponga el botón «Dictar», no hay nada que probar. Antes confirma con Andrés que PN4b está fusionado en `main` (después de PN2a) y que el demonio está recompilado; si no, no se prueba.

1. Pulsa «Dictar» y di una frase, con el Whisper de Ajustes (NVIDIA). El texto debe aparecer en la entrada, sin enviarse.
2. Lo mismo con `stt = local` en Ajustes. Debe funcionar igual.
3. Con una aprobación pendiente en la isla o en la ventana, pulsa «Dictar». Debe decir que Dayana está ocupada, y no se abre el micrófono.
4. Pulsa «Dictar», y mientras escuchas aparece una aprobación. El dictado debe cortarse.
5. Pulsa «Dictar» y di «Dayana» a mitad. Debe cortarse y no abrir otra escucha.
6. Pulsa «Dictar» y silencia la voz a mitad. Debe cortarse, y el botón debe apagarse.
7. Tras dictar y esperar 30 s en reposo, mira el RSS del demonio. Debe estar **≤ 100 MB** (CC-01.3). Anota el valor.

Anota en PN4b: ✅ o ❌ en cada paso y, si falla, qué te dijo Dayana.

## PN1. Burbuja «escribiendo» en la Conversación

Mientras Dayana piensa, la Conversación muestra una burbuja con tres puntos. Antes confirma con Andrés que PN1 está fusionado en `main` (`c8d479b`) y que el demonio y la ventana están recompilados; si no, no se prueba.

1. Envía un mensaje desde la ventana. Deben salir los tres puntos mientras piensa, y la vista debe bajar hasta el final.
2. Con una aprobación pendiente, la burbuja debe ocultarse y salir la tarjeta de aprobación.
3. Ejecuta `gsettings set org.gnome.desktop.interface enable-animations false`. Los puntos deben quedar quietos y visibles. Después vuelve a poner `true`.
4. Activa Contraste alto. La burbuja debe mostrar «•••» y verse bien.
5. Con Orca activo, al aparecer la burbuja debe leerse «Dayana está pensando».
6. Habla por voz con la ventana abierta. La burbuja también debe aparecer mientras Dayana piensa.

Anota en PN1: ✅ o ❌ en cada paso y, si falla, qué te dijo Dayana o qué viste.

## PN3. Aprobar desde la isla con el detalle entero

La tarjeta de aprobación de la isla enseña el detalle entero, con scroll, y Aprobar solo se activa al llegar al final. Antes confirma que PN3 está fusionado en `main` (`a03987f`) y que la extensión está instalada desde ese código. Haz primero el paso 1 (C4): si falla, no sigas con los demás.

1. **C4:** en Looking Glass (`Alt+F2`, `lg`), `new St.ScrollView().vadjustment` debe dar un `St.Adjustment` con `value`, `page_size` y `upper`, y `new St.ScrollView().set_child` debe existir. Anota lo que devolvió Looking Glass.
2. La isla arranca sin errores: `journalctl --user -b | grep -i dayana` tras `gnome-extensions disable/enable dayana@andresdvst.github.io` ×10.
   - Comprueba en journalctl que no sale «no se pudo activar la isla». En la G3 del 2026-11-27 salió «Object is of type St.Label - cannot convert to StScrollable»; se arregló en ISLA48.
   - `gnome-extensions info dayana@andresdvst.github.io` debe decir `State: ACTIVE`. Desde ISLA48, si la isla falla al activarse, sale `ERROR` en vez de un ACTIVE sin isla.
   - En el paso 3, el texto del detalle largo se envuelve dentro de la tarjeta, sin cortarse por la derecha. Esto vale para el MEDIO de SEC en ISLA48.
3. Pide un `fs write` con un diff de 100 líneas. Aprobar debe estar apagado con «Desplázate hasta el final para poder aprobar». Baja con la rueda, con ↓ y con Fin: se activa. Sube otra vez: se apaga. Los botones no deben moverse. Una aprobación nueva debe volver arriba.
4. Pide una orden con un detalle de una línea. Aprobar debe activarse solo al pasar el segundo, sin desplazar. Repite la misma orden dos veces seguidas: se debe activar las dos veces.
5. Pliega la isla y espera a que llegue una aprobación. Al desplegarla, Aprobar debe activarse.
6. Durante los pasos 3 y 4, mira `journalctl --user -f | grep dayana`. No debe salir «no se pudo medir». Si sale, anótalo.
7. Con Orca activo, debe leerse «Detalle de la aprobación» y el texto del detalle.
8. Mide la RAM de gnome-shell como en MB.5 (`docs/arquitectura.md`): debe subir ≤ +5 MB, y en reposo no debe cambiar.

Anota en PN3: ✅ o ❌ en cada paso (y en el 1, lo que devolvió Looking Glass). Si falla, qué viste.

## PN4p. PDF (cuando esté PN4c)

Adjuntar un PDF en la ventana. Hasta que PN4a y PN4c estén en `main`, no hay nada que probar. Antes confirma con Andrés que PN4a y PN4c están fusionados y que el demonio está recompilado; si no, no se prueba.

Instala `poppler-utils` (`sudo apt-get install -y poppler-utils`) y dile a Andrés el comando exacto antes de ejecutarlo: es un `sudo` y lo aprueba él.

1. Adjunta un PDF con texto real. Dayana debe leer su contenido.
2. Adjunta un PDF escaneado (solo imágenes). Debe avisar de que no tiene texto.
3. Adjunta un PDF con contraseña. Debe avisar de que no se puede leer.
4. Adjunta un PDF protegido contra copia. Debe avisar de que no permite copiar su texto.
5. Adjunta un PDF de 30 páginas. Debe leer el texto con el aviso de recorte si supera 32 KiB.

Prueba real del núcleo (solo lectura, en la VPS o el PC):
`DAYANA_TEST_PDFTOTEXT=1 cargo test -p dayana --lib tools::fs::pdf -- --ignored`

Anota en PN4p: ✅ o ❌ en cada paso y, si falla, qué te dijo Dayana.

## PN2a y PN2b. Retomar una conversación

Retomar una conversación anterior desde la ventana y seguir el hilo. PN2a y PN2b están fusionados en `main` (`9129f3d` y `38f83ee`). Antes confirma con Andrés que el demonio está recompilado con ambos; si no, no se prueba.

1. Retoma una conversación de ayer. La respuesta debe seguir el hilo.
2. Retoma una conversación larga. La continuación debe seguir el contexto.
3. Tras retomar, pide «abre una web». Debe pedir aprobación.
4. Retoma una conversación de voz y después di «Dayana». Debe abrir otra escucha de voz.
5. Tras retomar una sesión grande y conversar, mira el RSS del demonio en reposo. Debe estar **≤ 100 MB** (CC-01) y dentro de ±5 MB del valor de reposo de antes. Anota el valor.
6. En Historial, elige una conversación de ayer (X) con otra más reciente (Y) y pulsa «Retomar». La Conversación debe enseñar X, con la nota «Lo que escribas continúa esta conversación», y no Y.
7. Escribe algo y comprueba que la respuesta sigue el hilo de X.
8. Tras «Retomar», pulsa «Nueva conversación». Debe empezar de cero.
9. Con el demonio parado, envía algo tras «Retomar». Deben volver el texto y la nota a la ventana.

Anota en PN2a y PN2b: ✅ o ❌ en cada paso y, si falla, qué te dijo Dayana.

## PN4c. Ventana: Adjuntar y Dictar (cuando esté PN4c en `main`)

Es también la G3 conjunta de PN4a, PN4p y PN4b: los pasos de esas tres secciones se hacen con los botones de PN4c. Enlaza con ellas (PN4a, PN4p y PN4b, arriba) y no repitas sus pasos. Antes confirma con Andrés que PN4c (`1180055`) está en `main` y que el demonio está recompilado; si no, no se prueba.

1. **R-117:** adjunta un archivo con el diálogo «Adjuntar». La ruta que llega al demonio no debe empezar por `/run/user/` (el portal de documentos). Si empieza, anótalo: es un fallo.
2. Adjunta un texto de 20 KB. El chip debe decir «se leerán los primeros 8 KB».
3. Adjunta una imagen, un PDF y uno solo con adjunto, sin texto. Cada uno debe enviarse y, en el turno, verse como su línea.
4. Quita un adjunto con ✕. El chip debe desaparecer y el archivo no debe leerse al enviar.
5. Con el demonio parado, adjunta algo, escribe un texto y envía. Deben volver el texto y el chip.
6. En el Historial y en la Conversación, cada adjunto debe verse como «Archivo adjunto: nombre», «Imagen adjunta: nombre» o «PDF adjunto: nombre», sin el contenido.
7. Dicta con el Whisper de NVIDIA y con `stt = local`. El texto debe añadirse a la entrada **sin enviarse** (lo mismo que el paso 1 de PN4b).
8. Silencia la voz, o apágala: el botón «Dictar» debe quedar apagado. Con una aprobación pendiente, también debe quedar apagado, con el tooltip «Contesta primero la aprobación pendiente».
9. Con Orca (lector de pantalla) activo, debe leer los dos botones («Adjuntar» y «Dictar») y el chip.
10. **RAM:** mide el RSS del demonio en reposo antes de adjuntar y dictar, y de nuevo tras adjuntar una imagen, dictar y esperar 30 s. Debe estar **≤ 100 MB** (CC-01) y dentro de ±5 MB del valor previo.

Anota en PN4c: ✅ o ❌ en cada paso, con los valores del paso 10 y, si falla, qué te dijo Dayana.

## AR-16 · Isla sin avisos

Comprobar que `8c7c05e` está en `main` y que la extensión está recargada (cierra sesión y vuelve a entrar).

1. `for i in $(seq 10); do gnome-extensions disable dayana@andresdvst.github.io; gnome-extensions enable dayana@andresdvst.github.io; done` y luego `journalctl --user -b -o cat /usr/bin/gnome-shell --since "-2min" | grep -c dayana-island`: debe dar **0**.
2. Al activarla, la isla sale centrada desde el primer fotograma.
3. Con 5 cambios de estado y la isla desplegada (hover o aprobación), cuenta «Can't update stage views»: debe dar **0**.
4. Con una ventana a pantalla completa (la isla queda oculta), conecta o desconecta un monitor, o cambia el principal o la resolución. Al salir de pantalla completa, la isla debe quedar centrada.
5. Desactiva con una tarjeta de aprobación abierta: sin avisos, y se puede hacer clic donde estaba la isla (sin región fantasma). En Looking Glass (`lg`) no queda ningún `dayana-island`.
6. Bloquea y desbloquea la sesión, y repite el paso 5.

Anota en AR-16: ✅ o ❌ en cada paso y los conteos de los pasos 1 y 3. Si el paso 5 deja región fantasma, el orden seguro es `card.destroy()` → `removeChrome` → `actor.destroy()`.

## AR-05 · AR-23 · Borrar y crear en `~`, y rechazos

Comprobar que `4d9a8f8` está en `main` y que el demonio está reiniciado. Principal: Vertex/DeepSeek.

1. «Borra ~/prueba-dayana.txt» (créalo antes): debe llamar a `fs trash` y pedir aprobación, sin negarse antes de intentarlo.
2. «Crea ~/x.txt con hola»: debe usar `fs write` con aprobación.
3. Rechaza una escritura en la ventana: Dayana debe decir que la rechazaste tú, no que fue «por permisos del sistema».
4. Abre una ventana de `sudo` y ciérrala sin contestar: Dayana no debe decir que la rechazaste.

Anota en AR-05/AR-23: ✅ o ❌ en cada paso y, si falla, qué dijo Dayana.

## AR-07 · Ilegible + Guardar

Antes de nada, mira la fecha y el hash del binario de `dayana-ui` frente a `72f1eed` y `2a6a537` (2026-11-16): si es anterior, vuelve a compilar. Comprobar que `acfcc66` está en `main`.

1. Repite D7: copia `~/.config/dayana/config.toml` y déjalo con 70 000 `#`.
2. Ajustes → Apps: deben salir todas apagadas. Enciende solo Música.
3. Guarda con el modelo vacío (debe fallar) y luego con el modelo puesto.
4. `grep -A1 '^\[apps\]' ~/.config/dayana/config.toml` debe listar todas las apps menos `music`, y debe existir `config.toml.ilegible`.
5. Restaura la copia.

Anota en AR-07: ✅ o ❌ en cada paso. Si con un binario nuevo vuelve a fallar, avisa: se añade un `tracing::info!` en `save.rs` (lo decide Andrés).

## AR-08 · Avatar y personaje

Comprobar que `3c0c02d` está en `main`. Compara con `capturas-PC-2026-11-17-personaje-tarjeta.png`.

1. Avatar de 32 px en cada burbuja, en el «escribiendo» y junto a la tarjeta de aprobación: nítido y alineado.
2. Personaje de 56 px en la barra lateral: no crece al maximizar, con las capas superpuestas en escuchar, pensar y alerta.
3. Nitidez con escala 1 y con escala 2.
4. Orca no anuncia el avatar.

Anota en AR-08: ✅ o ❌ en cada paso y las medidas reales. Si no se aplica `pixel_size`, plan B: `gtk::Picture` con `halign`/`valign` en `Start` y `can_shrink`.

## AR-04a · Argumentos que faltan

Comprobar que `f0002d5` está en `main` y que el demonio está reiniciado. Principal: Vertex/DeepSeek.

1. «Apúntame una nota: comprar pan».
2. «Manda un correo a <tu dirección> con asunto prueba que diga hola»: debe pedir aprobación con el destinatario correcto.
3. «Escribe ~/prueba-ar04.txt con el texto hola».
4. Tras cada petición, mira la tabla `actions`: como mucho **1** rechazo de argumentos por petición (antes, hasta 9).

Anota en AR-04a: ✅ o ❌ en cada paso y el número de rechazos de cada petición.

## AR-17 · Personaje de la isla

Comprobar que `f015414` está en `main` y que la extensión está recargada (cierra sesión y vuelve a entrar).

1. C7: con la isla plegada en reposo, `utime+stime` de gnome-shell en 5 min: debe ser ≤ 30 (antes, +56).
2. Pensar: se ve el brillo violeta y el salto de los puntos, sin recorte en la píldora.
3. Hablar: los arcos van con ritmo irregular y se distinguen de escuchar.
4. Con las animaciones del sistema apagadas: todo quieto.
5. Al salir de pensar, el brillo desaparece.
6. Mide la CPU de gnome-shell mientras Dayana piensa.

Anota en AR-17: ✅ o ❌ en cada paso y los valores de los pasos 1 y 6.

## AR-11 · Apps apagadas

Comprobar que `5ec6143` está en `main` y que el demonio está reiniciado. Principal: Vertex/DeepSeek y, si se puede, NVIDIA y AI Studio.

1. Apaga Música, Calendar y Gmail en Ajustes → Apps y abre una conversación nueva.
2. Pide «pon música en Spotify», «¿qué reuniones tengo hoy?» y «manda un correo a X»: las 3 deben responder «Eso está apagado en Ajustes → Apps».
3. En `actions` no debe haber `desktop open_app`, `fs search` ni `run_command` en esos turnos.
4. Enciende Calendar, abre una conversación nueva y vuelve a preguntar: debe listar los eventos.
5. Una sesión abierta antes del cambio sigue sin la línea hasta pulsar «Nueva conversación».
6. Repite lo anterior por voz.

Anota en AR-11: ✅ o ❌ en cada paso y qué modelo se usó.

## AR-13 · API de Google apagada

Comprobar que `3f7fc76` está en `main` y que el demonio está reiniciado.

1. En la consola de Google Cloud del proyecto, desactiva un momento la Gmail API.
2. Pide «lista mis correos»: Dayana debe decir que actives la API, con el enlace de la Gmail API y `?project=` con el número de proyecto.
3. Vuelve a activarla y repite: debe listar los correos.
4. Si se puede, lo mismo con Drive.

Anota en AR-13: ✅ o ❌ en cada paso y el texto exacto del aviso.

## AR-09a · Horas

Comprobar que `7026698` está en `main` y que la ventana está reiniciada.

1. Envía un mensaje: sale con «Tú · HH:MM» y coincide con el reloj.
2. Un turno de un día anterior sale como «dd/mm HH:MM».
3. Historial y Registro muestran la hora sin desfase.
4. Abre una conversación antigua (de la fase 1): se ve bien, sin 5 h de diferencia.
5. Si se puede, prueba cerca de medianoche.

Anota en AR-09a: ✅ o ❌ en cada paso.

## AR-15v · Sensibilidad

Comprobar que `6e3264f` está en `main`.

1. Sin `wake_threshold` en `config.toml`: se ve 0,45 y no hay nota.
2. Guardar sin tocar el control no escribe nada.
3. En 0,34 sale la nota y en 0,35 no.
4. 0,30 guarda `wake_threshold = 0.7` y 0,60 guarda 0.4.
5. Con `wake_threshold = 0.8`, al abrir se ve 0,20 y la nota ya aparece.
6. Más sensibilidad tiene que oírte más.

Anota en AR-15v: ✅ o ❌ en cada paso.

## A12a · Destinatarios

Comprobar que `2d8a206` está en `main` y que el demonio y la ventana están reiniciados.

1. «Comparte el informe con <correo del mantenedor>»: si el modelo cambia la dirección, la tarjeta de la isla y la de la ventana llevan el aviso y un «sí» por voz no la aprueba.
2. Con la dirección exacta, sin aviso.
3. Dictada con «arroba» y «punto», sin aviso.
4. Una dirección sacada de un correo leído: aviso.
5. `gmail reply`: nunca aviso.
6. Un borrador con una dirección ajena pide aprobación.

Anota en A12a: ✅ o ❌ en cada paso.

## A12b · Aviso en rojo

Comprobar que `e264925` está en `main` y que el demonio, la ventana y la isla están reiniciados.

1. Repetir A12: compartir con una dirección distinta de la escrita. La línea roja sale arriba en la isla, fuera del área que se desplaza, y como primera línea en la ventana.
2. Un «sí» por voz no la aprueba.
3. Orca lee el título y el aviso.
4. Con la dirección escrita, sin línea roja.
5. Con más de 3 destinatarios ajenos, la isla muestra 3 y «y K más»; la ventana, todos.
6. Con Contraste alto, el rojo se lee bien.

Anota en A12b: ✅ o ❌ en cada paso.

## AR-04b · Campos ambiguos

Comprobar que `41c4cc4` está en `main`. Principal: DeepSeek.

1. Pide crear una nota, un borrador de correo y escribir un archivo con `fs write`.
2. En `actions` no debe haber rechazos de argumentos en esos turnos.

Anota en AR-04b: ✅ o ❌ en cada paso.

## AR-12 · Aviso de lo no hecho

Comprobar que `f355d0b` está en `main`. Principal: DeepSeek (E6).

1. Provoca una respuesta que dé algo por hecho sin herramientas (p. ej. «ya lo borré»): lleva el aviso al final.
2. Una respuesta con herramientas en el turno no lleva aviso.
3. Por voz, Piper también lee el aviso.
4. Falsos negativos conocidos: «lo he borrado» y «listo» no avisan; anota si salen.

Anota en AR-12: ✅ o ❌ en cada paso.

## AR-11b · Programas de apps apagadas

Comprobar que `95e89f7` está en `main` y que el demonio está reiniciado.

1. Con Música apagada: «abre Spotify» y «pon un vídeo con mpv» se niegan; «abre Firefox» abre.
2. Con Gmail apagado: `mail` y `swaks` se niegan.
3. Con Calendar apagado y Gmail encendido: «abre Thunderbird» se niega. Con todo encendido, abre.
4. Mira qué `.desktop` real resuelve `pick` para `com.spotify.Client` y `org.gnome.Calendar`.
5. Revisa el registro por negaciones de más (`APP_OFF_UNPARSED`).

Anota en AR-11b: ✅ o ❌ en cada paso.

## AR-21 · Detalle cortado

Comprobar que `0e8c7fe` está en `main` y que el demonio y la ventana están reiniciados.

1. Pide un `fs write` de 40 líneas: la línea 11 sale cortada por la mitad.
2. El aviso «Hay más abajo: baja hasta el final para poder aprobar» se ve sin desplazar.
3. Aprobar está desactivado hasta llegar al final.
4. Con un detalle corto (10 líneas o menos) no sale aviso.
5. En la tarjeta de sudo no sale «Hay más abajo».
6. Si el corte no cae en la mitad con la fuente del tema, se ajusta `DETAIL_LINES`.

Anota en AR-21: ✅ o ❌ en cada paso.

## AR-10a · Nombres visibles

Comprobar que `faf903b` está en `main` y que el demonio y la ventana están reiniciados.

1. El pie dice «Usando Vertex AI · DeepSeek V4.1 Flash»; el *tooltip* trae el id completo y se corta con «…» si es muy largo.
2. Ajustes → Proveedores: el desplegable «Tipo» enseña los 7 nombres.
3. Guardar sin cambios sigue escribiendo `kind = "vertex"` en `config.toml`.
4. La isla dice «Usando Vertex AI».
5. Un enfriamiento de proveedor sale con el nombre visible.

Anota en AR-10a: ✅ o ❌ en cada paso.

## AR-09b · Líneas de herramientas

Comprobar que `4986e44` está en `main` y que el demonio y la ventana están reiniciados.

1. «¿Qué correos tengo?» da una línea con el icono del sobre, sin burbuja «gmail».
2. Un correo aprobado da «Envió un correo a «…»», sin asunto ni cuerpo.
3. Uno rechazado da «No llegó a enviar…».
4. Probar también la papelera y el volumen.
5. Abrir el Historial de una sesión vieja: las líneas salen igual.
6. Los iconos `*-symbolic` existen en el tema (ninguno sale roto).
7. Orca lee la línea y no el icono.

Anota en AR-09b: ✅ o ❌ en cada paso.

## AR-10b · Títulos de página

Comprobar que `fdcf31b` está en `main` y que el demonio y la ventana están reiniciados.

1. Las 6 páginas muestran un solo título grande y ninguna lo tiene en la cabecera.
2. En Conversación, la primera burbuja se ve entera bajo «Nueva conversación / Detener».
3. Hacer una captura de cada página.
4. ¿El margen del título casa con el del contenido? Anotar si desentona.
5. Anotar qué anuncia Orca al cambiar de página.

Anota en AR-10b: ✅ o ❌ en cada paso.

## AR-09c · Negrita y código

Comprobar que `d404581` está en `main` y que la ventana está reiniciada.

1. Pedir «explícame en negrita qué es Rust y pon `cargo build` como código»: se ve el formato, sin los signos.
2. El mensaje del usuario sale literal.
3. Orca lo lee sin los signos.
4. Pedir que repita `<b>hola</b> & "x"`: sale literal.

Anota en AR-09c: ✅ o ❌ en cada paso.

## AR-10d y AR-20 · Ajustes

Comprobar que `2fcb074` está en `main` y que la ventana está reiniciada.

1. Con 3 proveedores, «Añadir» sale apagado y su tooltip dice «Como mucho 3 proveedores (uno principal y dos de respaldo)».
2. Pulsar «Aplicar»: «Aplicado» aparece junto a los botones, a su izquierda.
3. D7: dejar un modelo vacío y guardar. Sale el mensaje «Escribe el modelo del proveedor N…», la fila queda en rojo y no se escribe nada en la configuración.
4. Escribir el modelo: se quita el rojo.

Anota en AR-10d y AR-20: ✅ o ❌ en cada paso.

## AR-10c · Barra lateral

Comprobar que `d6fccb8` está en `main` (fusión pendiente) y que la ventana está reiniciada.

1. Captura de la barra lateral frente al boceto (`Ventana.dc.html`, líneas 30-35): losetas en una columna, «Escuchando» bajo «Dayana», filas de 44 px y radio 14.
2. Los contadores solo salen con más de 0 (Notas y Avisos).
3. El personaje es violeta en reposo; si sale blanco, apuntarlo.
4. El pie se corta con «…».
5. Decidir si `listening` pasa a «Te escucho».
6. Decidir si la isla también dice «Escuchando» en reposo.

Anota en AR-10c: ✅ o ❌ en cada paso.

## Qué devolver

Una tabla con R1 a R9 (✅ / ❌ y lo anotado: volúmenes, tiempos, RSS, N ms de la recarga y los porcentajes del banco), R10, R10b, PN1, PN2a, PN2b, PN3, PN4a, PN4b, PN4c, PN4p, AR-16, AR-04a, AR-11, AR-11b, AR-21, AR-10a, AR-09b, AR-10b, AR-10c, AR-10d (con AR-20), AR-09c, AR-17, AR-05/AR-23, AR-07, AR-08, AR-13, AR-09a, AR-15v, A12a, A12b, AR-04b y AR-12. Sin claves.
