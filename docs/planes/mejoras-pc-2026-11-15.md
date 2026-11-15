# Mejoras tras las pruebas en el PC (2026-11-15)

Errores y peticiones que salieron de las G3 de F2 a F5 en el PC del usuario. Es la lista de trabajo para la siguiente tanda de mejoras. El detalle de cada prueba está en `docs/construccion/F4-cierre.md` (sesión 2) y en las bitácoras de F5.

## 1. Errores

| # | Gravedad | Error | Zona | Quién |
|---|---|---|---|---|
| 1 | **ALTO** | Tras **Silenciar → Activar escucha**, la voz no vuelve a detectar «Dayana» hasta reiniciar el demonio. Al silenciar nace un `pw-record` que no recibe audio | voz | F3 (M11) |
| 2 | MEDIO | La ventana se queda en **«Reiniciando Dayana…»** tras guardar Ajustes, aunque el demonio ya volvió | ventana | F4/F5 |
| 3 | MEDIO | **60 s** de espera antes de pasar al siguiente proveedor si uno no responde | proveedores | F1 |
| 4 | MEDIO | El modelo **dice ser «Claude, de Anthropic»** con DeepSeek: el sistema no debe inventar su modelo y debe remitir a «Usando …» | instrucciones del sistema | F1/F2 |
| 5 | MEDIO | Al reordenar proveedores en Ajustes, **Vertex se quedó con el modelo de NVIDIA**. Hay que ver si las flechas mueven el tipo pero no el modelo | Ajustes | F4 |
| 6 | MEDIO | Tras una aprobación **caducada**, el modelo **la vuelve a pedir solo** en el mismo turno | turno | F2 |
| 7 | MEDIO | Una frase que no termina o se descarta vuelve a reposo **sin registro** | voz | F3 (M8) |
| 8 | BAJO | La primera frase por voz salió transcrita como «también» | voz | F3 |
| 9 | BAJO | El detector **salta dos veces** con un mismo «Dayana» | voz | F3 |
| 10 | BAJO | El aviso de Calendar no dice «Reunión» | avisos | F5 |
| 11 | BAJO | El login de Calendar sugiere `systemctl --user restart dayana` y el servicio no existe aún | F6 | F6 |
| 12 | BAJO | Los binarios compilados con `umask 002` quedan en 775 y la voz no arranca: el instalador debe dejarlos en 755 | instalador | F6 |
| 13 | BAJO | CPU de la isla en reposo algo alta en la anidada (0,29 % frente a 0,13 %): confirmar en real | isla | F4 |
| 14 | BAJO | `Clutter-WARNING … unnamed [StBoxLayout]` en `disable`/`enable` | isla | F4 |
| 15 | BAJO | ~567 líneas `Schema error` de onnxruntime en el registro | voz | F3 (M8) |
| 16 | BAJO | Segunda instancia de la ventana: en Wayland, GNOME no la sube y muestra una notificación | ventana | F4 |
| 17 | MEDIO | `desktop media_play` **acepta un `query` que no usa** sin dar error (12:49, «pon el de Destripando la Historia… en YouTube»). Dayana contesta «reproduciendo (edge)» y el modelo cree que buscó. Hay que rechazar los argumentos que sobran con un texto que diga cómo buscar | herramientas | F2 |
| 18 | MEDIO | El modelo **da por hecho que algo salió bien sin comprobarlo** («ya está sonando el de Odiseo» cuando sonaba lo de antes) y **se inventa un `watch?v=` leyendo una captura** (12:51). Va con M13: la respuesta de la herramienta debe decir lo que de verdad hizo, y el sistema debe pedir no inventar enlaces | instrucciones del sistema y herramientas | F1/F2 |
| 19 | MEDIO | `run_command` deja ejecutar **lanzadores gráficos** (`xdg-open`, `gio open`, `nautilus`…) en su entorno cerrado y sin pantalla. A las 13:10, `xdg-open ~/Descargas` abrió la carpeta con `lynx` (texto) y devolvió basura con salida 0, y el modelo concluyó que «no hay gestor gráfico». Debe rechazarlos y decir qué herramienta usar | herramientas y política | F2 |
| 20 | BAJO | Groq transcribió «ahora la ministra, ahora la chivonesa Carpeta» (13:09): calidad de la transcripción | voz | F3 |

## 2. Funciones nuevas (peticiones del usuario)

