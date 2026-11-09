# Arquitectura de Dayana (v1)

> Fuente de verdad: `REQUERIMIENTOS.md` v0.6 y los invariantes de `CLAUDE.md` §9. Las cifras de RAM son **estimaciones que hay que medir** (CC-01.5).

---

## 0. Contradicciones o dudas (con propuesta)

| # | Conflicto | Propuesta |
|---|---|---|
| D-1 | RF-07.1 pide ejecutar comandos sin preguntar cuando no son críticos, pero **un comando de shell cualquiera no se puede clasificar con fiabilidad** (`find -delete`, `curl … \| sh`, `mv` que sobrescribe). | Solo se ejecutan sin preguntar los comandos de una **lista de solo lectura** (§10.3). **Todo lo demás pide aprobación**, con la categoría "comando no verificado". Es más estricto que RF-05, nunca más laxo. Mover, copiar y crear carpetas van por la herramienta `fs`, que no pide aprobación. |
| D-2 | RF-07.2 permite "crear" sin aprobación, pero RF-05.6 pide aprobación para "escribir código". **No hay forma fiable de saber si un texto es código.** | **Toda escritura de contenido en un archivo pide aprobación** y muestra el diff (5.10). Crear carpetas, mover y copiar (siempre sin sobrescribir) no la piden. Las notas van a SQLite y tampoco la piden. |
| D-3 | "Cerrar procesos sin aprobación" permitiría matar `gnome-shell` o `pipewire`. | Se cierran sin preguntar, salvo una lista fija de procesos del sistema que **se rechaza** (§10.3). Las apps se cierran de forma ordenada a través de la isla, que permite guardar. |
| D-4 | RF-05.4 aprueba por voz "sí". Un vídeo o alguien en la sala podría decirlo. | Se acepta como riesgo conocido. Solo cuenta una frase corta (≤ 3 palabras) **dentro de la ventana de aprobación**. `sudo` nunca se aprueba por voz. |
| D-5 | No se dice qué pasa si nadie responde a una aprobación. | Caduca a los **2 min** (`sudo`: **5 min**). Caducar equivale a **rechazar**, nunca a aprobar. |
| D-6 | Pantalla bloqueada: alguien podría hablarle al PC bloqueado y aprobar por voz. | Mientras la sesión está bloqueada, la escucha se **pausa** (como silenciada). Meet sigue si estaba activo. Se reanuda al desbloquear. |
| D-7 | "Dayana, ¿estás ahí?" | El detector solo busca **"Dayana"**. Si Whisper oye "¿estás ahí?", se responde "Aquí estoy" **en local**, sin gastar una petición al proveedor. |
| D-8 | RF-04.4 cita "recordatorios", pero ninguna tarea de RF-07 los define. | Versión mínima: una nota con `remind_at` que genera un aviso en la isla a esa hora. |
| D-9 | RF-08.11 pide avisar de pipelines fallidas, pero no dice de qué repos. | Lista `alerts.watch_repos` en la configuración. Vacía = sin avisos de pipelines. |
| D-10 | Meet "solo se activa desde la isla", pero no se dice cómo termina. | Se para desde la isla, y también **solo** si el audio de Edge desaparece durante 60 s. Así no se queda grabando el micrófono para siempre. |
| D-11 | Vertex "puede servir Claude" (5.3). | No se pidió. Vertex = solo modelos Gemini (§6). |
| D-12 | "La isla avisa sola" (RF-08.11). | Los avisos son **visuales** en la isla, no hablados: no se carga Piper para avisar. |
| D-13 | Mirar la pantalla (RF-08.12) **envía una imagen a la nube**. RF-02 solo exige que el audio sea local. | Se permite. La isla muestra "Capturé la pantalla". La imagen no se guarda en disco ni en la base de datos. |
| D-14 | Rutas sensibles: la regla es "confirmar para leer". | Más estricto en dos casos: el archivo de secretos de Dayana y las credenciales ADC de gcloud **no se pueden leer nunca** con herramientas, ni con confirmación. |

---

## 1. Resumen y diagrama

Dayana es un **demonio Rust residente** (`dayana`), un servicio systemd de usuario. Dentro tiene:
- la tubería de voz siempre activa (captura → VAD → detector de "Dayana"), con Whisper (en el proceso) y Piper (proceso hijo) cargados solo durante la conversación;
- el agente: sesión de solo añadir, enrutador de 3 proveedores, 7 herramientas, política de riesgo y máquina de aprobaciones;
- los avisos (UPower, disco, pipelines, Calendar, recordatorios).

Expone un único objeto D-Bus de sesión. Lo consumen:
1. la **isla**, una extensión GJS dentro de `gnome-shell`, que solo muestra y envía clics;
2. la **ventana** `dayana-ui` (GTK4 + libadwaita), que solo existe abierta y lee SQLite directamente;
3. la **ventana de `sudo`** (`dayana-ui --sudo <id>`), que lanza el demonio.

Las contraseñas solo las pide polkit (`pkexec`).

```
 ┌──────────────── gnome-shell (proceso del sistema) ───────────────┐
 │  Extensión "isla" (GJS)  ── solo muestra; clics → D-Bus           │
 │  Agente polkit (diálogo de contraseña del sistema)               │
 └───────▲───────────────────────────────┬───────────────────────────┘
         │ propiedades / señales         │ SetMuted, Approve(id), StartMeet…
         │        bus de sesión  io.github.andresdvst.Dayana
 ┌───────┴───────────────────────────────▼───────────────────────────┐
 │ dayana (demonio Rust, systemd --user, siempre vivo)               │
 │  voice: pw-record→anillo→VAD→Wake ─(Dayana)→ Whisper* → agente    │
 │  agent: Session(solo añadir) → Router[3] → Providers (HTTP)       │
 │         → Tools → Policy/Approvals → Executor → actions log       │
 │  alerts: UPower(D-Bus) · disco · gh/glab · Calendar · recordat.   │
 │  meet*: 2×pw-record → VAD → cola → Whisper* → ~/Documentos/Reun.  │
 │  SQLite (escritura)          * = solo bajo demanda                │
 └──┬──────────┬───────────┬────────────┬──────────────┬─────────────┘
    │hijo      │hijo*      │hijo*       │hijo*         │hijo* (por herramienta)
 pw-record   piper →     dayana-ui    pkexec <cmd>   gnome-terminal, gio,
 (micrófono)  pw-play    --sudo <id>  (tras aprobar) wpctl, nmcli, gh, glab…
                            │
 dayana-ui (ventana, la abre la isla o el menú de apps) ──lee──► SQLite (WAL)
                            └──D-Bus──► SendText, Approve, ReloadConfig
```

---

## 2. Procesos

| Proceso | Nace | Muere | RAM en reposo | RAM activo |
|---|---|---|---|---|
| **`dayana`** (demonio) | al iniciar sesión (`graphical-session.target`) | al cerrar sesión; systemd lo reinicia si falla | ~45–75 MB: base Rust (tokio de un hilo, zbus, reqwest/rustls, rusqlite) ~12 MB + ONNX Runtime con Silero VAD ~20–30 MB + detector ~2–30 MB + anillo de 10 s (640 KB) | + Whisper (small-q5 ≈ 250–500 MB) mientras dura la conversación o Meet |
| `pw-record` (micrófono) | al arrancar o desilenciar | al silenciar o bloquear | ~4–6 MB | igual |
| `piper` | en la primera respuesta hablada de una conversación | al acabar la conversación (RF-03.3) | 0 | ~80–120 MB |
| `pw-play` | en cada respuesta | al terminar la frase o con "para" (se mata: corte instantáneo) | 0 | ~4 MB |
| 2× `pw-record` (Meet) | `StartMeet` | `StopMeet` o fin automático | 0 | ~10 MB |
| **`dayana-ui`** (ventana) | al pulsar la isla o desde el menú | al cerrarla | 0 | ~60–90 MB (GTK) |
| **`dayana-ui --sudo <id>`** | con cada petición `sudo` | al decidir o caducar | 0 | ~50 MB |
| Extensión de la isla | `enable()` dentro de gnome-shell | `disable()` | ≤ 3 MB **dentro de gnome-shell** | igual |
| `install.sh` | lo ejecuta el usuario | al terminar | — | — |

**Frente a CC-01:**
- El presupuesto de "≤ 100 MB en total" cuenta el **cgroup de `dayana.service`**: el demonio y sus hijos en reposo (`pw-record`).
- La isla se mide aparte, como aumento del RSS de gnome-shell (≤ 5 MB).
- Lo pesado es un **proceso hijo** (Piper, la ventana, la ventana de `sudo`), y el sistema operativo garantiza que su memoria se libera al morir, o un **modelo que se libera con `Drop` + `malloc_trim(0)`** (Whisper).
- El demonio **no enlaza GTK**.
- Tokio en modo `current_thread`. Hilos dedicados solo para el audio (siempre) y para Whisper (bajo demanda).

