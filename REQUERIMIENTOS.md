# Proyecto Dayana — Documento de requerimientos

| Campo | Valor |
|---|---|
| Versión | 0.44 |
| Fecha | 2026-12-09 |
| Estado | **Fase W (Windows): aprobada en el G0 (#4) el 2026-12-04**; el plan está en `docs/planes/fase-W.md` y las unidades, en los issues #24 a #52. **Fase 5: cierre técnico** (nota 4,1/5, 2026-11-16): las 13 unidades en `main` y en GitHub, 11,3 MB en reposo; falta la G3 de Meet real en el PC. Fase 1 cerrada (nota 4,3/5). **Fase 4: cierre técnico** (nota 3,9/5, 2026-11-15): las 14 unidades en `main` y en GitHub. Falta la G3 en el PC del usuario, en las sesiones 1 y 2 (`docs/guias/sesion-escritorio-F4.md`). **Fase 3: cierre técnico** (nota 3,9/5). Faltan P-20 y las pruebas de voz en el PC. **Fase 2: código terminado y revisado.** Falta la G3 de escritorio (U12–U17 y U19) |
| Plataforma objetivo | Multi-SO (RNF-01): **Windows 11** primero → Debian 13 (trixie) · GNOME 48 · Wayland → macOS |

> Este documento recoge **lo que pidió el usuario**. Las secciones 1 a 4 son requerimientos.
> La sección 5 son **notas técnicas**, no decisiones. La sección 6 lista lo que falta por definir.

---

## 1. Visión general

**Dayana** es un agente de IA personal para el PC Linux del usuario:

- Se controla **por voz** y **responde por voz con una voz femenina**.
- La activación y la voz de respuesta se procesan **en el propio PC**. El reconocimiento de voz (Whisper) puede ser local o de un proveedor externo, según la configuración (RF-02.1).
- Está **siempre escuchando** hasta oír **"Dayana"** o **"Dayana, ¿estás ahí?"**.
- **Gestiona partes del PC**: comandos, archivos, apps, música, navegador, GitLab/GitHub, sesiones de Claude Code, notas, calendario y transcripción de Meet.
- Pide **aprobación antes de cualquier acción crítica**.
- Se ve como una **ventana** principal y, en segundo plano, como una **isla flotante** al estilo de [Agent Island](https://agent-island.dev/).
- Usa **varios proveedores de IA** con respaldo automático entre ellos.

---

## 2. Requerimientos funcionales

### RF-01 · Proveedores de IA

**RF-01.1 Proveedores soportados.** El agente se construye con soporte para estos 7 proveedores. El usuario tiene cuenta o API key en todos.

| # | Proveedor | Comentario |
|---|---|---|
| 1 | **NVIDIA** | API de NVIDIA NIM (build.nvidia.com) |
| 2 | **OpenRouter** | |
| 3 | **AI Studio** | API de Gemini de Google AI Studio |
| 4 | **Vertex AI** | Google Cloud |
| 5 | **OpenAI** | |
| 6 | **Anthropic** | Claude |
| 7 | **Groq** | |

**RF-01.2 Máximo tres activos.** Solo se pueden configurar **3 proveedores a la vez**, en orden de prioridad: **principal → secundario → terciario**.

**RF-01.3 Respaldo automático.** Si el proveedor activo agota su cuota o falla, el agente pasa al siguiente de la lista sin intervención del usuario.

**RF-01.4 Configurable.** Elegir cuáles 3 proveedores se usan, en qué orden y con qué modelo debe hacerse desde la configuración, sin tocar el código.

**RF-01.5 Configuración inicial ("gratis primero"):**

| Prioridad | Proveedor |
|---|---|
| Principal | **AI Studio** |
| Secundario | **Groq** |
| Terciario | **OpenRouter** |

**RF-01.6 Privacidad.** El usuario **acepta** usar planes gratuitos aunque puedan usar sus datos para entrenar modelos.

### RF-02 · Voz

**RF-02.1 Entrada por voz con Whisper configurable** *(ampliado el 2026-11-04)*. El reconocimiento de voz usa **Whisper**, que es **dependencia** del proyecto. El usuario elige en la **interfaz (Ajustes)** y en el instalador dónde se ejecuta:

| Opción | Cómo |
|---|---|
| **Local** | En el PC del usuario |
| **Groq** | `whisper-large-v3`, por la API compatible con OpenAI |
| **NVIDIA** | `whisper-large-v3` de build.nvidia.com, por gRPC (Riva). Configuración probada (F3-U01c): idioma `es-US`, `max_alternatives = 1` y puntuación automática; con `es` o `multi`, o sin `max_alternatives`, devolvía texto vacío |
| **OpenRouter** | `openai/whisper-1`, por la API compatible con OpenAI. De pago |

**RF-02.1a Respaldo local.** Si el Whisper externo falla (cuota agotada, sin internet, error), se usa el **Whisper local**. Por eso el modelo local se instala siempre.

**RF-02.1b Una sola elección.** La misma elección sirve para las órdenes de voz y para la transcripción de Meet (RF-07.13).

**RF-02.1c Privacidad.** La detección de la palabra de activación es **siempre local**. Con un Whisper externo, solo sale del PC el audio que se graba **después** de "Dayana" (y el de Meet, si está activo).

**RF-02.2 Whisper solo tras la activación.** Whisper **solo se activa cuando se dice "Dayana"** (RF-03.2). Antes de eso, solo se escucha si se ha dicho la palabra de activación.

**RF-02.3 Salida por voz.** El agente responde con **Piper**, también en local:
- Voz **femenina**.
- Acento **latinoamericano**.

### RF-03 · Escucha permanente y activación

**RF-03.1 Siempre escuchando.** El agente está escuchando en segundo plano todo el tiempo. Tiene una excepción: la escucha se puede silenciar desde la isla (RF-08.2).

**RF-03.2 Activación.** **Cualquiera de las dos** activa a Dayana:
- **"Dayana"**
- **"Dayana, ¿estás ahí?"**

**RF-03.3 Modo conversación.** Tras activarse, Dayana **sigue escuchando mientras el usuario le hable**. Si hay unos segundos de silencio después de su respuesta, vuelve a esperar la palabra de activación.

**RF-03.4 Visible en la isla.** La isla muestra en todo momento si Dayana está escuchando (RF-06.2).

**RF-03.5 Interrumpir.** **"Dayana, para"** corta al instante lo que esté diciendo o haciendo (RF-08.1).

### RF-04 · Capacidades generales

Capacidades acordadas el 2026-11-04. Las tareas concretas están en **RF-07** y las funciones adicionales en **RF-08**.

| ID | Capacidad | Tareas relacionadas |
|---|---|---|
| RF-04.1 | **Ejecutar comandos** | RF-07.1, RF-07.11 |
| RF-04.2 | **Gestionar archivos** | RF-07.2, RF-07.10 |
| RF-04.3 | **Controlar el escritorio** | RF-07.3, RF-07.5, RF-07.9, RF-08.5 a RF-08.8 |
| RF-04.4 | **Memoria, notas y recordatorios** | RF-07.12, RF-08.9 |

### RF-05 · Aprobación de acciones críticas

**Reglas generales:**

**RF-05.1 Aprobación previa.** Antes de una acción **crítica** el agente pide aprobación y no la ejecuta hasta recibirla.

**RF-05.2 Sin pedir permiso.** Lo que no es crítico se ejecuta directamente.

**RF-05.3 Si se rechaza.** Si el usuario rechaza la acción, el agente no la ejecuta y busca otra salida o se lo comunica.

**RF-05.4 Cómo se aprueba.** Por **voz** ("sí" o "no") **o con un clic** en la isla; vale lo que llegue primero. La excepción es `sudo` (RF-05.5).

**Acciones críticas, definidas por el usuario:**

| ID | Acción | Cómo se aprueba |
|---|---|---|
| RF-05.5 | **Comandos con `sudo`** | **Siempre** se abre una **ventana** con el **comando exacto** y **qué hace** en palabras claras. No se ejecuta hasta aprobarlo ahí. En Windows, el equivalente es la elevación: primero la ventana de Dayana (`--sudo`), con la ruta del exe y la cadena exacta de argumentos, y después **UAC**; solo se admite un `.exe` de una carpeta que solo escriben los administradores; sin capturar la salida; con UAC desactivado, se rechaza. La contraseña o el consentimiento los gestiona Windows y nunca pasan por Dayana ni por el modelo (ADR-66) |
| RF-05.6 | **Escribir código en archivos** | Se pide permiso antes |
| RF-05.7 | **Instalar software** | Solo con autorización, informando antes **qué se va a instalar** |
| RF-05.8 | **Borrar archivos** | Con aprobación, aunque vayan a la papelera |
| RF-05.9 | **Cambios en GitLab / GitHub** | Con aprobación: push, fusionar MR/PR, cerrar issues, borrar ramas o repos |
| RF-05.10 | **Apagar, reiniciar o cerrar sesión** | Con aprobación |
| RF-05.11 | **Enviar o responder un correo** (RF-07.16) | Con aprobación **siempre**, aunque la conversación esté limpia, mostrando **los destinatarios, el asunto y el cuerpo completos**. Lo que no quepa entero en la isla se aprueba en la ventana. **Nunca se aprueba por voz** (CC-11.10). Dayana nunca envía un borrador guardado |
| RF-05.12 | **Google Drive** (RF-07.17): subir un archivo del PC, compartir y mandar a la papelera | Con aprobación, siempre. Bajar al PC sigue la regla de escribir archivos (CC-07.2). Mover y renombrar piden aprobación solo si la conversación está contaminada (CC-09.1) |

**No requieren aprobación**, por decisión del usuario:
- cerrar apps o procesos, salvo **más de 3 cierres en 60 s**, en los que el cuarto pide aprobación (CC-12.4);
- bloquear la pantalla y suspender el equipo, salvo si **se repite en menos de 10 min** (CC-12.4);
- las consultas de solo lectura;
- pausar y reanudar la música al oír «Dayana» (RF-08.14);
- leer, buscar y listar en Gmail y Drive, y guardar borradores (RF-07.16, RF-07.17).

**Wi-Fi y Bluetooth** (conectar a una red, apagar el Wi-Fi, desconectar un dispositivo) piden aprobación si la conversación tiene contenido ajeno (`tainted`, CC-09.1); si está limpia, no (CC-12.4, F6-SECa).

### RF-06 · Interfaz visual

**RF-06.1 Ventana principal** *(reescrito el 2026-11-15, CC-11.3)*. Oscura, con el acento violeta (RF-06.4) y una barra lateral.

**La barra lateral tiene:**
- arriba, el personaje y el estado en texto;
- las entradas Conversación, Historial, Notas, **Avisos**, Registro y Ajustes, con contadores de notas y de avisos sin leer;
- abajo, Silenciar / Activar escucha y el proveedor en uso.

**Muestra:**
- **la conversación** (modo texto, RF-08.4):
  - arriba, tres tarjetas: la próxima reunión de hoy (Google Calendar), los avisos sin leer y el próximo recordatorio;
  - debajo, los mensajes;
  - la **tarjeta de aprobación** va dentro de la conversación. Recuerda que también vale «sí» / «no» solo cuando Dayana lo pregunta en voz alta;
  - el botón **«Con voz»**, apagado al abrir: Dayana también dice en voz alta la respuesta a lo que se escribe, solo en reposo, nunca con la pantalla bloqueada ni durante Meet, y se calla con «Dayana, para». Una respuesta dicha así nunca sirve para aprobar nada por voz;
- el **historial**;
- las **notas**;
- los **avisos**, que se pueden descartar («Entendido»);
- el **registro de acciones** (RF-08.3);
- los **ajustes** en 4 partes (RF-06.7).

**RF-06.2 Isla flotante.** Cuando la ventana no está en uso, el agente vive en una **isla flotante** siempre visible, como lo hace [Agent Island](https://agent-island.dev/). Muestra:
- el **estado**: escuchando, pensando o hablando;
- **lo que entendió**;
- las **aprobaciones rápidas**;
- los **avisos**;
- el **botón de Meet** (RF-06.5);
- el **botón para silenciar la escucha** (RF-08.2).

**RF-06.3 De la isla a la ventana.** Al **pulsar la isla** se abre la ventana principal.

**RF-06.4 Estilo** *(reescrito el 2026-11-15, petición del usuario)*.
- **Tema oscuro**, con el **violeta `#A78BFA`** como color de Dayana.
- La **isla como tarjeta**, que cuelga bajo la barra superior.
- La **ventana con barra lateral**.
- **Referencia de dirección:** Troko-Desk (tema oscuro, personaje con emociones, tarjeta y barra lateral), **sin copiar su personaje ni su diseño**. Agent Island sigue siendo la referencia de la isla.
- Se conservan los colores concretos de hoy: el de cada estado, los niveles de aviso (info y warn) y el punto de Meet.
- El estado se dice siempre con texto: el color y el personaje solo acompañan.
- El texto tiene un contraste de al menos 4,5:1.

**RF-06.5 Control de Meet.** Desde la isla se **activa** la transcripción de llamadas de Meet (RF-07.13).

**RF-06.6 Arranque automático.** Dayana **arranca sola al iniciar sesión**: la isla aparece y ya está escuchando.

**RF-06.7 Ajustes en 4 partes** *(pedido por el usuario, 2026-11-15)*. La página Ajustes de la ventana tiene cuatro pestañas y un solo **Guardar**:
- **Proveedores:** como RF-01.4. Al cambiar el tipo, se vacían el modelo y «acepta imágenes».
- **Voz:**
  - el Whisper (RF-02.1);
  - la voz de Piper, entre las instaladas;
  - **descargar voces** en español del catálogo oficial `rhasspy/piper-voices`, solo por HTTPS y con la huella y el tamaño comprobados;
  - **escuchar** una frase de prueba antes de elegir;
  - la velocidad y la expresividad;
  - la **sensibilidad de «Dayana»**;
  - **eliminar** voces con confirmación (la voz en uso no se puede eliminar).
- **Apps:**
  - **un interruptor por app.** Una app apagada no se ofrece al modelo, y el demonio rechaza y registra cualquier llamada a ella. Vale desde la conversación siguiente. Una app encendida sigue pidiendo aprobación según RF-05;
  - las apps con cuenta muestran **en la misma fila** su estado y los botones Conectar, Reconectar y Desconectar: Google Calendar (con «caduca en N días» mientras el cliente esté en modo de prueba) y Gmail y Drive cuando existan;
  - Desconectar revoca el permiso en Google y lo borra del PC;
  - GitHub y GitLab muestran el estado de `gh` y `glab`.
- **Avisos:** los repositorios vigilados (RF-08.11), la batería, el disco y si los avisos se dicen en voz alta (por defecto, sí: CC-07.4).
- **Seguridad:**
  - solo la ventana cambia los Ajustes; el modelo no puede escribir la configuración de Dayana, ni siquiera con aprobación;
  - descargar y borrar voces y conectar cuentas solo ocurre cuando el usuario lo pide en la ventana, nunca desde el modelo;
  - los tokens de las cuentas nunca llegan a la ventana ni pasan por el bus.

**RF-06.8 Personaje animado** *(pedido por el usuario, 2026-11-15)*.
- Dayana tiene **un personaje propio** (un orbe con ojos y arcos de sonido) que acompaña al estado en la isla y en la ventana. Al hablar no mueve la boca: solo laten los arcos (CC-11.2).
- Plegada, la isla **no ocupa más que la píldora anterior**; al desplegarse es una tarjeta.
- **Cada estado y cada emoción** (contenta, festejo, guiño y sorpresa) tiene su animación. «Contenta» y «festejo» solo salen tras un turno sin fallos.
- **Consumo:**
  - solo hay bucle al escuchar, pensar y hablar; las emociones son un golpe de menos de 1 s; en reposo, solo un parpadeo cada 5-8 s; los fallos permanentes no se animan;
  - todo se para con la isla oculta, con la pantalla bloqueada o con las animaciones de GNOME desactivadas, y queda la postura fija del estado;
  - se mide gnome-shell: como mucho +5 MB de RSS y, en reposo, +0,1 puntos de CPU frente a no tener la extensión.
- Boceto: `docs/mockup/rediseno-2026-11-15/personaje-animado.html`.

**RF-06.9 Color de acento** *(PN-5)*. `[ui] accent = "system" | "#RRGGBB"`. Por defecto, `#A78BFA` en Linux y `system` en Windows. El contraste se ajusta a 4,5:1 o más. Con el alto contraste del sistema se usan los colores del sistema.

**RF-06.10 Icono** *(PN-6)*. La carita de Dayana (`data/icons/dayana.svg`) es el icono de la app, de la isla de Linux y de la bandeja de Windows; ya no el micrófono.

**RF-06.11 Icono del adjunto** *(PN-7)*. La burbuja del adjunto muestra un icono por tipo (texto, imagen, PDF u otro) y un nombre accesible ("PDF: x.pdf").

**RF-06.12 Posición de la isla** *(PN-8)*. En Ajustes se elige dónde va la isla: `[ui] island_position = "top" | "right" | "bottom" | "left"`, con `top` por defecto. Horizontal arriba y abajo, y **vertical a la izquierda y a la derecha** (una columna estrecha con el personaje y los botones; el texto del estado va en la descripción emergente y en el nombre accesible; con una tarjeta de aprobación se abre en horizontal hacia el centro). Siempre centrada en el borde elegido y dentro del área de trabajo (decisión del mantenedor en la G3 de Windows, 2026-12-06, #150). Un valor desconocido se trata como `top`. Vale para todos los SO (ADR-76). **En Windows va pegada al borde, sin margen; en GNOME, a 8 px** por la línea superior de Wayland (decisión del mantenedor, 2026-12-05).

### RF-07 · Tareas del agente

| ID | Tarea | Condición o detalle |
|---|---|---|
| RF-07.1 | **Ejecutar comandos** | Con `sudo`, ventana obligatoria (RF-05.5) |
| RF-07.2 | **Gestionar archivos** | Buscar, leer, crear, mover, organizar. Borrar requiere aprobación (RF-05.8) |
| RF-07.3 | **Cambiar el fondo de pantalla** | |
| RF-07.4 | **Abrir páginas en el navegador** | **Solo abre** páginas y búsquedas en el navegador del usuario (hoy, Microsoft Edge). **No** hace clic ni lee el contenido. Excepción acotada: RF-07.14 |
| RF-07.5 | **Controlar la música** | Reproducir, pausar, siguiente y anterior en **el reproductor que esté sonando**, sea cual sea |
| RF-07.6 | **Gestionar GitLab** con `glab` | Los cambios requieren aprobación (RF-05.9) |
| RF-07.7 | **Gestionar GitHub** con `gh` | Los cambios requieren aprobación (RF-05.9) |
| RF-07.8 | **Sesiones de Claude Code** | Ver el detalle debajo |
| RF-07.9 | **Abrir y cerrar apps** | Cerrar no requiere aprobación |
| RF-07.10 | **Escribir código** en archivos | **Pide permiso antes** (RF-05.6) |
| RF-07.11 | **Instalar software** | **Solo con autorización**, informando qué se instalará (RF-05.7) |
| RF-07.12 | **Hacer notas** | |
| RF-07.13 | **Transcribir llamadas de Google Meet** | Ver el detalle debajo |
| RF-07.14 | **Poner un vídeo o una canción de YouTube** *(2026-11-15)* | «Pon X en YouTube» busca X y abre en el navegador **el primer vídeo** de los resultados. Sin API, sin clave y sin programas nuevos. De la página solo se usa el identificador del vídeo (11 caracteres). Si no lo consigue, abre la búsqueda y lo dice. Con la conversación contaminada pide aprobación, como la búsqueda web (CC-09.1) |
| RF-07.15 | **Abrir una carpeta o un archivo con su aplicación** *(2026-11-15)* | Con la aplicación predeterminada del escritorio; las carpetas, en el administrador de archivos. Las rutas sensibles piden confirmación, como al leerlas, y las prohibidas no se abren. Los ejecutables, los lanzadores `.desktop` y los archivos cuya aplicación los ejecute o instale algo **solo se abren con aprobación**, con el aviso «esto ejecutará o instalará algo»; los paquetes siguen RF-05.7 (CC-11.6) |
| RF-07.16 | **Gmail** *(2026-11-15)* | Enviar correos nuevos; leer, buscar y resumir la bandeja; responder dentro del hilo; guardar borradores. Enviar y responder, con aprobación (RF-05.11); los borradores, sin ella. No borra, archiva ni marca correos, ni envía o lee adjuntos. Lo que trae un correo es de terceros (CC-09.1). *Primera entrega: solo enviar* (los permisos de lectura son restringidos en Google; ver «Mejoras PC (C)» en `docs/arquitectura.md`) |
| RF-07.17 | **Google Drive** *(2026-11-15)* | Buscar y listar; subir del PC; bajar al PC; mover y renombrar; mandar a la papelera de Drive y compartir con una persona como lector, comentarista o editor (RF-05.12). Sin enlaces públicos ni cambios de propietario. *Primera entrega: solo sobre los archivos que subió Dayana* |

**Detalle de RF-07.8 · Sesiones de Claude Code:**
- Se abren en una **terminal visible**.
- Opciones:
  - empezar una sesión **nueva**;
  - **continuar la última**;
  - **elegir una sesión anterior**.
- La carpeta del proyecto es **la que el usuario diga** ("abre Claude en Proyecto Dayana").

**Detalle de RF-07.13 · Transcripción de Meet:**
- **Solo se activa desde la isla** (RF-06.5).
- Se guarda **solo el texto**; el audio se descarta.
- Se guarda **un archivo por reunión** en `~/Documentos/Reuniones`.
- Whisper funciona en local o en el proveedor externo elegido, según RF-02.1.

### RF-08 · Funciones adicionales

Sugerencias que el usuario aprobó el 2026-11-04, más dos avisos que añadió él mismo (RF-08.13).

| ID | Función | Detalle |
|---|---|---|
| RF-08.1 | **"Dayana, para"** | Corta al instante lo que esté diciendo o haciendo |
| RF-08.2 | **Silenciar la escucha** | Botón en la isla e **indicador siempre visible** de cuándo escucha |
| RF-08.3 | **Registro de acciones** | Historial de lo que ejecutó, cuándo y si se aprobó |
| RF-08.4 | **Modo texto** | Escribirle en la ventana cuando no se pueda hablar |
| RF-08.5 | **Volumen y micrófono** | Subir, bajar, silenciar |
| RF-08.6 | **Wi-Fi y Bluetooth** | P. ej. "conecta mis audífonos" |
| RF-08.7 | **Energía y sesión** | Bloquear y suspender **directamente**. Apagar, reiniciar y cerrar sesión **con aprobación** (RF-05.10) |
| RF-08.8 | **Portapapeles** | "Copia esto", "lee lo que copié" |
| RF-08.9 | **Resumen de reuniones** | Al terminar una transcripción de Meet: resumen y tareas pendientes, guardados en las notas |
| RF-08.10 | **Google Calendar** | "¿Qué reuniones tengo hoy?" y avisos antes de cada reunión |
| RF-08.11 | **Avisos proactivos** | La isla avisa sola: disco casi lleno, pipeline de GitLab/GitHub fallida, batería (RF-08.13). **Los repositorios vigilados se eligen en los Ajustes de la ventana** (añadir y quitar), no en el código ni a mano en `config.toml` (decisión del usuario, 2026-11-15; F5-U11) |
| RF-08.12 | **Mirar la pantalla** | "¿Qué hay en mi pantalla?", "explícame este error" |
| RF-08.13 | **Avisos de energía** *(pedido por el usuario)* | Avisar **cuando se desconecte el cargador** y **cuando la batería baje del 30 %** |
| RF-08.14 | **Pausar la música al oír «Dayana»** *(pedido por el usuario, 2026-11-15)* | Al oír «Dayana», pausa los reproductores que suenan. Cuando la conversación vuelve al reposo (también al cancelar, al fallar, con «Dayana, para», al silenciar o al bloquear), reanuda **solo los que pausó ella** y siguen en pausa. No pausa Edge si hay una reunión de Meet. No reanuda nada si durante la conversación se dio una orden de música o de YouTube. Sin aprobación (RF-05) |

---

## 3. Requerimientos no funcionales

| ID | Requerimiento |
|---|---|
| RNF-01 | Multi-SO, por este orden: **Windows 11** (referencia: LTSC 2024, i5-7300U, 16 GB, sin GPU dedicada) → **Linux** con GNOME 48 en Wayland (después KDE Plasma, Hyprland, XFCE y Cinnamon) → **macOS**. El núcleo es común; lo propio de cada SO va en `platform/<so>` (ADR-62) |
| RNF-02 | Idioma: **español**, tanto la voz como la interfaz y las respuestas |
| RNF-03 | **Estética** cuidada, al estilo de Agent Island (RF-06.4) |
| RNF-04 | **Seguridad**: nada crítico se ejecuta sin aprobación (RF-05), y solo los procesos de Dayana pueden pedirlo o aprobarlo. **Linux:** D-Bus con la comprobación de `/proc/<pid>/exe` y el anclaje a la isla (ADR-28). **Windows:** la tubería con nombre `\\.\pipe\dayana-<SID>` con una DACL mínima; la comprobación mutua de cliente y servidor; un *nonce* por cada hijo lanzado por el demonio; y la aprobación con el *digest* de lo que se mostró. Además, «Aprobar» se activa tras 1,5 s y descarta la entrada inyectada (ADR-64 y ADR-65). Si el demonio corta a un cliente lento de la tubería, la aprobación pendiente que se le envió **se anula en ese momento** (no espera a caducar; #84, 2026-12-09) |
| RNF-05 | **Configurable** sin tocar el código: proveedores, modelos y orden (RF-01.4) |
| RNF-06 | **Voz local por defecto**: la activación y Piper funcionan siempre en el PC. Whisper funciona en el PC o en un proveedor externo, según RF-02.1 |
| RNF-07 | **Siempre encendido**: arranca con la sesión (RF-06.6), así que en reposo debe consumir **muy poca RAM** y poca CPU. Ver el criterio **CC-01** |

---

## 4. Referencia visual: Agent Island

Lo que se averiguó el 2026-11-04 en [agent-island.dev](https://agent-island.dev/):

**Qué es:**
- Un "compañero de estado" de código abierto para agentes de programación (Claude Code, Codex, Cursor…).
- Muestra el estado en vivo de cada sesión, avisa cuando el agente necesita al usuario y lleva la cuenta de cuota y coste.

**Cómo se ve:**
- Vive pegada al **borde superior** de la pantalla, en la zona del "notch", al estilo de la *Dynamic Island* del iPhone.
- No tiene icono en el Dock ni ventanas normales.
- Se **expande** en un panel con pestañas (*Monitor, Usage, Reports, Alerts*).
- Usa animaciones "spring" fluidas a 60 fps.
- Tiene estados visuales de actividad: *Working*, *Your Turn* (espera al usuario) e *Idle*.

**Plataformas y código:**
- **Solo macOS** (app nativa) y **Windows** (WPF / .NET 8). **No tiene versión para Linux.**
- Licencia **MIT**: permite reutilizar ideas y código citando al autor.
- Los enlaces a su repositorio original ([tristan666666/agent-island](https://github.com/tristan666666/agent-island), [agent-island/agent-island](https://github.com/agent-island/agent-island)) devolvían **404** el 2026-11-04.
- Hay forks públicos con licencia MIT: [newton5555/AgentIsland-Csharp](https://github.com/newton5555/AgentIsland-Csharp) (Windows, C#), [HarryB25/agentisland](https://github.com/HarryB25/agentisland) (macOS, Swift) y [bitterSmilezzz/AgentIsland](https://github.com/bitterSmilezzz/AgentIsland) (macOS, Rust), entre otros.

**Consecuencia:** el código de Agent Island **no corre en Linux**. Para Dayana habrá que **recrear su estilo** de forma nativa para GNOME y usarlo como referencia de diseño, no como base ejecutable.

---

## 5. Notas técnicas a tener en cuenta

*Son observaciones de la investigación, no decisiones. Se resolverán con los criterios de construcción.*

### 5.1 Isla flotante en GNOME + Wayland
- En Wayland, una ventana normal **no puede elegir su posición ni quedarse siempre encima** de las demás.
- GNOME no soporta el protocolo *layer-shell*, que es lo que usan otros escritorios para paneles flotantes.
- Caminos posibles:
  - **(a)** una **extensión de GNOME Shell**, la forma nativa de dibujar algo fijo en la parte superior;
  - **(b)** una ventana que corra en modo X11 (XWayland) con indicaciones de "siempre encima";
  - **(c)** combinar la extensión (la isla) con una app GTK4 (la ventana principal).
- Una extensión de GNOME Shell **se escribe en JavaScript (GJS)**, sea cual sea el lenguaje del resto del agente.
- Ya tienes instalados GTK4, libadwaita y PyGObject.

### 5.2 Voz 100 % local en este equipo
- **Detector de activación:** un detector ligero escucha solo "Dayana" o "Dayana, ¿estás ahí?". Whisper se activa después, para la orden.
- **Falsas activaciones:** con solo "Dayana" el agente puede activarse por error, por ejemplo si alguien te nombra o en un vídeo. Hay que ajustar bien la sensibilidad.
- **Whisper en el i5-7300U:**
  - Para **órdenes cortas**, un modelo pequeño (*base* o *small*) es razonable.
  - Para **llamadas largas de Meet**, el procesamiento puede ir más lento que la propia llamada. Conviene transcribir por partes durante la llamada y asumir que el texto final puede tardar unos minutos más al terminar.
- **Piper:** hay que comprobar qué voces femeninas con acento latinoamericano ofrece en español y escoger la que mejor suene.

### 5.3 Proveedores
- **Compatibles con la API de OpenAI:** NVIDIA, OpenRouter, Groq y OpenAI. Un solo adaptador sirve para los cuatro.
- **AI Studio** usa una API key de Gemini. **Vertex AI** necesita un proyecto de Google Cloud. *(Actualización del 2026-11-09: se usa una **clave API estándar de Vertex**, ligada a una cuenta de servicio, en la cabecera `x-goog-api-key`. El usuario lo comprobó: el endpoint compatible con OpenAI de Vertex respondió 200. No se usa `gcloud` para Vertex porque la sesión de Google Cloud de la cuenta del usuario caduca cada 48 h.)* Puede servir modelos Gemini y también Claude.
- **Anthropic** tiene su SDK oficial.
- **Límites de la configuración inicial**, todos gratuitos:
  - **AI Studio:** límites por proyecto, visibles en AI Studio.
  - **Groq:** unos **8 000 tokens por minuto**.
  - **OpenRouter:** **50 peticiones al día** si nunca se han comprado 10 $ de créditos.
  - Una sola tarea del agente puede gastar varias peticiones, así que el respaldo entre los tres se usará a menudo.
- **Riesgos del respaldo:**
  - **Claude:** exige un historial que solo crece, sin editar mensajes anteriores. Si se edita, la API devuelve error 400.
  - **Gemini 3:** exige devolver sus *thought signatures* en las llamadas a herramientas; si faltan, error 400.
  - **Límites de uso:** hay que distinguir un límite por minuto de una cuota diaria agotada.

### 5.4 Ventana de aprobación para `sudo` (RF-05.5)
- El diálogo de contraseña de GNOME (polkit) **no permite mostrar una explicación personalizada**.
- Por eso Dayana mostraría **su propia ventana** con el comando exacto y qué hace. Solo al aprobar se pediría la contraseña en el diálogo del sistema.
- **La contraseña nunca pasa por el modelo de IA.**

### 5.5 Navegador y música (RF-07.4, RF-07.5)
- **Navegador:** abrir páginas es sencillo, con `xdg-open` o directamente con `microsoft-edge`. No hace falta controlar el navegador por dentro.
- **Música:** se controla con el estándar **MPRIS** (D-Bus). Dayana elige el reproductor que esté sonando en ese momento. Edge ya publica MPRIS, así que también funciona con música web.

### 5.6 GitLab y GitHub (RF-07.6, RF-07.7)
- `glab` y `gh` **no están instalados**. Instalarlos requiere la autorización del usuario (RF-05.7).
- Después hay que iniciar sesión: `glab auth login` y `gh auth login`.

### 5.7 Sesiones de Claude Code (RF-07.8)
- **Instalado:** Claude Code 2.1.318, y la terminal disponible es **gnome-terminal**.
- **Comandos:**
  - `claude`: sesión nueva;
  - `claude --continue`: la última;
  - `claude --resume`: elegir una anterior.
- **Elegir por voz:** las sesiones se guardan en `~/.claude/projects/`. Dayana podría leer de qué trataba cada una y dejar elegir por voz, p. ej. "la de ayer sobre el login".

### 5.8 Transcripción de Meet (RF-07.13)
- **Captura:** PipeWire permite grabar por separado el **audio de Edge** (los demás participantes) y el **micrófono** (el usuario). Así se distingue "tú" de "los demás" sin técnicas complejas.
- **Qué falta:** separar a cada participante por su nombre es más difícil.
- **Indicador:** la isla debería mostrar claramente que se está transcribiendo.
- **Aviso legal y ético:** conviene informar a los participantes de que se transcribe la llamada.

### 5.9 Escritorio y sistema
- **Fondo de pantalla:** `gsettings`, en `org.gnome.desktop.background` (`picture-uri` y `picture-uri-dark`).
- **Batería y cargador (RF-08.13):** **UPower** (D-Bus, ya activo) avisa al instante cuando se desconecta el cargador y cuando cambia el porcentaje. No hace falta estar consultándolo.
- **Volumen y micrófono:** `wpctl` (PipeWire).
- **Wi-Fi:** `nmcli`. **Bluetooth:** `bluetoothctl`. Ambos instalados.
- **Portapapeles:** en Wayland requiere instalar `wl-clipboard`, con autorización (RF-05.7).
- **Mirar la pantalla:** la captura pasa por el portal de escritorio de GNOME, que pide permiso al usuario. La imagen se envía al proveedor de IA, que debe aceptar imágenes.
- **Google Calendar:** requiere conectar la cuenta de Google mediante OAuth. El usuario ya tiene un proyecto de Google Cloud (Vertex), que sirve para esto.

### 5.10 Escribir código (RF-07.10)
- Antes de pedir permiso se debería mostrar el **cambio exacto**: qué líneas se añaden y cuáles se quitan.

### 5.11 Lenguaje: Python o Rust (pregunta del usuario)
- **Rust instalado:** 1.85.1, del paquete de Debian. Es una versión antigua; puede que haga falta una más reciente con `rustup`.
- **Bibliotecas de Rust** para cada pieza, comprobadas en crates.io el 2026-11-04:

  | Pieza | Biblioteca |
  |---|---|
  | Whisper | `whisper-rs` |
  | Detector de activación | `sherpa-rs` |
  | Piper | `piper-rs` |
  | Audio | `cpal` |
  | D-Bus (MPRIS, UPower, notificaciones) | `zbus` |
  | Interfaz | `gtk4` y `libadwaita` |
  | HTTP | `reqwest` |
  | Proveedores compatibles con OpenAI | `async-openai` |

- **Ventajas de Rust:**
  - Menos RAM y CPU en reposo, importante para algo siempre encendido (RNF-07).
  - Un solo ejecutable y arranque rápido.
  - GTK4 tiene muy buen soporte en Rust.
- **Inconvenientes de Rust:**
  - Whisper, Piper y el detector de activación ya están escritos en C/C++, así que **no van más rápidos** por usar Rust.
  - **Anthropic no tiene SDK oficial para Rust**, y Google tampoco para Gemini/Vertex. Habría que programar a mano esas APIs.
  - **Compilar es lento** en un procesador de 2 núcleos.
  - Desarrollar lleva más tiempo.
- La extensión de la isla va en JavaScript en ambos casos (5.1).
- **Conclusión, 2026-11-04:** el usuario no tiene preferencia de lenguaje y su prioridad es la RAM (CC-01). Por eso se elige **Rust** para el agente, y **JavaScript** solo para la extensión de la isla.

---

## 6. Criterios de construcción

*Los define el usuario. Se irán añadiendo aquí.*

### CC-01 · Poca RAM en reposo *(criterio del usuario, 2026-11-04)*

> "No me importa el lenguaje; lo que me importa es que no consuma media RAM solo estando ahí escuchándome."

**CC-01.1 Lenguaje.** El agente se escribe en **Rust**, por ser el que menos memoria consume en reposo. La isla va en JavaScript porque GNOME lo exige (5.1). En Windows, la isla y la ventana son Slint, en Rust (ADR-63).

**CC-01.2 En reposo, solo lo mínimo en memoria.** Mientras Dayana solo escucha, en memoria están únicamente:
- la captura de audio;
- un **detector de voz** (Silero VAD, ~2 MB), que descarta el silencio;
- el **detector de la palabra de activación** ("Dayana").

En Windows, la captura es WASAPI dentro del proceso, sin `pw-record`.

**CC-01.3 Carga bajo demanda.** Lo pesado se carga **solo cuando hace falta** y se **libera al terminar**:

| Pieza | Cuándo se carga | Cuándo se libera |
|---|---|---|
| Whisper | Al oír "Dayana" | Al acabar la conversación (RF-03.3) |
| Piper | Al tener que hablar | Al acabar la conversación |
| Whisper para Meet | Al activar la transcripción en la isla | Al terminar la llamada |
| Ventana principal | Al abrirla | Al cerrarla (es un proceso aparte) |

En Windows, Whisper, Piper y `pdftotext` son siempre procesos hijo con la barrera de ADR-67.

El disco es un **SSD** (SanDisk X400), así que cargar Whisper tarda menos de un segundo.

**CC-01.4 Presupuesto de RAM (aprobado por el usuario el 2026-11-04):**

| Situación | Objetivo |
|---|---|
| **En reposo, escuchando** | **≤ 100 MB** en total |
| Conversación activa (Whisper + Piper) | Temporalmente, ~0,5–1 GB según el modelo de Whisper |
| Al terminar la conversación | Vuelve al consumo de reposo |

Referencias de memoria de Whisper según la documentación de whisper.cpp: *base* ≈ 400 MB y *small* ≈ 850 MB. Las versiones cuantizadas usan menos.

**CC-01.5 Verificación.** Se medirá la RAM real en reposo y en conversación en el equipo del usuario. Una versión que supere el presupuesto de reposo no se da por terminada. En Windows se mide por entrega (G3-E1, E2 y E3) y antes de portar todas las vistas (M-RAM): reposo ≥ 30 s, conversación y vuelta a reposo. El reposo cuenta el demonio y la isla, siempre visible.

**CC-01.6 Detector de la palabra de activación.** Se elegirá **probando en el equipo del usuario con su voz** según tres medidas: RAM, CPU y falsas activaciones. Candidatos:

| Detector | Ventajas | Inconvenientes |
|---|---|---|
| **rustpotter** | 100 % Rust, se entrena con grabaciones de tu propia voz, muy ligero | Sin actualizaciones desde 2023 |
| **openWakeWord** (vía `ort`) | Modelo ONNX pequeño | El modelo de "Dayana" hay que entrenarlo una vez |
| **sherpa-onnx KWS** (`sherpa-rs`) | Palabras clave definidas como texto | No tiene modelo en español; hay que ver si reconoce "Dayana" |
| **Vosk** con gramática limitada | Tiene modelo en español | Necesita unos 300 MB, por encima del presupuesto |

**Actualización del 2026-11-04 (decisión del usuario en F0-U02):** se **descarta sherpa-onnx KWS** por dos motivos:
- Solo existen modelos de palabras clave en inglés (GigaSpeech) y chino (WenetSpeech), así que no hay ninguno en español.
- Su crate descarga 78 MB de binarios al compilar y escribe en `~/.cache`. `security-reviewer` lo marcó con 2 hallazgos ALTO.

El banco queda con **rustpotter**. Si no cumple, el **plan B es openWakeWord**, con un modelo propio de "Dayana". Vosk sigue descartado por RAM.

**Actualización del 2026-11-14 (decisión del usuario, F3-U04):** se descarta rustpotter. `security-reviewer` lo dio por NO APTO, porque trae candle y `zip` con 4 avisos de RustSec sin arreglo y `paste` sin mantenimiento. **Se usa un detector propio** (ADR-15, revisión), que compara MFCC con DTW contra 1 a 8 grabaciones de referencia en `models/wake/`. El umbral es `wake_threshold` en `[voice]`, de 0,30 a 0,95, con 0,84 por defecto.
- **Provisional:** se calibró con voz sintética de Piper. En ese corpus detectó el 100 %, con 0 % de palabras parecidas y 0 falsas en 10 min, usando 3,1 MB y unos 20 s/h de CPU. El margen es pequeño.
- **Pendiente:** se recalibra con las grabaciones del usuario (P-20). Si no se cumple, primero se prueba DTW con inicio libre y después openWakeWord, detrás del mismo trait.

**Actualización del 2026-11-15 (P-20, F3-U04c, decisión del usuario):** se calibra con las grabaciones del usuario del 4/11, aunque estén saturadas, porque «el micrófono es así».
- Las referencias se recortan con el límite mayor entre «pico − 35 dB» y «suelo de ruido + 12 dB».
- **`wake_threshold` por defecto pasa a 0,70.** Con 4 referencias reales: 93,3 % de detección, 5 % de parecidas (sintéticas), 0 falsas en 10 min de ambiente, 3 MB y ~16 s/h.
- Las referencias `dayana_3` a `dayana_6` están instaladas en el PC.
- **Falta demostrar ≤ 1 falsa/h:** solo hay 10 min de ambiente y no hay parecidas reales. Se ajusta en el uso real con `wake_threshold`.

### CC-02 · Orden de construcción *(elegido por el usuario, 2026-11-04)*

**Núcleo primero:**

| Fase | Contenido |
|---|---|
| 1 | **Núcleo**: los 3 proveedores con respaldo y modo texto |
| 2 | **Herramientas del PC**, con sus aprobaciones (RF-05, RF-07) |
| 3 | **Voz**: detector de activación (CC-01.6), Whisper y Piper |
| 4 | **Isla y ventana** con el estilo de Agent Island |
| 5 | **Meet, Calendar y avisos** (RF-07.13, RF-08) |

**Fase W (Windows):** entrega 1 (texto, aprobaciones, ventana, `run_command`, UAC, bandeja e `install.ps1` básico) → entrega 2 (voz e isla) → entrega 3 (Meet, Wi-Fi, Bluetooth y `pdftotext`) → instalador completo. Plan: `docs/planes/fase-W.md`.

### CC-03 · Normas de código *(valores propuestos y aceptados por el usuario, 2026-11-04)*

| ID | Norma |
|---|---|
| CC-03.1 | **Control de versiones** con git desde el primer día |
| CC-03.2 | **Nombres** del código en **inglés**; **comentarios**, documentación y textos para el usuario en **español** |
| CC-03.3 | **Pruebas automáticas**, como mínimo de la seguridad (qué es crítico y qué no) y del respaldo entre proveedores |
| CC-03.4 | **Código formateado** (`cargo fmt`) y **sin avisos** del analizador (`cargo clippy`) |
| CC-03.5 | **Configuración** en `~/.config/dayana`. Las **API keys** van en un archivo aparte, legible solo por el usuario, y **nunca** se suben al repositorio. En Windows: `config.toml` en `RoamingAppData\Dayana`, y las claves en `LocalAppData\Dayana\secrets.bin`, cifradas con DPAPI y con una DACL creada con el archivo: el usuario y SYSTEM, y denegada al SID marcador de la barrera (ADR-67 y ADR-68) |
| CC-03.6 | **README** en español |

### CC-04 · Repositorio *(elegido por el usuario, 2026-11-04)*

- El código se guarda en un **repositorio privado en GitHub**.
- Requiere instalar `gh` e iniciar sesión (5.6). El repositorio se crea cuando el usuario dé la señal.
- **Creado el 2026-11-04:** https://github.com/AndresDvst/Dayana-Agent (privado). El nombre "Dayana Agent" lo eligió el usuario; GitHub no admite espacios. Se sube solo al cerrar cada fase y con aprobación del usuario.
- **Código abierto (decidido el 2026-12-04, #96):** Dayana se publica en `AndresDvst/dayana` con la historia completa limpiada con `git filter-repo`, licencia GPL-3.0-or-later con atribución y CLA para las contribuciones (la consulta legal del CLA, antes de aceptar la primera contribución de fuera). El público pasa a ser el repositorio principal y `AndresDvst/Dayana-Agent` se archiva. **Publicado el 2026-12-04** con el visto bueno del mantenedor. El contacto del código de conducta y de la seguridad es, de momento, un correo personal del mantenedor (decisión del 2026-12-04); se cambiará por uno corporativo. Lista de comprobación: [`docs/planes/publicacion.md`](docs/planes/publicacion.md).

### CC-05 · Instalador *(pedido por el usuario, 2026-11-04)*

Un instalador por SO con la misma detección común (`dayana --detect`: SO, escritorio y RAM):
- `install.sh` (Linux);
- **`install.ps1`** (Windows), en **dos fases**: sin elevar (HKCU, la clave Run, las ACE del marcador y las preguntas) y con un solo UAC (copiar a `%ProgramFiles%\Dayana`, poner su ACL y verificar el sha256 sobre la copia ya protegida).

**Tope de RAM:** `[ram] tope_mb = 1024`, válido entre 512 y la RAM física; por debajo de 4 GB físicos, un aviso; por debajo de 2 GB, se pide confirmación. No hay límite duro en marcha, y nunca se envía audio a un Whisper remoto que el usuario no eligió (ADR-73). Se quita «Rust actualizado» en Windows (D-82).

*Propuesta de contenido, a confirmar:*
- **Preguntas que haría:** qué 3 proveedores usar y en qué orden, sus API keys (se escriben sin mostrarse en pantalla), la voz y si arranca al iniciar sesión.
- **Antes de instalar:** muestra la lista de lo que va a instalar.
- **Qué instala:**
  - los paquetes del sistema;
  - Rust actualizado;
  - el propio Dayana, ya compilado;
  - los modelos de Whisper, de Piper y del detector de activación;
  - el servicio de arranque automático;
  - la extensión de GNOME de la isla.
- **Se puede repetir sin romper nada** si se ejecuta otra vez.

### CC-06 · Construcción por un equipo de subagentes *(regla del usuario, 2026-11-04)*

- El asistente principal **solo orquesta**: **no escribe código**.
- Escriben y revisan el código los **subagentes especializados** de `.claude/agents/`.
- El código avanza por **puertas de calidad** (*gates*): pruebas primero, compilación, revisión y comprobación de requisitos.
- Las reglas completas del flujo, el papel de cada agente y las reglas del orquestador están en **[`CLAUDE.md`](CLAUDE.md)**.

### CC-07 · Decisiones de la aprobación G0 *(usuario, 2026-11-04)*

Afinan RF-05, RF-03, RF-08 y RF-04.4 sobre la arquitectura (`docs/arquitectura.md`, §0) y el plan (`docs/planes/plan-general.md`, §5).

| ID | Tema | Decisión del usuario | Qué implica |
|---|---|---|---|
| CC-07.1 (D-1) | Comandos sin preguntar | **Lista negra:** se ejecuta todo salvo lo que se reconozca como peligroso | Lo crítico de RF-05 pide aprobación **siempre**: `sudo`, instalar, borrar, escribir, Git, apagar. Propuesta: lo que no se pueda analizar (`$(…)`, `bash -c`, scripts) cuenta como peligroso. **Riesgo aceptado por el usuario:** un comando dañino que no esté en la lista pasaría sin permiso. Cambia F2-U05 y ADR-09. En Windows, las mismas categorías de F2.3 con sus equivalentes (tabla de ADR-70): `certutil` y `bitsadmin` cuentan como red; los metacaracteres de `cmd` y los intérpretes, como no analizables. `open` sin preguntar solo para URL `http(s)` |
| CC-07.2 (D-2) | Escrituras en archivos | **Toda escritura de contenido** pide aprobación, mostrando el diff | Crear carpetas, mover y copiar (sin sobrescribir) y las notas no piden aprobación |
| CC-07.3 (D-6) | Pantalla bloqueada | **Se pausa la escucha** y se reanuda al desbloquear | Meet sigue si estaba activo |
| CC-07.4 (D-12) | Avisos | **Todos los avisos se dicen en voz alta**, además de verse en la isla | Piper se carga un momento y se libera. Propuesta: durante una llamada de Meet o una conversación, el aviso espera o solo se ve. Cambia F5-U03 |
| CC-07.5 (RF-04.4) | Memoria sobre el usuario | **Notas "sobre ti"** que se cargan al empezar cada conversación, con un tope de unos 300 tokens | Cambia F1-U02 (columna `notes.about_user`), F1-U13, F2-U16 y F4-U07 |
| CC-07.6 | Aprobación G0 | **Aprobada** la arquitectura y el plan, con estas decisiones | **No se empieza la fase 0 hasta que el usuario dé la señal** |

### CC-09 · Decisiones de diseño de la fase 2 *(usuario, 2026-11-09)*

Afinan RF-05 y RF-07 sobre el diseño de la fase 2 (`docs/arquitectura.md`, "Fase 2: diseño").

| ID | Tema | Decisión del usuario | Qué implica |
|---|---|---|---|
| CC-09.1 (ADR-18) | Abrir webs y notas "sobre ti" tras usar herramientas | **Solo piden aprobación si la conversación ya está "contaminada"**: en cuanto entra en ella contenido de una herramienta | `open_url`, `web_search` y `notes.add{about_user}` pasan a `Confirm(External)` con `tainted`. En una conversación limpia no se pregunta (RF-07.4). La bandera sobrevive a la compactación |
| CC-09.2 | Git local | **Solo lo destructivo pide aprobación** | `commit`, `add`, `pull`, `fetch`, `merge`, `switch` y `stash` sin aprobación. `reset --hard`, `clean`, `checkout`/`restore` de archivos, `branch -D`, `rebase` y `stash drop` → `Confirm(Delete)`. `push` → `Confirm(GitForge)`, siempre |
| CC-09.3 | Buscador de `web_search` | **Google** (`https://www.google.com/search?q=`) | Constante en el código |
| CC-09.4 | Bloque B | `gh` ya está instalado. **`glab` lo instala el usuario al final de la fase 2**, antes de la prueba real con GitLab | Construir no depende de `glab`. `gh auth login` y `glab auth login` al cerrar la fase |
| CC-09.5 (fase-2.md §0.3 A) | Filas nuevas de la lista negra | **Sí** | Piden confirmación incluso para leerse: credenciales (`~/.claude/.credentials.json`, `~/.git-credentials`, `~/.config/git/credentials`, `~/.docker/config.json`, `~/.aws`, `~/.kube`, `~/.npmrc`, `~/.pypirc`, `~/.cargo/credentials.toml`, `~/.mozilla`, `~/.config/google-chrome`). Escribir en `~/.config/autostart`, `~/.config/systemd`, `~/.config/environment.d`, `~/.local/bin`, `~/.local/share/applications`, `.git/hooks`, `.git/config` o los archivos de arranque de la shell → `Confirm(ProtectedPath)`. Los programas que ejecutan código (`sed e`, `sort --compress-program`, `split --filter`, editores, `gdb`/`strace`, clientes SQL, `openssl`, `docker`/`podman`, `man -P`, `git config` peligroso) → `UnverifiedCommand`. `gh`/`glab auth` → `ProtectedPath`. Las herramientas DNS cuentan como red. `sudo` con intérpretes o envoltorios → `Deny` |
| CC-09.6 (fase-2.md §0.3 B) | `git clone/fetch/pull/ls-remote/submodule` con URL | **Igual que CC-09.1:** `Confirm(External)` solo si la conversación está contaminada | Ajusta CC-09.2: en una conversación limpia van sin aprobación |
| CC-09.8 (G2 de F2-U01) | Más acciones bajo la regla de contaminación | **Sí, las tres** (2026-11-09) | Con `tainted` pasan a `Confirm(External)`: **toda `notes.add`**, no solo las notas "sobre ti", porque ese campo lo marca el modelo y un recordatorio se lee en voz alta; **`desktop.clipboard_write`**, porque un texto inyectado acabaría pegado en una terminal; y **`claude_code.new/continue/resume`**, porque un repositorio actualizado con `git pull` puede traer hooks. En una conversación limpia no se pregunta. Amplía CC-09.1 |
| CC-09.9 (G2 de F2-U06a) | Búsquedas recursivas y opciones de salida en `run_command` | **Mirar antes; sobrescribir solo si es sensible** (2026-11-09) | **Búsquedas dentro de una carpeta** (`grep -r`, `diff -r`, `git diff` entre carpetas…): antes de clasificar, Dayana recorre la carpeta (unas 10.000 entradas como máximo, sin seguir enlaces) y pide `Confirm(ProtectedPath)` si encuentra `.env*`, claves SSH o credenciales, o si la carpeta es más grande que el límite. En carpetas pequeñas y limpias no pregunta. **Opciones de salida** (`sort -o`, `iconv -o`, `split`, `zstd -o`…): solo piden aprobación si el destino es una ruta protegida; se acepta que sobrescriban otros archivos sin preguntar. Lo que escribe en rutas que no se ven en el comando (`git apply`, extractores) sigue siendo `WriteFile` |
| CC-09.10 (G2 de F2-U06b) | Entorno de `run_command` y procesos sueltos | **Solo SSH para git; anotar y cerrar en la fase 2** (2026-11-09) | **Entorno:** todo comando de `run_command` corre con el entorno mínimo (`HOME`, `PATH` fijo, `LANG`, `TERM=dumb`). Solo los comandos aprobados que sean únicamente `git`, y que el clasificador reconozca como una orden normal de git (no `UnverifiedCommand`: sin `-c`, alias ni opciones que ejecuten programas), reciben además `SSH_AUTH_SOCK`, para que `git push` por SSH funcione. `ssh` suelto no lo recibe (G2 de F2-U06b, ronda 2). Nunca reciben el bus de la sesión ni `XDG_RUNTIME_DIR`: `gh` con llavero y `systemctl --user` no van por `run_command`, y el volumen, el Wi-Fi o los ajustes tienen herramientas propias. **Procesos sueltos (R-21):** un comando aprobado que ejecuta código podría dejar un proceso fuera del grupo que intente pasar por la ventana de Dayana. Se anota como riesgo y una unidad corta antes de cerrar la fase 2 (F2-U19) hace que el demonio recoja a todos sus descendientes (*subreaper*) |
| CC-09.7 | Aprobación G0 de la fase 2 | **Aprobada** la arquitectura ("Fase 2: diseño", ADR-16 a ADR-20) y el plan de 19 unidades (`docs/planes/fase-2.md`), con CC-09.5 y CC-09.6 | Se empieza por F2-U00 |

### CC-10 · Decisiones de diseño de la fase 3 *(usuario, 2026-11-13)*

Son las respuestas a las preguntas de la arquitectura de la fase 3 (`docs/arquitectura.md`, «Fase 3: diseño», F3.11).

| ID | Tema | Decisión | Detalle |
|---|---|---|---|
| CC-10.1 | Whisper por defecto (RF-02.1) | **Groq** | `[voice].stt = "groq"` (`whisper-large-v3`). Si falla o se enfría, se usa el Whisper local (RF-02.1a). El «sí / no» de las aprobaciones se transcribe **siempre en local**, sea cual sea esta opción (ADR-25) |
| CC-10.2 | ¿Lo transcrito cuenta como contaminado? (ADR-18) | **No** | La voz del usuario es su propia orden, igual que `SendText`. Lo que traen las herramientas sigue contaminando |
| CC-10.3 | Pitido al oír «Dayana» hasta que exista la isla (F4) | **Sí** | Un tono corto generado en memoria y enviado a `pw-play` |
| CC-10.4 | OpenRouter sin `audio/transcriptions` (R-26) | **Usar un modelo de chat que acepte audio** | Solo si se confirma R-26. Es de pago |
| CC-10.5 | G0 de la fase 3 | **Aprobado** (2026-11-13) | La arquitectura («Fase 3: diseño», ADR-21 a ADR-26) y el plan `docs/planes/fase-3.md` (15 unidades). Solo U04 y U07b esperan a P-20 |
| CC-10.6 | `unsafe` para `CLOEXEC` (C1 del plan, ADR-22) | **Una única excepción documentada** | rustix 1.1.6 no tiene `close_range` ni forma segura de convertir un número de `/proc/self/fd` en `AsFd`. Se permite un solo bloque `unsafe` (`BorrowedFd::borrow_raw`) en `reaper::spawn_own`, con su `// SAFETY:` escrito, la revisión de R y SEC, y su fila de excepción en ADR-22. El resto del código sigue sin `unsafe` |
| CC-10.7 | Paquetes de compilación de Whisper en la VPS | **Los instala el usuario** | `sudo apt-get install -y cmake clang libclang-dev`. Las descargas de modelos se piden, con su URL exacta, en cada unidad |

### CC-11 · Decisiones del G0 de las mejoras del PC *(usuario, 2026-11-15)*

Plan: `docs/planes/mejoras-pc-plan.md`. Diseño: `docs/arquitectura.md`, «Mejoras PC».

1. **Plan aprobado tal cual:** errores MEDIO → Daniela, YouTube y música → Ajustes en 4 partes → rediseño → Gmail y Drive, todo antes de F6. Lo que ocupan otras sesiones se retrasa y el resto avanza en paralelo.
2. **Personaje:** al hablar **no hay boca**; solo laten las ondas de los lados. El resto del boceto animado vale.
3. **Ventana** *(confirmado por el usuario al ver el boceto v4: «me encanta»)*: se hace **como la del boceto original** (`docs/mockup/rediseno-2026-11-15/Ventana.dc.html`, «se ve más bonita»), **siempre en oscuro**, con todo lo que tiene:
   - el aspecto completo (fondo `#0E0E10`, bloques `#17171A`, iconos en losetas con la activa en violeta y la aprobación dentro de la conversación);
   - **tarjetas de resumen** (próxima reunión, avisos sin leer y próximo recordatorio);
   - una **página Avisos**;
   - **contadores** en la barra lateral;
   - el botón **«Con voz»** (Dayana dice también en voz alta las respuestas a lo que se escribe; apagado por defecto).
4. **Música (RF-08.14):** se **pausa** por MPRIS (no se baja el volumen), se reanuda solo lo que pausó Dayana y Edge no se toca si hay una reunión de Meet.
5. **YouTube (RF-07.14):** con la conversación contaminada pide aprobación, como la búsqueda web.
6. **Abrir ejecutables e instaladores (RF-07.15):** un archivo con permiso de ejecución, un `.desktop`, un `.jar`, un `.AppImage` o un instalador **se abre con aprobación**, con el aviso «esto ejecutará o instalará algo» y la ruta. Los paquetes (`.deb`, `.rpm`, `.flatpakref`…) siguen la regla de instalar software (RF-05.7).
7. **Voces (RF-06.7):** borrar una voz descargada es **definitivo**, con confirmación, y la voz en uso no se puede borrar.
8. **Apps (RF-06.7):** los interruptores van **agrupados en secciones**:
   - **Multimedia:** Música y YouTube, Meet;
   - **Escritorio y sistema:** Abrir y cerrar apps, Mirar la pantalla, Wi-Fi y Bluetooth, Terminal;
   - **Cuentas de Google:** Calendar y, cuando existan, Gmail y Drive;
   - **Desarrollo:** Claude Code, GitHub, GitLab;
   - debajo, **«Siempre activas»** (sin interruptor): archivos, abrir carpetas, notas, fondo, webs, portapapeles, volumen, energía, procesos y batería.
9. **Google:** la app «Dayana» pasa de «Testing» a **Producción sin verificar**. Lo hace el usuario con una guía. Después, la prueba manual MC-P; si Google bloquea los permisos restringidos, se queda en C1 (enviar y el Drive de Dayana). Desconectar borra el token y guarda el cliente.
   - **Hecho (MC-P = A, 2026-11-16):** la app está en **Producción sin verificar**, con la Marca en https://andresdvst.github.io/ (repositorio público `AndresDvst/andresdvst.github.io`: inicio, privacidad y condiciones, sin código ni secretos). El permiso ya no caduca a los 7 días (R-45 cerrado, salvo comprobarlo el **2026-11-24**). El usuario reconectó en el PC. Google deja los permisos restringidos con el aviso «no verificada»: **C2 sí** (P-31 resuelta).
   - **Permisos de C2:** `gmail.send` + `gmail.readonly` + `gmail.compose`, y `drive` en lugar de `drive.file`. Al llegar C2 hay que **reconectar una vez** (la ventana enseña «Permisos incompletos: vuelve a conectar»).
10. **Gmail:**
   - el texto de los correos que se leen puede ir al proveedor de IA activo (hasta 4 000 caracteres, solo a petición);
   - **un envío o una respuesta nunca se aprueban por voz:** solo en la isla o en la ventana; un **borrador** no pide aprobación y **Dayana nunca lo envía** (D-44);
   - **al leer correos se tapan** las claves con prefijo, los *tokens* largos opacos y los secretos de URL; **no** se tapan los códigos de verificación de 6 a 8 cifras, para poder pedir «léeme el código» (decisión de ef en MC-05, ADR-58; el usuario puede cambiarla);
   - ~~el tope de tokens del *prompt* (1 600) no se sube.~~ **2026-11-16, decisión del usuario: el tope sube a 2 000.** Con Gmail salía 1 651 (texto) y 1 662 (voz) y los recortes solo ahorraban unos 62; el tope venía del TPM gratuito de Groq, que ya no está entre los activos. Se hacen igual los recortes baratos de descripciones.
11. **MB-02 (la configuración de Dayana, RF-06.7):** se fusiona con el límite escrito: en `run_command`, lo que escribe en la configuración sin nombrarla queda en «confirmar», con el comando a la vista. La barrera real, la configuración en solo lectura para los comandos, va en una unidad aparte, **MB-02b**.
12. **Barrera de MB-02b (Landlock, ADR-43b):** se acepta que `run_command` no pueda crear, borrar ni renombrar nada **directamente** en `~` ni en `~/.config` (en las subcarpetas y en `/tmp`, sí), y que dentro de `run_command` dejen de funcionar los programas que suben privilegios (`sudo`, `su`, `crontab`, `sshfs`); el `sudo` con su ventana sigue igual. Solo se protege la configuración, no `data_dir`. Se acepta el riesgo R-97 (delegar en la sesión o dejar código para después, que la aprobación enseña salvo ofuscado).
13. **Drive (MC-03, 2026-11-16):** **subir y bajar archivos se pueden aprobar por voz**, con la regla de siempre (solo si la aprobación cabe entera y se oye: 3 líneas y 240 caracteres; un «sí» explícito, transcrito en local; nunca durante Meet ni con la pantalla bloqueada). Los correos siguen sin poder aprobarse por voz (punto 10). **Excepción (2026-11-16, decisión del usuario):** subir a Drive un archivo de **ruta protegida** (`~/.ssh`, la configuración o la base de datos de Dayana…) **no se aprueba por voz**, solo en la isla o en la ventana; la voz dice «Te abrí una ventana para revisarlo».
14. **Drive parte II (MC-04, 2026-11-16):** **renombrar, mover, mandar a la papelera y compartir también se aprueban por voz**, con la misma regla. Solo los correos quedan fuera de la voz. **Ampliado con C2 (MC-07, 2026-11-16):** **mover y exportar a PDF** también se aprueban por voz; subir una ruta protegida sigue sin voz (punto 13); ningún correo (enviar o responder) se aprueba por voz.
15. **Sonido al empezar a escuchar (2026-11-16, decisión del usuario):** cuando Dayana oye «Dayana» y empieza a escuchar, suena un aviso corto **siempre**, también con la isla, **y otro al dejar de escuchar** (ampliación del usuario, 2026-11-16) (vuelve el pitido de CC-10.3, que F4-U11 quitó al llegar la isla). Lo diseña y construye el carril de voz (MB-18). **Detalle (usuario, 2026-11-16):** el de empezar suena **cada vez que Dayana abre la escucha** (tras «Dayana», en cada turno de la conversación seguida y antes del «sí / no»); el de dejar de escuchar suena **siempre que se cierra**, también por tiempo agotado; los dos **suenan también en Meet**; son **distintos**: uno corto que sube al empezar y otro que baja al terminar.

### CC-12 · Decisiones de la fase 6 (instalador) *(usuario, 2026-11-16)*

Diseño: `docs/arquitectura.md`, «Fase 6: diseño» (ADR-53 a ADR-57). Esto **cierra P-21**. El plan de la fase pasa después por su G0.

1. **Binarios:** van a **`/opt/dayana`** (de root, 755), con enlaces `dayana` y `dayana-ui` en `/usr/local/bin`. Instalar y actualizar pide `sudo`, y antes se enseña el comando exacto (ADR-53).
2. **Piper** pasa a **`/opt/dayana/piper`**, de root. Supone unas 15 líneas en `voice/tts/config.rs` y `voice/start.rs`, que se hacen en F6-U01.
3. **Desinstalar:** con **`install.sh --uninstall`** (F6-U04). Por defecto conserva la configuración, los datos, los modelos y las reuniones.
4. **Los MEDIO de SEC heredados de F2** (un plazo para suspender o bloquear en bucle, `Confirm` ante muchos cierres de procesos seguidos, Wi-Fi y Bluetooth con `tainted`, `set_authorizer` de SQLite) van en **una unidad aparte**, en paralelo con F6.
5. **Valores recomendados que se toman** (el usuario no los cambió):
   - ~~si `models/wake` está vacía, el instalador pide una carpeta y copia de 1 a 8 WAV en 600~~ *(cambiado el 2026-12-09, #146: Dayana trae referencias de serie de «Dayana», hechas con las voces de Piper, y funciona sin grabar; grabar las propias es opcional y, si existen, sustituyen a las de serie)*;
   - el instalador **nunca** toca un `config.toml` o un `secrets.toml` que ya existan: los cambios se hacen en Ajustes.
6. **Sigue en pie CC-11.1:** F6 se implementa cuando terminen el plan de mejoras y su G3.
7. **G0 de la fase 6 aprobado (2026-11-16):** el plan `docs/planes/fase-6.md` (U01, U02a, U02b, U03a, U03b, U04, SECa, SECb y el cierre) se aprueba tal cual. **O-1:** «Desconectar Google» al desinstalar se hace **desde la ventana** (Ajustes → Cuentas), sin Rust nuevo. Los valores de SECa (10 min; 3 cierres en 60 s) quedan como están.

### CC-13 · Decisiones de la G3 de las mejoras en el PC *(usuario, 2026-11-17 a 2026-11-22)*

Las pruebas están en `docs/guias/resultados-PC-2026-11-17.md` y los arreglos que salieron, en `docs/planes/arreglos-G3-PC-2026-11-17.md`.

1. **Proveedores:** primero **NVIDIA** (`nvidia/nemotron-3.5-lightning-30b-a3b`), luego Vertex (DeepSeek) y después AI Studio. Rige desde el 2026-11-17 a las 14:12. Motivo: DeepSeek pone los argumentos en el campo que no es (AR-04).
2. **Voz:**
   - `stt = 'nvidia'` (Riva, unos 1,8 s);
   - **umbral de «Dayana» 0,55**, que pasa a ser también el de serie (AR-15);
   - expresividad de Daniela `noise_scale = 1.5` y `noise_w = 1.5`.
3. **«Con voz» y la música:** no se pausa la música cuando Dayana habla sin haber oído «Dayana».
4. **Aviso al bloquear la pantalla:** si está sonando un aviso hablado, **termina de decirse** (AV-BLOQ). Las respuestas de una conversación se siguen cortando.
5. **RAM (AR-18):** el arreglo mínimo, Silero sin arena de memoria y su sesión soltada tras 30 s en reposo. No se pasa Silero a un proceso aparte.
6. **Aprobar comandos por voz (R10, 2026-11-25):** un `run_command` cuyo texto lleve `/`, `~`, `-` o `|` **nunca se aprueba por voz**; va siempre a la isla o la ventana. Motivo: Piper puede no pronunciar esos signos y `rm -rf ~/x` se oiría «rm rf x». En la práctica, casi ningún comando se aprobará por voz.
7. **G0 de las peticiones nuevas PN-1 a PN-4 (2026-11-25, primera vuelta):**
   - **PN-2, retomar:** se sigue **dentro de la sesión vieja**, reenviando sus turnos y su prompt (no una sesión nueva). La sesión retomada **siempre** cuenta como contaminada (`tainted`).
   - **PN-3, isla:** el detalle de la aprobación tiene un **alto fijo de unas 10 líneas**, con desplazamiento; Aprobar se activa al llegar al final.
   - **PN-4, adjuntos:** se admiten **PDF con `pdftotext`** (`poppler-utils`, que pone el instalador; RF-05.7), con plazo y salida recortada. «Mandar un audio» es **solo dictar** con el micrófono; los archivos de audio quedan fuera.
   - Como el retomar y el PDF cambian el diseño, `architect` lo rehace y el usuario lo vuelve a ver antes de construir.
8. **G0 final de PN-1 a PN-4 (2026-11-25): aprobado** el plan `docs/planes/peticiones-nuevas.md` (8 unidades: PN1, PN3, PN2b y PN4c en c4; PN2a, PN4a y PN4p en ef; PN4b en aa). Decisiones:
   - **G0-6:** desde la ventana se pueden retomar también las sesiones **de voz**, con su prompt de voz hasta la primera compactación.
   - **G0-7:** de un PDF se leen **32 KiB** (unas 10 páginas). El envío compacta y, después, el PDF queda omitido de la conversación.
   - **R10 ampliado:** las acciones de archivos (borrar, mover, subir…) cuya ruta lleve signos que Piper no pronuncia tampoco se aprueban por voz; van a la isla o la ventana (unidad R10b). **Sustituye** a lo que CC-11.13 y CC-11.14 dejaban aprobar por voz en Drive: los tipos (`application/pdf`), los dueños (`@`), las extensiones (`.pdf`) y los ids (`-`, `_`) casi nunca se pronuncian, así que Drive, las rutas, las fechas de la agenda y casi todas las redes Wi-Fi y Bluetooth van a la ventana. **Riesgo residual conocido:** la voz no distingue mayúsculas ni homófonos (`Rm`/`rm`, `hola`/`ola`, b/v).
   - `poppler-utils` lo instala el instalador (F6-U02a); para probarlo antes, el usuario lo instala en la VPS y en el PC.

### CC-08 · Documentación de la construcción *(regla del usuario, 2026-11-04)*

- Toda la documentación va en la carpeta **`docs/`**.
- Los agentes documentan **cómo se construyó cada cosa** en `docs/construccion/<ID-unidad>.md`, con un índice en `docs/construccion/README.md`, para no perder el hilo.
- Detalle del contenido en `CLAUDE.md` §7.1.
- Una unidad sin su documento de construcción no se da por terminada.

---

## 7. Pendiente de definir

| # | Tema | Pregunta |
|---|---|---|
| ~~P-21~~ | Instalador | ~~Confirmar la propuesta de contenido del instalador (CC-05)~~ **Cerrada (2026-11-16): ver CC-12** |
| P-22 | Context7 | ¿Se añade el MCP Context7 para que funcione `docs-lookup`? Los tres revisores ya se crearon (CLAUDE.md §5.3) |
| P-23 | **Señal para empezar** | G0 ya está aprobado (CC-07.6). Falta la señal del usuario para la fase 0, y que apruebe la lista del bloque A (plan §2.1) |
| P-17 | Modelos | **Decidido.** AI Studio: **`gemini-3.6-flash`** (2026-11-04). Groq: **`openai/gpt-oss-120b`** y OpenRouter: **`google/gemma-4-26b-a4b-it:free`** (2026-11-07, elegidos entre los modelos de producción de Groq y la colección «free» de OpenRouter de ese día). Las claves de los 3 proveedores, y además la de NVIDIA, ya están en `secrets.toml` |
| P-18 | Voz de Piper | **Decidido (2026-11-15): `es_AR-daniela-high`.** La de `es_MX-claude-high` sonaba robótica. Es unas 5 veces más lenta (2,5-3,3 s por frase frente a 0,6 s), dentro del plazo de 30 s. Pasa a ser la voz por defecto, y el instalador (F6) la instala con su sha256. Se descartaron otro motor, ElevenLabs y entrenar una voz propia |
| P-20 | Detector de activación | **Recalibrado el 2026-11-15:** el micrófono interno se usa por la entrada «limpia» de WebRTC (PipeWire `echo-cancel`), con 5 referencias nuevas y `wake_threshold = 0.6` en `config.toml` (90 % de detección, 0 falsas en 10 min con música). Se confirma en el uso real |
| P-24 | **Código abierto** *(decisión del usuario, 2026-11-15)* | Primero se termina Dayana, este repositorio privado, y se ajusta. Después se hace **un segundo repositorio público, sin nada personal** (infraestructura, rutas, grabaciones ni flujo de agentes) y **más genérico**, para otras personas y otros entornos o sistemas operativos. Hay que definir entonces: licencia, plataformas soportadas, idiomas, cómo graba y calibra cada usuario su palabra de activación, y un historial limpio (repositorio nuevo, sin los commits de este) |

**Resueltos el 2026-11-04:**

| # | Tema | Decisión |
|---|---|---|
| P-01 | Tareas | RF-07 |
| P-03 | Proveedores iniciales | AI Studio → Groq → OpenRouter |
| P-04 | Whisper | Configurable: local, Groq, NVIDIA u OpenRouter (se elige en Ajustes), con respaldo local y la misma elección para Meet. Solo se activa tras la palabra de activación (RF-02.1, ampliado el 2026-11-04) |
| P-05 | Voz | Piper, femenina, latinoamericana |
| P-06 | Acciones críticas | RF-05.5 a RF-05.10 |
| P-07 | Aprobación | Por voz o con clic; `sudo` siempre con ventana |
| P-08 | Isla y ventana | La isla muestra el estado; la ventana, todo lo demás |
| P-09 | Arranque | Automático |
| P-10 | Escucha | Modo conversación |
| P-11 | Navegador | Solo abrir páginas |
| P-12 | Claude | Claude Code en una terminal visible; nueva, la última o una anterior; carpeta indicada por el usuario |
| P-13 | Música | Cualquier reproductor que suene |
| P-14 | Meet | Solo texto, guardado en `~/Documentos/Reuniones` |
| P-15 | Sugerencias | Todas aprobadas, más los avisos de energía (RF-08) |
| P-16 | Lenguaje | **Rust**, por el criterio CC-01 (el usuario no tiene preferencia de lenguaje) |
| P-19 | Presupuesto de RAM | **Aprobado**: ≤ 100 MB en reposo (CC-01.4) |
| P-02 | Indicación pendiente | Era el equipo de subagentes y la regla de orquestación (CC-06, CLAUDE.md) |

---

## 8. Historial de cambios

| Versión | Fecha | Cambio |
|---|---|---|
| 0.1 | 2026-11-04 | Primer borrador con proveedores, voz, frase de activación, gestión del PC, aprobación e interfaz estilo Agent Island |
| 0.2 | 2026-11-04 | Se añaden las 13 tareas del agente (RF-07), acciones críticas, sugerencias y notas técnicas por tarea |
| 0.3 | 2026-11-04 | Respuestas del usuario: voz local (Whisper + Piper), activación doble, modo conversación, acciones críticas, contenido de isla y ventana, arranque automático, proveedores iniciales, privacidad. Las 12 sugerencias pasan a RF-08 junto con los avisos de energía. Se añade el análisis Python vs Rust |
| 0.4 | 2026-11-04 | Primer criterio de construcción (CC-01, poca RAM en reposo): Rust como lenguaje, carga bajo demanda de Whisper y Piper, presupuesto de RAM propuesto y candidatos a detector de activación |
| 0.5 | 2026-11-04 | Se aprueban los ≤ 100 MB en reposo. Nuevos criterios: orden de construcción con el núcleo primero (CC-02), normas de código (CC-03), repositorio privado en GitHub (CC-04) e instalador `.sh` con preguntas (CC-05) |
| 0.6 | 2026-11-04 | CC-06: construcción por un equipo de subagentes con puertas de calidad; el asistente solo orquesta. Se crea `CLAUDE.md`. Nuevos pendientes P-22 (agentes que faltan) y P-23 (señal para empezar) |
| 0.7 | 2026-11-04 | Arquitectura, plan y mockup hechos por el equipo. Decisiones de G0 (CC-07): lista negra de comandos, toda escritura con aprobación, pausa con la pantalla bloqueada, avisos hablados, notas "sobre ti". G0 aprobado; se espera la señal |
| 0.8 | 2026-11-04 | CC-08: bitácora de construcción en `docs/`. RF-02.1 ampliado: Whisper configurable (local, Groq, NVIDIA u OpenRouter), elegible en Ajustes, con respaldo local y la misma elección para Meet. RNF-06 ajustado |
| 0.9 | 2026-11-09 | Vertex con clave API estándar (`x-goog-api-key`), no con `gcloud`/ADC: la sesión de Google Cloud del usuario caduca cada 48 h. Comprobado con `curl`: el endpoint compatible con OpenAI responde 200. Calendar (F5) seguirá necesitando OAuth |
| 0.10 | 2026-11-09 | Cierre de la fase 1: G1/G2/G3 de toda la fase (535 pruebas, 9,0 MB en reposo, nota 4,3/5). Decisiones: una posición desactivada se reintenta a los 30 min; plazo de 190 s por turno; sesión nueva al cambiar el día local (ADR-08); las claves en `secrets.toml` solo admiten ASCII visible seguro `[A-Za-z0-9._~+/=-]` |
| 0.11 | 2026-11-09 | CC-09: decisiones de diseño de la fase 2. Abrir webs y notas "sobre ti" piden aprobación solo si la conversación está contaminada por herramientas; git local solo pide aprobación en lo destructivo (y siempre en `push`); `web_search` usa Google; `glab` se instala al final de la fase 2 |
| 0.12 | 2026-11-09 | G0 de la fase 2 aprobado (CC-09.7), con las filas nuevas de la lista negra (CC-09.5) y git con URL bajo la regla de contaminación (CC-09.6) |
| 0.13 | 2026-11-09 | CC-09.8: con la conversación contaminada también piden aprobación todas las notas nuevas, escribir en el portapapeles y abrir Claude Code (G2 de F2-U01) |
| 0.14 | 2026-11-09 | CC-09.9: las búsquedas dentro de una carpeta miran antes si hay `.env` o claves; las opciones de salida solo preguntan si el destino es sensible (G2 de F2-U06a) |
| 0.15 | 2026-11-09 | CC-09.10: `run_command` corre con el entorno mínimo y solo `git`/`ssh` aprobados reciben el agente SSH; el riesgo de procesos sueltos (R-21) se cierra con F2-U19 antes de terminar la fase 2 (G2 de F2-U06b) |
| 0.16 | 2026-11-13 | Código de la fase 2 terminado: U00–U19 más U02b. G1 y G2 de toda la fase: 1 563 pruebas ×3 y 39 del banco, con 10,7 MB en reposo. La G2 se cerró en 3 rondas sin CRÍTICO ni ALTO pendientes. **Cambios de comportamiento:** (1) una aprobación ya no se puede fabricar en el código (`Granted`); (2) se protegen también las carpetas reales de Dayana si se cambian con XDG; (3) piden confirmación para leer `~/.claude/projects`, `~/.claude/history.jsonl` y varios historiales y credenciales más; (4) piden aprobación para escribir en `~/.claude`, en el `.claude/` y el `.mcp.json` de cualquier proyecto, en `~/.bash_aliases` y en `~/.tmux.conf`, entre otros; (5) se añaden a la lista negra `gjs`, `gapplication`, `gtk4-launch` y `xdg-terminal-exec`; (6) «para» corta también las comprobaciones en curso. **Riesgo nuevo R-22:** lo que se lanza fuera del árbol del demonio (`systemd-run --user`, por ejemplo) llega a la clase `Window`; se cierra en F4. Para F6, `KillMode=control-group` |
| 0.17 | 2026-11-13 | Proveedores activos, decisión del usuario: **NVIDIA (`minimaxai/minimax-m3.1-flash`) → Vertex (`google/gemini-2.5-flash`, región `global`) → AI Studio (`gemini-3.6-flash`)**. Salen Groq y OpenRouter, que se quedaban sin cupo por minuto con las herramientas. Se mantiene el máximo de tres (RF-01.2). Probado en real: NVIDIA contesta y usa herramientas |
| 0.18 | 2026-11-13 | CC-10: decisiones de la fase 3. Whisper Groq por defecto, con respaldo local; el «sí / no» siempre en local; lo transcrito no cuenta como contaminado; pitido al oír «Dayana» hasta F4; OpenRouter con un modelo de chat que acepte audio si no tiene transcripción. La arquitectura de F3 está en `docs/arquitectura.md`, pendiente de G0 |
| 0.19 | 2026-11-13 | G0 de la fase 3 aprobado (CC-10.5); una única excepción `unsafe` documentada para el `CLOEXEC` (CC-10.6); el usuario instala `cmake`, `clang` y `libclang-dev` (CC-10.7) |
| 0.20 | 2026-11-15 | Fase 3: las 15 unidades hechas. **CC-01.6:** detector propio MFCC + DTW en lugar de rustpotter (NO APTO por seguridad), con `wake_threshold` provisional de 0,84 hasta P-20. Se van rustpotter y candle (R-32 cerrado). **RF-02.1:** NVIDIA Riva con `es-US` y `max_alternatives = 1`. **RF-05.4, arreglo de la G2 de cierre:** una pregunta de aprobación que no sonó entera, por un fallo de Piper o de `pw-play`, ya no cuenta como oída. RSS en reposo con el detector: 12,6 MB en la VPS |
| 0.21 | 2026-11-15 | **Cierre técnico de la fase 4** (isla de GNOME Shell y ventana GTK4): 14 unidades, G1 ×3 final con 2 615 pruebas ×3, banco 201 e isla OK, y 11,9 MB en reposo en la VPS. G2 de toda la fase con 7 revisores: 0 CRÍTICO y 4 ALTO cerrados. **Cambios de comportamiento:** (1) **RF-05.4:** la ventana solo deja Aprobar tras desplazarse hasta el final del detalle, y la isla vuelve a esperar 1 s si el demonio se reinicia; (2) **RF-03.4:** estados nuevos `deaf` («Micrófono sin audio») y `voice_off` («Voz no disponible»), y fuera el pitido al oír «Dayana» (CC-10.3); (3) **RF-01.4:** Ajustes aplica la configuración sin reiniciar a mano (`ReloadConfig` por re-exec, conserva el silencio), y si los archivos no son válidos lo dice; (4) **RF-07.9:** cerrar apps desde la isla con `request_quit()`, solo con una coincidencia exacta y nunca las ventanas de Dayana; (5) **RNF-04 / R-22:** quién llama se verifica en positivo, y `--send` no aprueba (P-26); (6) los ids de aprobación parten del reloj de arranque (`CLOCK_BOOTTIME`). Regla del usuario: `push` directo y *worktrees* borrados al fusionarlos |
| 0.22 | 2026-11-15 | **Fase 5 en curso** (8 de 13 unidades en `main`: U01, U05a, U02, U03, U03b, U04, U05b y U06). **Decisiones del usuario:** (1) **CC-07.4 / P-28:** con la pantalla bloqueada, los avisos **se siguen diciendo** en voz alta; (2) **RF-08.11:** los repositorios de `watch_repos` se editan en los **Ajustes de la ventana**, en una unidad nueva, F5-U11, que sustituye a «Ajustes no edita `watch_repos`» (§0.2, punto 10 del plan); (3) Meet sigue adelante sin R-4: U08a va apilada sobre U07, y la G2 de U07 espera a R-4. **ADR-37:** un solo Whisper local en todo el demonio (CC-01.3), con el riesgo nuevo R-58 |
| 0.23 | 2026-11-15 | **P-20 cerrado (F3-U04c):** el detector se calibra con las grabaciones reales del usuario, que están saturadas. Recorte por suelo de ruido y `wake_threshold` por defecto 0,70 (antes 0,84): 93,3 % de detección, 5 % de parecidas sintéticas y 0 falsas en 10 min. Falta 1 h de ambiente y parecidas reales para demostrar ≤ 1 falsa/h |
| 0.24 | 2026-11-15 | **Cierre de la fase 5, decisiones del usuario:** (1) **RF-05 / RF-07.13:** durante Meet las aprobaciones solo se dan desde la isla o la ventana, nunca por voz; (2) **RF-08.11:** los avisos sin leer sobreviven al reinicio del demonio al guardar Ajustes; (3) **RF-08.13:** segundo aviso de batería crítica al 10 %. **P-27 cambia:** Calendar usa un cliente OAuth «Externo» de una cuenta de Gmail personal, que hay que pasar a Producción para que no caduque a los 7 días (R-46) |
| 0.25 | 2026-11-15 | **Mejoras tras las G3 en el PC** (peticiones del usuario; diseño en `docs/arquitectura.md`, «Mejoras PC», ADR-38 a ADR-52, pendiente del G0): **RF-06.4** reescrito (tema oscuro, violeta `#A78BFA`, isla como tarjeta y ventana con barra lateral); nuevos **RF-06.7** (Ajustes en 4 partes con permiso por app), **RF-06.8** (personaje animado), **RF-07.14** (YouTube con el primer resultado; excepción acotada a RF-07.4), **RF-07.15** (abrir carpetas y archivos), **RF-07.16** (Gmail), **RF-07.17** (Google Drive), **RF-08.14** (pausar la música al oír «Dayana»), **RF-05.11** y **RF-05.12** (aprobaciones de Gmail y Drive). **P-18 decidido:** `es_AR-daniela-high` |
| 0.26 | 2026-11-15 | **G0 de las mejoras del PC aprobado (CC-11):** plan tal cual; al hablar, sin boca; pausar la música por MPRIS; YouTube con aprobación si la conversación está contaminada; los ejecutables e instaladores se abren con aprobación (RF-07.15 cambia); borrar voces es definitivo; apps agrupadas en secciones; la app de Google pasa a Producción; los correos nunca se aprueban por voz (RF-05.11 cambia) y el tope de 1 600 tokens no se sube. La ventana, como la del boceto original y siempre en oscuro, con tarjetas de resumen, página Avisos, contadores y «Con voz» (CC-11.3) |
| 0.27 | 2026-11-16 | **Cierre técnico de la fase 5 (nota 4,1/5):** 13 unidades en `main` (U09 eliminada, P-30). G2 de toda la fase con 6 revisores (2 ALTO de SF cerrados); arreglos en F5-cierre-a y cierre-b; limpieza (`alerts.rs` partido en `alerts/*`, `serve` más corto); pruebas intermitentes resueltas en su causa (`pin_dispatchers`, `reaper` y `meet`). G1 ×3 final: 3 309 ×3, banco 219, isla ✅. **11,3 MB en reposo** en la VPS (F4: 11,9). Pendiente: la G3 de Meet real en el PC (U04, U08a, U08b y U10), la sesión 2 de U02, la renovación de U05b y Orca en U11. Bitácora: `docs/construccion/F5-cierre.md` |
| 0.28 | 2026-11-16 | **Tope de tokens del *prompt* a 2 000** (decisión del usuario, segunda vuelta de la pregunta 8 de CC-11): con Gmail no cabía en 1 600 |
| 0.29 | 2026-11-16 | **Drive: subir y bajar se aprueban por voz** con la regla de siempre (CC-11.13, decisión del usuario) |
| 0.30 | 2026-11-16 | **Drive parte II: todas sus acciones se aprueban por voz** (CC-11.14, decisión del usuario) |
| 0.31 | 2026-11-16 | **Vuelve el aviso sonoro al empezar a escuchar** tras «Dayana», también con la isla (CC-11.15, decisión del usuario) |
| 0.32 | 2026-11-16 | **Fase 6: decisiones del usuario (CC-12, cierra P-21):** binarios y Piper en `/opt/dayana`, `install.sh --uninstall` y los MEDIO de SEC de F2 en una unidad aparte |
| 0.33 | 2026-11-16 | **G0 de la fase 6 aprobado** (CC-12.7): plan de 9 unidades, «Desconectar Google» desde la ventana al desinstalar; MB-18 con el detalle del usuario (CC-11.15) |
| 0.34 | 2026-11-16 | **Subir a Drive un archivo de ruta protegida no se aprueba por voz** (excepción a CC-11.13, decisión del usuario) |
| 0.35 | 2026-11-16 | **RF-05, excepciones de CC-12.4 hechas (F6-SECa y F6-SECb):** más de 3 cierres de procesos en 60 s, bloquear o suspender repetido en menos de 10 min y Wi-Fi/Bluetooth con contenido ajeno piden aprobación; la escritora de notas de la ventana solo puede escribir en `notes` (autorizador de SQLite) |
| 0.36 | 2026-11-16 | **MC-P = A y Google C2:** app en Producción sin verificar (Marca en andresdvst.github.io), sin caducidad de 7 días (R-45 cerrado salvo comprobarlo el 2026-11-24), P-31 resuelta; permisos de C2 (`gmail.readonly`, `gmail.compose`, `drive`) con una reconexión; CC-11.14 ampliado (mover y exportar a PDF por voz); los correos leídos tapan secretos pero no los códigos de 6-8 cifras (decisión de ef, ADR-58) |
| 0.37 | 2026-11-24 | **CC-13, decisiones de la G3 en el PC:** NVIDIA primero, umbral de «Dayana» 0,55 (también el de serie), Daniela más expresiva, un aviso termina al bloquear y la RAM con el arreglo mínimo (AR-18) |
| 0.38 | 2026-11-25 | **CC-13.6 y CC-13.7:** los comandos con `/ ~ - \|` nunca se aprueban por voz (R10); primera vuelta del G0 de PN-1 a PN-4: retomar dentro de la sesión vieja y siempre `tainted`, isla con alto fijo, PDF con `pdftotext` y solo dictar |
| 0.39 | 2026-11-25 | **CC-13.8, G0 final de PN-1 a PN-4 aprobado:** retomar también las de voz, PDF de 32 KiB, y R10 ampliado a las rutas de las acciones de archivos (R10b). `poppler-utils` en el instalador |
| 0.40 | 2026-12-04 | **Multi-SO, Windows primero** (ADR-62 a 76, ronda de seguridad incluida; G0 de la fase W): plataforma Windows en RNF-01; CC-05 con install.ps1 en dos fases (básico en la entrega 1), detección común y tope de RAM de 1 GB; RF-05.5 con UAC (solo .exe, sin salida, rechazo sin UAC); la isla siempre visible también en Windows (D-79 = no); CC-01, CC-03.5 y CC-07.1 para Windows; RNF-04 con la tubería (DACL, nonce y digest); PN-5 a PN-8 pasan a RF-06.9 a RF-06.12 |
| 0.41 | 2026-12-04 | **Código abierto (#96):** CC-04 añade la publicación en `AndresDvst/dayana` (historia limpiada, GPL-3.0 con atribución, CLA, el público pasa a principal) y sus condiciones (correo corporativo y visto bueno del mantenedor). G0 de la fase 6 aprobado (#54, D-F6-1 aceptada). | Después, ese mismo día: el contacto público es, de momento, un correo personal del mantenedor, y la publicación ya solo espera su visto bueno.
| 0.42 | 2026-12-05 | **RF-06.12:** en Windows la isla va pegada al borde elegido, sin margen; en GNOME sigue a 8 px por la línea superior de Wayland (decisión del mantenedor al ver la isla en el PC, #43; ADR-76). En Windows, `open` pasa a una **lista blanca de datos** (ADR-70, #38) y los exe no abren consola (ADR-77, #104). |
| 0.43 | 2026-12-06 | **RF-06.12:** la isla es **vertical a la izquierda y a la derecha** (antes, siempre horizontal); arriba y abajo sigue horizontal. Decisión del mantenedor al verla en el PC en la G3 (#105); entra antes de cerrar Windows (#150). En Linux, con su fase. |
| 0.44 | 2026-12-09 | Decisiones del mantenedor sobre lo que quedó fuera del cierre: **RNF-04/RF-05:** al cortar a un cliente lento de la tubería, la aprobación pendiente se anula (#84). **Voz:** Dayana funciona sin grabar «Dayana», con referencias de serie de Piper que las grabaciones del usuario sustituyen (#146); en Windows se aprueba solo con clic y la voz dice «Apruébalo en la isla» (#111). **Windows:** las apps salen del menú Inicio y se cierran con `WM_CLOSE`, y cuentan en la ráfaga de CC-12.4 también en Linux (#123); un `claude.exe` sin la firma esperada pide aprobación (#124); antes de cerrar Windows entran «Retomar» y la recarga de Ajustes (#117). **Instalador:** Vertex sin proyecto queda fuera, solo modelos con herramientas y «corregir» pide de nuevo las claves (#145); instalación de un comando con una *release* de GitHub y `get.ps1` con sha256 (#99). Planes en `docs/planes/plan-*.md` |
