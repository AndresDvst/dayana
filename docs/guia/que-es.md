# Qué es Dayana

**Dayana** es un agente de IA personal para el escritorio que se controla por voz. Está **siempre escuchando** hasta oír **"Dayana"** o **"Dayana, ¿estás ahí?"**, entonces procesa la orden y responde por voz.

- **Activación y voz de respuesta (Piper):** 100 % en el equipo del usuario.
- **Reconocimiento de voz (Whisper):** configurable — local, Groq, NVIDIA (gRPC Riva) u OpenRouter.
- **Gestiona partes del PC:** comandos, archivos, apps, música, navegador, GitLab/GitHub, sesiones de Claude Code, notas, calendario y transcripción de Google Meet.
- **Pide aprobación** antes de cualquier acción crítica (sudo, escribir código, instalar, borrar, cambios en Git, apagar/reiniciar/cerrar sesión, enviar correo, subir o compartir en Drive).
- **Interfaz:** ventana principal (GTK4 + libadwaita) e **isla flotante** siempre visible al estilo Agent Island (extensión de GNOME Shell en Wayland).
- **Proveedores de IA:** 7 soportados, 3 activos a la vez con respaldo automático (principal → secundario → terciario). Cada usuario elige cuáles y en qué orden.

---

## Estado actual por sistema operativo

| Sistema operativo | Estado | Detalle |
|------------------|--------|---------|
| **Linux (GNOME 48, Wayland)** | **Construido en parte: GNOME en Wayland; otros escritorios, más adelante** (KDE Plasma, Hyprland, XFCE y Cinnamon). Se compila desde el código | Demonio, isla (extensión GJS), ventana, voz, proveedores, aprobaciones, Meet, Calendar, avisos. |
| **Windows 11** | **En desarrollo (fase W)** | Núcleo compartido; ventana con Slint, isla, `run_command` con barrera, UAC, bandeja e `install.ps1` básico, en construcción. Sin instalador público aún. |
| **macOS** | **Planeado** | Después de Windows y Linux. |

---

## Funciones y estado por SO

La tabla recoge Linux, construido en parte: GNOME en Wayland; otros escritorios, más adelante. Windows está en construcción: el estado de cada unidad está en [PROGRESO-WINDOWS.md](../../PROGRESO-WINDOWS.md) y en el [tablero](../planes/tablero.md).