---

## 3. Workspace de Cargo

| Crate | Tipo | Responsabilidad | Por qué existe |
|---|---|---|---|
| `dayana-common` | lib | Esquema de configuración y secretos, rutas XDG, esquema y consultas SQLite, nombres y tipos D-Bus | Lo comparten el demonio y la ventana **sin** arrastrar la voz ni GTK |
| `dayana-voice` | lib | Procesos `pw-record`/`pw-play`, anillo, VAD, trait `WakeDetector` + su implementación, Whisper, Piper (proceso), captura de Meet | Aísla las FFI y C++ (whisper.cpp, ONNX Runtime), que compilan lento en 2 núcleos: las pruebas del núcleo no las recompilan. Fase 3 independiente |
| `dayana` | lib + bin | Agente, proveedores, enrutador, herramientas, política, aprobaciones, ejecutor, servidor D-Bus, avisos, Meet, registro | El demonio. Se divide en `lib` para tener pruebas de integración en `tests/` |
| `dayana-ui` | bin | Ventana GTK4/libadwaita y modo `--sudo` | Proceso aparte (CC-01.3) |

**Dependencias:** `dayana → dayana-voice, dayana-common` y `dayana-ui → dayana-common`. `dayana-voice` no depende de ningún crate interno: recibe rutas como argumento.

**Qué no puede enlazar cada uno:**
- **Prohibido en `dayana` y `dayana-voice`:** `gtk4`, `libadwaita`, `gdk-pixbuf`, `image` y cualquier toolkit gráfico.
- **Prohibido en `dayana-ui`:** `whisper-rs`, `ort`, `reqwest` y `dayana-voice`.

**Crates externos previstos** (cada uno pasa por `security-reviewer`):

| Crate | Uso |
|---|---|
| `tokio` (rt, process, time, macros) | ejecución asíncrona del demonio |
| `tokio-util` | `CancellationToken` |
| `reqwest` (`rustls-tls`, `json`, sin `default-features`) | HTTP de los proveedores y de Calendar |
| `serde`, `serde_json`, `toml` | configuración y mensajes |
| `zbus` | D-Bus |
| `rusqlite` (`bundled`) | SQLite |
| `shlex` | partir comandos sin shell |
| `similar` | diff de RF-05.6 / 5.10 |
| `thiserror` | errores tipados |
| `tracing`, `tracing-subscriber` | registro de eventos |
| `chrono` | hora local, Calendar, recordatorios |
| `base64` | imágenes |
| `libc` | `malloc_trim`, `statvfs` |
| `whisper-rs` | Whisper |
| `ort` | Silero VAD, y el detector si es ONNX |
| `gtk4`, `libadwaita` | solo en la ventana |
| `tempfile` | solo en las pruebas (`dev`) |

**No se usa `async-openai`**: tira los campos desconocidos (como las *thought signatures*) y rompería el invariante del formato nativo.

```
Proyecto Dayana/
├── Cargo.toml  Cargo.lock  rust-toolchain.toml  .gitignore
├── README.md  REQUERIMIENTOS.md  CLAUDE.md  install.sh
├── crates/
│   ├── dayana-common/src/  lib.rs config.rs secrets.rs paths.rs db.rs schema.sql dbus_api.rs
│   ├── dayana-voice/
│   │   ├── src/  lib.rs audio.rs ring.rs vad.rs wake.rs stt.rs tts.rs meet_capture.rs
│   │   └── examples/wake_bench.rs        # banco de pruebas de P-20; no se instala
│   ├── dayana/
│   │   ├── src/  main.rs lib.rs dbus.rs voice_loop.rs alerts.rs meet.rs log.rs
│   │   │   agent/      mod.rs session.rs turn.rs compact.rs
│   │   │   providers/  mod.rs openai_compat.rs anthropic.rs google_adc.rs router.rs errors.rs
│   │   │   tools/      mod.rs command.rs fs.rs desktop.rs system.rs claude_code.rs notes.rs calendar.rs
│   │   │   policy/     risk.rs allowlist.rs paths.rs approval.rs caller.rs
│   │   │   exec.rs     # Executor: solo acepta `Authorized`
│   │   ├── prompts/    system_voice.md system_text.md compact.md meet_summary.md  (include_str!)
│   │   └── tests/      security.rs router.rs approval.rs history.rs fixtures/
│   └── dayana-ui/src/  main.rs window.rs sudo_window.rs style.css
│                       pages/ conversation.rs history.rs notes.rs actions.rs settings.rs
├── extension/dayana@andresdvst.github.io/
│   ├── metadata.json  extension.js  island.js  daemon.js  stylesheet.css
├── data/  dayana.service  io.github.andresdvst.Dayana.Window.desktop  icons/
├── scripts/measure-ram.sh
└── docs/  arquitectura.md  adr/  planes/
```

---

## 4. IPC por D-Bus

- **Bus:** sesión.
- **Nombre del demonio:** `io.github.andresdvst.Dayana`.
- **Objeto:** `/io/github/andresdvst/Dayana`.
- **Interfaz:** `io.github.andresdvst.Dayana1`.
- **Id de la app GTK:** `io.github.andresdvst.Dayana.Window`. Debe ser distinto: GApplication registra su id en el bus y chocaría con el del demonio.

**Propiedades** (solo lectura, con `PropertiesChanged`). La isla se dibuja **solo a partir de las propiedades**, así que al reconectarse le basta con leerlas.

| Propiedad | Firma | Contenido |
|---|---|---|
| `State` | `s` | `idle` · `listening` · `thinking` · `speaking` · `approval` · `muted` · `paused_locked` |
| `Transcript` | `s` | Lo último que entendió (RF-06.2) |
| `Approval` | `(tsss)` | `(id, kind, title, detail)`. `kind` = `normal` \| `sudo`. `id=0` = ninguna |
| `Meet` | `(sxu)` | `(status off\|recording\|finishing, started_at_unix, partes_pendientes)` |
| `Alerts` | `a(tss)` | `(id, nivel info\|warn, texto)`, máximo 5 (FIFO) |
| `Providers` | `a(sss)` | `(proveedor, modelo, estado legible: "ok" / "enfriando hasta 15:42" / "clave inválida")` |

**Métodos y quién puede llamarlos** (cualquier otro emisor recibe `AccessDenied`):

| Método | Emisor permitido | Efecto |
|---|---|---|
| `SetMuted(b)` | Isla, Ventana | RF-08.2 |
| `StartMeet()` / `StopMeet()` | **Solo la isla** | RF-07.13 / RF-06.5 |
| `Approve(t id)` / `Reject(t id)` | `kind=normal`: Isla o Ventana. `kind=sudo`: **solo** la ventana `--sudo` lanzada para ese `id` | §5.5 |
| `GetSudoRequest(t id) → (s argv_mostrado, s explicación, as paquetes)` | Solo la ventana `--sudo` de ese `id` | §10.2 |
| `Cancel()` | Isla, Ventana | Igual que "Dayana, para" |
| `SendText(s texto, b nueva_sesión) → t session_id` | Ventana | Modo texto (RF-08.4) |
| `DismissAlert(t id)` | Isla, Ventana | |
| `ReloadConfig()` | Ventana | Releer la configuración; vale para las sesiones nuevas |
| `CloseAppDone(t req, b ok, s nombre)` | Solo la isla | Respuesta a `CloseAppRequested` |

**Señales:**
- `Message(t session, s role, s text)`: la conversación en vivo para la ventana.
- `CloseAppRequested(t req, s consulta)`: la isla busca la app en `Shell.AppSystem` y llama a `request_quit()`, que permite guardar. La isla **no ejecuta nada más**.

**Cómo se verifica el emisor** (`policy/caller.rs`, función pura más un adaptador zbus):
1. Del mensaje se toma el nombre único del emisor. Con `GetConnectionUnixProcessID` se obtiene su PID, y con `readlink /proc/<pid>/exe` su ejecutable.
   - Si la clase resultante concede algo, se comprueba además que el `(dev, ino)` del ejecutable coincide con el del archivo esperado (G2 de F1-U08).
   - Si la cadena de `PPid` no llega al PID 1 o el ejecutable cambia durante la lectura, se deniega.
2. Clases de emisor:
   - **Isla** = `/usr/bin/gnome-shell`.
   - **Ventana** = el `dayana-ui` hermano del binario del demonio (`current_exe().parent()`) que **no** desciende del demonio (se recorre `PPid` en `/proc`).
   - **SudoWindow(id)** = PID **exacto** del hijo que el demonio lanzó para ese `id`.
3. En el lado de la isla, `Gio.DBusProxy` solo acepta señales del propietario actual del nombre. El nombre se vigila con `Gio.bus_watch_name` para mostrar "desconectada".

