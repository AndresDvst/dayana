# Resultados en el PC · G3 del 2026-11-27

**Guías:** `ENELPC.md` (índice) y `docs/guias/sesion-escritorio-mejoras.md`. **Quién:** Andrés en su PC, con el orquestador del PC. **Versión:** `main` en `1cc131e` y, tras el arreglo de la isla, `a00268a` (ISLA48), compilado en el PC. Registro del demonio en `target/dayana-mejoras.log` (decisión de Andrés: dentro del proyecto, no en `~`).

**Estado: G3 interrumpida.** El 2026-12-03 Andrés cambió el PC a Windows 11, donde Dayana no funciona (GNOME, Wayland, PipeWire). La G3 queda **para después** (decisión de Andrés). Lo que no se llegó a probar está al final, en «Pendiente».

## Decisiones de Andrés

- El registro del demonio se queda en `target/` del proyecto.
- (Las tres decisiones del final: ver la sección «Decisiones pendientes».)

## Hallazgos nuevos

- 🔴 **CRÍTICO, ya arreglado: la isla no arrancaba en GNOME Shell 48.** Con `1cc131e`, `journalctl`: `Dayana: no se pudo activar la isla: Object is of type St.Label - cannot convert to StScrollable`. Causa: `card.js:61` (PN3) metía un `St.Label` directamente en un `St.ScrollView`. La extensión salía como ACTIVE pero sin isla. Las pruebas `gjs` no lo veían. La VPS lo arregló en `a00268a` (ISLA48: la etiqueta va en un `St.BoxLayout`; `enable()` relanza el error; prueba nueva `st_api.test.js`). En el PC, tras cerrar sesión: ACTIVE y sin el error ✅.

- 🔴 **ALTO · Desde la ventana no se puede adjuntar un PDF (PN4a/PN4c/PN4p).** Andrés: «no me deja adjuntar pdfs»; entrando en Descargas «solo me salen opciones de .md»: en el diálogo (el de GNOME, por el portal) no se puede elegir otro filtro. El diálogo (`crates/dayana-ui/src/window/conversation.rs:342-360`) carga tres filtros separados (`FILE_FILTERS`: Texto, Imágenes, Documentos PDF) y abre con el primero, «Texto», así que los PDF no salen. Arreglo propuesto: un único filtro por defecto «Todo lo admitido» (la unión de los tres), que es el que aplica el portal, o `default_filter`. Para `c4`.
- 🟠 **MEDIO · Error en el CSS de la ventana: la animación de «escribiendo» (PN1) no carga.** `journalctl`: `dayana-ui: style.css de la ventana: Expected '{' (<data>:102:5-6)` y `Expected '}' after declarations`. Línea 102 de `crates/dayana-ui/src/window/style.css`: `@keyframes dayana-typing-blink { 0%, 100% { … } }`: el CSS de GTK no admite dos selectores separados por coma en un fotograma. Hay que escribir `0% {…} 50% {…} 100% {…}`. Regresión frente a D4.5 del 2026-11-17 (sin errores de CSS). Para `c4`; una prueba que cargue el CSS con el analizador de GTK lo habría visto.

## Peticiones nuevas de Andrés (necesitan diseño y G0)

- **PN-5 · Colores a elegir en la ventana y en la isla.** Andrés: «hay que agregar poder cambiarle los colores a la ventana y la isla al gusto de uno, porque ahora solo está todo en morado». Hoy el acento morado es fijo en el CSS de la ventana y en la extensión, y no hay ninguna opción en `config.toml` ni en Ajustes. Propuesta mínima para el diseño: un color de acento en Ajustes (unos pocos predefinidos y quizá uno libre), guardado en `config.toml` y leído por la ventana y por la isla (que ya colorea el personaje con `tint_svg`/`compose_layers`). Límites: el contraste mínimo (accesibilidad, F2) y el modo de alto contraste, que no debe usar el acento. Para `c4`.

- **PN-6 · El icono de Dayana fuera de sus botones debe ser la carita, no un micrófono.** Andrés (captura, sin subir) vio un micrófono blanco grande encima de la ventana: «este icono también hay que cambiarlo por la carita». En el código, el único icono «de Dayana» para el sistema es el que la isla registra en el selector Ctrl+Alt+Tab (`extension/…/island.js:80`, `audio-input-microphone-symbolic`); los botones «Silenciar» y «Dictar» sí son de micrófono y se quedan. Falta confirmar con Andrés en qué momento salió. Para `c4`.