- **Poner un vídeo o una canción concretos de YouTube** («pon X en YouTube»). Requisito nuevo: RF-07.5 solo controla el reproductor que ya suena. **Decisión del usuario (2026-11-15): abrir el primer resultado.** Dayana busca en YouTube, toma el primer vídeo de la página de resultados y lo abre en Edge. Si no lo consigue sacar, abre la página de búsqueda. Sin clave, sin API y sin programas nuevos. Riesgo conocido: si YouTube cambia su página, se usa el respaldo de abrir la búsqueda.

- **Abrir una carpeta o un archivo en su aplicación** («abre el administrador de archivos en esa carpeta», 13:10). Hoy no hay herramienta para eso: `open_app` abre apps por nombre y `open_url` solo webs. Propuesta: una acción de escritorio que abra la ruta con el entorno gráfico del usuario, como hace el lanzador de apps (`gio open` o `org.freedesktop.FileManager1`). Las rutas sensibles piden confirmación, como al leerlas (RF-05).

- **Gmail y Google Drive** (petición del usuario, 2026-11-15, «enviar correos por Gmail y gestionar Drive»). Todo lo que se le propuso:
  - **Gmail:** enviar correos nuevos, leer y resumir la bandeja, responder dentro del hilo y dejar borradores.
  - **Drive:** buscar y listar, subir y descargar, organizar (mover, renombrar y borrar a la papelera de Drive) y compartir.
  - **Login:** el mismo cliente OAuth «Dayana» (proyecto `dayana-514816`) y la misma cuenta que Calendar, con permisos añadidos y un consentimiento nuevo.
  - **Límite de Google:** leer el correo (`gmail.readonly`/`gmail.modify`) y ver todo Drive (`drive`) son permisos **restringidos**. Con un cliente «Externo» solo se publican en Producción tras la **auditoría de seguridad** de Google (CASA), así que la app **sigue en modo de prueba** y el permiso **caduca cada 7 días** (R-46). Hay que repetir el login cada semana o buscar otra vía (Workspace «Interno» con una cuenta de esa organización).
    - *Corrección (orquestador, documentación oficial de Google, 2026-11-15):* con «Testing», los 7 días valen para **cualquier** permiso, también para Calendar (es **R-45**, no R-46); `gmail.compose` (borradores) también es restringido, y `gmail.send` es sensible. El diseño está en `docs/arquitectura.md`, «Mejoras PC (C)».
  - **Seguridad (RF-05), propuesta:**
    - **enviar o responder → aprobación siempre**, aunque la conversación esté limpia, mostrando destinatarios, asunto y cuerpo completos;
    - **borradores → sin aprobación**, porque no sale nada;
    - **compartir y borrar en Drive → aprobación**;
    - **descargar al PC → la regla de escritura de archivos** (CC-07.2);
    - subir del PC a Drive → aprobación, porque saca un archivo del PC;
    - buscar y listar → sin aprobación.
  - **El contenido de los correos y de los archivos de Drive es de terceros:** contamina la sesión (`tainted`) igual que una web, para que lo que diga un correo no pueda disparar acciones sin aprobación.
  - **Pendiente:** el usuario debe decidir la prioridad frente al resto de mejoras. Es una función grande, probablemente una fase propia, con arquitectura, plan y G0.

- **Voz de Dayana: `es_AR-daniela-high`** (decisión del usuario, 2026-11-15; resuelve **P-18**). La de `es_MX-claude-high` le sonaba robótica.
  - **Descartadas:**
    - otro motor (Kokoro, Google Cloud TTS);
    - ElevenLabs como voz remota;
    - entrenar una voz propia, que necesita GPU (las condiciones de ElevenLabs prohíben usar lo que genera para entrenar modelos).
  - **Ya puesta en el PC:** voz descargada de `rhasspy/piper-voices`, con md5 comprobado frente a `voices.json`, en `~/.local/share/dayana/models/` (600) y `piper_voice = 'es_AR-daniela-high'` en `config.toml` (copia en `config.toml.bak-2026-11-15-voz`). La voz anterior sigue instalada.
  - **Coste medido:** es unas 5 veces más lenta (114 MB frente a 63 MB). Una frase de unos 4 s tarda 2,5-3,3 s en generarse (factor 0,6-0,8), frente a 0,6 s de la anterior (0,12). Dayana tardará unos 2 s más en empezar a hablar. Queda dentro de `LINE_TIMEOUT` (30 s).
  - **Pendiente de código (con un agente):**
    - `DEFAULT_PIPER_VOICE` en `crates/dayana-common/src/config.rs` y sus pruebas;
    - el sha256 de la voz en el instalador (F6);
    - llevar la decisión P-18 a REQUERIMIENTOS.
  - **Si la espera se nota mucho:** generar la frase siguiente mientras suena la anterior, o volver a la voz anterior cambiando una sola línea.