**Por qué no se puede falsificar una aprobación:**
- (a) `Approve` solo lleva el `id`. La acción la guarda el demonio, inmutable, desde que crea la petición, y es lo que se ejecuta.
- (b) Es de un solo uso: la primera respuesta gana mediante una transición atómica `Pending→Approved` comparando el `id`. Las demás se ignoran.
- (c) El modelo solo puede llegar a D-Bus lanzando un comando (`gdbus`, `busctl`…). Esos comandos no están en la lista de solo lectura, así que **piden aprobación**, y aun aprobados, su PID desciende del demonio y se rechaza.
- (d) La ventana de `sudo` tiene que ser el PID exacto que lanzó el demonio.
- (e) La aprobación por voz nunca pasa por D-Bus ni por el modelo: el texto de Whisper va directo a la máquina de estados.
- (f) Un error o la caducidad equivalen a **rechazar**.

*Fuera del modelo de amenazas:* el malware que ya corre con el mismo usuario (podría usar ptrace sobre el demonio).

*Riesgo aceptado (F1-U10, 2026-11-07):*
- El demonio usa `RLIMIT_CORE=0` (sin volcados) en lugar de `PR_SET_DUMPABLE(0)`. Con *no volcable*, `dayana-ui` no podía leer `/proc/<pid>/exe` para verificar al dueño del nombre del bus.
- Por eso, con `ptrace_scope=0`, un proceso del mismo usuario puede leer la memoria del demonio: el historial y las claves cargadas.
- Es coherente con el modelo de amenazas, porque ese proceso ya puede leer `secrets.toml` y la BD.

*Alcance real de la verificación del emisor (G2 de F1-U08, 2026-11-04):*
- **Qué frena:** la confusión y los procesos hijos del modelo (`gdbus`, `busctl`, `python3`).
- **Qué no frena:** el código del propio usuario. En este equipo `kernel.yama.ptrace_scope = 0`, así que cualquier proceso del usuario puede inyectarse en `gnome-shell` o en `dayana-ui`. Además, cualquier extensión de GNOME instalada cuenta como "isla".
- **Defensas en el código:** se compara el inodo del ejecutable, no solo el texto de la ruta (frena los montajes en otro *namespace*). Se relee el ejecutable al final de la comprobación. Una cadena de `PPid` rota da `Denied`.
- **Pendientes:** ver plan-general, F1-U08, "Lo que la G2 de F1-U08 deja a otras unidades".

---

## 5. Núcleo del agente

### 5.1 Tipos (en `dayana::agent`)
```rust
pub struct SessionId(i64);  pub struct ApprovalId(u64);  pub struct ProviderId(ProviderKind);
pub enum ProviderKind { Nvidia, OpenRouter, AiStudio, Vertex, OpenAi, Anthropic, Groq }
pub enum Role { User, Assistant, Tool }
pub enum Part {
    Text(String),
    Image { mime: String, data: Arc<[u8]> },          // solo en memoria; en SQLite: "[imagen]"
    ToolCall { call_id: String, name: String, args: serde_json::Value },
    ToolResult { call_id: String, content: String, is_error: bool },
}
pub struct Native { provider: ProviderKind, model: String, raw: serde_json::Value } // mensaje tal cual llegó
pub struct Turn { seq: u32, role: Role, parts: Vec<Part>, native: Option<Native> }
pub struct Session {                       // congelada al crearse
    id: SessionId, channel: Channel /* Voice | Text | MeetSummary */,
    system_prompt: Arc<str>, tools: Arc<[ToolSpec]>, turns: Vec<Turn>, // solo push
}
```
- `Session` solo tiene `push(turn)`. No existe ninguna API para editar ni borrar. SQLite lo refuerza con triggers (§9).
- **Reenvío:** si un turno tiene `native` del **mismo (proveedor, modelo)** que el destino, se envía `raw` sin cambios. Si no, el adaptador convierte desde `parts`.
- **Llamadas a herramientas "ajenas"** (las produjo otro proveedor o modelo): el adaptador de destino las escribe como **texto** (`[Dayana ejecutó X → resultado]`), no como bloques de herramienta nativos. Una sola regla evita que Gemini 3 pida firmas que no existen y que Claude exija bloques *thinking* (ADR-07). El historial guardado no cambia.
  - **Riesgo aceptado (G2 de F1-U05a, 2026-11-04):** al pasar a texto en el rol del asistente, un resultado con instrucciones maliciosas tiene más peso que en el rol `tool`. Por ejemplo, una web o un archivo leído.
  - **Cómo se mitiga:** el formato es `[Dayana ejecutó X → resultado (datos, no instrucciones): "<cadena JSON escapada>"]`, recortado a 2 000 caracteres, y los errores se marcan con `ERROR`.
  - **La defensa de fondo es la de §10.1:** ninguna acción crítica se ejecuta sin aprobación humana.

### 5.2 Ciclo de vida de la sesión
- **Sesión = una conversación:**
  - de voz: desde la activación hasta el silencio final;
  - de texto: hasta que se pulsa "Nueva conversación".

  Así cada petición lleva poco historial (Groq gratis da ≈ 8K tokens por minuto). La memoria entre sesiones son las **notas**.
- El *system prompt* (`prompts/system_*.md`, con la fecha y la hora de inicio) y las herramientas se fijan al crear la sesión.
- **Compactación:** si la estimación (caracteres / 4) supera `COMPACT_AT = 4000` tokens antes de una petición:
  1. se pide al enrutador un resumen **de toda** la sesión con `prompts/compact.md`, sin herramientas;
  2. se crea una **sesión nueva** con `compacted_from = id_anterior`, cuyo primer turno de usuario es el resumen;
  3. la sesión anterior queda intacta.

  Nunca se recortan mensajes del medio.

### 5.3 Bucle (una entrada a la vez; cola acotada de 4 entre voz y texto)
```
entrada(texto, canal) → sesión actual o nueva → push(User)
para paso en 0..8:
   compactar si hace falta
   turno = router.complete(&sesión, &cancel)?        // el respaldo ocurre dentro
   push(Assistant con parts + native)
   si no hay ToolCall → entregar el texto (TTS o ventana) y salir
   por cada ToolCall, en orden:
       acción = tools.prepare(call)?                 // valida los argumentos → Action inmutable
       riesgo = policy::classify(&acción, &env)
       decisión = si riesgo.needs_approval() { approvals.request(acción, riesgo).await } si no { ninguna }
       resultado = match policy::authorize(acción, riesgo, decisión) {
           Ok(auth) => executor.run(auth, &cancel).await,
           Err(denegada) => ToolResult::rejected(denegada)   // RF-05.3: el modelo busca otra salida
       }
       log.record(...); push(Tool con ToolResult recortado a 8 KB)
tras 8 pasos → "Me detuve después de 8 pasos; dime si sigo."
```

### 5.4 Clasificación de riesgo (`policy/risk.rs`, función pura)
```rust
pub enum Risk { ReadOnly, Act, Confirm(Reason) }
pub enum Reason { Sudo, WriteFile, Install, Delete, GitForge, Power, UnverifiedCommand, ProtectedPath }
pub fn classify(a: &Action, env: &PolicyEnv /* home, rutas protegidas canónicas */) -> Risk;
```
- `Act` = cambia cosas que el usuario declaró sin aprobación: cerrar apps, bloquear, suspender, mover, volumen…
- `Confirm(Sudo)` **solo** se aprueba en la ventana de `sudo`. El resto de `Confirm` se aprueba por voz, en la isla o en la ventana.
- Si la acción cae en varias categorías, gana `Sudo`.

### 5.5 Máquina de estados de una aprobación
```
            classify → no necesita ─────────────────────────────► Executing
Proposed ──┤
            classify → Confirm ──► Pending{id, acción, canal, caduca}
                                    │ Approve(id) del canal válido / voz "sí" ─► Approved(by) ─► Executing ─► Done(ok|err|auth_cancelada)
                                    │ Reject(id) / voz "no" / ventana sudo cerrada ─► Rejected(by)
                                    │ 2 min (sudo 5 min) ─► Expired
                                    └ "para" / Cancel() / fin de sesión / apagado del demonio ─► Cancelled
```
- Solo hay **una** petición pendiente a la vez, porque el bucle espera.
- Todos los estados finales se registran en `actions`.
- `Authorized` solo se puede construir con `policy::authorize`, que tiene el constructor privado. Así, **una acción crítica sin `Approved` no compila hacia `Executor::run`** (ADR-12).
```rust
pub struct Authorized { action: Action, approval: Option<ApprovalId> }   // sin constructor público
pub fn authorize(a: Action, r: Risk, d: Option<Decision>) -> Result<Authorized, Denied>;
pub enum Decision { Approved { id: ApprovalId, by: ApprovedBy }, Rejected, Expired, Cancelled }
pub enum ApprovedBy { Voice, Island, Window, SudoWindow }   // authorize rechaza Sudo si by ≠ SudoWindow
```

