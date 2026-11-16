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

- **A17 a A20** (responder y borradores, MC-06) son de la sesión ef y aún **no están en `main`**. No las hagas hasta que `git log` las traiga.
- **A14 a A16** (leer correos, MC-05) y **A21 a A25** (Drive completo, MC-07) **ya valen**, pero antes hay que hacer **A13**: repetir `./target/release/dayana --google-login <JSON>`, porque C2 pide permisos nuevos.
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

**Ojo con MC-05 y MC-06:** si `git log` todavía no las trae, sáltate A14–A20 (ver §5 de arriba); MC-06 está terminando su revisión en la VPS.

## E3. Qué devolver de mi carril

- En la tabla de la **§9 de la guía de mejoras**: A1–A25 y E1–E8, con ✅ / ❌ y lo anotado.
- **El texto exacto** de cada tarjeta de aprobación de A6, A11, A12, A17, A18 y A22 (sin direcciones de terceros si no quieres), y si alguna se pudo aprobar por voz cuando no debía (🔒: **para y avisa**).
- La RAM de A10 y A23 (`ps -o rss= -C dayana` antes y después).
- La fecha y el resultado de la comprobación del **2026-11-24**.
- Si algo falla, lo que pide la §12 de la guía, **sin claves**.
