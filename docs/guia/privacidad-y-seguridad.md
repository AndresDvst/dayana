# Privacidad y seguridad

---

## Qué se queda en el equipo (nunca sale)

| Componente | Dónde corre | Qué hace |
|------------|-------------|----------|
| **Captura de audio** | `pw-record` (hijo del demonio) | Graba del micrófono vía PipeWire; anillo de 10 s en RAM |
| **VAD (Silero VAD, ONNX)** | En el demonio (`ort`) | Descarta silencio; ~2 MB modelo |
| **Detector de "Dayana"** | En el demonio | MFCC + DTW contra 1–8 grabaciones de referencia (`models/wake/`); ~3 MB; umbral `wake_threshold` 0.30–0.95 (defecto 0.55) |
| **Piper (TTS)** | Proceso hijo (`piper` + `pw-play`) | Voz femenina latinoamericana; se carga **bajo demanda** al tener que hablar y se libera al acabar la conversación |

> **Ningún audio anterior a "Dayana" sale del PC.** Whisper solo se activa **tras** la detección (RF-02.2).

---

## Qué sale del equipo y a dónde

| Qué | A dónde | Cuándo |
|-----|---------|--------|
| **Audio de la orden** (tras "Dayana") | Proveedor de Whisper elegido | Solo si Whisper **no es local** (Groq, NVIDIA gRPC, OpenRouter) |
| **Texto de la orden + historial** | Proveedor de IA activo (principal/secundario/terciario) | En cada turno de conversación |
| **Imagen de pantalla** (RF-08.12) | Proveedor que acepte imágenes | Solo si pides "mira la pantalla" y das permiso en el portal de GNOME |
| **Audio de Meet** (si Whisper remoto) | Proveedor de Whisper elegido | Solo durante transcripción activa (botón isla) |

**Respaldo entre proveedores:** si el principal falla/agota cuota, el texto se reenvía al siguiente. El historial viaja en formato nativo del proveedor que lo generó (para preservar *thinking* de Claude y *thought signatures* de Gemini 3).

**Whisper local siempre instalado:** aunque elijas un proveedor remoto, el modelo local está en disco como respaldo automático (RF-02.1a).

---

## Dónde van los secretos

- **Linux:** `~/.config/dayana/secrets.toml` (permisos `600`). API keys de proveedores, tokens OAuth de Google, claves de GitHub/GitLab.
- **Windows:** `%LOCALAPPDATA%\Dayana\secrets.bin` **cifrado con DPAPI** + DACL explícita (usuario + SYSTEM, denegado al SID marcador de la barrera).
- **Nunca** en el repositorio, ni en logs, ni en la ventana, ni pasan por el modelo de IA.
- El archivo de configuración (`config.toml`) **no** lleva secretos.

---

## Qué pide aprobación (RF-05)

**Acciones críticas → aprobación previa obligatoria:**

| Acción | Detalle |
|--------|---------|
| `sudo` / UAC | Ventana de Dayana con comando exacto + explicación; contraseña/consentimiento en diálogo del sistema |
| Escribir código en archivos | Muestra diff antes |
| Instalar software | Informa qué se va a instalar |
| Borrar archivos | Aunque vayan a papelera (`gio trash`) |
| Cambios en GitLab/GitHub | Push, merge, cerrar issues, borrar ramas/repos |
| Apagar, reiniciar, cerrar sesión | |
| Enviar / responder correo (Gmail) | **Siempre**, muestra destinatarios/asunto/cuerpo; **nunca por voz** |
| Google Drive: subir, compartir, papelera | Siempre; bajar = escribir archivo |

**Rutas sensibles** (`~/.ssh`, `~/.gnupg`, llaveros, `.env`, config de Dayana) **piden confirmación incluso para leerse**. El archivo de secretos de Dayana **no se pueden leer nunca** con herramientas.

**Lo de solo lectura** (consultas, listar, leer archivos no sensibles, cerrar apps, bloquear/suspender, pausar música) → **sin aprobación**.

---

## Registro de acciones (RF-08.3)

Se guarda **toda** ejecución de herramienta (también las de solo lectura) y toda aprobación resuelta.

- **Qué se guarda:** resumen de la acción, cuándo, si se aprobó/rechazó/caducó/canceló, resultado (ok/error).
- **Qué NO se guarda:** salida completa (privacidad y tamaño), secretos (los argumentos vienen del modelo, que no los conoce).
- Accesible en la ventana → pestaña **Registro** y en la isla (últimos avisos).

---

## Modelo de amenazas y defensas

| Amenaza | Defensa |
|---------|---------|
| Malware con mismo usuario (ptrace, leer memoria) | **Fuera del modelo de amenazas**. Coherente: ese proceso ya puede leer `secrets.toml` y la BD. |
| Proceso hijo del modelo (`gdbus`, `busctl`, `python3`) intentando aprobar | Verificación del emisor D-Bus: PID + `/proc/<pid>/exe` + inodo; solo isla (`gnome-shell`), ventana (`dayana-ui` hermano) o ventana sudo (PID exacto) pueden llamar `Approve`. |
| Suplantación de aprobación por voz | Aprobación por voz nunca pasa por D-Bus ni por el modelo: texto de Whisper → máquina de estados local. |
| Historial manipulado | Solo `push`; SQLite con triggers que impiden `UPDATE`/`DELETE` en `turns`. Compactación crea sesión nueva, la anterior queda intacta. |
| Claves en logs / repositorio | Prohibido por `SECURITY.md` y `CLAUDE.md`; `cargo deny` + `security-reviewer` en cada cambio. |

---

## Resumen de flujo de datos de voz

```
Micrófono → PipeWire (pw-record) → Anillo 10s → VAD (Silero) → Detector "Dayana" (MFCC+DTW)
    │
    ├─ Si NO detecta "Dayana": audio se descarta en el anillo (nunca sale)
    └─ Si detecta "Dayana":
         → Whisper (local / Groq / NVIDIA / OpenRouter) → Texto
         → Agente (proveedor IA) → Respuesta
         → Piper (local) → pw-play → Altavoces
```