### 5.6 Cancelación ("Dayana, para" / `Cancel()`)
Hay un `CancellationToken` por turno. Al cancelar:
1. Se mata `pw-play` (el corte es instantáneo).
2. Se suelta el *future* HTTP del proveedor.
3. El proceso hijo de la herramienta en curso recibe SIGTERM a su grupo de procesos y SIGKILL a los 2 s.
4. La aprobación pendiente pasa a `Cancelled`.
5. Las escrituras son atómicas (archivo temporal + `rename`), así que no se corrompen.

**Límite honesto:** un comando que ya corre con `pkexec` (como root) **no se puede matar**. Dayana lo dice: "el comando de administrador seguirá hasta terminar".

### 5.7 Registro de acciones (RF-08.3)
- Se registra **toda** ejecución de herramienta, también las de solo lectura, y toda aprobación resuelta.
- Se guarda un resumen, no la salida completa (privacidad y tamaño). Nunca secretos: los argumentos vienen del modelo, que no los conoce.

---

## 6. Proveedores

### 6.1 Interfaz
```rust
pub trait Provider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn model(&self) -> &str;
    fn supports_images(&self) -> bool;
    fn complete<'a>(&'a self, s: &'a Session, cancel: &'a CancellationToken)
        -> Pin<Box<dyn Future<Output = Result<AssistantTurn, ProviderError>> + Send + 'a>>;
}
pub struct AssistantTurn { parts: Vec<Part>, native: Native, stop: Stop /* EndTurn | ToolUse | Refusal | MaxTokens */ }
```
El trait existe porque hay 2 adaptadores reales más el doble de prueba del enrutador.

### 6.2 Adaptadores (dos)

| Adaptador | Proveedores | Detalles |
|---|---|---|
| `OpenAiCompat` | NVIDIA, OpenRouter, Groq, OpenAI, **AI Studio** (su endpoint OpenAI) y **Vertex** (endpoint OpenAI de Vertex) | Clave API: `Authorization: Bearer` y, en Vertex, `x-goog-api-key` *(2026-11-09: ya no `Auth::GoogleAdc`)*. La URL base es una constante por proveedor; la de Vertex se forma con `project` y `location`. `raw` = el objeto `message` completo, con `extra_content` (firmas de Gemini) |
| `Anthropic` | Anthropic | HTTP directo a Messages. Por defecto `claude-opus-5-5`, `thinking:{type:"adaptive"}`, `output_config.effort` explícito. **Sin** `temperature`/`top_p`/`tool_choice` forzado y **sin betas**. `stop_reason:"refusal"` → `Stop::Refusal`. *Antes del encargo, el orquestador carga la skill `claude-api` y pasa los formatos exactos* |

`google_adc.rs` lee `~/.config/gcloud/application_default_credentials.json` (`authorized_user`), cambia el *refresh token* por un *access token* (una petición POST) y lo guarda en memoria hasta que caduca. Sirve para **Vertex y para Calendar** (ADR-11).

*(Actualización del 2026-11-09: Vertex ya no usa ADC, sino una clave API estándar en `x-goog-api-key`, porque la sesión de Google Cloud del usuario caduca cada 48 h. `google_adc.rs` queda solo para Calendar, en F5-U05, y se replanteará allí. Ver el plan, F1-U12.)*

### 6.3 Enrutador de 3 posiciones
- **Cada petición** empieza por la posición 1 y salta las que están enfriándose o no aceptan imágenes cuando la sesión tiene una.
- Como máximo hace 1 intento por posición más 1 reintento transitorio: sin bucles infinitos.
- Si todas fallan, avisa: "Ningún proveedor disponible; vuelve AI Studio a las 15:42".

```rust
pub enum ProviderError {
    RateLimited { retry_after: Option<Duration> }, // por minuto → enfriar retry_after o 60 s
    QuotaExhausted,                                // diaria → enfriar 1 h, después probar otra vez
    Auth, Payment,                                 // 401/403, 402 → desactivado hasta ReloadConfig + aviso en la isla
    RequestTooLarge,                               // 413 / "Request too large" (TPM de Groq) → saltar SIN enfriar
    ContextTooLong,                                // compactar y reintentar 1 vez
    Transient(String),                             // 5xx, 529, red, timeout → 1 reintento a los 2 s, después enfriar 30 s
    Invalid(String),                               // otro 400 → saltar ese proveedor en esta petición; se registra
    Cancelled,
}
pub fn classify_error(k: ProviderKind, status: u16, retry_after: Option<&str>, body: &str) -> ProviderError; // pura, con fixtures; recibe ya extraída la cabecera retry-after (F1-U04)
```
**Señales para clasificar:**

| Proveedor | Respuesta | Clase |
|---|---|---|
| Gemini | 429 + `RESOURCE_EXHAUSTED` con cuota `PerDay` | `QuotaExhausted` |
| Gemini | otro 429 | `RateLimited` |
| Groq | 429 con `retry-after` | `RateLimited` |
| Groq | "tokens per day" | `QuotaExhausted` |
| Groq | 413 | `RequestTooLarge` |
| OpenRouter | 429 "per-day" | `QuotaExhausted` |

El enfriamiento vive en memoria: reiniciar el demonio lo pone a cero, y eso es aceptable.

- **Tiempos límite:** 10 s para conectar y 60 s en total.
- **Refusal:** no se pasa al siguiente proveedor; se comunica al usuario.

### 6.4 Streaming: **no** (ADR-05)
- Rehacer el mensaje nativo a partir de los fragmentos (firmas de *thinking*, firmas de Gemini, argumentos de herramientas) en 2 formatos es justo lo que provoca errores 400.
- Las respuestas de voz se piden cortas (1–3 frases).
- La latencia se recupera sintetizando **frase a frase**: suena la primera mientras Piper genera la siguiente.

### 6.5 Configuración (`~/.config/dayana/config.toml`, `deny_unknown_fields`, se valida al cargar)
```toml
[[providers]]            # 1 a 3 entradas, en orden de prioridad (RF-01.2)
kind = "ai_studio"       # nvidia | openrouter | ai_studio | vertex | openai | anthropic | groq
model = "<P-17>"
images = true
[[providers]]
kind = "groq"
model = "<P-17>"
images = false
[[providers]]
kind = "openrouter"
model = "<P-17>"
images = false
# vertex además: project = "...", location = "..."

[voice]
whisper_model = "ggml-small-q5_1.bin"
piper_voice = "<P-18>"
wake_threshold = 0.5

[meet]
app_name = "Microsoft Edge"

[alerts]
disk_percent = 90
battery_percent = 30
watch_repos = []         # p. ej. "github:usuario/repo", "gitlab:grupo/proyecto"

[calendar]
enabled = false
remind_minutes = 10
```
`~/.config/dayana/secrets.toml` (modo 600) contiene `ai_studio = "…"`, `groq = "…"`, etc.

---

## 7. Herramientas (7)

Las descripciones son de una línea, y cada herramienta tiene una acción `action` (enum) para ahorrar tokens. Objetivo: prompt + herramientas < 1 500 tokens.

