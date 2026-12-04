# Qué es Dayana

**Dayana** es un agente de IA personal para el escritorio que se controla por voz. Está **siempre escuchando** hasta oír **"Dayana"** o **"Dayana, ¿estás ahí?"**, entonces procesa la orden y responde por voz.

- **Activación y voz de respuesta (Piper):** 100 % en el equipo del usuario.
- **Reconocimiento de voz (Whisper):** configurable — local, Groq, NVIDIA (gRPC Riva) u OpenRouter.
- **Gestiona partes del PC:** comandos, archivos, apps, música, navegador, GitLab/GitHub, sesiones de Claude Code, notas, calendario y transcripción de Google Meet.
- **Pide aprobación** antes de cualquier acción crítica (sudo, escribir código, instalar, borrar, cambios en Git, apagar/reiniciar/cerrar sesión, enviar correo, Drive).
- **Interfaz:** ventana principal (GTK4 + libadwaita) e **isla flotante** siempre visible al estilo Agent Island (extensión de GNOME Shell en Wayland).
- **Proveedores de IA:** 7 soportados, 3 activos a la vez con respaldo automático (principal → secundario → terciario).

---

## Estado actual por sistema operativo

| Sistema operativo | Estado | Detalle |
|------------------|--------|---------|
| **Linux (GNOME 48, Wayland)** | **Funciona y se instala desde el código** | Demonio, isla (extensión GJS), ventana, voz, proveedores, aprobaciones, Meet, Calendar, avisos. |
| **Windows 11** | **Planeado** | Núcleo compartido; ventana/Isla con Slint, `run_command` con barrera, UAC, bandeja, instalador `install.ps1` planeado. Sin instalador público aún. |
| **macOS** | **Planeado** | Después de Windows y Linux. |

---

## Funciones y estado por SO