| Función (RF) | Linux (GNOME) | Notas |
|---|---|---|
| **Voz** | | |
| Activación "Dayana" / "Dayana, ¿estás ahí?" | ✅ | Detector propio (MFCC+DTW) |
| Whisper local / Groq / NVIDIA / OpenRouter | ✅ | Configurable en Ajustes; respaldo local automático |
| Respuesta por voz (Piper, voz femenina latinoamericana) | ✅ | Descarga de voces con hash verificado |
| **Interfaz** | | |
| Isla flotante (estado, transcript, aprobaciones, Meet, silenciar) | ✅ (GJS) | Siempre visible; posición configurable (arriba/derecha/abajo/izquierda) |
| Ventana principal (conversación, historial, notas, avisos, registro, ajustes) | ✅ (GTK4) | Tema oscuro, acento violeta `#A78BFA`, personaje animado (orbe con arcos) |
| **Proveedores de IA** | | |
| 7 proveedores (NVIDIA, OpenRouter, AI Studio, Vertex, OpenAI, Anthropic, Groq) | ✅ | 3 activos máx., orden configurable, respaldo automático |
| **Acciones del PC** | | |
| Ejecutar comandos (`run_command`) | ✅ | Lista de solo lectura sin aprobación; resto pide aprobación; `sudo` con ventana propia |
| Gestionar archivos (buscar, leer, crear, mover, organizar, borrar→papelera) | ✅ | Borrar pide aprobación; rutas sensibles piden confirmación incluso para leer |
| Cambiar fondo de pantalla | ✅ | `gsettings` en Linux |
| Abrir páginas/búsquedas en navegador (Edge) | ✅ | Solo abre; no clica ni lee contenido |
| Controlar música (MPRIS: play/pausa/siguiente/anterior) | ✅ | Pausa al oír "Dayana"; reanuda solo lo que ella pausó |
| GitLab (`glab`) / GitHub (`gh`) | ✅ | Cambios requieren aprobación; `glab`/`gh` se instalan con autorización |
| Sesiones de Claude Code (nueva, continuar, elegir anterior) | ✅ | En terminal visible (`gnome-terminal`) |
| Abrir/cerrar apps | ✅ | Cerrar no pide aprobación (salvo >3 en 60s) |
| Escribir código en archivos | ✅ | Pide permiso antes, muestra diff |
| Instalar software | ✅ | Solo con autorización, informando qué |
| **Notas, Calendar, Meet** | | |
| Hacer notas (SQLite) | ✅ | Incluye notas "sobre ti" que cargan al iniciar conversación |
| Transcribir Google Meet (solo desde la isla) | ✅ | Guarda texto en `~/Documentos/Reuniones`; audio se descarta; Whisper local o remoto |
| Resumen de reuniones (tareas → notas) | ✅ | Al terminar la transcripción |
| Google Calendar (reuniones de hoy, avisos antes) | ✅ | Conexión OAuth; app en Producción |
| Gmail (enviar, leer, buscar, responder, borradores) | ✅ | Enviar/responder con aprobación (nunca por voz); borradores sin aprobación |
| Google Drive (listar, subir, bajar, mover, renombrar, papelera, compartir) | ✅ | Buscar y listar, sin aprobación; subir, compartir y papelera, con aprobación siempre; bajar = escribir archivo; mover y renombrar, solo si la conversación está contaminada |
| **Avisos y extras** | | |
| "Dayana, para" (corte instantáneo) | ✅ | Mata `pw-play`, suelta HTTP, SIGTERM a hijo, aprobación→Cancelada |
| Silenciar escucha (botón en isla + indicador) | ✅ | |
| Registro de acciones (qué, cuándo, si se aprobó) | ✅ | Resumen, no salida completa; nunca secretos |
| Modo texto (escribir en ventana) | ✅ | RF-08.4 |
| Volumen/micrófono (subir, bajar, silenciar) | ✅ | `wpctl` |
| Wi-Fi / Bluetooth | ✅ | Con aprobación si conversación contaminada |
| Energía/sesión (bloquear, suspender directos; apagar/reiniciar/cerrar sesión→aprobación) | ✅ | |
| Portapapeles (copiar, leer copiado) | ✅ | Requiere `wl-clipboard` en Linux |
| Mirar la pantalla (captura por portal, envía a proveedor con imágenes) | ✅ | Pide permiso al usuario; imagen no se guarda |
| Avisos proactivos (disco lleno, pipelines GitLab/GitHub, batería 30%/cargador) | ✅ | Repos vigilados en Ajustes; visuales en isla, hablados si está en reposo |
| **Integración Claude Code** | | |
| Abrir sesiones existentes | ✅ | Lista las 10 más recientes, con su primer mensaje y su antigüedad |
| Reanudar sesión anterior | ✅ | En terminal visible |

**Leyenda:** ✅ = implementado en Linux con GNOME en Wayland; las pruebas en el equipo real están hechas solo en parte (ver [PROGRESO-LINUX.md](../../PROGRESO-LINUX.md)).

---

## Cómo funciona la activación

1. Escucha activa vía PipeWire (`pw-record`)
2. Anillo de 10 segundos en RAM
3. VAD Silero detecta presencia de voz
4. Detector de wake-word MFCC+DTW busca "Dayana"
5. Si lo detecta, activa Whisper para transcribir
6. Respuesta enviada vía Piper TTS

**El audio anterior a la activación nunca sale de tu equipo.** Ver [Privacidad y seguridad](privacidad-y-seguridad.md) para más detalles.