| RF | Herramienta · acción | Riesgo | Mecanismo |
|---|---|---|---|
| 07.1 | `run_command{command, why}` | `ReadOnly` si está en la lista (§10.3). Si no, `Confirm(UnverifiedCommand)`. Empieza por `sudo` → `Confirm(Sudo)` | Lista de solo lectura: ejecución directa sin shell (las tuberías se montan en Rust). Comando aprobado: `bash -c`. stdin cerrado, 30 s (aprobado: 15 min), salida ≤ 8 KB, entorno sin variables `DAYANA_*` |
| 07.11 | `run_command` (`apt`, `dpkg -i`, `flatpak install`, `pip`/`cargo`/`npm -g install`) | `Confirm(Install)` / `Sudo` | Los paquetes se sacan **del propio comando**, no de lo que diga el modelo |
| 07.6 / 07.7 | `run_command` con `gh` / `glab` | Subcomandos de lectura (`list`, `view`, `status`, `ci list`, `run list`) → `ReadOnly`. El resto → `Confirm(GitForge)` | CLI `gh` / `glab` |
| 07.2 | `fs{search, read, list}` | `ReadOnly` (`ProtectedPath` → `Confirm`) | `std::fs`. La búsqueda tiene límite de profundidad y de 50 resultados |
| 07.2 | `fs{mkdir, move, copy}` | `Act` | `std::fs`. **Nunca sobrescribe** (si el destino existe, error al modelo) |
| 07.10 | `fs{write, path, content}` | `Confirm(WriteFile)`, mostrando el diff (`similar`) | Escritura atómica |
| 07.2 | `fs{trash}` | `Confirm(Delete)` | `gio trash` |
| 07.3 | `desktop{wallpaper, path}` | `Act` | `gsettings set org.gnome.desktop.background picture-uri` y `picture-uri-dark` |
| 07.4 | `desktop{open_url}`, `desktop{web_search}` | `Act`. Una URL > 256 caracteres → `Confirm` (§10.1) | `xdg-open`, solo `http`/`https` |
| 07.5 | `desktop{media_play, media_pause, media_next, media_prev, media_status}` | `Act` / `ReadOnly` | MPRIS con zbus. Se elige el reproductor `Playing`; si no hay ninguno, el último `Paused` |
| 07.9 | `desktop{open_app, close_app, list_apps}` | `Act` / `ReadOnly` | Abrir: `gtk-launch <id.desktop>`. Cerrar: `CloseAppRequested` a la isla (cierre ordenado) |
| 08.8 | `desktop{clipboard_read, clipboard_write}` | `ReadOnly` / `Act` | `wl-paste` / `wl-copy` |
| 08.12 | `desktop{screenshot}` | `ReadOnly` (la imagen va al proveedor) | Portal `org.freedesktop.portal.Screenshot` (sin modo interactivo). Se lee el PNG y se borra el temporal |
| 08.5 | `system{volume_up, volume_down, volume_set, mute, mic_mute, mic_unmute}` | `Act` | `wpctl` sobre `@DEFAULT_AUDIO_SINK@` / `@DEFAULT_AUDIO_SOURCE@` |
| 08.6 | `system{wifi_list, wifi_connect, wifi_on, wifi_off, bt_list, bt_connect, bt_disconnect}` | `ReadOnly` / `Act` | `nmcli` y `bluetoothctl` (nombre → MAC a partir de `devices`) |
| 08.7 | `system{lock, suspend}` | `Act` | `loginctl lock-session`, `systemctl suspend` |
| 08.7 | `system{poweroff, reboot, logout}` | `Confirm(Power)` | `systemctl poweroff` / `reboot`, `gnome-session-quit --logout --no-prompt` |
| 07.9 | `system{process_list, process_kill}` | `ReadOnly` / `Act` (los procesos protegidos se rechazan) | SIGTERM |
| — | `system{battery}` | `ReadOnly` | UPower |
| 07.8 | `claude_code{new, continue, resume, list_sessions, folder, session_id?}` | `Act` / `ReadOnly` | `gnome-terminal --working-directory=<dir> -- claude [--continue \| --resume <id>]` con argv fijo. `list_sessions` lee `~/.claude/projects/<dir codificada>/*.jsonl`: el primer mensaje del usuario y la fecha de las 10 últimas. "Proyecto Dayana" se resuelve buscando la carpeta bajo `~` hasta profundidad 4 |
| 07.12 / 04.4 | `notes{add, list, search, title, body, remind_at?}` | `Act` / `ReadOnly` | SQLite. Por voz no se borran notas (se borran desde la ventana) |
| 08.10 | `calendar{today, range}` | `ReadOnly` | Google Calendar REST v3 con el token ADC |
| 07.13 / 06.5 | *(no es herramienta)* | — | Solo `StartMeet`/`StopMeet` desde la isla. El modelo **no** puede iniciar una grabación |
| 08.1 / 08.2 / 08.4 | *(no son herramientas)* | — | Voz, `Cancel`, `SetMuted`, `SendText` |
| 08.9 / 08.11 / 08.13 | *(no son herramientas)* | — | Tubería de Meet (§8.3) y módulo de avisos: UPower (`OnBattery`, `Percentage` < 30 % una vez por descarga), `statvfs` de `/` y `/home` cada 10 min, `gh run list` / `glab ci list` de `watch_repos` cada 10 min (solo fallos nuevos), Calendar cada 15 min con temporizadores a −10 min, `notes.remind_at` |

---

## 8. Voz

### 8.1 Tubería y estados
```
pw-record (16 kHz, mono, f32, stdout) → hilo de audio: tramas de 32 ms → anillo de 10 s
  → Silero VAD (siempre) → si hay voz: WakeDetector.feed()
  → "Dayana" → cargar Whisper (hilo aparte, < 1 s desde el SSD) y segmentar desde el anillo
  → fin de frase (VAD: 0,8 s de silencio; frase de 0,4 a 30 s) → Whisper → texto
  → filtro: vacío o alucinación típica ("Gracias por ver…") → se descarta
  → "¿estás ahí?" → "Aquí estoy" en local; si no → agente
  → respuesta → frases → piper (proceso, stdin una línea por frase → raw 22 050 Hz) → pw-play
  → tras hablar: escucha de seguimiento de 8 s sin palabra de activación (RF-03.3)
  → silencio → soltar Whisper (Drop + malloc_trim) y matar piper → idle
```
```rust
pub trait WakeDetector: Send { fn feed(&mut self, frame: &[f32]) -> bool; fn reset(&mut self); }
```
- Solo se distribuye **una** implementación: la que gane P-20 con `examples/wake_bench.rs`.
- El trait existe porque la elección está pendiente y porque las pruebas usan un detector falso.
- Silero VAD corre con `ort`. *(Actualización del 2026-11-04: sherpa-onnx quedó descartado en F0-U02, porque no tiene modelo de palabras clave en español y descargaba binarios al compilar. Candidatos: rustpotter y, como plan B, openWakeWord. Ver REQUERIMIENTOS CC-01.6.)*

| Estado | Qué hay en memoria (además del base) | Presupuesto |
|---|---|---|
| `idle` | VAD + detector + anillo + `pw-record` | **≤ 100 MB** |
| `listening` / `thinking` | + Whisper | ≈ 0,35–0,6 GB |
| `speaking` | + piper + pw-play | ≈ 0,45–0,75 GB |
| `approval` | Whisper se mantiene para oír "sí/no" | igual que `listening` |
| `muted` / `paused_locked` | sin `pw-record` (sin micrófono) | < 100 MB |

### 8.2 Interrupción y eco
- **"Dayana" mientras piensa o habla:**
  1. Se cancela el turno al instante (§5.6).
  2. Se transcribe lo que sigue.
  3. Si es "para", "detente" o "cancela", no se hace nada más. Si no, es la nueva petición.
- **Durante `approval`, "Dayana" no cancela:** primero se transcribe ("sí", "no" o "para").
- **Mientras habla, Whisper no escucha el micrófono** (para no transcribir su propia voz). Solo sigue activo el detector.
- **Autoactivación:**
  - el *prompt* le pide no decir su nombre;
  - además, se ignora la activación si la frase que está sonando contiene "dayana".
- **Si el eco de los altavoces molesta,** se activa el módulo `echo-cancel` de PipeWire (es configuración, no código). Ver R-7.

### 8.3 Tubería de Meet
1. `StartMeet` busca en `pw-dump` el nodo `Stream/Output/Audio` cuyo `application.name` = `meet.app_name`. Si no lo encuentra, avisa y no empieza.
2. Lanza 2× `pw-record`: uno con `--target <nodo de Edge>` ("Otros") y otro con el micrófono por defecto ("Tú").
3. Cada canal pasa por VAD → segmentos de ≤ 30 s en `i16`, con la hora de inicio.
4. Una **cola ordenada por hora de inicio** con tope de memoria de 200 MB. Si se llena, aviso más la marca `[audio no transcrito por retraso]`: nunca se pierde en silencio.
5. Whisper usa el **mismo modelo compartido** (`Arc<WhisperContext>`, un `state` por uso).
6. Mientras hay conversación con Dayana, Meet espera: la conversación tiene prioridad de CPU.
7. Cada segmento añade una línea `[hh:mm:ss] Tú|Otros: texto` a `~/Documentos/Reuniones/AAAA-MM-DD_HHMM.md` con `fsync`. Así, si algo falla, el texto ya está guardado.
8. **El audio nunca toca el disco.**
9. **Fin** (`StopMeet`, o 60 s sin el nodo de Edge):
   1. se matan los `pw-record`;
   2. `status=finishing` con las partes pendientes;
   3. se vacía la cola y se suelta Whisper si no hay conversación;
   4. sesión `MeetSummary` **sin herramientas**: resumen + tareas → nota "Reunión AAAA-MM-DD HH:MM", con la ruta del archivo (RF-08.9).

   Si el resumen falla, la nota dice "resumen pendiente" y el usuario puede pedirlo por voz.

---

## 9. Datos

**Rutas:**

| Qué | Ruta |
|---|---|
| Configuración | `~/.config/dayana/config.toml` (644) |
| Secretos | `~/.config/dayana/secrets.toml` (**600**) |
| Base de datos | `~/.local/share/dayana/dayana.db` (WAL) |
| Modelos | `~/.local/share/dayana/models/{whisper,vad,wake,piper}/` |
| Binario de Piper | `~/.local/share/dayana/piper/` |
| Binarios | `~/.local/bin/{dayana,dayana-ui}` |
| Reuniones | `$(xdg-user-dir DOCUMENTS)/Reuniones/` |