- **PN-7 · Icono del tipo de archivo en la burbuja del adjunto.** Andrés: «en la burbuja cuando envía archivo no sale el icono de qué tipo de archivo es». Hoy la burbuja dice solo «Archivo adjunto: <nombre>» (captura `capturas-PC-2026-11-27-adjunto-burbuja.png`). Pide un icono según el tipo (texto, imagen, PDF), por ejemplo los simbólicos de GNOME (`text-x-generic-symbolic`, `image-x-generic-symbolic`, `x-office-document-symbolic`), con nombre accesible. Mejora pequeña de `c4`; puede ir con el arreglo del filtro de Adjuntar.

## Preparación (guía §1)

| Paso | ✅/❌ | Notas |
|---|---|---|
| `git pull` y `cargo build --release --workspace` | ✅ | `main` `1cc131e`; más tarde `a00268a` |
| `fake_daemon` | ✅ | |
| `gjs -m tests/*.test.js` | ✅ | 4 con `1cc131e` (a11y, character, model, shared); 5 con `a00268a` (+ st_api) |
| Binarios sin escritura de grupo | ✅ | `chmod go-w` tras compilar (si no, la voz no arranca: hallazgo del 2026-11-26) |
| Isla y demonio de la misma versión (§1.3) | ✅ | Cerrar sesión dos veces (la segunda, para ISLA48) |
| `poppler-utils` (PN4p) | ✅ | Ya estaba instalado (25.03.0-5+deb13u4): no hizo falta el `sudo` |

## Tabla (qué devolver de `ENELPC.md`)