| Función (RF) | Linux | Windows | Notas |
|--------------|-------|---------|-------|
| **Voz** | | | |
| Activación "Dayana" / "Dayana, ¿estás ahí?" | ✅ | Planeado | Mismo detector que Linux (MFCC+DTW); openWakeWord previsto |
| Whisper local / Groq / NVIDIA / OpenRouter | ✅ | Planeado | Configurable en Ajustes e instalador; respaldo local automático |
| Respuesta por voz (Piper, voz femenina latinoamericana) | ✅ | Planeado | Descarga de voces con hash verificado |
| **Interfaz** | | | |
| Isla flotante (estado, transcript, aprobaciones, Meet, silenciar) | ✅ (GJS) | Planeado (Slint) | Siempre visible; posición configurable (arriba/derecha/abajo/izquierda) |
| Ventana principal (conversación, historial, notas, avisos, registro, ajustes) | ✅ (GTK4) | Planeado (Slint) | Tema oscuro, acento violeta `#A78BFA`, personaje animado (orbe con arcos) |
| Arranque automático al iniciar sesión | ✅ (systemd --user) | Planeado (clave Run HKCU) | |
| **Proveedores de IA** | | | |
| 7 proveedores (NVIDIA, OpenRouter, AI Studio, Vertex, OpenAI, Anthropic, Groq) | ✅ | Planeado | 3 activos máx., orden configurable, respaldo automático |
| **Acciones del PC** | | | |
| Ejecutar comandos (`run_command`) | ✅ | Planeado | Lista de solo lectura sin aprobación; resto pide aprobación; `sudo` con ventana propia |
| Gestionar archivos (buscar, leer, crear, mover, organizar, borrar→papelera) | ✅ | Planeado | Borrar pide aprobación; rutas sensibles piden confirmación incluso para leer |
| Cambiar fondo de pantalla | ✅ | Planeado | `gsettings` en Linux |
| Abrir páginas/búsquedas en navegador (Edge) | ✅ | Planeado | Solo abre; no clica ni lee contenido |
| Controlar música (MPRIS: play/pausa/siguiente/anterior) | ✅ | Planeado | Pausa al oír "Dayana"; reanuda solo lo que ella pausó |
| GitLab (`glab`) / GitHub (`gh`) | ✅ | Planeado | Cambios requieren aprobación; `glab`/`gh` se instalan con autorización |
| Sesiones de Claude Code (nueva, continuar, elegir anterior) | ✅ | Planeado | En terminal visible (`gnome-terminal`) |
| Abrir/cerrar apps | ✅ | Planeado | Cerrar no pide aprobación (salvo >3 en 60s) |
| Escribir código en archivos | ✅ | Planeado | Pide permiso antes, muestra diff |
| Instalar software | ✅ | Planeado | Solo con autorización, informando qué |
| **Notas, Calendar, Meet** | | | |
| Hacer notas (SQLite) | ✅ | Planeado | Incluye notas "sobre ti" que cargan al iniciar conversación |
| Transcribir Google Meet (solo desde la isla) | ✅ | Planeado | Guarda texto en `~/Documentos/Reuniones`; audio se descarta; Whisper local o remoto |
| Resumen de reuniones (tareas → notas) | ✅ | Planeado | Al terminar la transcripción |
| Google Calendar (reuniones de hoy, avisos antes) | ✅ | Planeado | Conexión OAuth; app en Producción |
| Gmail (enviar, leer, buscar, responder, borradores) | ✅ | Planeado | Enviar/responder con aprobación (nunca por voz); borradores sin aprobación |
| Google Drive (listar, subir, bajar, mover, renombrar, papelera, compartir) | ✅ | Planeado | Con aprobación siempre; bajar = escribir archivo |
| **Avisos y extras** | | | |
| "Dayana, para" (corte instantáneo) | ✅ | Planeado | Mata `pw-play`, suelta HTTP, SIGTERM a hijo, aprobación→Cancelada |
| Silenciar escucha (botón en isla + indicador) | ✅ | Planeado | |
| Registro de acciones (qué, cuándo, si se aprobó) | ✅ | Planeado | Resumen, no salida completa; nunca secretos |
| Modo texto (escribir en ventana) | ✅ | Planeado | RF-08.4 |
| Volumen/micrófono (subir, bajar, silenciar) | ✅ | Planeado | `wpctl` en Linux / WASAPI en Windows |
| Wi-Fi / Bluetooth | ✅ | Planeado | Con aprobación si conversación contaminada |
| Energía/sesión (bloquear, suspender directos; apagar/reiniciar/cerrar sesión→aprobación) | ✅ | Planeado | |
| Portapapeles (copiar, leer copiado) | ✅ | Planeado | Requiere `wl-clipboard` en Linux |
| Mirar la pantalla (captura por portal, envía a proveedor con imágenes) | ✅ | Planeado | Pide permiso al usuario; imagen no se guarda |
| Avisos proactivos (disco lleno, pipelines GitLab/GitHub, batería 30%/cargador) | ✅ | Planeado | Repos vigilados en Ajustes; visuales en isla, hablados si está en reposo |
| **Integración Claude Code** | | | |
| Abrir sesiones existentes | ✅ | Planeado | Muestra el primer mensaje del usuario y las últimas 10 fechas |
| Reanudar sesión anterior | ✅ | Planeado | Selección de nombre de sesión o ID |

**Leyenda:** ✅ = implementado y probado en PC | Planeado = sin empezar | 🔄 = en desarrollo

---

## Cómo funciona la activación

1. Escucha activa vía PipeWire (`pw-record`)
2. Anillo de 10 segundos en RAM
3. VAD Silero detecta presencia de voz
4. Detector de wake-word MFCC+DTW busca "Dayana"
5. Si lo detecta, activa Whisper para transcribir
6. Respuesta enviada vía Piper TTS

**El audio anterior a la activación nunca sale de tu equipo.** Ver [Privacidad y seguridad](privacidad-y-seguridad.md) para más detalles.