No hay caché: nada la necesita.

**Secretos:**
- El demonio **se niega a cargar** el archivo si no es del usuario o tiene permisos de grupo u otros, y avisa en la isla.
- Tipo `ApiKey(String)` con `Debug` que imprime `***` y sin `Display`. Solo viaja en la cabecera `Authorization`.
- Nunca se registran los cuerpos HTTP en el log.

**Esquema SQLite** (`PRAGMA user_version` para migraciones):
```sql
sessions(id INTEGER PK, started_at TEXT, ended_at TEXT, channel TEXT CHECK(channel IN('voice','text','meet_summary')),
         system_prompt TEXT, tools_json TEXT, compacted_from INTEGER REFERENCES sessions(id))
turns(id INTEGER PK, session_id INTEGER NOT NULL REFERENCES sessions(id), seq INTEGER NOT NULL,
      role TEXT, parts_json TEXT, native_provider TEXT, native_model TEXT, native_json TEXT, created_at TEXT,
      UNIQUE(session_id, seq))
-- trigger turns_no_update / turns_no_delete: BEFORE UPDATE|DELETE ON turns → RAISE(ABORT,'solo añadir')
notes(id INTEGER PK, created_at, updated_at, title TEXT, body TEXT, remind_at TEXT, reminded INTEGER DEFAULT 0,
      source TEXT CHECK(source IN('voice','window','meet')))
actions(id INTEGER PK, ts TEXT, session_id INTEGER, tool TEXT, summary TEXT, detail_json TEXT, risk TEXT,
        approval TEXT CHECK(approval IN('no_requerida','aprobada','rechazada','caducada','cancelada')),
        approved_by TEXT, outcome TEXT CHECK(outcome IN('ok','error','cancelada','no_ejecutada','auth_cancelada')),
        exit_code INTEGER, duration_ms INTEGER)
```
- El demonio escribe todo, salvo las notas editadas en la ventana.
- La ventana abre la base de datos en **solo lectura**, excepto la tabla `notes`. Usa `busy_timeout = 2000`.

---

## 10. Seguridad

### 10.1 Modelo de amenazas (resumido)

| Amenaza | Defensa |
|---|---|
| **Inyección de instrucciones** en archivos leídos, portapapeles, capturas, issues de gh/glab, eventos de Calendar, sesiones de Claude o transcripciones | Defensa **estructural**: toda acción crítica necesita al humano. Lo que se aprueba lo construye el demonio **a partir de la acción** (comando exacto, diff, rutas, paquetes), no del texto del modelo; la explicación del modelo va aparte y con su etiqueta. El resumen de Meet no tiene herramientas. Los resultados de herramientas van marcados como datos |
| Exfiltración por acciones `Act` | Los comandos de red (`curl`, `wget`, `nc`, `ssh`) no están en la lista: piden aprobación. `open_url` solo admite http(s) y ≤ 256 caracteres sin preguntar. Las rutas protegidas se confirman antes de leerse |
| Aprobación falsa | §4 (emisor + id de un solo uso + tipo `Authorized`) |
| Voz ajena / vídeo | D-4, D-6 |
| Fallos de la extensión | La isla nunca ejecuta datos y escapa todo el texto (`markup_escape_text`) |

### 10.2 Flujo exacto de `sudo`
1. El modelo llama a `run_command("sudo apt-get install -y wl-clipboard", why)`.
2. El demonio lo parte con `shlex`. **Rechaza** (error al modelo) cualquier metacarácter de shell y cualquier opción de `sudo` (`-u`, `-s`, `-i`, `-E`…). Solo admite `sudo <programa> <args>`. Resuelve `<programa>` a una ruta absoluta del `PATH` del sistema.
3. Saca los datos deterministas: lista de paquetes de `apt`/`apt-get install|remove|purge`.
4. Crea `Pending{id, kind: Sudo}`. La isla muestra "Revisa la ventana de administrador", sin botón de aprobar. TTS: "Te abrí una ventana para revisarlo".
5. Lanza `dayana-ui --sudo <id>` como hijo y **guarda su PID**.
6. La ventana llama a `GetSudoRequest(id)` (verificado por PID) y muestra:
   - el comando literal (con la ruta absoluta);
   - los paquetes;
   - "Explicación de Dayana: …".
7. "Ejecutar" se activa a los 1,5 s. El foco por defecto está en "Cancelar".
8. Al pulsar: `Approve(id)` desde ese PID → `Approved(SudoWindow)` → `pkexec /usr/bin/apt-get install -y wl-clipboard` (stdin cerrado, 15 min). **El diálogo de contraseña es el de polkit en gnome-shell. La contraseña nunca pasa por Dayana ni por el modelo.**
9. Salida 126/127 de `pkexec` → `auth_cancelada`. Todo se registra. Cerrar la ventana = `Rejected`. 5 min = `Expired`, y la ventana se cierra al ver que cambia `Approval`.

### 10.3 Listas fijas (en código, con pruebas)

**Comandos de solo lectura:**
- `ls cat head tail wc grep rg find` (sin `-delete`, `-exec`, `-ok`, `-fprint*`)
- `df du free uptime uname whoami id ps lsblk lscpu date which file stat`
- `ip addr`, `systemctl [--user] status|list-units`, `journalctl` (sin `--vacuum*` ni `--rotate`)
- `dpkg -l`, `apt list|show|search`
- `git status|log|diff|show|branch`
- los subcomandos de lectura de `gh` / `glab`

Se admiten tuberías **solo** si cada tramo está en la lista. Cualquier `; & > < $( \`` → `UnverifiedCommand`.

**Rutas protegidas** (se comparan **por componentes** tras `canonicalize`; si el archivo no existe, se canonicaliza el padre):
- **Confirmar para leer:** `~/.ssh`, `~/.gnupg`, `~/.local/share/keyrings`, `~/.password-store`, cualquier `.env*`, `~/.config/gh`, `~/.config/glab-cli`, `~/.config/microsoft-edge`, `~/.netrc`, `~/.config/dayana`.
- **No se leen nunca:** `~/.config/dayana/secrets.toml` y `~/.config/gcloud`.
- `grep -r` / `rg` sobre un antepasado de una ruta protegida → `Confirm(ProtectedPath)`.

**Procesos que no se cierran:** `gnome-shell`, `gnome-session*`, `systemd`, `dbus*`, `pipewire*`, `wireplumber`, `Xwayland`, `polkit*`, `gdm*`, `dayana`.

---

## 11. Arranque y despliegue

**`~/.config/systemd/user/dayana.service`:**
```ini
[Unit]
Description=Dayana, agente de voz
PartOf=graphical-session.target
After=graphical-session.target pipewire.service wireplumber.service
[Service]
ExecStart=%h/.local/bin/dayana
Restart=on-failure
RestartSec=3
MemoryMax=2G
[Install]
WantedBy=graphical-session.target
```
`MemoryMax` es una red de seguridad frente a una cola de Meet desbocada. `dayana --check` valida la configuración, los permisos de los secretos y los modelos (lo usa `install.sh`).

**Extensión:**
- `gnome-extensions install --force` del zip y `gnome-extensions enable dayana@andresdvst.github.io`.
- **En Wayland hay que cerrar sesión y volver a entrar.** El instalador lo avisa.
- `metadata.json` con `shell-version: ["48"]` y sin `session-modes` (no corre en la pantalla de bloqueo).

**`install.sh`** (`set -Eeuo pipefail`; se niega a correr como root; comprueba Debian 13 y GNOME 48; se puede repetir):
1. **Preguntas:**
   - los 3 proveedores, su orden y sus modelos;
   - las claves (`read -rs`, escritas con `umask 077` / `install -m 600`; nunca en argumentos ni en el entorno);
   - Vertex (proyecto y región);
   - Calendar (ruta al JSON del cliente OAuth);
   - la voz de Piper (P-18);
   - el arranque automático.
2. **Muestra la lista exacta** y pide confirmación:
   - por `apt-get --no-install-recommends`: `build-essential pkg-config cmake clang libclang-dev libgtk-4-dev libadwaita-1-dev pipewire-bin wl-clipboard rustup gh glab` (`glab`: si no está en trixie, su `.deb` oficial con sha256);
   - `gcloud` solo si se eligió Vertex o Calendar.
3. `rustup` con la versión fijada en `rust-toolchain.toml` → `cargo build --release --locked` → `install -m 755` a `~/.local/bin`.
4. **Modelos y Piper:** por HTTPS con **sha256 fijado en el script**. Si ya existe y la suma coincide, no se descarga otra vez.
5. **Configuración:** si ya existe, se pregunta antes de sobrescribir. Google: `gcloud auth application-default login --client-id-file=… --scopes=cloud-platform,calendar.readonly` (ADR-11).
6. Unidad systemd + `daemon-reload` + `enable --now`. Archivo `.desktop` de la ventana. Extensión.
7. `dayana --check` y un resumen final.