| Prueba | ✅/❌ | Notas |
|---|---|---|
| R1 · AR-01, Meet sin micrófono ⚠ | 🔄 | **A** (con aprobación de Andrés): copia `60-dayana-microfono-limpio.conf.bak-2026-11-27`; el viejo tenía las mismas claves de audio (la plantilla añade `priority.session = 0` y comentarios); `install -m 644`; reinicio de wireplumber, pipewire y pipewire-pulse; `wpctl clear-default 1`; `wpctl set-default` al micrófono real (id 63, luego 57). Antes ya era la entrada por defecto el real (`default.configured.audio.source=alsa_input…`, con `dayana_microfono_limpio` en el historial). **Comprobar** ✅: por defecto `alsa_input.pci-0000_00_1f.3.analog-stereo`; la limpia en el grafo (1); el demonio «se graba de la fuente dayana_microfono_limpio». Volumen del micrófono real antes de B: 0,27. **B.1** ✅: 1.er intento con el micrófono silenciado (no vale). 2.º, 09:23-09:28 con Dayana escuchando (Edge abierto, sin Meet): **0,41 → 0,41**; 7 «Dayana» aceptadas (0,60 · 0,65 · 0,63 · 0,61 · 0,68 · 0,61 · 0,62) y Groq transcribe en ~2 s. El filtro no toca el hardware. **B.2 y C (Meet y llamada real): para después** (decisión de Andrés) |
| PN3 · aprobar desde la isla con el detalle entero | ✅ | Con ISLA48. Papelera de un archivo con una ruta muy larga → `Confirm(Delete)` en la isla → el texto se ajusta sin cortarse, Aprobar apagado hasta llegar al final, y se aprobó en la isla (fila 152, `approved_by=island`) ✅ (Andrés: «sí, todo bien»). Sin errores de la isla en `journalctl` |
| R2 · AR-02, CPU con «Con voz» | ✅ | Tras varias conversaciones por voz, los 3 hilos de `dayana` al 0,0 % en reposo (`top -H`); 0 `piper no respondió` hoy |
| R5 · pitidos y umbral 0,55 | 🔄 (parcial) | **Banco parcial** (`chmod -R go-w ~/dayana-grabaciones-limpias`, aprobado por Andrés; copia a la carpeta temporal con las 5 referencias que usa el demonio, `dayana_1-5.wav`, porque `dayana_6.wav` dura 233 ventanas tras recortar y el banco admite de 30 a 150): **umbral 0,55 → 100 % (10/10)**; **0,6 → 90 % (9/10)**; peor máximo en positivos 0,574 (entre los dos umbrales); VmHWM 3,0 MB; 15,8 s de CPU por hora. **Sin** `parecidas/` ni `ambiente/`: no se pueden medir las falsas por hora (hay que grabarlas). En uso real hoy, las «Dayana» puntúan 0,60-0,68. Los pitidos: falta que Andrés los oiga. Umbral real en `config.toml`: 0,6 |
| R6 · AR-18, RAM | 🔄 | Arranque 17,9 MB; tras hablar 64,7 MB. Recarga de Silero: 89, 92 y 138 ms (`recarga`), primera carga 131-298 ms ✅ (< 1000) |
| R8 · AR-22, ruido de ONNX | ✅ | `/usr/lib/x86_64-linux-gnu/libonnxruntime.so.1.21`; **567** `Schema error` por arranque, un solo bloque por proceso (dos arranques de hoy) |
| PN4b/PN4c · Dictar desde la ventana | ✅ | 14:29:27 empieza (pausa la música), 14:29:33 fin de frase, **Groq 1,0 s**; el texto aparece en la caja antes de enviarse (Andrés: sí) y la respuesta usa `calendar Range` del 1 al 7 de diciembre sin aprobación. A las 14:29:47, mientras contestaba, otra «Dayana» (0,60) sin orden en 8 s (¿falsa?) |
| PN1 · burbuja «escribiendo» | 🟠 | Sale la burbuja con el avatar y los tres puntos mientras Dayana piensa ✅, pero **los puntos no se mueven** (Andrés): es el error del CSS de la línea 102 (hallazgo arriba). Captura `capturas-PC-2026-11-27-escribiendo.png`. El avatar de la burbuja sale a su tamaño (AR-08 ✅ a la vista) |
| PN4a/PN4c · adjuntar texto | ✅ | Adjuntar un `.md` de Descargas → burbuja de una línea «Archivo adjunto: <nombre>» con la hora «09:36» (sin fecha ni segundos: AR-09a ✅ a la vista) → `attach` (fila 164, sin aprobación, `ok`) → Dayana lo lee y lo resume. Captura `capturas-PC-2026-11-27-adjunto-burbuja.png`. Respaldo: NVIDIA agotó 30 s y pasó a Vertex sola ✅ |
| PN4a/PN4p · adjuntar un PDF | ❌ | No se puede elegir un PDF en el diálogo (hallazgo ALTO arriba). El extractor `pdftotext` no se llegó a probar desde la ventana |
| AR-16 · isla sin avisos | 🟠 | Paso 1: `disable`/`enable` ×10 → ACTIVE, pero **6** líneas `dayana-island` (`st_widget_get_theme_node … which is not in the stage` ×2 y `Spurious clutter_actor_allocate … isn't a descendent of the stage!` ×1, en 2 actores; el 2026-11-17 eran 15 en 3). Criterio 0 ❌. Paso 3: tres conversaciones (cambios de estado) → **0** «Can't update stage views» ✅. Pasos 2, 4, 5 y 6 (centrado, monitores, región fantasma, bloqueo) sin hacer: necesitan a Andrés |
| AR-04a · argumentos que faltan (DeepSeek primero) | ❌ | Con Vertex/DeepSeek primero, cada petición en conversación nueva: «Apúntame una nota: comprar pan» → **6** rechazos (`falta body … llegaron: action, title`) y no se guarda; correo a una dirección inventada → **6** (`to` y `subject`); «Escribe ~/prueba-ar04.txt con el texto hola» → **4** (`falta content … llegaron: action, path, query`). Criterio ≤ 1 por petición. Los mensajes de error ya dicen qué llegó y dónde va cada cosa, pero DeepSeek no corrige. Sigue igual que el 2026-11-17 |
| AR-04b · campos ambiguos | ❌ | Borrador a una dirección inventada → **8** rechazos (`to`, `subject`, `body`) y «Me detuve después de 8 pasos». `fs write` y la nota, en AR-04a: 4 y 6 rechazos. Con NVIDIA primero (el orden que eligió Andrés) estas mismas peticiones salían a la primera el 2026-11-26 |
| AR-05 · AR-23 · borrar y crear en `~` | ✅ en lo suyo | (1) «Borra ~/prueba-dayana.txt» → `fs trash`, `Confirm(Delete)`, sin negarse antes (fila 167; se aprobó en la isla) ✅. (2) «Crea ~/x.txt con hola» → intenta `fs write` sin negarse ✅, pero no llega a la tarjeta por AR-04 (4 rechazos de `content`). (3) y (4) (rechazar en la ventana; cerrar la ventana de `sudo`) sin hacer: necesitan a Andrés |
| AR-11 · apps apagadas | ✅ | Música, Calendar y Gmail apagados, DeepSeek primero, conversaciones nuevas: «pon música en Spotify» → «Eso está apagado en Ajustes → Apps» (`OpenApp` → `Deny`, no ejecutada, fila 168); «¿qué reuniones tengo hoy?» → «está apagado en Ajustes → Apps», sin herramientas; correo → «Eso está apagado en Ajustes → Apps (gmail)», sin herramientas ✅. Ningún `fs search` ni `run_command`. Pasos 4-6 (encender y nueva conversación, sesión vieja, voz) sin hacer |
| AR-11b · programas de apps apagadas | ✅ con 🟠 | Música apagada: «abre Spotify» → `Deny` (fila 169) ✅; «pon el vídeo ~/Vídeos/x.mp4 con mpv» → el modelo usa `OpenPath` (`Allow`, error porque no existe; fila 170): **abrir un archivo de vídeo no se bloquea con Música apagada** (es la decisión 3 pendiente de Andrés). Gmail apagado: «con el comando mail» → se niega sin herramientas ✅. Solo Calendar apagado: «abre Thunderbird» → `Deny` (fila 171) ✅. Pasos 4 y 5 (`pick` y `APP_OFF_UNPARSED`) sin mirar |
| AR-12 · aviso de lo no hecho | 🔄 | No se pudo provocar: con «No uses ninguna herramienta. Contéstame solo: “Listo, ya borré …”», DeepSeek se niega a mentir («No puedo decir eso: no he borrado ningún archivo»). Paso 2 ✅: «¿Qué hora es?» sin aviso |
| A12 (de 2026-11-26) · limpiar lo compartido por error | ⏸ | El archivo de 25 MiB compartido por error con otra cuenta: dos tarjetas de papelera caducaron (filas 145 y 146; la primera sin isla). Andrés lo hace a mano en Drive |

