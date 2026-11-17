# Resultados en el PC · Sesión de escritorio de las mejoras (2026-11-17)

**Guías:** `docs/guias/sesion-escritorio-mejoras.md` (§9) y `ENELPC.md`. **Quién:** Andrés en su PC, con el orquestador del PC. **Versión:** `main` en `87675e9`, compilada en el PC.

## Decisiones de Andrés

- **ENELPC, carril aa, §C:** si un aviso hablado está sonando cuando se bloquea la pantalla (en reposo), **debe terminar de decirse**. Las respuestas de una conversación se siguen cortando.
- **Orca:** no estaba instalado (`dpkg`: `un`). Andrés lo instalará para F1 y para las pruebas con Orca.

## Hallazgos nuevos (fuera de la tabla)

- **NVIDIA retiró el modelo del segundo proveedor** (10:21): `The model 'deepseek-ai/deepseek-v4.1-flash' has reached its end of life on 2026-11-16T08:00:00Z and is no longer available.` El respaldo NVIDIA quedó roto. El catálogo público de NVIDIA (`/v1/models`, 32 modelos) ya no tiene ningún DeepSeek. **Andrés elige `nvidia/nemotron-3.5-lightning-30b-a3b`** y lo cambia él desde Ajustes → Proveedores (sirve de D6). Hay que actualizar CLAUDE.md §1.
- **Primera llamada tras entrar en la sesión (10:20):** «Dayana» se aceptó con 0,60, justo en el umbral. Vertex y AI Studio dieron `operation timed out` (30 s cada uno) y NVIDIA, el modelo retirado: no hubo respuesta y la escucha se cerró a los 8 s. Probablemente la red aún no estaba lista tras entrar. A las 10:52 todo funcionó. **Andrés confirma que Dayana no dijo nada**: con los tres proveedores caídos, la voz se queda callada, sin avisar del fallo (el registro no tiene «primera frase» en esa llamada). Hallazgo MEDIO: el usuario no sabe qué pasó.

## Meet real (G3 de F5-U08b y F5-U10, `fase-5.md`)

Reunión real de Andrés con su jefe en Edge, de 11:03:50 a 11:15:45 UTC (unos 12 min). Se activó desde la isla.
- ✅ La nota `~/Documentos/Reuniones/2026-11-17_0603.md`: carpeta en 0700 y archivo en 0600, 58 líneas, 54 con hora.
- ✅ **Ningún audio en el disco:** `find $XDG_RUNTIME_DIR ~/.local/share/dayana ~/Documentos/Reuniones -newer <marca> -type f` (sin la base de datos) → solo el `.md`.
- ✅ Al terminar, las grabaciones de Meet se cierran (solo queda el `pw-record` de la voz) y `pgrep dayana-stt` sale vacío (Whisper remoto, Groq: 19 transcripciones `ok`, de 0,5 a 1,0 s).
- 🔴 **Dayana escuchando deja sorda a Meet (lo explica Andrés, 11:2x):** con Dayana **sin silenciar**, el micrófono de Meet (Edge) **deja de oírle**. Con Dayana **silenciada**, Meet le oye bien. Por eso tuvo que silenciar a Dayana durante la reunión, y por eso el canal «Tú» quedó vacío (silenciar apaga también ese canal). **Hallazgo CRÍTICO de uso:** Dayana no puede convivir con una videollamada. Hipótesis por comprobar **después** de la reunión (Andrés pidió no tocar nada mientras siga en ella):
  - el AGC de WebRTC del *echo-cancel* (`webrtc.gain_control = true` en `~/.config/pipewire/pipewire.conf.d/60-dayana-microfono-limpio.conf`) baja el volumen de captura del micrófono en el hardware, que Edge lee en bruto (`alsa_input…analog-stereo`); el 15/11 la fuente estaba al 41 %;
  - o algún acceso exclusivo al micrófono interno cuando `dayana_ec_captura` está activo.
  Comprobación de solo lectura propuesta: `wpctl get-volume` de `alsa_input…` con Dayana escuchando y silenciada, y `pw-top` durante una llamada de prueba.