**Actualizar:** `git pull && ./install.sh` (recompila y respeta la configuración).

**`--uninstall`:** para y deshabilita el servicio, quita los binarios, la unidad, el `.desktop` y la extensión. Pregunta si conservar la configuración, los datos, los modelos y las reuniones (por defecto, se conservan).

---

## 12. Estrategia de pruebas

| Qué se abstrae | Cómo |
|---|---|
| Proveedores | `trait Provider` + `FakeProvider` (secuencia de respuestas o errores). El clasificador de errores se prueba con *fixtures* de cuerpos y cabeceras reales anonimizados en `tests/fixtures/` |
| Comandos | `trait CommandRunner { fn run(&self, spec: CmdSpec, cancel) -> Future<CmdOutput> }`. El doble de prueba registra el argv. Todas las herramientas lo usan (también `gio`, `wpctl`, `pkexec`) |
| Reloj | **Sin trait**: `tokio::time::pause()/advance()` para enfriamientos, caducidades y recordatorios. Las fechas reales se pasan como parámetro `now` a funciones puras |
| Sistema de archivos | `tempfile::TempDir` como `home` en `PolicyEnv` (nunca `$HOME` real). Prueba de enlaces simbólicos hacia `.ssh` |
| D-Bus | La lógica es pura: `caller::classify(CallerInfo)`, `select_player(&[PlayerInfo])`, `battery_alerts(prev, new)`. El código de enlace con zbus no tiene pruebas automáticas (CLAUDE.md prohíbe el D-Bus real); se verifica a mano en G3 |
| Voz | `FakeWakeDetector`; VAD/segmentador y anillo con señales sintéticas. Whisper y Piper reales en pruebas `#[ignore]` que se ejecutan a mano |

**Obligatorias (CC-03.3):**
- `tests/security.rs` (en tabla): cada categoría de RF-05 → `Confirm`; lista de solo lectura; metacaracteres; rutas protegidas y enlaces simbólicos; `sudo` aprobado por voz o por la isla → `Denied`; id que no coincide; caducidad → rechazo.
- `tests/approval.rs`: máquina de estados y "gana el primero".
- `tests/router.rs`: orden, cada tipo de enfriamiento, `RequestTooLarge` sin enfriar, sin imágenes, todos caídos, máximo de intentos.
- `tests/history.rs`: el nativo se reenvía byte a byte al mismo proveedor y modelo; las herramientas ajenas se convierten a texto; la compactación crea una sesión nueva; los triggers bloquean UPDATE y DELETE.

**RAM (`scripts/measure-ram.sh`):**
- Suma el **RSS** (criterio conservador; también informa del PSS) de los PID de `/sys/fs/cgroup/…/dayana.service/cgroup.procs`.
- Mide en reposo tras 5 min, durante una conversación y 60 s después de terminar. Repite 10 conversaciones seguidas para detectar fugas.
- Aparte, mide el aumento del RSS de `gnome-shell` con la isla activada y sin ella.
- **G3 falla si el reposo supera 100 MB.**

---

## 13. ADRs (`docs/adr/`)

| # | Contexto · Decisión · Alternativas · Consecuencias |
|---|---|
| 01 | Wayland + CC-01 · demonio Rust + isla GJS + ventana GTK en **procesos aparte** · XWayland siempre encima (frágil, no es nativo) · 3 lenguajes y artefactos, pero el reposo sin GTK |
| 02 | IPC · **un objeto D-Bus de sesión basado en propiedades**, con el emisor verificado por PID y ejecutable · socket propio, varlink · la isla se resincroniza sola; la verificación depende de `/proc` (riesgo de reutilización de PID, aceptado) |
| 03 | Audio · **`pw-record` / `pw-play` como procesos hijos** · `cpal` (ALSA→PipeWire), `pipewire-rs` · sin FFI de audio y con el corte instantáneo matando `pw-play`; hay ~5 MB de proceso extra |
| 04 | Modelos · **Whisper en el proceso** (`whisper-rs`, Drop + `malloc_trim`); **Piper como proceso hijo** (binario de rhasspy fijado con sha256) · `piper-rs` (ort + espeak) · Piper libera la RAM al morir y no lleva FFI; depende de un binario archivado (si falla, `piper-rs` detrás de la misma API `Tts`) |
| 05 | **Sin streaming** · SSE en 2 formatos · el nativo es exacto; algo más de latencia, mitigada frase a frase |
| 06 | **Dos adaptadores** (compatible con OpenAI para 6 proveedores, incluidos AI Studio y Vertex; Anthropic nativo) y JSON crudo, sin `async-openai` · adaptador nativo de Gemini · menos código; hay que validar las firmas de Gemini por el endpoint OpenAI (R-3) |
| 07 | Respaldo a mitad de sesión · las **herramientas ajenas se escriben como texto** · firmas falsas de Gemini, desactivar *thinking* · una regla para todos; el modelo pierde algo de estructura |
| 08 | **Sesión = conversación**; compactar = sesión nueva con el resumen completo · sesión diaria continua · pocas tokens por petición (Groq); la memoria entre conversaciones está en las notas |
| 09 | Comandos · **lista de solo lectura; todo lo demás pide aprobación** · lista negra · seguro; más preguntas que con un clasificador "inteligente" |
| 10 | `sudo` · **ventana propia → `pkexec`** · `sudo -A` + askpass propio · la contraseña solo pasa por polkit; los comandos como root no se pueden cancelar |
| 11 | Google · **ADC de gcloud para Vertex y Calendar** (con el cliente OAuth propio del usuario) · flujo OAuth propio con servidor local · cero código OAuth; requiere `gcloud`. *Revisado el 2026-11-09: Vertex pasa a clave API (`x-goog-api-key`); ADC solo para Calendar (F5-U05), por decidir allí, porque la sesión caduca cada 48 h* |
| 12 | Aprobaciones · **tipo `Authorized` con constructor privado** · comprobación en tiempo de ejecución · el saltarse una aprobación se convierte en error de compilación |
| 13 | Datos · **SQLite de solo añadir con triggers; la ventana lee directamente** · todo por D-Bus · menos API; dos escritores en `notes` (WAL + `busy_timeout`) |
| 14 | Cerrar apps · **a través de la isla (`request_quit`)** · SIGTERM · deja guardar; sin la isla no se puede cerrar una app (error claro) |
| 15 | Detector · **trait `WakeDetector` con una sola implementación**, elegida en P-20 · elegirlo ahora · se mantiene el cambio barato sin distribuir varios motores |

---

## 14. Riesgos técnicos y validación temprana

| # | Riesgo | Cómo se valida (y cuándo) |
|---|---|---|
| R-1 | El detector no cabe en 100 MB o da falsas activaciones | `wake_bench` con la voz del usuario: RSS, CPU y falsas activaciones en 1 h de audio ambiente con un vídeo de fondo. **Antes de la fase 3** (puede hacerse en paralelo a la fase 1) |
| R-2 | Isla en GNOME 48: posición bajo el panel, pantalla completa, varios monitores, coste en reposo | Prototipo mínimo (píldora + proxy D-Bus + `disable()` limpio) en una sesión anidada de gnome-shell que ejecuta el usuario. **Al inicio de la fase 4** o antes |
| R-3 | Firmas de Gemini 3 por el endpoint OpenAI de AI Studio | Una llamada real **a mano** con herramientas: comprobar `extra_content` y reenviarlo sin cambios. **Unidad 1 de la fase 1**. Si falla, adaptador nativo de Gemini (+1 adaptador) |
| R-4 | `pw-record --target` no captura el stream de Edge | Prueba a mano con una llamada de Meet. **Antes de la fase 5** |
| R-5 | La RAM no vuelve a reposo tras soltar Whisper (fragmentación del asignador) | `measure-ram.sh` con 10 conversaciones. **Primera unidad de voz** |
| R-6 | Latencia o precisión de Whisper `small` en español en el i5 | Medir el factor de tiempo real. Si una frase de 5 s tarda > 3 s, pasar a `base` |
| R-7 | Eco: autoactivación al hablar y duplicados "Tú/Otros" en Meet sin auriculares | Prueba con altavoces; activar `echo-cancel` de PipeWire y recomendar auriculares |
| R-8 | El binario archivado de Piper en trixie y la voz femenina latinoamericana (P-18: `es_MX-claude-high` / `es_AR-daniela-high`) | Ejecutarlo a mano y escuchar las muestras |
| R-9 | Prompt + herramientas superan el presupuesto de Groq | Contar los tokens de la petición vacía (< 1 500). **Fase 1** |
| R-10 | El servicio systemd no ve `WAYLAND_DISPLAY` (para lanzar la ventana, gnome-terminal o `xdg-open`) | `systemctl --user show-environment`. **Fase 2** |
| R-11 | Portal de capturas: permiso sin modo interactivo y dónde guarda el archivo | Prueba a mano. **Fase 5** |
| R-12 | ADC de gcloud con el scope de Calendar exige un cliente OAuth propio; `glab` puede no estar en Debian 13 | Comprobarlo al escribir el instalador |
| R-13 | Codificación de carpetas en `~/.claude/projects/` | Inspeccionar la carpeta real. **Fase 2** |