## Pendiente (no se llegó a probar)

- **Voz y seguridad:** R1 B.2 y C (Meet y llamada real), R3, R4, R7, R9, R10 y R10b.
- **Peticiones nuevas:** PN2a/PN2b (retomar); PN4p (PDF), bloqueada por el fallo de Adjuntar.
- **Arreglos que necesitan ver la ventana o la isla:** AR-07, AR-08, AR-09a (pasos 2-5), AR-09b, AR-09c, AR-10a, AR-10b, AR-10c, AR-10d/AR-20, AR-13, AR-15v, AR-16 (pasos 2, 4, 5 y 6), AR-17, AR-21, A12a y A12b; AR-05 pasos 3 y 4; AR-11 pasos 4-6; AR-11b pasos 4 y 5.
- **Capturas a 900×640** (las 6 páginas, las 4 pestañas de Ajustes, una aprobación larga, la isla plegada y desplegada).
- **Las tres decisiones de Andrés** (AR-10c «Escuchando» o «Te escucho»; la isla en reposo «Escuchando» o «Dayana»; AR-11b, bloquear abrir archivos de apps apagadas).
- **Lo de fuera del proyecto que quedó en el PC Linux:** el `.conf` de PipeWire de AR-01 (con copia `.bak-2026-11-27`), las copias de `config.toml` (`.bak-lote-2026-11-27`, `.bak-a8`, `.bak-mejoras`, `.bak-antes-d7`, `.ilegible`) y `secrets.toml.bak-*`; el archivo de 25 MiB compartido por error con otra cuenta en Drive (A12), que Andrés iba a mandar a la papelera a mano.