- **Ajustes en 4 partes** (petición del usuario, 2026-11-15). Encaja con la «Ventana con barra lateral» del §3: Ajustes es una entrada con 4 pestañas. Hoy es una sola página con Proveedores, Whisper y Repositorios vigilados.
  1. **Proveedores:** como hoy (orden, tipo, modelo, clave). Aprovechar para arreglar el error 5: al reordenar, los modelos se desordenan.
  2. **Voz:**
     - el proveedor de Whisper, como hoy;
     - elegir la voz de Dayana;
     - **descargar más voces** del catálogo oficial de Piper (`rhasspy/piper-voices`), solo por HTTPS y con la huella verificada;
     - **escuchar antes de elegir:** ▶ dice una frase de prueba;
     - **velocidad y expresividad:** `length_scale`, `noise_scale` y `noise_w`;
     - **sensibilidad de «Dayana»:** `wake_threshold`;
     - **eliminar voces descargadas**, con confirmación en la ventana. La voz en uso no se puede borrar.
  3. **Apps:** cada app con un interruptor de si Dayana puede usarla o no. Si necesita cuenta, en **la misma fila** va su estado y los botones Conectar, Reconectar y Desconectar:
     - **Calendar:** con «caduca en N días», por R-45;
     - **Gmail y Drive:** cuando existan;
     - **GitHub y GitLab:** el estado de `gh` y `glab`;
     - **sin cuenta:** música y YouTube, cerrar apps, Wi-Fi y Bluetooth, Claude Code, pantalla, Meet y terminal.
  4. **Avisos:** los repositorios vigilados (se mueven aquí), batería, disco y si los avisos se dicen en voz alta.
  - **Seguridad (para el diseño):**
    - **App apagada:** el demonio la rechaza y no se envía al modelo, lo que de paso ahorra tokens (R-9). El cambio vale desde la conversación siguiente, porque la lista de herramientas se congela por sesión (§9 de CLAUDE.md).
    - **App encendida:** no se salta RF-05.
    - **Quién cambia esto:** solo la ventana. La configuración es una ruta protegida, así que Dayana no puede darse permisos a sí misma.
    - **Conectar:** lo hace el demonio (OAuth en 127.0.0.1, como `--calendar-login`) y guarda el token en `secrets.toml`. La ventana nunca ve el token.
    - **Desconectar:** revoca el token en Google y lo borra.
    - **Descargar y borrar voces:** solo desde la ventana, a petición del usuario; nunca desde el modelo.
  - **Pendiente:** diseño (architect), plan y G0, junto con el resto de mejoras.

- **Bajar la música al oír «Dayana»** (petición del usuario, 2026-11-15, porque con música sonando no le oye).
  - **Diagnóstico en el PC:**
    - el filtro de eco (`60-dayana-microfono-limpio.conf`, `monitor.mode = true`) está bien conectado: `echo-cancel-sink` toma como referencia el *monitor* de los altavoces;
    - aun así, con los altavoces del portátil al 100 %, la música que queda basta para que el detector MFCC + DTW (calibrado en silencio) no llegue al umbral 0,6;
    - el registro no guarda la puntuación del detector, así que no se puede saber cuánto le falta.
  - **Petición:** al detectar «Dayana», pausar los reproductores que estén sonando (por MPRIS, que ya existe en F2-U14) o bajar el volumen (`wpctl`), y recuperarlo al terminar el turno.
    - Solo se reanuda lo que pausó Dayana.
    - No se pisa un volumen que el usuario cambió mientras tanto.
    - No se pausa Edge si hay una reunión de Meet en curso.
    - No pide aprobación: la música no es una acción crítica (RF-05).
    - Pausar o bajar el volumen lo decide el `architect`.
  - **Límite, sabido por el usuario:** solo actúa cuando ya oyó «Dayana». Si la música no la deja oír la palabra, no ayuda. Con música alta hoy hay que bajar el volumen o usar auriculares.
  - **Propuestas que el usuario no eligió por ahora:**
    - un atajo o un botón «Hablar» en la isla, para escuchar sin decir «Dayana»;
    - un detector que aguante la música: referencias grabadas con música o un detector neuronal tipo openWakeWord (revisión de ADR-15);
    - medir cuánta música deja pasar el filtro.