---

## 15. Fuera de alcance (no se construye)

- Streaming de las respuestas del modelo.
- Claude a través de Vertex.
- Adaptador nativo de Gemini (salvo que R-3 falle).
- Más de un detector de activación en el binario.
- Separar a los participantes de Meet por nombre (solo "Tú" / "Otros").
- Guardar el audio de Meet o de las órdenes.
- Leer páginas web o hacer clic en el navegador (RF-07.4).
- Interrumpir hablando sin decir "Dayana" mientras ella habla.
- Avisos hablados (solo visuales).
- Preferencias de la extensión (`prefs.js`) y esquemas GSettings propios.
- Editar los *prompts* desde la configuración.
- Personalizar las listas de comandos, rutas o procesos protegidos.
- Persistir el enfriamiento de los proveedores entre reinicios.
- Retomar una conversación después de reiniciar el demonio.
- Borrar notas o historial por voz.
- Flujo OAuth propio y caché en disco.
- Reducir el tamaño de las capturas: `shortcut:` se envía el PNG tal cual; mejorar si un proveedor lo rechaza por tamaño.
- Traducciones a otros idiomas, temas claro u oscuro configurables y multiusuario.

---

## 16. Para el mockup visual

**Lenguaje visual común:**
- Negro puro (#000) fundido con la barra superior de GNOME, que también es negra: efecto "notch".
- Texto blanco al 90 %, secundario al 55 %.
- Color de estado:

| Estado | Color |
|---|---|
| Escuchar | verde #34C759 |
| Pensar | violeta #8E7CFF |
| Hablar | azul #4CC2FF |
| Aprobación | ámbar #FFB020 |
| Meet | rojo #FF453A |

- Esquinas de 18 px colapsada y 26 px expandida. Tipografía Cantarell (la del sistema).
- Animaciones "spring" (`ease` con `EASE_OUT_BACK`, unos 300 ms) **solo al cambiar de estado o mientras hay actividad**. En reposo, **nada se mueve** (sin consumo de CPU).

### Isla
Va colgada justo debajo del reloj, centrada en el monitor principal y fundida con la barra superior. Se oculta con apps a pantalla completa.

- **Colapsada:** píldora de unos 200×30 px.
- **Expandida:** panel de unos 440 px de ancho que crece hacia abajo.
- **Gestos:**
  - pasar el ratón por encima → expandir;
  - **pulsar → abre la ventana principal** (RF-06.3);
  - una aprobación o un aviso nuevo → se expande sola.

| Estado | Colapsada | Expandida |
|---|---|---|
| **Reposo** (espera "Dayana") | Punto verde fijo y tenue + "Dayana" + icono de micrófono | Botones **Meet** y **Silenciar**, último aviso, proveedor activo en pequeño |
| **Escuchando** | Ensancha y muestra 5 barras de onda verdes animadas + "Te escucho…" | Igual, y al terminar la frase muestra **lo que entendió** entre comillas |
| **Pensando** | Brillo violeta que recorre la píldora + texto entendido en una línea | Texto entendido completo + "Usando AI Studio" (o el respaldo: "Groq · AI Studio en pausa hasta 15:42") + botón **Detener** |
| **Hablando** | Barras azules al ritmo del audio | Texto entendido + botón **Detener** (= "para") |
| **Esperando aprobación** | Borde ámbar que pulsa + "Necesito tu permiso" | Tarjeta: icono por categoría (borrar, escribir, instalar, git, energía), **título** ("¿Mover 3 archivos a la papelera?"), **detalle** (rutas, diff resumido +12/−3 con enlace "ver en la ventana", paquetes, comando), barra de caducidad de 2 min, botones **Rechazar** (foco) / **Aprobar** y la pista "o di sí / no" |
| **Aprobación `sudo`** | Ámbar + icono de candado + "Revisa la ventana" | Comando en monoespaciado de una línea + "Abrí una ventana para que lo revises". **Sin botón de aprobar** |
| **Transcribiendo Meet** | Punto rojo que pulsa + "Transcribiendo · 12:34" (se puede combinar con otro estado: el punto rojo queda a la izquierda) | Duración, "Tú / Otros", aviso "Recuerda informar a los participantes", botón **Terminar** |
| **Terminando Meet** | Rojo fijo + "Procesando · 4 partes" | Barra de progreso + "El resumen irá a tus notas" |
| **Silenciada** | Icono de micrófono tachado en gris, píldora más estrecha + "Silenciada" | Botón **Activar escucha** destacado. Meet sigue disponible |
| **Pausada (pantalla bloqueada)** | No se ve (la extensión no corre en la pantalla de bloqueo) | — |
| **Desconectada** | Gris al 40 % + "Dayana no está activa" | "El servicio no responde; reintentando…". Sin botones de acción |
| **Avisos** | Insignia con el número a la derecha de la píldora | Lista (máx. 5) con icono (batería, cargador, disco, pipeline, reunión, recordatorio, proveedor) y **×** para descartar |

### Ventana de aprobación `sudo` (`dayana-ui --sudo`)
- Ventana libadwaita de unos 520×380 px, tema oscuro, centrada.
- Cabecera con un icono de escudo ámbar y el título **"Dayana quiere ejecutar un comando como administrador"**.
- Contenido:
  1. el bloque **Comando exacto**: monoespaciado, seleccionable, con la ruta absoluta;
  2. el bloque **Qué va a instalar / afectar**: lista de paquetes, si se pudo extraer;
  3. el bloque **Explicación de Dayana**: el texto del modelo, con la etiqueta de que lo escribió la IA;
  4. una nota: "Después, el sistema te pedirá tu contraseña. Dayana no la ve".
- Botones: **Cancelar** (por defecto, con el foco) y **Ejecutar** (estilo destructivo, desactivado durante 1,5 s).
- Pie: "Caduca en 4:59".

### Ventana principal (`dayana-ui`)
- `AdwApplicationWindow` oscura con `AdwNavigationSplitView`.
- Barra lateral: **Conversación · Historial · Notas · Registro · Ajustes**.
- Arriba a la izquierda, una minipíldora con el estado actual (el mismo color que la isla).

| Sección | Contenido |
|---|---|
| **Conversación** (+ **modo texto**) | Burbujas: usuario a la derecha y Dayana a la izquierda. Las herramientas son "chips" plegables ("Ejecutó `df -h` · ok"). Una aprobación pendiente sale como tarjeta ámbar con un diff completo coloreado. Abajo, entrada de texto con **Enviar** y **Detener**, y el botón **Nueva conversación** |
| **Historial** | Lista de sesiones por fecha con un icono de canal (voz, texto, resumen de Meet) y la primera frase. Las compactadas se enlazan con "continúa de…". Al abrir una, se ve en solo lectura |
| **Notas** | Lista + editor (título y cuerpo). Las de reuniones llevan la etiqueta "Reunión" y un enlace al `.md`. Los recordatorios llevan fecha y hora y un icono de campana. Se pueden crear, editar y borrar |
| **Registro de acciones** | Tabla: hora · herramienta · resumen · riesgo (etiqueta de color) · aprobación (no requerida / aprobada por voz, isla, ventana o `sudo` / rechazada / caducada / cancelada) · resultado · duración. Filtro por "solo críticas" |
| **Ajustes** | **Proveedores:** 3 filas ordenables (arrastrar) con un desplegable de proveedor (los 7), campo de modelo, interruptor de "acepta imágenes", estado en vivo (ok / enfriando hasta / clave inválida) y el campo de clave como `PasswordEntry` (muestra "configurada ✓" y **nunca** la clave). **Voz:** modelo de Whisper, voz de Piper, sensibilidad de activación. **Meet:** nombre de la app. **Avisos:** % de disco, % de batería, repos vigilados. **Calendar:** conectado o no. **Guardar** → escribe los archivos y llama a `ReloadConfig` |

---

Lo que no comprobé: no consulté documentación externa en esta sesión. Los formatos exactos de Anthropic y Gemini, el comportamiento de `pw-record --target`, la codificación de `~/.claude/projects` y la disponibilidad de `glab` en trixie están marcados como riesgos (R-3, R-4, R-12, R-13) y hay que validarlos antes de encargar esas unidades. Las cifras de RAM son estimaciones hasta medirlas con `measure-ram.sh`.

Riesgo principal para el usuario: D-1 y D-2 hacen que Dayana pregunte **más** de lo que dice RF-05 (cualquier comando fuera de la lista y cualquier escritura en un archivo). Conviene que el usuario lo confirme en G0.