- ❌ **El canal «Tú» no tiene ni una línea** (consecuencia de lo anterior: Dayana estaba silenciada): las 54 líneas son «Otros», y «Tú» solo aparece en la cabecera. No hay ningún WARN ni ERROR en el registro. Edge grababa del micrófono interno en bruto (`alsa_input…analog-stereo`) y Dayana, de `dayana_microfono_limpio`, el *echo-cancel* de ese mismo micrófono. Falta confirmar con Andrés que habló. Si habló, es un ALTO de U08b.
- ⚠ **RAM:** 61,1 MB antes de la reunión, 73,3 MB durante y **71,8 MB** a los 45 s de terminar: +10,7 MB, por encima del criterio «reposo ± 5 MB a los 60 s» (¿la segunda sesión de VAD/ORT se queda cargada? Ver R-P5 y «RSS con dos VAD»).
- Sin probar: salir y volver a entrar (*retarget*), colgar → fin a los 60 s, y el retraso (R-48).
- Error 15 (ONNX `Schema error`): 1 134 líneas en el registro, unas 567 por cada carga de VAD.

## Tabla (§9 de la guía)

| Unidad | Prueba | ✅/❌ | Notas |
|---|---|---|---|
| MB-10a | A1 · `--google-login` y «¿qué reuniones tengo hoy?» | | |
| MB-11, MB-10b | A2 · conectar, reconectar, cancelar, desconectar, «Apps con acceso», C-5 | | |
| MB-10b | A3 · `gh`/`glab` con y sin red (C-6) | | |
| MB-17d, MB-17c | A4 · «Próxima reunión» y `NextMeeting` | | |
| MB-17d, MB-03 | A5 · Calendar apagado | | |
| MC-02 🔒 | A6 · correo por isla y ventana; la voz no lo aprueba; registro sin cuerpo; RAM; V-4 | | |
| MC-02 | A7 · Gmail apagado / sin permiso | | |
| MC-03 🔒 | A8 · Drive: reconectar, subir PDF, listar, bajar, Drive apagado | | |
| MC-03 🔒 ⚠ | A9 · `~/.ssh` no se aprueba por voz | | |
| MC-03 | A10 · subir 25 MiB; RSS (pico y reposo) | | |
| MC-04 🔒 | A11 · renombrar y papelera por voz; campos de la aprobación; id ajeno | | |
| MC-04 🔒 | A12 · compartir como lector; comprobado en Drive | | |
| MC-05, MC-06, MC-07 | A13 · reconectar con los permisos nuevos («Conectado») | | |
| MC-05 | A14 · «¿qué correos tengo?», «(sin leer)», extracto sin entidades; leer uno | | |
| MC-05 🔒 | A15 · tildes en el asunto (V-8), clave tapada (`***`), nota de terceros, registro | | |
| MC-05 🔒 | A16 · tras leer, renombrar pide aprobación (contaminada); recházala | | |
| MC-06 🔒 | A17 · responder: «Para», «Asunto: Re:», cuerpo entero; hilo | | |
| MC-06 🔒 | A18 · aviso si «Reply-To» ≠ «From» (solo si se puede provocar; si no, «no hecha») | | |
| MC-06 🔒 | A19 · la respuesta por voz no se aprueba; no sale en Enviados | | |
| MC-06 🔒 | A20 · borrador sin aprobación, limpia y contaminada; Borradores sí, Enviados no | | |
| MC-07 | A21 · lista «tuyo» / «de <dueño>» | | |
| MC-07 🔒 | A22 · mover limpia (sin pregunta), contaminada (aprobación) y archivo ajeno sin padre | | |
| MC-07 🔒 | A23 · exportar Docs a PDF en `~/Descargas` (`%PDF-`, 600); RAM antes, pico y reposo; carpeta | | |
| MC-07 🔒 | A24 · subir a una carpeta («Carpeta de Drive:») y comprobarlo en Drive | | |
| MC-07 🔒 | A25 · compartir y papelera de archivo ajeno: «de <dueño>» en la aprobación; rechazar | | |
| MA-09 | B1 · Daniela, primera palabra (s), RSS | ✅ | 10:52: del fin de frase a la primera palabra, **7,2 s** (Groq 1,2 s · Vertex 3,2 s · Daniela 2,8 s hasta la primera frase). RSS tras la conversación 61,1 MB (VmHWM 62,1); al arrancar, 17,8 MB. La diferencia es Silero/ORT, que se queda cargado (ya visto en F3-U03). `pgrep piper` vacío |
| MA-07 | B2 · «Dayana» ×10 y puntuaciones | | |
| MB-16 | B3 · «Aquí estoy» y guiño | | |
| MB-16 | B4 · contenta (`happy`) | | |
| MA-06 | B5 · pausar y reanudar música; pausa manual; Edge con Meet; C-12 | | |
| MB-06 | B6 · pestaña Voz | | |
| MB-07 | B7 · ▶ a varias velocidades; con Meet; `pgrep piper` | | |
| MB-08, MB-09 | B8 · descargar, eliminar, sin `.part`, RSS | | |
| MB-18 | B9 · sonido al empezar y al dejar (isla, latencia, primera palabra, música, barge-in) | 🔄 | Se oyen los dos. **Andrés: son muy agudos o chillones (pide bajarles el tono).** Falta el resto de B9 |
| MB-18 🔒 | B10 · cierre (8 s, silenciar), aprobaciones, Meet, falsas activaciones, procesos | | |
| MB-13, MB-14 | C1 · posturas, 18/32 px (C-7) | ✅ | Anidada con el doble: cambia postura y color en los 8 estados, solo se mueve en escucha, piensa y habla, los signos se leen a 18 px y se despliega a 32 px sin parpadeo ni bucle. **Andrés: en «Pensando» y «Hablando» la animación casi no se nota (pide que se vea más).** Las emociones no se prueban con el doble (no tiene orden `mood`): van a B3 y B4. **C-8:** `Clutter-WARNING **: Can't update stage views actor dayana-island [StBoxLayout] is on because it needs an allocation.` en 8 de los 9 cambios de estado (no en `speaking`) |
| MB-14 | C2 · animaciones apagadas | ⏸ | No hecha en la anidada; se hace en la sesión real (⚠ `enable-animations`) |
| MB-14 | C3 · ×10 sin `Clutter-WARNING` (C-8) | ⏸ | No hecha en la anidada; se hace en la sesión real (⚠ `gnome-extensions`). El aviso de C-8 ya sale en cada cambio de estado (ver C1) |
| MB-15 | C4 · tarjeta con el doble | ✅ | Aprobar → `llamada: Approve 1 -> true`; Rechazar → `llamada: Reject 2 -> true`; con 20 s, la cuenta atrás pasa a ámbar y acaba en «Caducada»; `sudo` sin botones ni pista, solo «Te abrí una ventana para que lo revises»; un aviso warn de unas 250 letras no se sale del ancho y Entendido lo quita; el *hover* y el foco con Tab se ven. Que Rechazar va primero y Aprobar está apagado ~1 s no lo confirmó Andrés de forma explícita, pero tampoco puso ninguna pega |
| MB-15v | C5 · pista: normal sí, mail no, sudo no, Meet no | ⏸ | Se mandó la secuencia en la anidada, pero Andrés cerró la sesión anidada antes de mirarla. Se comprueba con el demonio real: la pista en una aprobación de comando (C8 y D4) y su ausencia en un correo (A6) y con Meet |
| MB.5 | C6 · CPU en `listening`/`speaking` (ticks) | — | No hecha: se cerró la anidada. Informativa; C7 mide la sesión real |
| MB-14 | C7 · RSS (medianas) y CPU A/C, oculta, sin animaciones | | |
| MB-15 🔒 | C8 · Rechazar/Aprobar en la isla, `sudo`, foco | | |
| MB-15v | C9 · versiones mezcladas (opcional) | | |
| MB-12 | D1 · subir la ventana | | |
| MB-17a | D2 · tema, barra lateral, personaje | ❌ | **Andrés: «mira ese desastre»** (captura: `docs/guias/capturas-PC-2026-11-17-ajustes.png`, Ajustes → Proveedores). Frente a `docs/mockup/rediseno-2026-11-15/Ventana.dc.html`: (1) **barra lateral desalineada**: cada fila centra el icono y el texto, así que cada uno queda a una altura horizontal distinta; en el boceto van alineados a la izquierda, con el contador a la derecha; (2) el personaje se ve más grande que los 56 px del boceto, en blanco plano y sin el color ni la postura del estado; (3) bajo «Dayana», el estado en reposo dice otra vez «Dayana»; (4) contadores incoherentes: Notas muestra «0» y Avisos nada; (5) el pie corta «Usando vertex · deepseek-ai/deeps…», con el tipo en minúscula y el id crudo del modelo (el boceto: «Usando Vertex · DeepSeek V4.1 Flash»); (6) «Aplicado» flota suelto abajo a la izquierda, sin estilo (mejor un *toast* o junto a Guardar); (7) «Añadir proveedor» parece desactivado sin decir por qué; (8) la página no tiene el título grande del boceto. El ojo de la clave es un `PasswordEntryRow`: solo muestra lo que se teclea, no la clave guardada (comprobado en el código) |
| MB-17b, MB-04 | D3 · avisos y contadores | | |
| MB-17c 🔒 | D4 · conversación, aprobación y pista | | |
| MB-17e 🔒 | D5 · «Con voz» | | |
| MB-05 | D6 · 4 pestañas, error 5, reordenar, un reinicio, `<b>` | 🔄 | Cambiar el modelo de NVIDIA y Guardar: **un solo** `ReloadConfig` (mismo PID 1016997) y cada modelo sigue con su tipo (error 5 ✅). El orden se quedó igual: Andrés decidió no reordenar. Falta: solo teclado, el error 5 cambiando de tipo y `<b>` |
| MB-05, MB-01 | D7 · configuración ilegible | | |
| MB-05c | D8 · secciones y «Siempre activas» | | |
| MB-04 | D9 · `speak`, `battery`, `disk`, forja | | |
| MB-03 🔒 | E1 · Música, Meet y GitHub apagados | | |
| MB-02 🔒 | E2 · no escribe su configuración | | |
| MB-02b 🔒 | E3 · Landlock (lsm, `sha256sum`, NoNewPrivs, `touch`, `sudo`) | | |
| MA-03 🔒 | E4 · abrir rutas | | |
| MA-02 🔒 | E5 · sin lanzadores gráficos | | |
| MA-05 🔒 | E6 · aprobación caducada | | |
| MA-04 🔒 | E7 · YouTube; respaldos (n.º); C-13 | | |
| MA-01 | E8 · «pon música»; R-59 por proveedor | | |
| M7d-2a 🔒 | E9 · `curl -u` y `--user=` tapados en el Registro | | |
| M7d-2b 🔒 | E10 · copia que no cabe en el disco | | |
| M7d-2b 🔒 | E11 · aviso de xattr en la ventana | | |
| M7d-2a 🔒 | E12 · «para» corta un comando aprobado | | |
| varias | F1 · Orca | | |
| varias | F2 · Contraste alto | | |
| varias | F3 · solo teclado | | |
| F6-SECa 🔒 | SECa-1 · uso normal: bloquear y cerrar una app, sin preguntar | | |
| F6-SECa 🔒 | SECa-2 · bloquear dos veces en 10 min → aprobación (texto) | | |
| F6-SECa 🔒 | SECa-3 · el 4.º cierre en 60 s → aprobación (texto) | | |
| F6-SECa 🔒 | SECa-4 · Wi-Fi limpia sin preguntar / contaminada → aprobación (texto) | | |
| F6-SECa 🔒 | SECa-5 · nada de lo anterior se ejecuta sin tarjeta | | |
| F6-SECb | SECb-1 · crear, editar y borrar una nota | | |
| F6-SECb | SECb-2 · sin «Dayana bloqueó una escritura fuera de las notas» | | |
| F6-SECb | SECb-3 · `grep -c "bloqueó una escritura"` → 0 | | |
| M9 | Toda la sesión: «Dayana» no oídas / activaciones falsas (con puntuación) | | |
