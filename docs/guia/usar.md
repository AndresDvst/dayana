# Cómo usar Dayana

---

## Palabra de activación

Dayana está **siempre escuchando** en segundo plano. Se activa con **cualquiera de las dos**:

- **"Dayana"**
- **"Dayana, ¿estás ahí?"**

> La detección es **siempre local** (MFCC + DTW contra 1–8 grabaciones de referencia). El audio anterior a la activación **nunca sale del equipo**.

Tras activarse, Dayana **sigue escuchando mientras le hablas**. Si hay unos segundos de silencio después de su respuesta, vuelve a esperar la palabra de activación (RF-03.3).

**Interrumpir:** di **"Dayana, para"** en cualquier momento para cortar al instante lo que esté diciendo o haciendo (mata `pw-play`, suelta la petición HTTP, SIGTERM al proceso hijo, cancela la aprobación pendiente).

---

## Isla flotante

La isla vive siempre visible en el borde de la pantalla (por defecto, arriba; configurable en Ajustes → posición: `top | right | bottom | left`).

**Muestra:**
- **Estado:** «Dayana» (reposo) · «Escuchando» · «Pensando» · «Esperando aprobación» · «Hablando» · «Silenciada» · «En pausa» · «Micrófono sin audio» · «Voz no disponible»
- **Lo que entendió** (transcripción de la última orden)
- **Aprobaciones rápidas** (sí / no por voz o clic)
- **Avisos** (info / warn)
- **Botón de Meet** — activa/desactiva la transcripción
- **Botón silenciar escucha** — pausa la captura; indicador siempre visible

**Abrir la ventana:** pulsa la isla (clic) o usa el lanzador del menú de aplicaciones.

---

## Ventana principal

La ventana (GTK4 + libadwaita, tema oscuro, acento violeta `#A78BFA`) tiene barra lateral con:

| Entrada | Qué muestra |
|---------|-------------|
| **Conversación** | 3 tarjetas arriba: próxima reunión, avisos sin leer, próximo recordatorio. Debajo, mensajes. La **tarjeta de aprobación** va dentro. Botón **"Con voz"** (apagado al abrir): Dayana dice en voz alta la respuesta a lo que se escribe; solo en reposo, nunca con pantalla bloqueada ni durante Meet; se calla con "Dayana, para". **Nunca** sirve para aprobar por voz. |
| **Historial** | Conversaciones pasadas |
| **Notas** | Notas normales y "sobre ti" (cargan al iniciar cada conversación) |
| **Avisos** | Lista con "Entendido" para descartar |
| **Registro** | Historial de acciones: qué, cuándo, si se aprobó (resumen, no salida completa) |
| **Ajustes** | 4 pestañas: Proveedores, Voz, Apps, Avisos |

Al pie de la barra lateral: **Silenciar / Activar escucha** y **proveedor en uso**.

---

## Proveedores de IA y respaldo

**7 proveedores soportados:** NVIDIA, OpenRouter, AI Studio, Vertex AI, OpenAI, Anthropic, Groq.

**Máximo 3 activos a la vez** en orden: **principal → secundario → terciario**. Configurable en Ajustes → Proveedores (y en el instalador).

**Propuesta inicial del instalador de Windows (`install.ps1`):**
| Prioridad | Proveedor |
|-----------|-----------|
| Principal | Vertex |
| Secundario | NVIDIA |
| Terciario | AI Studio |

Puedes cambiarla al instalar o en Ajustes → Proveedores.

**Respaldo automático:** si el proveedor activo agota cuota o falla, Dayana pasa al siguiente **sin intervención del usuario**.

- **Límite por minuto** → enfriamiento corto (retry-after o 60 s).
- **Cuota agotada** → enfriamiento largo (1 h, luego reintenta).
- **Error de autenticación, de pago o de modelo** → el proveedor se desactiva; se vuelve a probar a los 30 min o al reiniciar.
- **413 RequestTooLarge (TPM Groq)** → salta **sin enfriar**.
- **Refusal** → no respalda; se comunica al usuario.