## 3. Rediseño visual (petición del usuario)

Referencia de estilo dada por el usuario: Troko-Desk (`trokotec.com/desk`). **No se copia su personaje ni su diseño**: solo la dirección (tema oscuro, personaje con emociones, isla como tarjeta, ventana con barra lateral).

Boceto: https://claude.ai/artifact/VWpwtPaHtbQF8Dw2nabJhS (privado). Copia de las fuentes en `docs/mockup/rediseno-2026-11-15/`. Tableros: isla plegada con 10 estados y 6 emociones, el personaje, la isla como tarjeta, la ventana con barra lateral y la variante sin personaje.

**Decidido por el usuario (2026-11-15):**
- **Con personaje propio** (un orbe con ojos expresivos y arcos de sonido), pero **compacto**: en la isla plegada no debe ocupar más que la píldora de hoy.
- **Acento violeta** `#A78BFA` como color de Dayana.
- **Se mantienen los colores actuales** para lo concreto: los de cada estado, los niveles de aviso (info y warn), el punto rojo de Meet, etc.
- Alcance: **la isla como tarjeta** y **la ventana con barra lateral**.

**Animación del personaje** (petición del usuario, 2026-11-15): cada estado y cada emoción con **una animación propia y buena**.
- **Dónde se anima:**
  - **En la isla, no en Rust:** la isla vive dentro de GNOME Shell (GJS). Se anima con las transiciones de Clutter (`actor.ease`), que mueven, escalan, giran y cambian la opacidad de capas ya dibujadas. Lo compone la GPU integrada y casi no gasta CPU.
  - **Es el patrón que ya usa** el punto de estado (`island.js`, `_setPulse`): se repite solo mientras dura el estado, nada en reposo, y respeta «Animaciones» desactivado en GNOME.
  - **En la ventana** (GTK4 + libadwaita, en Rust): animaciones CSS o `Adw.TimedAnimation`.
- **Cómo se monta:** el personaje en **capas** (cuerpo, ojos, boca, arcos, puntos, insignia y destellos). Cada capa es un SVG que se dibuja una vez. Se descartan:
  - repintar con cairo en cada fotograma (`St.DrawingArea`);
  - GIF, vídeo y Lottie, que no están en GNOME Shell.
- **Reglas de consumo** (CC-01 y el error 13, la CPU de la isla):
  - **Bucle continuo solo en los estados activos**, que duran segundos: escucha, piensa y habla.
  - **Emociones:** un único golpe de menos de 1 s.
  - **Reposo:** solo un parpadeo cada 5-8 s.
  - **Estados de fallo permanentes** (sin voz, desconectada): sin animación.
  - **Todo se para** con la isla oculta, la pantalla bloqueada o las animaciones del sistema desactivadas (accesibilidad).
  - **Se mide** la CPU y la RAM de `gnome-shell` en reposo y animando (como F4 3.10).
- **Propuesta para cada personaje** (a validar en un boceto animado):

  | Estado o emoción | Animación |
  |---|---|
  | Reposo | Parpadeo cada 5-8 s |
  | Escuchando | Ojos más abiertos y arcos laterales que laten |
  | Pensando | Tres puntos que suben uno tras otro y la mirada hacia arriba |
  | Hablando | Boca que se abre y se cierra, y arcos cálidos que laten. Se puede seguir el volumen real de Piper, aunque eso añade una señal D-Bus a unas 15 Hz |
  | Esperando aprobación | Pequeño salto al llegar y la insignia «!» latiendo despacio |
  | Silenciada | Ojos que se cierran y «×» con un pequeño rebote. Después, quieta |
  | En pausa | Una «z» que sube y se desvanece. Casi no se ve, porque con la pantalla bloqueada la isla está oculta |
  | Micrófono sin audio (mareada) | Un balanceo de ±8° y quieta con la insignia |
  | Voz no disponible / Desconectada | Sin animación |
  | Contenta | Un salto pequeño con ojos sonrientes (unos 600 ms) |
  | Festejo | Salto y destellos que giran (alrededor de 1 s) |
  | Guiño | El ojo derecho se cierra y se abre |
  | Sorpresa | Escala 1 → 1,15 → 1 con los ojos grandes |

**Pendiente del usuario:** lo está analizando. Faltan su revisión del boceto y su visto bueno para planificarlo como una fase de mejora de F4 (arquitectura, plan, G0).