El historial se guarda en **formato neutro + nativo** del proveedor que lo produjo. Al mismo proveedor se reenvía el nativo **sin cambios** (bloques *thinking* de Claude, *thought signatures* de Gemini 3). A otro proveedor se convierte desde el neutro. El historial **solo se añade, nunca se edita**.

---

## Aprobaciones de acciones críticas (RF-05)

**Regla:** lo de solo lectura se ejecuta sin preguntar. Lo crítico **siempre pide aprobación previa** y no se ejecuta hasta recibirla.

| Acción crítica | Cómo se aprueba |
|----------------|-----------------|
| `sudo` (Linux) / elevación UAC (Windows) | **Ventana propia de Dayana** con comando exacto + explicación. Tras aprobar, contraseña/consentimiento en diálogo del sistema (polkit / UAC). **Nunca por voz**. |
| Escribir código en archivos | Aprobación (isla/ventana), muestra diff |
| Instalar software | Aprobación, informa qué se instala |
| Borrar archivos | Aprobación (aun yendo a papelera) |
| Cambios en GitLab / GitHub (push, merge, cerrar issues, borrar ramas/repos) | Aprobación |
| Apagar, reiniciar, cerrar sesión | Aprobación |
| Enviar / responder correo (Gmail) | **Siempre con aprobación**, muestra destinatarios, asunto y cuerpo completos. **Nunca por voz** (CC-11.10). Lo que no quepa en la isla → ventana. |
| Google Drive: subir, compartir, mandar a papelera | Aprobación siempre. Bajar = escribir archivo (pide aprobación). Mover/renombrar solo si conversación contaminada. |

**No requieren aprobación:**
- Cerrar apps/procesos (salvo >3 en 60 s → el 4º pide aprobación)
- Bloquear pantalla y suspender (salvo repetido en <10 min → pide aprobación)
- Consultas de solo lectura
- Pausar/reanudar música al oír "Dayana"
- Leer, buscar, listar en Gmail/Drive, guardar borradores
- Abrir URLs/presets en navegador

**Wi-Fi / Bluetooth:** piden aprobación **solo si la conversación está contaminada** (contiene resultado de herramienta = `tainted`); si está limpia, no.

**Cómo se aprueba:** por **voz** ("sí" / "no") **o clic** en la isla; vale lo que llegue primero. Excepción: `sudo` solo en su ventana.

**Caducidad:** 2 min (sudo: 5 min). Caducar = rechazar.

**Rutas sensibles** (`~/.ssh`, `~/.gnupg`, llaveros, `.env`, configuración de Dayana) piden confirmación incluso para leerse. El archivo de secretos de Dayana y `~/.config/gcloud` no se leen nunca, ni con aprobación.

---

## Avisos y Meet

**Avisos proactivos (RF-08.11):** la isla avisa sola (visual; en reposo también por voz si está activado en Ajustes):
- Disco casi lleno
- Pipeline de GitLab / GitHub fallida (repos elegidos en Ajustes → Avisos)
- Batería < 30 % y cargador desconectado (RF-08.13)

**Google Meet (RF-07.13):**
- Se activa **solo desde la isla** (botón Meet).
- Captura por PipeWire: audio de Edge (otros) + micrófono (tú) por separado.
- Guarda **solo el texto**; el audio se descarta.
- Un archivo por reunión en `~/Documentos/Reuniones`.
- Whisper según la opción elegida (local / Groq / NVIDIA / OpenRouter).
- Se para desde la isla, o automáticamente si el audio de Edge desaparece 60 s.
- Al terminar: resumen + tareas pendientes → notas (RF-08.9).

> **Aviso legal/ético:** informa a los participantes de que se transcribe la llamada.

---

## Modo texto (RF-08.4)

Escribe en la ventana (entrada de texto de la conversación) cuando no puedas hablar. Funciona igual que la voz pero sin TTS (salvo que actives "Con voz"). Útil en reuniones, entornos ruidosos o por accesibilidad.

---

## Resumen de atajos de voz

| Frase | Efecto |
|-------|--------|
| "Dayana" / "Dayana, ¿estás ahí?" | Activa |
| "Dayana, para" | Corta todo al instante |
| "Sí" / "No" (durante aprobación) | Aprueba / rechaza |

Para silenciar o reactivar la escucha se usan los botones de la isla o de la ventana.