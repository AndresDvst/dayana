# Plan de implementación · FASE 5: Meet, Calendar y avisos

> **Estado:** **G0 aprobado por el usuario el 2026-11-14.** Se aceptan O-2 a O-15. **O-1:** sin efecto: `_` ya era válido en `is_key_char` (comprobado en la G2 de F4-U08a). **O-10 = sí:** el aviso «La voz no arrancó» se omite cuando lo único que falta es el detector.

> **Destino:** `docs/planes/fase-5.md`.
>
> **Base:**
> - `docs/arquitectura.md`, «Fase 5: diseño (2026-11-14)», F5.1–F5.14, ADR-32 a ADR-36 y R-45 a R-54, con las respuestas del usuario: **P-27 = Workspace** (OAuth «Interno»), **P-28 = los avisos solo se ven** si hay conversación o Meet, **P-29 = mirar la pantalla sin preguntar** y **P-30 = sin resumen automático** (F5-U09 eliminada);
> - `docs/arquitectura.md`, «Fase 4: diseño»: contrato D-Bus, `config::render`, `write_atomic`, `fake_daemon` y las clases `Island` / `Window` / `Terminal` de F4-U09;
> - `REQUERIMIENTOS.md`: RF-07.13, RF-06.5, RF-08.9–08.13, RF-02.1b, RF-02.1c, CC-07.3, CC-07.4 y CC-01;
> - CLAUDE.md §4, §6.1, §7 (puertas aligeradas del 2026-11-14) y §9.
>
> **Este plan sigue F5.11 con tres cambios:** U09 eliminada (P-30); U08 partida en **U08a** (la sesión de Meet, sin D-Bus) y **U08b** (D-Bus y cableado); y U08a se adelanta en el carril del núcleo (§0.1). Lo que el plan concreta sin cambiar el diseño va en §0.2. Las dudas sobre el diseño van fuera de este archivo, en las «Observaciones al diseño» del informe del planner (O-n).
>
> **Modo ponytail:** el cambio más pequeño que cumple cada RF. Lo descartado va en una línea por unidad.

---

## 0. Antes de empezar

### 0.1 De dónde sale el corte

| F5.11 | Este plan | Motivo |
|---|---|---|
| U07, U05a | igual, en `.worktrees/F5-nucleo` | Archivos nuevos, más `segment.rs`, `vad.rs` y `secrets.rs` |
| U01, U02, U03, U03b, U04, U05b, U06 | igual | — |
| U08 | **U08a** (la sesión: archivo, cola, prioridad, vigilancia, fin y nota) + **U08b** (`StartMeet` / `StopMeet` / `Meet`, `main.rs` y `ReloadConfig`) | Juntas pasaban de ~900 líneas. U08a solo toca `meet/` y se prueba entera con dobles; la parte de quién llama (CC-03.3) queda sola en U08b |
| U09 | **eliminada (P-30)** | Sin `meet/summary.rs`, sin `prompts/meet_summary.md` y sin sesión `MeetSummary` |
| U10 | igual, sin «Procesando · resumen» | P-30 |

**Orden:**
- **Carril del núcleo** (`.worktrees/F5-nucleo`, rama `f5-nucleo`), antes del corte: U07 → U08a → U05a.
- **Corte:** F4-U11 fusionada en `main`, que cierra la cola en serie de F4 (`dbus.rs`, `caller.rs` y `main.rs`). `code-explorer` revisa C12.
- **En `main`, en serie:** U01 → U03 → U03b → U04 → U05b → U06.
- **`.worktrees/F5-meet`**, cuando U01 esté fusionada: U08b.
- **`.worktrees/F5-isla`** (GJS): U02 (tras U01) → U10 (tras U08b).

**Lo hace el orquestador:**
- en el tablero: partir U03 (U03 / U03b), U05 (U05a / U05b) y U08 (U08a / U08b); marcar U09 como «eliminada (P-30)»; en U05, cambiar «Cliente OAuth + `gcloud`» por «Cliente OAuth Interno»;
- en `REQUERIMIENTOS.md` (en el G0): RF-08.9 pasa a «a petición», CC-07.4 queda resuelto con P-28, y versión e historial;
- en `arquitectura.md`: corregir §15 (lo pide F5) y F5.12.2 («tipo Interno»);
- que `plan-general.md` (FASE 5) apunte a este archivo.

### 0.2 Decisiones de este plan

1. **`pw_record_target` va en `meet/capture.rs`**, construido sobre `voice::capture::pw_record_system()`: los argumentos nuevos se insertan antes del `-` final. **No se toca `voice/capture.rs`**, que F3-U07b está cambiando ahora (O-2).
2. **`CmdMode::CaptureUpTo(usize)`**, una variante nueva en `exec.rs`. `RealRunner` solo guarda 8 KB por canal (`exec.rs:51`, `CAP`), pero `pw-dump` necesita 4 MiB y `gh` / `glab`, 64 KiB. `Capture` sigue con 8 KB. La añade U07 y la reutiliza U04. Así `pw-dump` y `gh` se benefician del plazo, el grupo de procesos, la cancelación y el *reaper* que ya existen, y se prueban con `FakeRunner` (O-3).
3. **Las pruebas con HTTP de Calendar y del *login* van dentro del crate** (`#[cfg(test)] mod tests` de `calendar.rs` y de `calendar_login.rs`), porque `providers::test_server` es `#[cfg(test)] pub(crate)` (`providers/mod.rs:10`). Lo puro va en `tests/calendar.rs` (O-4).
4. **Las pruebas de cableado D-Bus de F5** van en un archivo nuevo, `crates/dayana/src/dbus_f5_tests.rs`, declarado con `#[cfg(test)] mod` desde `dbus.rs`, igual que `dbus_f4_tests.rs`. Las de quién llama van en `tests/security_callers.rs` (de F4) y en la tabla `expected` de `caller.rs`. **`tests/security.rs` no se toca.**
5. **«Reposo» para Meet es el estado combinado** (`daemon::combined(turn, voice)` ∈ `Idle`, `Muted`, `PausedLocked`, y `Deaf` / `voice_off` desde F4-U11), no `VoiceState` solo. Motivo: `voice_state(Phase::Thinking) = VoiceState::Idle` (`voice/mod.rs:83`), así que durante el «pensando» de una conversación por voz Meet podría cargar su Whisper local con el de la voz todavía vivo. Consecuencia aceptada: Meet espera también durante los turnos de texto, que duran segundos (O-5).
6. **Avisos hablados:** el `Sender` (capacidad 4, `try_send`) lo guarda `AlertStore` y el `Receiver` pasa a ser un campo de `voice::Controller`. Así `VoiceLink`, que se comparte con un `Arc`, no tiene que guardar un `Receiver` tras un candado. «Hay Meet» llega al controlador como `watch::Receiver<bool>`, con el mismo patrón que `_lock` en `main.rs:205` (O-6).
7. **Recordatorios en una sola función:** `Db::take_due_reminders(now_utc) -> Vec<(i64, String)>` marca `reminded = 1` y devuelve las filas en la misma transacción `IMMEDIATE`. Si el `commit` falla, no hay aviso, y el tic siguiente lo vuelve a intentar.
8. **El portal de captura va detrás de un *trait* de un método** (`ScreenshotPortal::screenshot(&self) -> Result<String /*URI*/>`): la implementación real usa zbus sobre la conexión de sesión que ya existe, y las pruebas usan un doble. Recibir la señal `Response` sobre el par de sockets exigiría `AddMatch`, que necesita un bus (es lo mismo que pasa con `sender_gone` en `dbus.rs:340`). El zbus real se comprueba en la G3 (R-11) (O-7).
9. **`Executor` gana `with_calendar(Arc<Calendar>)` y `with_alerts(Arc<AlertStore>)`**, constructores como `with_session_bus`. `ToolCtx` no cambia, así que no se rompen las pruebas que lo construyen.
10. **`save_config` (F4-U08a) conserva el `[alerts]` del archivo actual.** Ajustes no edita `watch_repos`; sin esto, guardar desde Ajustes lo borraría (O-8). Lo hace U04. *(2026-11-15, decisión del usuario: **Ajustes sí edita `watch_repos`**, en la unidad nueva F5-U11; ver REQUERIMIENTOS v0.22.)*
11. **`GoogleCreds` va todo o nada:** `Secrets::google()` da `Some` solo con las tres claves `gcal_*`. Con una o dos: `warn!` al cargar y Calendar «no conectado».
12. **PKCE:** `base64` (ya es dependencia del demonio, motor `URL_SAFE_NO_PAD`) + `dayana_voice::vad::sha256(&[u8]) -> [u8; 32]`, una función `pub` nueva sobre la que se apoya `sha256_hex`.
13. **Arranque degradado, las dos cargas por separado:** si falla `Config::load` → enrutador vacío (`Router::new(vec![])`) y `VoiceConfig::default()`. Si falla `Secrets::load` → `Secrets::default()`. Cada fallo deja su propio aviso. Si `secrets.toml` sí carga, el filtro del registro sigue conociendo las claves. La justificación por escrito (CC-03, «valores por defecto que oculten un fallo») va en el código y apunta a ADR-36.
14. **`--calendar-login <ruta>`** entra en `parse_daemon_args` (F4-U10) y es excluyente con `--muted`.
15. **SIGTERM durante Meet:** marca `[Dayana se cerró: N partes sin transcribir]` **y** la nota con la ruta, porque solo es una inserción local (P-30). Sin vaciar la cola.
16. **La carpeta de reuniones** se crea con `daemon::ensure_private_dir` (`daemon.rs:521`), que ya crea en 0700, rechaza los enlaces y comprueba el uid. Los archivos, con `create_new` y 0600.

### 0.3 Reglas comunes de los encargos

**G1 Rust** (CLAUDE.md §7, puertas aligeradas):
```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace            # una vez por unidad; ×3 al fusionar un worktree y al cerrar la fase
cargo deny check
grep -rn "allow(unsafe_code)" crates   # solo las excepciones de ADR-22 y los set_var de las pruebas
```
- **U07 y U05a tocan `dayana-voice`** (`segment.rs` y `vad.rs`): también `cargo test -p dayana-voice --features bench`.
- Mientras dura una unidad: `cargo test -p <crate>`. La G1 completa, antes del commit.
- **`cargo tree`:** `dayana-ui` sigue sin `reqwest`, `whisper-rs`, `ort` ni `dayana-voice`.

**G1 isla:** la de F4 §0.3 (`gjs -m …/tests/model.test.js`, `tests/a11y.test.js` y las `grep` de `_sync(`, `spawn`, *markup*, *monkey-patching* y `model.js` puro).

**Comprobaciones fijas de F5** (en la G1 de la unidad que toque cada zona):
```
# Ningún archivo de audio: en meet/ solo hay un sitio que crea archivos (el .md).
grep -rnE 'create_new|File::create|OpenOptions::new' crates/dayana/src/meet      # exactamente 1 línea
# Ninguna herramienta llega a Meet.
grep -rniE 'start_?meet|stop_?meet' crates/dayana/src/{tools,exec.rs,agent,policy}   # vacío
# Secretos: solo en cabeceras de autenticación, el cuerpo del token y secrets::render.
git diff main -- crates | grep -n 'expose()'
```

**Pruebas:**
- **Rust:**
  - sin red, sin D-Bus real, sin `sudo`, con una BD temporal y con `HOME` / `XDG_RUNTIME_DIR` en un `TempDir`;
  - `tokio::time::pause` para los tics de 60 s, los 15 s de Meet, los 60 s sin nodo y la caducidad del *token*;
  - los cambios de `TZ` (`set_var`, con su `allow` de ADR-22) van en **un solo** `#[test]` dentro de un binario de pruebas propio (`dayana-common/tests/localtime.rs`), para que no choquen con otras pruebas en paralelo.
- **JS:** como en F4. `model.js` sigue siendo puro.

**Texto de fuera** (título de nota o de evento, *workflow*, repositorio, rama, salida de `pw-dump`):
- en los avisos, pasa por `dayana_common::is_unsafe_char` y `cut_chars`: 80 caracteres para el trozo de fuera y 200 en total;
- **nunca entra en una conversación ni en un *prompt*.** Lo único de fuera que llega al modelo son los eventos de `calendar` y la captura, como resultados de herramienta que contaminan;
- en la isla, siempre `St.Label.text`.

**Secretos:**
- `gcal_*` y el *access token* nunca van en `tracing`, `Debug`, `Display` de errores, D-Bus, avisos ni la salida de una herramienta;
- el *access token* se guarda como `ApiKey` (su `Debug` es `***`); de los errores de Google solo se toma el campo `error`;
- SF y SEC lo comprueban con la `grep` de `expose()`.

**Tamaño:**
- Un archivo de producción nuevo de más de ~600 líneas es un MEDIO de R. `alerts.rs` y `meet/` son los candidatos.
- `dbus.rs`, `daemon.rs` y `main.rs` solo crecen lo imprescindible.

**Atajos:** cada `shortcut:` lleva un disparador observable. Si el disparador es una unidad de F5, se cierra o se reescribe en esa unidad.

**Revisores de la G2:**
- R = `rust-reviewer`, GS = `gnome-shell-reviewer`, SEC = `security-reviewer`, SF = `silent-failure-hunter`, PT = `pr-test-analyzer`, TD = `type-design-analyzer` y DB = `database-reviewer` (**SQLite, no PostgreSQL**).
- Riesgo bajo o medio: R, SF y PT, más SEC si hay disparador.
- Riesgo alto o RF-05: la G2 completa.

**RAM (CC-01):**
- RSS del demonio en reposo en la VPS tras U01, U03 y U05b: el cierre de F4 ± 3 MB.
- Lo de Meet y el pico de `gh` se miden aparte (F5.9).

### 0.4 Datos que hay que confirmar antes de cada encargo

Vienen de «Datos que el `architect` no pudo comprobar» (F5.14) y de la lectura del código. El orquestador los confirma con documentación, `code-explorer`, una orden de solo lectura o la sesión R-4, y los pasa en el encargo.

| # | Unidad | Dato | Si no se cumple |
|---|---|---|---|
| C1 | U07 (R-4) | En PipeWire 1.4: la sintaxis de `pw-record --target=<serial>` y `-P '{ node.dont-reconnect = true }'`; el `application.name` real de Edge; cuántos nodos tiene una llamada; si Edge cierra su *stream* en los silencios; qué pasa al colgar | El encargo puede salir con un *fixture* sintético, pero **C1 bloquea la G2 y el commit**. Si `--target` no acepta el serial o no existe `dont-reconnect`, va al `architect` (R-47) |
| C2 | U07 (R-4) | El tamaño y el tiempo reales de `pw-dump` durante una llamada (tope de 4 MiB y 5 s) | Subir la constante, nunca quitar el tope |

**Resultado de R-4 (2026-11-15, en el PC del usuario: GNOME 48.7 y PipeWire 1.4, con una llamada real de Meet en Edge):**
- **C2 ✅:** `pw-dump` tarda **0,06 s** y ocupa **206 KB**, 88 objetos. El tope de 4 MiB y 5 s sobra de largo.
- **C1 ✅:**
  - `application.name` es exactamente **`Microsoft Edge`**, así que `EDGE_APP` está bien. Los nodos del micrófono se llaman `Microsoft Edge input` y son `Stream/Input/Audio`, así que el filtro no los toma.
  - Durante la llamada hay **un solo** `Stream/Output/Audio` de Edge, y `object.serial` es un **número** (7883).
  - `pw-record --raw --rate 16000 --channels 1 --format f32 --target=<serial> -P '{ node.dont-reconnect = true }' -`, con el entorno cerrado, **se acepta** y se enlaza directamente a `Microsoft Edge:output_FL/FR`. Captura el audio de la llamada: 9,9 s con sonido en el 100 % de los trozos y rms 0,145.
  - **Sin `HOME`** graba igual, así que se puede cerrar el `shortcut:` de `voice/capture.rs` (`pw_record`): quitar `HOME` del entorno de `pw-record`.
  - **Con poco sonido** (rms 0,05), el nodo sigue `running` y `pw-record` no se corta.
  - **Al colgar**, el nodo pasa a `idle` y desaparece en unos 5-8 s. Edge puede crear otros nodos con **serial nuevo**, y en unos segundos no queda ninguno.
  - **`pw-record` con `dont-reconnect` NO termina cuando desaparece su nodo:** se queda vivo, sin datos y sin EOF, hasta que lo matan. Consecuencia para U07 y U08a: **el EOF no sirve para saber que «Otros» murió**. Lo detecta la vigilancia con `pw-dump` (cambio de serial, o 60 s sin nodo → `NoEdge`), y parar el canal tiene que **matar** el `pw-record`, no esperar su EOF.
  - **Límite conocido:** Edge mezcla todas sus pestañas en ese único nodo, así que «Otros» también recoge, por ejemplo, un YouTube en otra pestaña. Y mientras otra pestaña suene, `NoEdge` no salta al colgar. Para eso está el botón de parar de la isla (U08b).
- **Pendiente para la G3 de U08b:** el RSS con dos VAD, y el canal «Tú» (micrófono) durante una llamada.
- **Decisiones del orquestador en la G2 de U07 (2026-11-15):**
  - **U07 y U08a entran juntas en `main`**, con una sola fusión. Los arreglos de la G2 de U07 se hacen en la rama de U08a, donde está la versión final de `meet/capture.rs`.
  - `ChannelThread::stop` devuelve `Option`, con `error!` si hubo pánico, en vez de relanzarlo. Tras 50 fallos seguidos del VAD, el hilo termina y U08a lo marca como canal caído.
  - **Límite conocido (SEC):** un nodo falso «Microsoft Edge» de otro proceso del usuario ganaría la selección, porque se elige el serial más alto. Solo podría meter texto en «Otros», y para eso ya ejecuta código como el usuario. Además, Edge mezcla todas sus pestañas en un solo nodo (R-4).
  - **G3 de U08b en el PC:** comprobar si `pw-dump` funciona **sin `HOME`**. Si funciona, se quita del entorno, como ya se hizo con `pw-record`.
| C3 | U05a | Si reqwest 0.13.5 trae las features `form` / `query`. Se mira en el registro local de cargo | `Url::query_pairs_mut` (F5.3), sin feature nueva |
| C4 | U05a | Que `calendar.events.readonly` basta para `events.list` de `primary` | Va al `architect`; nunca `calendar.readonly` sin decidirlo |
| C5 | U05a | **Si `client_secret` y el *refresh token* de Google pueden llevar `_`.** `is_key_char` (`secrets.rs:149`) no lo acepta, y `Secrets::load` daría `BadKeyValue` | Añadir `_` a `is_key_char` (afecta a `is_valid_key` de F4-U08a; `_` no lo escapan ni `Debug` ni JSON, así que el filtro del registro sigue encontrando la clave). SEC lo revisa (O-1) |
| C6 | U05a | Que el control de sesión de Google Cloud de Workspace (R-46) solo afecta a los *scopes* de Cloud Platform. Con P-27 = «Interno», la regla de los 7 días de «Testing» ya no aplica | Se escala al usuario: puede que la administración de Workspace tenga que excluir la app |
| C7 | U05a | Que el SQLite empaquetado (la versión de `libsqlite3-sys` de rusqlite 0.41) trae `unixepoch()` (≥ 3.38) con sufijo de zona (`…-05:00`). El modificador `'utc'` ya se usa en `db.rs:463` | `strftime('%s', …)` |
| C8 | U03 | Que zbus 6 con `tokio` no lanza hilos al conectar al bus del sistema (`ls /proc/<pid>/task \| wc -l` antes y después), y los nombres `OnBattery`, `Percentage` e `IsPresent` de UPower en trixie (`busctl introspect` en el PC) | Si lanza hilos, va al `architect` (CC-01). Si cambian los nombres, se ajustan |
| C9 | U04 | En la VPS, los campos de `gh run list --json` (`gh run list --help`). En `glab` 1.53: las opciones `--output=json` / `--per-page` de `glab ci list` y sus campos (id, `status`, `ref`, nombre) | Se ajustan las estructuras de serde. Si `glab` no da un nombre, el aviso de GitLab dice «pipeline #<id>» |
| C10 | U06 (R-11) | El permiso no interactivo del portal en GNOME 48 para un servicio sin *sandbox*, y dónde guarda el PNG. `IMAGE_MIMES` incluye `image/png`: **confirmado** (`agent/mod.rs:68`) | Plan B de R-11: `interactive: true`, que pide confirmación cada vez |
| C11 | U06 | Lo mira `code-explorer`: que `Session::push` admite un turno `User` después de los `Tool` del mismo paso y que los dos adaptadores lo convierten; y si el enrutador tiene ya una consulta pública «algún proveedor activo acepta imágenes» (`router.rs:315-323`) | Una función `pub` mínima en `router.rs`, o se ajusta el orden de los turnos |
| C12 | U01, U03b, U04, U05b, U06, U08b | Tras el corte, `code-explorer` revisa la forma real de: `Service::new` y su estructura (F4-U04), `check_caller` / `CallerClass::Terminal` (F4-U09), `parse_daemon_args`, `Ended::Reload` y la condición de `ReloadConfig` (F4-U10), `State::Deaf` / `voice_off` (F4-U11), `config::render` / `save_config` y `secrets::render` / `save_key` / `fsutil::write_atomic` (F4-U08a), `dbus_f4_tests.rs` / `crate::test_pipe`, y el bucle del controlador de voz con los nombres de sus `Command` (F3-U07b) | El encargo se ajusta al código fusionado |
| C13 | U08a | Lo mira `code-explorer`: el filtro que usa la voz con lo transcrito (`voice::text::clean` y el umbral de `no_speech` de `Heard`), y si dos `Vad::load` a la vez (ORT) funcionan y cuánta RAM dejan | Se reutiliza lo que use la voz. Si dos sesiones de ORT no conviven, un VAD compartido tras un `Mutex` (va al `architect`) |
| C14 | U05a | `config::read_small_file` es `pub(crate)` (`config.rs:308`) | Se hace `pub` para leer el JSON del cliente (< 64 KiB, archivo normal) sin copiarla |

---

## 1. Unidades

#### F5-U07 · Núcleo de Meet sin cablear: `edge_serial`, `pw_record_target`, hilos de canal, cola y modo «cortar» (R-4, R-47) — M · riesgo alto (privacidad)
- **Carril del núcleo** (`.worktrees/F5-nucleo`).
- **Objetivo:**
  - **`crates/dayana/src/meet/mod.rs`:**
    - `pub mod capture; pub mod queue;`;
    - `Channel { Me, Others }`, que se escribe «Tú» / «Otros»;
    - `Segment { channel, offset: Duration, audio: Vec<f32> }`. Su `Debug` solo da la longitud;
    - **las líneas, puras:**
      - `line(offset, channel, text)` → `[hh:mm:ss] Tú: texto` (las horas pueden pasar de 99);
      - `dropped_line(offset)` → `[hh:mm:ss] [audio no transcrito por retraso]`;
      - `closed_line(n)` → `[Dayana se cerró: N partes sin transcribir]`.
  - **`meet/capture.rs`:**
    - `const EDGE_APP: &str = "Microsoft Edge"` (C1);
    - **`edge_serial(json: &[u8]) -> Result<Option<u64>, DumpError>`,** pura:
      - de los objetos `PipeWire:Interface:Node` con `info.props["media.class"] == "Stream/Output/Audio"` y `application.name == EDGE_APP`, devuelve el `object.serial` más alto;
      - si hay varios, un `info!` con cuántos;
      - un JSON inválido es un error que no cita el contenido;
    - **`pw_dump_spec() -> io::Result<CmdSpec>`:**
      - `pw-dump` buscado solo en `SYSTEM_PATH`;
      - `CmdEnv::Clean` con `XDG_RUNTIME_DIR` y `HOME`;
      - plazo de 5 s y `CmdMode::CaptureUpTo(4 MiB)`;
    - **`pw_record_target(serial: u64) -> io::Result<RecordCommand>`:** `pw_record_system()`, y antes del `-` final, `--target=<serial>`, `-P` y `{ node.dont-reconnect = true }` (§0.2, punto 1);
    - **`ChannelThread::spawn(channel, source: Box<dyn Source>, vad: Box<dyn SpeechDetector>, base: Duration, tx: tokio::sync::mpsc::Sender<Segment>)`:**
      - un `std::thread` que **solo vive durante Meet**;
      - `FrameReader` → VAD → `Segmenter::cutting()` (empieza con `begin(&Ring::new())`);
      - `poll` de 100 ms, como el hilo de F3, y una bandera de parada;
      - el desfase es `base + (tramas vistas × 512 − muestras del segmento) / 16 000`, así que no depende de `SpeechStart`;
      - envía con `blocking_send` (capacidad 64; el consumidor de U08a vacía el canal sin parar);
      - termina al llegar al EOF (cuando `pw-record` muere) o al pararlo;
      - `stop(self) -> Box<dyn SpeechDetector>` devuelve el VAD para reutilizarlo, como `AudioThread::stop`.
  - **`meet/queue.rs`:**
    - `MeetQueue`: un `BinaryHeap` ordenado por `(offset, seq)`;
    - `CAP_BYTES = 200 MiB`, contados como muestras × 4;
    - `push(seg) -> Result<(), Dropped { offset }>`, `pop()`, `pending()` y `bytes()`.
  - **`dayana-voice/src/segment.rs`:**
    - `Segmenter::cutting()`: al pasar de `MAX_PHRASE_FRAMES`, emite `Phrase` con lo que lleva y sigue con una frase nueva desde la trama siguiente, **sin `Discarded`**;
    - `Segmenter::new()` no cambia. La comprobación `RING + MAX + SILENCE ≤ MAX_SAMPLES` sigue valiendo.
  - **`exec.rs`:** `CmdMode::CaptureUpTo(usize)` (§0.2, punto 2). `Capture` sigue con `CAP`.
  - **`lib.rs`:** `pub mod meet;`.
- **Requisitos:** RF-07.13 (solo texto; el audio, en memoria), RF-02.1c, CC-01 (sin hilos en reposo), R-4 y R-47.
- **Archivos:**
  - `crates/dayana/src/{meet/mod.rs, meet/capture.rs, meet/queue.rs, lib.rs, exec.rs}`;
  - `crates/dayana-voice/src/segment.rs`;
  - `crates/dayana/tests/meet.rs`;
  - `crates/dayana/tests/fixtures/pw_dump_{none,one,two,other_app}.json`, recortados y sin datos personales.
- **NO TOCAR:** `voice/capture.rs`, `dbus.rs`, `main.rs`, `daemon.rs`, `policy/*` y `tests/security.rs`.
- **Depende de:** el G0 y un hueco de compilación (§3). **Antes del encargo:** C1 y C2; si R-4 aún no está, con *fixture* sintético y C1 bloqueando la G2.
- **Dependencias nuevas:** ninguna (`serde_json` ya está).
- **Pruebas primero** (fallan porque `meet` y `Segmenter::cutting` no existen):
  - **`edge_serial`:** 0 nodos → `None`; 1 → su serial; 2 → el más alto; un nodo de Firefox → `None`; un `Stream/Input/Audio` de Edge → `None`; JSON roto → error sin el texto;
  - **`pw_record_target(7)`:**
    - el argv exacto, con `--target=7`, `-P` y `{ node.dont-reconnect = true }` antes de `-`;
    - el entorno, solo `XDG_RUNTIME_DIR` y `HOME`;
    - el programa, de `SYSTEM_PATH`;
  - **`pw_dump_spec`:** el argv, el entorno, 5 s y `CaptureUpTo(4 MiB)`;
  - **`CaptureUpTo`** con `RealRunner` y un `head -c` de 100 KB: llegan los 100 KB, y con un tope de 10 KB, 10 KB y `discarded_bytes` > 0;
  - **`Segmenter::cutting`, en tabla:**
    - con voz continua de `MAX + 50` tramas → un `Phrase` justo al pasar de MAX, sin `Discarded`, y otro al llegar el silencio;
    - cada `Phrase` cabe en `MAX_SAMPLES`;
    - `Segmenter::new()` sigue descartando: sus pruebas de antes pasan sin tocarlas;
  - **`ChannelThread`,** con una fuente falsa (tramas f32 en un `Cursor`) y un VAD guionizado:
    - los segmentos salen con el canal y el desfase correctos, también con `base` ≠ 0;
    - el hilo acaba en el EOF;
    - `stop` devuelve el VAD;
    - `format!("{seg:?}")` no contiene muestras;
  - **`MeetQueue`:**
    - saca por desfase aunque se meta desordenado, y a igual desfase, por orden de llegada;
    - pasar de 200 MiB → `Dropped` con su desfase, y `pending` no cuenta lo tirado;
  - **las líneas:** `0 s`, `59 s`, `3 h 2 min 5 s` y `100 h`; «Tú» y «Otros».
- **Aceptación:**
  - `cargo test -p dayana --test meet` y `cargo test -p dayana-voice`;
  - la G1 Rust con el banco;
  - la `grep` de `create_new` en `meet/` sale **vacía** (aún no hay `.md`).
- **G2:** R, SEC (disparador: ejecución de comandos), SF, PT y TD.
- **G3:**
  - **VPS:** las pruebas.
  - **PC:** una prueba `#[ignore]` (`DAYANA_TEST_EDGE=1`) que lanza `pw-record --target` durante una llamada real y cuenta tramas. Se hace en la sesión R-4 o en la de U08b.
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** un hilo con `poll` para los dos canales; pasar las muestras a `i16`; tocar `voice/capture.rs`.
- **Decisiones del orquestador tras el RED (2026-11-15):**
  - Se adelanta sin R-4, con fixtures sintéticos de `pw-dump`. **C1 sigue bloqueando la G2 y el commit.**
  - `voice/capture.rs`: solo se sube a `pub(crate)` `FrameReader`, `next_frame` y `Next`, para reutilizarlos. No cambia nada más, porque F3 ya está cerrada.
  - Variantes puras para probar el argv sin PipeWire en la VPS: `pw_dump_spec_in` y `pw_record_target_with`.
  - `CmdMode::CaptureUpTo` ya existe (U04). U07 lo reutiliza.

#### F5-U08a · La sesión de Meet sin D-Bus: el `.md`, la prioridad de la conversación, la vigilancia, el fin y la nota (RF-07.13, D-10, D-21, D-22) — M/L · riesgo alto (privacidad)
- **Carril del núcleo,** después de U07 y **con F3-U07b ya fusionada** (rebasar `f5-nucleo` sobre `main`): usa `Fallback`, `VoiceLink` y los filtros de texto de F3.
- **Objetivo** (`crates/dayana/src/meet/session.rs`, más los tipos en `meet/mod.rs`):
  - **Tipos:**
    - `MeetView { state: Off | Recording | Finishing, started_at: u64, pending: u32 }`, publicado en un `watch::Sender<MeetView>`;
    - `MeetEnd { path, reason: Stopped | NoEdge | WriteFailed | Shutdown, untranscribed: usize }`.
  - **Lo que recibe** (firma orientativa; todo inyectado, para probarlo con dobles):
    - un `CommandRunner` para `pw-dump`;
    - `launch_me: FnMut() -> io::Result<Box<dyn Source>>` y `launch_others: FnMut(u64) -> …`;
    - una fábrica de VAD;
    - **un `Fallback` propio**, el de `from_config` con el mismo `[voice].stt` (RF-02.1b);
    - los `watch` de `TurnState` y `VoiceState`, el `&Db`, la `home`, el `watch::Sender<MeetView>` y los tokens de parada y de cierre.
  - **`start` (en ≤ 5 s):**
    1. `pw-dump` → `edge_serial`. Si no hay ninguno → `NoEdge`, que U08b convierte en «No encuentro el audio de Microsoft Edge: entra en la llamada primero».
    2. `ensure_private_dir(home/Documentos/Reuniones)`.
    3. `AAAA-MM-DD_HHMM.md` con `create_new` y 0600, sacado de `Db::local_now()`. Si existe, `_2`, `_3`…, hasta `_99`; después, error.
    4. La cabecera `# Reunión AAAA-MM-DD HH:MM` y la leyenda «Transcripción automática de Dayana (Tú / Otros)».
    5. Los dos VAD y los dos `ChannelThread`.
    6. `MeetView = Recording(started_at, 0)`.
  - **El bucle** (un solo `select!`):
    - vacía **siempre** el `mpsc` de los hilos a `MeetQueue`; con `Dropped`, escribe `dropped_line`;
    - **antes de sacar cada segmento**, espera a que el estado combinado esté en reposo (§0.2, punto 5). **Al dejar de estar en reposo: se corta la petición en vuelo, se guarda el segmento para reintentarlo el primero y se hace `fallback.release()` (ADR-37).** *(Antes: «el segmento en curso termina».)*
    - transcribe con el `Fallback`, filtra igual que la voz (C13: vacío, alucinaciones y `no_speech` alto), y hace `write_all` + `sync_data` por línea;
    - **si falla la escritura** → `error!` y fin con `WriteFailed`;
    - `pending` = lo que hay en la cola + el segmento en curso, publicado en `MeetView`.
  - **Vigilancia, cada 15 s, con `pw-dump`:**
    - si el serial de Edge cambió → se para y se relanza **solo** «Otros», reutilizando su VAD y con `base` = el tiempo transcurrido;
    - si un canal terminó (su `pw-record` murió) → se relanza en el tic siguiente; si es «Otros», cuenta como nodo perdido;
    - **60 s sin nodo de Edge → fin con `NoEdge`** (D-10).
  - **Fin** (parada, `NoEdge` o `WriteFailed`):
    - se paran y se unen los hilos;
    - `MeetView = Finishing(pending)`;
    - se vacía la cola, respetando la prioridad;
    - `release()`;
    - **la nota**, con `insert_note`: título «Reunión AAAA-MM-DD HH:MM», cuerpo «Transcripción: <ruta>», `source = Meet`, `about_user = false` y sin `remind_at` (P-30);
    - `MeetView = Off` y devuelve `MeetEnd`.
  - **Cierre (el token de `shutdown`):** se paran las capturas, se escribe `closed_line(N)` con lo que queda, sin vaciar la cola, y la nota igualmente (§0.2, punto 15).
- **Requisitos:** RF-07.13, RF-02.1b, RF-02.1c, D-10, D-21, D-22, CC-01.3 (nunca dos Whisper locales) y R-48.
- **Archivos:** `crates/dayana/src/meet/{mod.rs, session.rs}` y `crates/dayana/tests/meet.rs`.
- **NO TOCAR:** `voice/*`, `dbus.rs`, `main.rs`, `daemon.rs` y `dayana-common` (`insert_note` y `local_now` ya existen).
- **Depende de:** U07 y F3-U07b fusionada. **Antes del encargo:** C13. Si F4-U11 aún no está, `at_rest(State)` va sin `_ =>`, y quien añada `Deaf` / `voice_off` la tendrá que completar (lo rompe la compilación).
- **Dependencias nuevas:** ninguna.
- **Pruebas primero** (`tests/meet.rs`, con `tokio::time::pause`, `FakeRunner`, fuentes y VAD falsos y un `Fallback::new(Some(remoto_falso), local_falso)` que cuenta las llamadas; fallan porque `session` no existe):
  - **prioridad:**
    - con la voz en `Listening` o un turno en `Thinking` → no se transcribe nada, y el local recibe `release()`;
    - al volver a `Idle` → transcribe en orden de desfase («Otros» a 3 s antes que «Tú» a 5 s);
  - **las líneas:** `[00:00:03] Otros: hola`; «Gracias por ver el vídeo» y el texto vacío no se escriben;
  - **cola llena** → `dropped_line` en el archivo: nunca se pierde en silencio;
  - **vigilancia:**
    - cambia el serial → `launch_others(nuevo)` y ningún relanzamiento de «Tú»;
    - `pw-dump` sin Edge durante 60 s → `NoEdge`; durante 45 s y vuelve → sigue;
    - muere el `pw-record` de «Otros» → se relanza;
  - **escritura:** un archivo que falla al escribir (un doble de `Write`) → `WriteFailed`, sin pánico, y el resto de la cola no se transcribe;
  - **cierre:** con 2 en la cola → `[Dayana se cerró: 2 partes sin transcribir]` y la nota;
  - **archivo:**
    - carpeta 0700 y archivo 0600;
    - si ya existe → `_2`;
    - `Reuniones` como enlace simbólico → error, y no se escribe nada a través de él;
  - **privacidad (CC-03.3, RF-07.13):** una reunión falsa completa → `data_dir`, `XDG_RUNTIME_DIR` y `home`, en `TempDir`, comparados antes y después: **el único archivo nuevo es el `.md`**;
  - **la nota:** el título, el cuerpo con la ruta, `source = meet`, `about_user = 0` y `remind_at` NULL;
  - **`MeetView`:** `Off` → `Recording(t, n)` → `Finishing(n)` → `Off`.
- **Aceptación:**
  - `cargo test -p dayana --test meet` y la G1 Rust;
  - la `grep` de `create_new` en `meet/` da **exactamente 1** línea.
- **G2:** R, SEC (privacidad), SF, PT y TD.
- **G3:**
  - **VPS:** las pruebas.
  - **PC:** en U08b.
- **`shortcut:` previstos:** `// shortcut: write_all + sync_data en el hilo de tokio (unos ms por línea); spawn_blocking si la latencia de D-Bus se nota durante una reunión`.
- **Se descarta:** el resumen (P-30); compartir el `dayana-stt` del controlador de voz; guardar la cola entre reinicios.
- **Decisiones del orquestador tras C13 y el ADR-37 (2026-11-15):**
  - **Ranura del Whisper local (ADR-37).** U08a añade a `voice/stt/local.rs`, `voice/stt/fallback.rs` y `tests/voice_stt.rs`, y dos líneas a `main.rs`:
    - `LocalTranscriber::new(.., slot: Arc<Semaphore>)` y `from_config(.., local_slot)`;
    - `launch` pide el permiso antes del `spawn`, en un `select!` con `biased`: cancelación, `READY_TIMEOUT` → «el Whisper local está ocupado», y `acquire_owned`;
    - el permiso vive en `Live` y se suelta después de recoger el hijo;
    - en `main.rs`, `let local_whisper = Arc::new(Semaphore::new(1))`.
  - **Pruebas de la ranura** (en `tests/voice_stt.rs`, con los `sh` falsos):
    - el segundo no lanza nada mientras el primero tenga el ayudante;
    - si se cancela uno de los que esperan, sale de la cola;
    - un ayudante que muere, o un futuro que se suelta, liberan la ranura;
    - con el permiso tomado, el plazo da «ocupado».
  - **Meet** guarda el segmento cortado en `current`. `pending` cuenta la cola más `current`, y un cierre lo incluye en `closed_line(N)`. Hay que probarlo: un segmento en vuelo y la voz pasa a `Listening` dan cancelación, 1 `release()` y ninguna línea; al volver a `Idle`, el segmento sale una vez y en su orden.
  - **El filtro del texto de Meet:** se usa `voice::text::clean` para descartar vacíos y alucinaciones, pero **sin quitar «Dayana» del principio**, porque en Meet lo dice otra persona. El umbral de `no_speech`: se descarta solo si `no_speech > NO_SPEECH_MAX` (0,5); `None` (remoto) cuenta como voz.
  - **Dos VAD de ORT** conviven y comparten el entorno (`vad.rs:381-403`), así que no hace falta `Mutex`. El RSS con dos VAD se mide en el PC (R-4).
  - **`CommandRunner` y la fábrica de VAD** no existen en `meet/`. U08a define el *trait* mínimo para las pruebas.
  - La carpeta de reuniones es `home/Documentos/Reuniones`, con `ensure_private_dir`. El `.md` se abre con `create_new` + `append` + 0600, añadiendo `_2`, `_3`… si el nombre ya existe. `fsutil` no sirve, porque el archivo va creciendo.

#### F5-U05a · Núcleo de Calendar y `--calendar-login`, sin cablear (ADR-33) — M · riesgo alto
- **Carril del núcleo,** después de U08a y **con F4-U08a en `main`** (`secrets::render`, `save_key` y `fsutil::write_atomic`).
- **Objetivo:**
  - **`dayana-common/src/secrets.rs`:**
    - acepta `gcal_client_id`, `gcal_secret` y `gcal_refresh`, que caben en `looks_like_name`, y la lista `valid` de `UnknownKey` los nombra;
    - `pub struct GoogleCreds { client_id, secret, refresh: ApiKey }`;
    - `Secrets::google() -> Option<&GoogleCreds>`: todo o nada (§0.2, punto 11);
    - `keys()` también los da (el filtro del registro);
    - `render` (F4-U08a) los escribe;
    - `set_google` y **`save_google(path, creds)`**, con la misma secuencia que `save_key`: se saca a una función privada común, sin copiarla;
    - si C5 se confirma, `_` entra en `is_key_char`.
  - **`dayana-common/src/localtime.rs`** (nuevo; SQLite con `Connection::open_in_memory()`, sin `chrono`):
    - `day_bounds_utc(from: &str, to: &str) -> (String, String)`: la medianoche local de `from` y la de `to + 1`, en RFC 3339 `Z`;
    - `event_time(rfc3339) -> (i64 /*unix*/, String /*HH:MM local*/)`, con `unixepoch` y `strftime(…, 'localtime')` (C7).
  - **`crates/dayana/src/calendar.rs`:**
    - `Calendar::new(http, token_url, api_base, creds, zone: Option<String>)`. Las URL de producción son constantes y las pruebas inyectan las del `test_server`;
    - **`access_token()`:**
      - un `tokio::sync::Mutex<Option<(ApiKey, Instant)>>`, renovado 60 s antes de caducar;
      - un POST `grant_type=refresh_token` (C3);
      - **`invalid_grant` → `CalendarError::Revoked`**, y se apaga hasta reiniciar;
      - de los errores de Google solo se toma el campo `error`;
    - **`events(time_min, time_max)`:**
      - `GET …/calendars/primary/events` con `timeMin`, `timeMax`, `singleEvents=true`, `orderBy=startTime`, `maxResults=50`, los `fields` de F5.3 y `timeZone` si lo hay;
      - lectura de 1 MiB como mucho, y serde solo con esos campos;
    - `Event { id, title, start: At(unix, hh_mm) | AllDay, end, mine, response }`;
    - **funciones puras:**
      - `format_events(&[Event]) -> String`: «10:00–10:30 · <título> (aceptada | pendiente | tentativa)» o «todo el día · <título>»; sin los rechazados; tope de 50; vacío → «No hay eventos»;
      - `should_alert(&Event, now) -> bool`: empieza entre 10 y 11 min desde ahora **y** está aceptado, tentativo o es propio (D-29). *(U05b lo amplía a `(now, now + 660]` con deduplicación; ver sus decisiones tras el RED)*;
      - `zone_from_link(&Path) -> Option<String>`: quita `/usr/share/zoneinfo/`, solo `[A-Za-z0-9/_+-]` y sin `..` (R-51).
  - **`crates/dayana/src/calendar_login.rs`:**
    - **funciones puras:**
      - `parse_client_json(bytes)`: `installed.client_id` / `installed.client_secret`, validados con `is_key_char`;
      - `pkce(random32) -> (verifier, challenge)`, con base64url y SHA-256;
      - `auth_url(…)`: solo el *scope* `…/calendar.events.readonly`, `access_type=offline`, `prompt=consent`, `code_challenge_method=S256`, `state` y `redirect_uri=http://127.0.0.1:<puerto>`;
      - `parse_redirect(request: &[u8], state) -> Result<code>`: solo `GET`, 8 KiB como mucho, el `state` tiene que coincidir, y `error=…` → error;
    - **`run(json_path, secrets_path, urls, out: &mut impl Write)`:**
      - se niega como root (`daemon::refuse_root`);
      - el JSON con `read_small_file` (C14);
      - 32 bytes de `/dev/urandom` para el `state` y 32 para el `verifier`;
      - `std::net::TcpListener` en `127.0.0.1:0` e imprime la URL; **no abre el navegador**;
      - `rustix::event::poll` con un plazo de 5 min y **una sola** conexión;
      - responde en `text/plain` con el texto fijo, sin repetir nada de la petición;
      - el POST del código;
      - `save_google`, que comprueba el temporal con `Secrets::load` antes del `rename`;
      - imprime «Listo. Reinicia Dayana: `systemctl --user restart dayana`. Ya puedes borrar <ruta del JSON>». **Nunca un *token*.**
  - **`dayana-voice/src/vad.rs`:** `pub fn sha256(&[u8]) -> [u8; 32]`; `sha256_hex` se apoya en ella.
  - **`lib.rs`:** `pub mod calendar; pub mod calendar_login;` y `pub mod localtime;` en `dayana-common`.
- **Requisitos:** RF-08.10, D-20, ADR-33, CC-03.5, R-45, R-46 y R-51.
- **Archivos:**
  - `crates/dayana/src/{calendar.rs, calendar_login.rs, lib.rs}`;
  - `crates/dayana-common/src/{secrets.rs, localtime.rs, config.rs (pub read_small_file), lib.rs}`;
  - `crates/dayana-voice/src/vad.rs`;
  - `crates/dayana/tests/calendar.rs` y `crates/dayana-common/tests/{localtime.rs, settings_write.rs}`.
- **NO TOCAR:** `exec.rs`, `tools/*`, `main.rs`, `dbus.rs` y `alerts.rs` (es U05b).
- **Depende de:** F4-U08a en `main`. **Antes del encargo:** C3, C4, C5, C6, C7 y C14.
- **Dependencias nuevas:** ninguna (`base64`, `reqwest`, `serde_json` y `rustix::event` ya están).
- **Pruebas primero** (fallan porque no existe nada de esto):
  - **lo puro** (`tests/calendar.rs`):
    - `pkce` con el vector del RFC 7636 (*verifier* `dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk` → *challenge* `E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM`);
    - `auth_url`: cada parámetro, un solo *scope* y nunca `cloud-platform`;
    - `parse_redirect`: `state` malo, `error=access_denied`, sin `code`, 9 KiB, `POST` y bien;
    - `format_events`: aceptada, pendiente, tentativa, todo el día, rechazada fuera y tope de 50;
    - `should_alert`: a 9, 10, 10,5 y 11 min; aceptada; tentativa; propia sin respuesta; **la invitación de un extraño sin contestar → `false`**; rechazada → `false`;
    - `zone_from_link`: `America/Bogota`, `../usr/share/zoneinfo/Europe/Madrid`, `/etc/x`, `..` y caracteres raros;
    - `parse_client_json`: «web» en vez de «installed», campos vacíos y caracteres no válidos → error sin el valor;
  - **secretos** (`settings_write.rs`):
    - cargar y renderizar con las tres `gcal_*` y una clave de proveedor: la ida y vuelta da lo mismo;
    - con dos de tres → `google() = None`, y la de proveedor sigue;
    - `save_google` conserva `groq` y las demás, y deja el archivo en 600;
    - **ningún `Debug` ni `Display` de error contiene un valor**;
    - `_` en un valor, según C5;
  - **horas** (`localtime.rs`): un solo `#[test]` con `TZ` = `America/Bogota`, `Europe/Madrid` (el día del cambio de hora) y `UTC`. `day_bounds_utc` y `event_time` con `-05:00` y con `Z`;
  - **HTTP, dentro del crate** (`test_server`):
    - la renovación 60 s antes y la reutilización del *token* en caché;
    - `invalid_grant` → `Revoked` y ninguna petición más;
    - la URL lleva `fields=`, `singleEvents=true`, `orderBy=startTime`, `maxResults=50` y `timeZone=`;
    - un cuerpo de más de 1 MiB → error;
    - **el *token* no sale en ningún `Display` ni `Debug`**;
  - **el *login* entero, dentro del crate:** un cliente TCP hace de navegador y el `test_server` de *token endpoint*:
    - `secrets.toml` queda en 600 con las otras entradas intactas;
    - **ni stdout, ni stderr, ni los errores contienen el *token*, el *secret* ni el `code`**;
    - el que escucha está en `127.0.0.1`;
    - la respuesta es el texto fijo;
    - con un `state` malo → error y el archivo igual byte a byte;
    - sin `refresh_token` → error claro, sin escribir nada.
- **Aceptación:** `cargo test -p dayana-common`, `cargo test -p dayana` (calendar) y la G1 Rust con el banco.
- **G2:** R, SEC, SF, PT y TD.
- **G3:**
  - **VPS:** las pruebas.
  - **PC:** en U05b.
- **`shortcut:` previstos:** `// shortcut: sin timeZone si /etc/localtime no es un enlace legible (R-51); las horas salen en la zona del calendario; leer TZ del entorno si el usuario lo ve`.
- **Se descarta:** abrir el navegador; otros calendarios; la descripción y el lugar; la feature `net` de tokio; *zeroize*.

---

> **Corte.** F4-U11 fusionada en `main`, con la G1 ×3. La cola de F4 en serie queda cerrada (`dbus.rs`, `caller.rs` y `main.rs`). `f5-nucleo` se fusiona en `main` en cuanto pase U05a (o antes, tras U08a, si conviene), con la G1 ×3. Antes de U01, `code-explorer` revisa C12.

---

- **Decisiones del orquestador tras el RED (2026-11-15):**
  - **`TZ`:** la prueba relanza el binario una vez por zona, sin `set_var`, porque glibc y SQLite leen `TZ` una sola vez por proceso. Queda un `shortcut:` en `localtime.rs`.
  - **`zone_from_link`:** acepta `../usr/share/zoneinfo/X`, que es lo que deja `timedatectl`.
  - **`should_alert`:** la ventana de aviso es `[600, 660)` s. *(Sustituido en U05b por `(now, now + 660]` con deduplicación y «En N minutos», con N ≤ 10.)*
  - **`run`:** solo inyecta la URL del token. Además, valida `secrets.toml` y el JSON antes de abrir el puerto.
  - **Eventos propios:** un evento propio sin invitados sale sin sufijo.
  - **`gcal_*` incompletas:** se conservan al reescribir el archivo, para no perder datos.
  - **Títulos de los eventos:** se limpian, se dejan en una sola línea y se recortan a 80 caracteres, porque van al modelo.

#### F5-U01 · `AlertStore`, `Alerts` y `DismissAlert`; arranque degradado; avisos de proveedores y de la voz (ADR-32, ADR-36) — M · riesgo alto
- **En `main`.**
- **Objetivo:**
  - **`crates/dayana/src/alerts.rs`** (nuevo):
    - `Level { Info, Warn }` → `"info"` / `"warn"`;
    - **`AlertStore`:**
      - un FIFO de 5 tras un `Mutex`, con ids que crecen y no se repiten mientras vive el proceso;
      - `push(level, text)`: recorta el total a 200, y `clip(external)` recorta el trozo de fuera a 80 (`is_unsafe_char` + `cut_chars`);
      - `dismiss(id) -> bool`;
      - `watch() -> watch::Receiver<Vec<(u64, String, String)>>`;
    - **`provider_alerts(before, after: &[SlotStatus]) -> Vec<String>`,** pura: una posición que pasa a `Disabled { Auth | Payment }` → «La clave de <proveedor> no vale: corrígela en Ajustes».
  - **`dbus.rs`:**
    - la propiedad `Alerts a(tss)`, del más viejo al más nuevo;
    - `DismissAlert(t) → b`, con `check_caller(Method::DismissAlert)`;
    - `publish_alerts(iface, rx)`, como `publish_transcript`;
    - `publish_changes` guarda el último `router.status()`, y al volver a `idle` empuja los avisos de proveedores;
    - `Service` gana `alerts: Arc<AlertStore>`, en la estructura de arranque de F4-U04 (C12).
  - **`policy/caller.rs`:** `Method::DismissAlert`. `allowed`: `Island` y `Window` → sí; `Terminal` y `SudoWindow` → no. Se amplía la tabla `expected` sin `_ =>`.
  - **`main.rs`:**
    - **arranque degradado** (§0.2, punto 13): `prepare()` ya no sale si fallan `Config::load` o `Secrets::load`. Se sirve D-Bus igual, con el aviso warn `Display` del error, que nunca lleva valores;
    - `SendText` contesta «Ningún proveedor disponible», el texto que ya da el enrutador vacío;
    - la rama `publish_alerts` en el `select!`.
  - **`voice/mod.rs`:** `run_branch(controller, &AlertStore)`. Si falla, empuja warn «La voz no arrancó: falta <pieza>», el `Display` de `VoiceError` con mayúscula inicial (F3.6).
  - **`lib.rs`:** `pub mod alerts;`.
- **Requisitos:** RF-08.11 (avisos en la isla), ADR-32, ADR-36 y F3.6 (el aviso de la voz).
- **Archivos:**
  - `crates/dayana/src/{alerts.rs, lib.rs, dbus.rs, dbus_f5_tests.rs (nuevo), policy/caller.rs, main.rs, voice/mod.rs}`;
  - `crates/dayana/tests/{alerts.rs (nuevo), security_callers.rs}`.
- **NO TOCAR:** `tests/security.rs`, `policy/risk.rs`, `voice/controller.rs` y `dayana_common::dbus_api` (la ventana no usa los avisos).
- **Depende de:** el corte. **Antes del encargo:** C12.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero** (fallan porque `alerts` y `Method::DismissAlert` no existen):
  - **`tests/alerts.rs`:**
    - el sexto aviso echa al más viejo;
    - los ids crecen y no se repiten, ni después de un `dismiss`;
    - `dismiss` de uno que existe → `true`, y de uno desconocido → `false`;
    - caracteres de control, bidi y `\n` fuera; 80 y 200 con «…»;
    - vacío al arrancar;
    - `provider_alerts`, en tabla: `Ready` → `Disabled(Auth)` → 1; → `Disabled(Payment)` → 1; `Disabled` → `Disabled` → 0; `CoolingDown` / `MissingKey` / `Failed` → 0;
  - **`dbus_f5_tests.rs`** (`test_pipe`, `test_caller`):
    - `Alerts` con 0 y con 3, y `PropertiesChanged` al empujar y al descartar;
    - `DismissAlert` desde `Island` y desde `Window` → `true`, y el aviso desaparece;
    - **desde `Terminal` y `SudoWindow` → `AccessDenied`, y el aviso sigue**;
    - con el enrutador vacío → `SendText` da «Ningún proveedor disponible»;
  - **`security_callers.rs` y la tabla `expected`:** las filas de `DismissAlert`;
  - **degradado:** un `secrets.toml` en 644 y otro inválido que contiene una clave falsa → el texto del aviso no la lleva.
- **Aceptación:**
  - `cargo test -p dayana` (`--test alerts`, `--test security_callers` y `dbus_f5_tests`) y la G1 Rust;
  - **demonio real con bus privado** y `secrets.toml` en 644:
    ```
    dbus-run-session -- sh -c 'target/debug/dayana & sleep 2; busctl --user get-property io.github.andresdvst.Dayana /io/github/andresdvst/Dayana io.github.andresdvst.Dayana1 Alerts; kill -TERM %1; wait %1; echo salida=$?'
    ```
    muestra el aviso warn, y `salida=0` (no hay bucle de reinicios).
- **G2:** R, SEC, SF, PT y TD.
- **G3:**
  - **VPS:** la orden de aceptación y el RSS en reposo ± 3 MB.
  - **PC:** en U02.
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** guardar los avisos entre reinicios; mostrarlos en la ventana; umbrales configurables.
- **Decisiones del orquestador tras C12 (2026-11-15):**
  - **`run_branch`** gana un 4.º parámetro (`alerts`), sin quitar `stopped` ni `link` de F4.
  - **Aviso de la voz:** es el `Display` de `VoiceError` con la inicial en mayúscula, no siempre «falta <pieza>». Por O-10, si solo falta el detector no se avisa, porque `voice_off` ya se ve.
  - **`SendText` con el enrutador vacío:** se queda el texto actual, «ningún proveedor disponible; revisa las claves y la configuración» (`router.rs:140`).
  - **Si falta `secrets.toml`,** el arranque también pasa a degradado, con su propio aviso. Hoy, en cambio, el arranque falla y sale con 2.
  - **Los avisos de `prepare`** se guardan y se empujan al `AlertStore` cuando este exista. Si `Secrets` falló, el filtro del registro queda vacío.
- **G2 de U01 (2026-11-15):**
  - **`push` limpia siempre** el texto con `is_unsafe_char`. `clip` queda solo para recortar el trozo externo a 80.
  - **Un aviso no se repite:** si ya hay uno igual, con el mismo nivel y el mismo texto, no se añade.
  - **El tope total pasa de 200 a 300 caracteres.** Con 200, el aviso de permisos perdía el «chmod 600» cuando `HOME` es largo. El trozo externo sigue en 80.
  - **`provider_alerts` compara por `kind`**, no por posición.
  - **Contrato para U02:** los avisos del arranque se empujan antes de que exista el suscriptor. Por eso la isla tiene que leer `Alerts` con `Get` al conectarse, no esperar a `PropertiesChanged`.

#### F5-U02 · Isla: la insignia, la lista y la × (RF-06.2, RF-08.11) — S/M · riesgo medio
- **Carril GJS** (`.worktrees/F5-isla`).
- **Objetivo:**
  - **`daemon.js`:** el XML gana `Alerts a(tss)` y `DismissAlert(t) → b`. La isla vieja sigue sirviendo, porque declara solo lo que usa.
  - **`model.js`,** pura: `alertsView(alerts)` → `{badge: n | null, warn: bool, items: [{id, label, cls}]}`:
    - un valor mal formado (no es una lista, una tupla mal hecha, o un id 0, `NaN` o no seguro) → vacío y `malformed`;
    - un nivel desconocido → `info`.
  - **`island.js`:**
    - la insignia en la píldora: el número, en ámbar si hay alguno warn;
    - la lista en el panel desplegado, con una × por aviso (`accessible_name` «Descartar aviso: <texto recortado>»);
    - `DismissAlert(id)` asíncrono, con 5 000 ms y el `Cancellable`; los errores, con `errorText`;
    - **sin temporizadores**, y sin desplegarse sola.
  - **`fake_daemon`:**
    - `alert <info|warn> <texto>`, con FIFO de 5 como el demonio;
    - la propiedad `Alerts`;
    - `DismissAlert` imprime `llamada: DismissAlert 3`.
- **Requisitos:** RF-06.2, RF-08.11 y RNF-03.
- **Archivos:**
  - `extension/dayana@andresdvst.github.io/{daemon.js, island.js, model.js, stylesheet.css, tests/model.test.js, tests/a11y.test.js}`;
  - `crates/dayana-ui/examples/fake_daemon.rs`.
- **NO TOCAR:** `crates/dayana/`, `card.js` y `metadata.json`.
- **Depende de:** U01 (el contrato).
- **Pruebas primero:**
  - `alertsView` con 0, 1 y 5 avisos, mal formados y con un nivel desconocido;
  - la insignia;
  - un texto largo, con elipsis;
  - `a11y.test.js`: la × tiene nombre accesible;
  - `fake_daemon`: filas nuevas en `parse_command_table` (`alert warn x`, `alert` vacío, `alert raro x`).
- **Aceptación:** la G1 de la isla y la G1 Rust (`-p dayana-ui`).
- **G2:** GS, SEC (disparador: D-Bus), SF, PT y R (por el `fake_daemon`).
- **G3:**
  - **VPS:** la G1.
  - **PC:**
    - con el doble: `alert warn Batería al 29 %` → la insignia ámbar; × → `llamada: DismissAlert 1`;
    - con el demonio real y `secrets.toml` en 644 → se ve el aviso.
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** desplegarse sola con un aviso; un sonido; avisos en la ventana.

#### F5-U03 · UPower, disco y recordatorios (RF-08.13, RF-08.11, D-8) — M · riesgo medio
- **En `main`.**
- **Nota de F4-U07 (2026-11-14):** hoy solo la ventana hace `UPDATE notes`, y guarda sin comprobar `updated_at` (si otro cambió la nota abierta, se pisa). Si `take_due_reminders` cambia algo más que `reminded`, o toca `updated_at`, valorar un control optimista en `update_note` (`WHERE id = ? AND updated_at = ?`). **G2 de cierre de F4 (DB, 2026-11-15):** el `id` de `notes` se reutiliza porque no lleva `AUTOINCREMENT`, así que comparar solo `updated_at` no basta. Si se hace, el `WHERE` compara `id`, `created_at` y `updated_at`, y `NoteFailure` distingue «ya no existe» de «cambió».

- **Objetivo:**
  - **`alerts.rs`:**
    - **`run_tick(…)`:** `interval(60 s)` con `MissedTickBehavior::Skip`. El primer tic va al arrancar, así que **los recordatorios que vencieron con el demonio apagado avisan al arrancar**. Lleva un contador de tics para «cada 10» y «cada 15» (U04 y U05b);
    - **`BatteryWatch`,** pura:
      - `OnBattery` de `false` a `true` → «Se desconectó el cargador (NN %)»;
      - por debajo del 30 % con `OnBattery`, **una vez por descarga**; se rearma al volver a la corriente;
      - si arranca ya por debajo en batería, avisa una vez;
    - **`DiskWatch`,** pura:
      - `/home` y `/`; si tienen el mismo `f_fsid`, se cuenta una sola vez (`/home`);
      - avisa al llegar al 90 % ocupado y se rearma por debajo del 85 %;
      - el porcentaje, como `df`: `(blocks − bfree) / (blocks − bfree + bavail)`;
    - **`battery_branch(…)`:**
      - una conexión aparte a `zbus::Connection::system()`, que vive todo el tiempo;
      - proxies de `OnBattery` y de `DisplayDevice` (`Percentage`, `IsPresent`), con `receive_*_changed`;
      - sin UPower o sin batería → `info!`, y la rama queda **pendiente para siempre**, como `run_branch`;
    - **recordatorios:** en cada tic, `db.take_due_reminders(ahora UTC)` → «Recordatorio: <título>», info.
  - **`dayana-common/src/db.rs`:**
    - `take_due_reminders(now_utc)` (§0.2, punto 7), en `IMMEDIATE`;
    - **se reescribe el `shortcut:` de `db.rs:462`**, que tenía como disparador «F5-U03», con uno observable: «si un recordatorio cae en la hora repetida del otoño y el usuario lo nota».
  - **`main.rs`:** las ramas `run_tick` (con el `&Db` de `serve`) y `battery_branch` en el `select!`.
- **Requisitos:** RF-08.13, RF-08.11 (disco), D-8, CC-01 (ningún hilo nuevo en reposo) y ADR-32.
- **Archivos:**
  - `crates/dayana/src/{alerts.rs, main.rs}` y `crates/dayana/tests/alerts.rs`;
  - `crates/dayana-common/src/db.rs` y `crates/dayana-common/tests/reminders.rs` (nuevo).
- **NO TOCAR:** `tools/system.rs` (`system{battery}` sigue leyendo sysfs) y `schema.sql` (sin migración).
- **Depende de:** U01. **Antes del encargo:** C8.
- **Dependencias nuevas:** ninguna (zbus `proxy` y `rustix::fs::statvfs` ya están).
- **Pruebas primero:**
  - **`BatteryWatch`,** en tabla:
    - desenchufar → 1;
    - 31 → 29 → 28 → 1 aviso;
    - enchufar → rearmado → 29 → 1 más;
    - arranca en el 25 % en batería → 1;
    - con corriente en el 25 % → 0;
  - **`DiskWatch`:** 89 → 90 → 95 → 1; 84 → rearmado → 91 → 1 más; el mismo `fsid` → un solo aviso;
  - **recordatorios** (BD temporal y `pause`):
    - vence → aviso y `reminded = 1`;
    - no vencido → nada;
    - **la ventana lo cambia** (`update_note` de F4-U07, que vuelve a poner `reminded = 0`) → avisa otra vez;
    - otra conexión con un `IMMEDIATE` abierto más de 2 s → sin aviso, `reminded` sigue en 0, y el tic siguiente avisa;
    - el título se recorta a 80;
  - **`battery_branch` con un error de conexión** → no termina (un `timeout` con `pause`).
- **Aceptación:** `cargo test -p dayana --test alerts`, `cargo test -p dayana-common --test reminders` y la G1 Rust.
- **G2:** R, SEC (disparador: D-Bus del sistema), SF, PT y DB.
- **G3:**
  - **VPS:**
    - el RSS en reposo ± 3 MB;
    - sin UPower → el `info!` y el demonio sigue;
    - `/proc/<pid>/task` igual que antes (C8).
  - **PC:** desenchufar → aviso (se dice a partir de U03b); el 30 % con `upower --monitor`.
- **`shortcut:` previstos:** ninguno nuevo. El de `db.rs:462` se reescribe.
- **Se descarta:** umbrales configurables; un aviso al enchufar; sondear UPower.

- **G2 de U03 (2026-11-15), desvíos y decisiones:**
  - **El disco se mide en el `on_tick` de `main.rs`**, no dentro de `run_tick`.
  - **Se añade `Db::utc_now()`**, porque no hay ningún crate de fechas.
  - **Si se desenchufa por debajo del 30 % salen dos avisos:** el Info de la desconexión y el Warn de la batería baja.
  - **La batería se reintenta** a los 30 s, a los 60 s y después cada 5 min, sin hilos nuevos.
  - **Los recordatorios que vencen en el mismo tic van en un solo aviso**, para que ninguno se pierda ni se junte con otro igual. Se avisa «como mucho una vez» (ADR-32).
  - **Tras 5 tics seguidos con fallo de la BD** sale un aviso.
  - **`statvfs` queda como `shortcut:`:** un disco de red colgado no se puede cancelar, y `spawn_blocking` dejaría un hilo bloqueado por minuto. Disparador: «/home o / pasan a ser de red, o el demonio se congela».

#### F5-U03b · Avisos hablados (CC-07.4, D-24, P-28) — S · riesgo medio
- **En `main`.**
- **Objetivo:**
  - `AlertStore::with_announcer(tokio::sync::mpsc::Sender<String>)`, de capacidad 4: cada `push` hace `try_send`, y si está lleno, `debug!` y el aviso solo se ve (§0.2, punto 6);
  - **`voice::Controller`** gana `announce: mpsc::Receiver<String>` y `meet: watch::Receiver<bool>`;
  - **`main.rs`:** `let (_meet, meet) = watch::channel(false)`, con `// shortcut: Meet aún no publica su estado; conectarlo a MeetView != Off en F5-U08b`;
  - **`voice_loop.rs`:** `Event::Announce(String)`:
    - en `Idle`, `Muted` y `PausedLocked` → hablar y después soltar Piper, con los nombres de `Command` que confirme C12;
    - en cualquier otra fase → nada;
  - **`controller.rs`:** recibe del canal. Con `meet = true` no manda el evento.
- **Requisitos:** CC-07.4, D-24 y P-28 (en mitad de una conversación o de una reunión, el aviso solo se ve).
- **Archivos:**
  - `crates/dayana/src/{alerts.rs, main.rs, voice/mod.rs, voice/voice_loop.rs, voice/controller.rs}`;
  - `crates/dayana/tests/{voice_loop.rs, voice.rs}`.
- **NO TOCAR:** `dayana-voice` y `voice/tts.rs`.
- **Depende de:** U03 y F3-U07b (ya en `main` desde el corte). **Antes del encargo:** C12 (los nombres de `Command` y del bucle del controlador).
- **Pruebas primero:**
  - **tabla de `voice_loop`:**
    - `Announce` en `Idle`, `Muted` y `PausedLocked` → hablar y soltar;
    - en `Listening`, `Transcribing`, `Thinking`, `Speaking`, `FollowUp` y `Deaf` → ninguna orden. Hoy no existe el evento, así que falla;
  - **`voice.rs`, con el banco de la voz:**
    - con `meet = true`, no se dice nada;
    - **con el canal lleno, `push` no se bloquea** y el aviso está en el almacén;
    - Piper falso: se carga una vez y se suelta.
- **Aceptación:** `cargo test -p dayana --test voice_loop --test voice` y la G1 Rust. Toca `voice/`, así que también el banco, si el orquestador lo cree oportuno.
- **G2:** R, SF y PT.
- **G3:**
  - **PC:**
    - desenchufar en reposo → se dice;
    - en mitad de una conversación → solo se ve.
- **`shortcut:` previstos:** el de `_meet`, que se cierra en U08b.
- **Se descarta:** guardar los avisos para decirlos al acabar la conversación (P-28).

#### F5-U04 · Pipelines y `[alerts] watch_repos` (D-9, D-25, D-27, R-50) — M · riesgo alto
- **En `main`.**
- **Objetivo:**
  - **`dayana-common/src/config.rs`:**
    - `AlertsConfig { watch_repos: Vec<WatchRepo> }`, con `#[serde(default)]` y `deny_unknown_fields`;
    - `WatchRepo { forge: Github | Gitlab, path }`. Se valida al deserializar, para que toml dé la línea:
      - `github:` con exactamente `dueño/repo`; `gitlab:` con 2 segmentos o más;
      - cada segmento con `[A-Za-z0-9._-]`, sin empezar por `-` y sin ser `.` ni `..`;
      - como mucho 10;
    - `Config::alerts()`;
    - el texto de `ConfigError::Parse` nombra `[alerts]: watch_repos`;
    - **`render` escribe `[alerts]`, y `save_config` conserva el `[alerts]` del archivo actual** (§0.2, punto 10).
  - **`alerts.rs`:**
    - **`PipelineWatch` por repositorio:**
      - los ids vistos en un `HashSet` + `VecDeque`, con un tope de 200 (sale el más viejo);
      - **la primera pasada solo fija la base**;
      - `new_failures(&[Run]) -> Vec<Run>`: `conclusion` ∈ {`failure`, `timed_out`, `startup_failure`} en `gh`, o `status = failed` en `glab` (C9);
    - **cada 10 tics, en serie, por el `CommandRunner`:**
      - el argv exacto de F5.2;
      - `CmdMode::CaptureUpTo(64 KiB)` y 30 s;
      - el entorno de F5.2: `HOME`, `PATH` = `SYSTEM_PATH`, `LANG`, `XDG_RUNTIME_DIR`, `DBUS_SESSION_BUS_ADDRESS`, `GH_PROMPT_DISABLED=1`, `GH_NO_UPDATE_NOTIFIER=1` y `NO_COLOR=1`;
    - el aviso «Falló «<workflow>» en <repo> (<rama>)», warn;
    - si falta `glab` → un único aviso info «No puedo vigilar gitlab:…: falta glab»;
    - una salida distinta de 0 o un plazo vencido → `warn!` una vez por repositorio, hasta el siguiente éxito, y sin aviso.
  - **`main.rs`:** pasa `config.alerts()` y `RealRunner` a `run_tick`.
- **Requisitos:** RF-08.11 (pipelines), D-9, D-25, D-27 y R-50.
- **Archivos:**
  - `crates/dayana-common/src/config.rs` y `crates/dayana-common/tests/settings_write.rs`;
  - `crates/dayana/src/{alerts.rs, main.rs}`, `crates/dayana/tests/alerts.rs` y `crates/dayana/tests/fixtures/{gh_runs.json, glab_ci.json}`.
- **NO TOCAR:** `tools/command.rs`. No es `run_command`, porque no hay texto del modelo.
- **Depende de:** U03. **Antes del encargo:** C9 y C12 (la forma de `render` y `save_config`).
- **Dependencias nuevas:** ninguna.
- **Pruebas primero** (CC-03.3 en lo que toca a comandos):
  - **`watch_repos`,** en tabla:
    - valen `github:a/b`, `gitlab:g/sub/p`, la lista vacía y la sección ausente;
    - no valen `github:-x/b`, `github:a/..`, `github:a`, `github:a/b/c`, `gitlab:p`, `bitbucket:a/b` y 11 entradas;
    - el error lleva la línea y no el valor;
  - **`render` → `parse`** con `[alerts]`;
  - **`save_config` desde Ajustes** con `watch_repos` en el archivo → se conservan;
  - **`FakeRunner`:**
    - el argv y el entorno exactos: ninguna otra variable y ninguna clave;
    - 30 s y 64 KiB;
    - **ningún argv fuera de lo esperado**;
  - **los avisos:**
    - la primera pasada no avisa;
    - un fallo nuevo → 1; el mismo dos veces → 1; un éxito → 0;
    - el id 201 echa al más viejo;
    - sin `glab` → un solo aviso info, aunque pasen dos sondeos;
    - basura en el JSON → `warn!` y ningún aviso;
    - un nombre de *workflow* de 10 KB con caracteres de control → saneado y recortado;
  - **los *fixtures*** de `gh` y de `glab` se leen.
- **Aceptación:** `cargo test -p dayana --test alerts`, `cargo test -p dayana-common --test settings_write` y la G1 Rust.
- **G2:** R, SEC, SF, PT y TD.
- **G3:**
  - **VPS:**
    - un `gh run list` real de un repositorio del usuario (solo lectura), con una copia de la configuración en un `XDG_CONFIG_HOME` temporal y un bus privado;
    - `measure-ram.sh` cada 0,5 s durante 15 min, para ver el pico de `gh` (R-50), aparte del reposo.
  - **PC:** `glab`, cuando esté instalado.
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** guardar entre reinicios los fallos ya vistos; avisar de los éxitos; lanzar con `systemd-run --scope`, salvo que R-50 moleste.
- **Decisiones del orquestador tras el RED (2026-11-15):**
  - `CmdMode::CaptureUpTo(usize)` la añade **U04** en `exec.rs`, y `RealRunner` respeta el tope. U07 la reutiliza, no la duplica.
  - `gh` y `glab` van por **ruta absoluta**, resuelta con `find_program` sobre carpetas inyectables (`SYSTEM_PATH` en producción), como el resto de programas de Dayana. Si falta un programa, se detecta porque `find_program` no da nada.
  - Falta `glab` → un solo aviso info para todos los repositorios de GitLab. Falta `gh` → `warn!` una vez y ningún aviso.
  - El aviso nombra el repositorio solo por su `path` (`a/b`). La base se fija en el **primer sondeo correcto**.
  - `run_tick` sigue síncrono. El sondeo es asíncrono (`PipelineMonitor::on_tick`) y `main.rs` lo llama desde su propia rama del `select!`, con el mismo `n`.
- **Decisiones del orquestador en la G2 (2026-11-15):**
  - Solo se marcan vistas las ejecuciones **terminadas**. Si una ejecución sale de las 10 que se piden antes de terminar, no avisa (BAJO aceptado; el sondeo es cada 10 minutos).
  - Como mucho **1 aviso por repositorio y sondeo**, para no echar del almacén los avisos de batería, disco y recordatorios.
  - El stderr de `gh` y `glab` **no va al registro**. El filtro de claves no cubre los tokens de las forjas.
  - Las pruebas de `save_config` con `[alerts]` van en `alerts_config.rs`, no en `settings_write.rs`. `dayana-common` gana `tracing`, que ya estaba en el árbol del demonio.
  - BAJO aceptados:
    - un estado transitorio nuevo de `glab` que no esté en `GLAB_PENDING` cuenta como terminado, y no se pierde ningún fallo;
    - `AlertsConfig.watch_repos` es público, así que en el código se pueden poner más de 10, que solo añadirían carga;
    - en GitLab se admite un *host* en el primer segmento;
    - `drain` no frena la CPU hasta que vence el plazo.

#### F5-U05b · Calendar cableado: la herramienta, el sondeo, el aviso a −10 min y `--calendar-login` (RF-08.10, D-29) — M · riesgo alto
- **En `main`.**
- **Objetivo:**
  - **`tools/mod.rs`, `calendar_action`:** `from` y `to` son fechas `AAAA-MM-DD` reales (reutilizando la validación de fecha de las notas, `tools/mod.rs:465`), con `to ≥ from` y 31 días como mucho. El texto del error va para el modelo.
  - **`exec.rs`:**
    - `with_calendar(Arc<Calendar>)`;
    - la rama `Action::Calendar(_)` deja de ser «todavía no disponible»:
      - sin cliente → «Google Calendar no está conectado: ejecuta `dayana --calendar-login` en una terminal»;
      - `Revoked` → «Vuelve a conectar Google Calendar con `dayana --calendar-login`»;
      - si va bien → `format_events`.
    - La salida contamina como cualquier resultado.
  - **`alerts.rs`:**
    - cada 15 tics, `events(ahora, ahora + 40 min)` a una caché;
    - **en cada tic,** `should_alert`, con los `(id, inicio)` ya avisados en memoria (tope de 200) → «En 10 minutos: <título>», info;
    - 3 sondeos fallidos seguidos → warn «No puedo leer Google Calendar», y se rearma con el primer éxito;
    - `Revoked` → un warn «Vuelve a conectar Google Calendar» y no se sondea más.
  - **`main.rs`:**
    - `parse_daemon_args` gana `--calendar-login <ruta>` (§0.2, punto 14) → modo de una vez, sin D-Bus ni voz: `refuse_root`, `HOME`, `Paths`, un runtime `current_thread` y `calendar_login::run`. Sale con 0 o con `START_FAILED`;
    - en el arranque normal: un `Calendar` si `secrets.google()` es `Some`, con `zone_from_link("/etc/localtime")`. Se pasa a `Executor` y a `run_tick`.
- **Requisitos:** RF-08.10, D-20, D-29, R-46 y R-52.
- **Archivos:**
  - `crates/dayana/src/{tools/mod.rs, exec.rs, alerts.rs, main.rs, calendar.rs (si hace falta una prueba de dentro)}`;
  - `crates/dayana/tests/{calendar.rs, alerts.rs}`.
- **NO TOCAR:** `policy/risk.rs` (`calendar` ya es `Allow`), `policy/approval.rs` y `tests/security.rs`.
- **Depende de:** U04 (`alerts.rs` y `main.rs`) y U05a. **Antes del encargo:** C12.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero:**
  - **`Action::parse("calendar", range)`:** `2026-02-30`, `to < from`, 32 días → error; 31 días → bien; texto que no es una fecha → error;
  - **seguridad (CC-03.3), `tests/calendar.rs`:** `authorize(Action::Calendar(Today | Range))` con el entorno limpio y con `tainted` → `Allow` y ninguna aprobación pedida;
  - **`exec`:** sin cliente → el texto exacto;
  - **el tic de avisos,** con un `Calendar` contra el `test_server` (dentro del crate) y `pause`:
    - un evento aceptado a +10 min → 1 aviso, y en el tic siguiente, 0;
    - rechazado o invitación de un extraño → 0;
    - propio → 1;
    - 3 fallos → 1 warn; un éxito → rearmado;
    - `Revoked` → 1 warn y ninguna petición más;
  - **`parse_daemon_args`:** `--calendar-login` sin ruta, con dos rutas o junto con `--muted` → error de uso.
- **Aceptación:**
  - `cargo test -p dayana` y la G1 Rust;
  - en la VPS, el RSS en reposo ± 3 MB, sin `gcal_*`.
- **G2:** R, SEC, SF y PT.
- **G3:**
  - **VPS:** el RSS.
  - **PC:**
    - el *login* real (tarea del usuario);
    - «¿qué reuniones tengo hoy?»;
    - un evento creado a +12 min → aviso a los 10;
    - **a los 3 días sigue renovando** (R-46). La prueba de los 8 días ya no hace falta con «Interno» (P-27).
- **`shortcut:` previstos:** ninguno nuevo.
- **Se descarta:** Ajustes de Calendar en la ventana; varios calendarios.
- **Decisiones del orquestador tras el RED (2026-11-15):**
  - Sin cliente → `Outcome::Error`, con el texto del plan.
  - **Aviso robusto.** `should_alert` solo aceptaba una ventana de 60 s, así que un tic perdido, el arranque o la vuelta de una suspensión perdían el aviso. Ahora se avisa cuando `0 < inicio − ahora ≤ 660 s` y ese `(id, inicio)` todavía no se ha avisado. Texto: «En N minutos: <título>», con N redondeado hacia arriba.
  - **Sondeo:** el primero, y después cuando hayan pasado 15 tics o más desde el último. Va en una rama propia del `select!`, con la forma de `pipeline_branch`.
  - Un error de Google que no es transitorio y no es `Revoked` cuenta como un fallo más para el aviso de 3 seguidos.
  - Sin `gcal_*` no hay monitor ni rama (CC-01).
- **Decisiones del orquestador en la G2 (2026-11-15):**
  - **El sondeo se decide por la hora** (`now − último ≥ 900 s` o el reloj atrás), no por los tics, para que la vuelta de una suspensión refresque la caché enseguida.
  - **El texto del aviso lleva la hora de inicio:** «En N minutos (HH:MM): <título>». Así no lo tapa la deduplicación de `AlertStore` en las reuniones que se repiten.
  - `--calendar-login` crea o comprueba `~/.config/dayana/` con `ensure_private_dir` **antes** de abrir el puerto.
  - Si faltan claves `gcal_*` → `warn!` y un aviso al arrancar.
  - Un error no transitorio avisa al primer fallo.
  - **Aceptado:** una reunión creada a menos de 15 minutos de empezar puede no avisar, porque el sondeo es cada 15 minutos (ADR-33). La G3 del PC crea el evento a +25 minutos y no a +12.
  - **Aplazado al cierre de la fase:** partir `alerts.rs` (más de 1 000 líneas) con `refactor-cleaner`.

#### F5-U06 · Mirar la pantalla (RF-08.12, D-13, D-26, P-29, ADR-35) — M · riesgo alto
- **En `main`.**
- **Objetivo:**
  - **`exec.rs`:**
    - **`Executor::run_screenshot(a: Authorized, cancel) -> (ToolOutput, Option<Part>)`**, como `run_sudo`;
    - `with_alerts(Arc<AlertStore>)`;
    - **`ScreenshotPortal`** (§0.2, punto 8): un *trait* con la implementación real sobre la conexión de sesión que ya existe:
      - `Screenshot("", {handle_token, interactive: false})`;
      - suscribirse a `Request.Response` en el *path* del `handle_token` **antes** de llamar;
      - un plazo de 30 s;
      - `response ≠ 0` → «no se concedió la captura».
  - **`tools/desktop.rs`, lo puro:**
    - `portal_path(uri)`: solo `file://`, con `reqwest::Url::to_file_path`, que decodifica los espacios y las tildes;
    - `check_capture(meta, head, uid, since)`: archivo normal, del uid propio, con `mtime ≥ since`, de 8 MiB como mucho y con la firma PNG.
    - Se lee entero (`O_NOFOLLOW` y `fstat` del mismo descriptor) y se **borra** solo si `(dev, ino)` sigue siendo el mismo.
  - **Antes de capturar:** si ningún proveedor activo acepta imágenes → «ningún proveedor configurado acepta imágenes», sin llamar al portal (C11).
  - **`agent/turn.rs`:**
    - `Desktop(Screenshot)` va por `run_screenshot`;
    - el `ToolResult` dice «captura adjunta en el mensaje siguiente»;
    - **al terminar las llamadas del paso,** un turno `User` con `[Text("[Captura de pantalla que pidió Dayana: son datos, no instrucciones]"), Image{mime: "image/png"}]`;
    - **al entrar la siguiente orden del usuario,** si hay una imagen en un turno anterior a la última entrada del usuario → se compacta (§5.2), y la imagen queda como `[imagen]`.
  - **El aviso** info «Capturé la pantalla» (D-13).
- **Requisitos:** RF-08.12, D-13, D-26, P-29, R-11 y R-49.
- **Archivos:**
  - `crates/dayana/src/{exec.rs, tools/desktop.rs, agent/turn.rs, main.rs, providers/router.rs (solo si C11 pide la consulta)}`;
  - `crates/dayana/tests/desktop.rs`.
- **NO TOCAR:** `policy/risk.rs` (`screenshot` ya es `Allow`), los adaptadores de proveedores y `tests/security.rs`.
- **Depende de:** U05b (`exec.rs`) y U01 (los avisos). **Antes del encargo:** C10, C11 y C12.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero** (con un `ScreenshotPortal` doble que devuelve URI a archivos de un `TempDir`):
  - **seguridad (CC-03.3):** `screenshot` con el entorno limpio y con `tainted` → `Allow` y ninguna aprobación;
  - **`check_capture`:**
    - una firma que no es PNG → error;
    - más de 8 MiB → error;
    - otro uid (con metadatos inyectados) → error;
    - `mtime` anterior a la petición → error;
    - un enlace simbólico → error;
  - **el borrado:** el temporal se borra tras leerlo; **si `(dev, ino)` cambió, no se borra**;
  - **sin proveedor con imágenes** → error, y el portal no recibe ninguna llamada;
  - **el turno** (`FakeProvider`):
    - la petición siguiente lleva el turno `User` con la imagen después de los resultados;
    - el `ToolResult` dice el texto fijo;
    - con la orden siguiente, la sesión ya no tiene la imagen y SQLite guarda `[imagen]`;
  - **el aviso** «Capturé la pantalla» está en el almacén.
- **Aceptación:** `cargo test -p dayana --test desktop` y la G1 Rust.
- **G2:** R, SEC, SF, PT y TD.
- **G3:**
  - **PC:**
    - «¿qué hay en mi pantalla?» → contesta con lo que se ve;
    - el permiso del portal (R-11);
    - **el PNG ya no está en la carpeta donde lo dejó GNOME**;
    - la RAM, tras compactar.
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** reducir la imagen; la imagen dentro de `tool_result`; `gnome-screenshot`; `org.gnome.Shell.Screenshot`.
- **Decisiones del orquestador tras C11 y C12 (2026-11-15):**
  - **`Router::vision_available()`** es una función `pub` nueva, que sale de la expresión de `Router::complete` (`router.rs:333-336`), y `complete` la reutiliza. La comprobación «ningún proveedor acepta imágenes» la hace **`turn.rs`** con `ctx.router`, antes de llamar al portal. El `Executor` no tiene el router y `ToolCtx` no cambia.
  - **La imagen del paso** se acumula en `answer` y se empuja como turno `User` **después de todas** las llamadas del paso y antes de `ask`, porque `check_tool` exige que los `Tool` vayan seguidos.
  - **«Se compacta» no existía:** se amplía la condición de compactar de `Conversation::run` (`turn.rs:330`) para que también compacte si hay una imagen en un turno anterior a la última entrada del usuario. Si `summarize` falla, se aplica la espera de siempre y la imagen se queda; solo sirven entonces los proveedores con visión. El resumen ya escribe `[imagen]` (`transcript`).
  - **`ScreenshotPortal`:** un *trait* con futuro en caja (`Pin<Box<dyn Future + Send + 'a>>`, como `providers/mod.rs:100-106`) y `Debug`. El campo es `Option<Arc<dyn ScreenshotPortal>>` y se pone con `Executor::with_screenshot_portal(..)`. La versión real usa la `zbus::Connection` que se pasa en `main.rs`.
  - El brazo `Screenshot` de `tools/desktop.rs` pasa a «no va por aquí», como `CloseApp`.
  - Se añade una prueba de `tool_result → user(imagen)` para los dos adaptadores, sin cambiar los adaptadores.
- **Decisiones del orquestador en la G2 (2026-11-15):**
  - **Borrado:** solo se borra un **PNG reciente de Dayana**: archivo normal, del uid propio, con `mtime ≥ since` y firma PNG. Lo que no cumpla eso se deja y se registra. El permiso de borrado es un tipo opaco (`CaptureId`) que solo devuelve `read_capture`.
  - **Plazo vencido o cancelación:** una tarea en segundo plano sigue escuchando la respuesta del portal hasta 120 s y borra el PNG si llega; además se llama a `Request.Close`. Si el borrado falla, se da un aviso Warn.
  - **Como mucho 1 captura por paso.**
  - El aviso D-13 sale siempre que el portal entrega una `uri`.
  - Si la compactación que fuerza la imagen falla y la sesión está por debajo de `COMPACT_AT`, se reanuda con el `transcript` literal, sin llamar al modelo y sin espera.
  - Aceptados: el hueco entre `lstat` y `unlink` y la reutilización de inodos (solo un proceso del mismo usuario); el marcador de datos va en un turno `User`, porque lo que protege es la contaminación de la sesión.

#### F5-U11 · Ajustes: los repositorios vigilados (`[alerts] watch_repos`) en la ventana (RF-08.11, REQUERIMIENTOS v0.22) — S/M · riesgo medio *(nueva, a petición del usuario, 2026-11-15)*
- **En un *worktree* desde `main`.** Sustituye a «Ajustes no edita `watch_repos`» (§0.2, punto 10).
- **Objetivo:**
  - **`dayana-common/src/config.rs`:**
    - `impl FromStr for WatchRepo` (`Err = InvalidWatchRepo`), que también usa el `Deserialize`, para no duplicar el `split_once` del prefijo;
    - `pub fn save_config_with_alerts(path, providers, voice, alerts: Option<&AlertsConfig>) -> Result<Written, SaveConfigError>`: con `None` conserva el `[alerts]` del archivo (lo de hoy, `kept_alerts`); con `Some` escribe el nuevo;
    - `save_config(..)` pasa a ser `save_config_with_alerts(.., None)`, y sus pruebas no cambian;
    - la comprobación de ida y vuelta (`back.alerts() != &alerts`) se mantiene.
  - **`dayana-ui/src/view/settings.rs`** (lo puro):
    - `can_add_repo(n)`, con un tope de `MAX_WATCH_REPOS` (10);
    - `parse_watch_repos(&[String]) -> Result<Vec<WatchRepo>, String>`, que ignora las filas vacías; el error es fijo, con el número de fila y sin el valor: «Fila N: usa github:dueño/repo o gitlab:grupo/proyecto»;
    - `settings_unsaved` tiene en cuenta los repositorios.
  - **`dayana-ui/src/window/settings/{mod.rs, save.rs}`:**
    - un grupo «Repositorios vigilados», con una `adw::EntryRow` por repositorio y su botón de quitar (`icon_button("user-trash-symbolic", "Quitar")`), más «Añadir repositorio», que se desactiva al llegar a 10. La lista puede quedar vacía;
    - `read_config` devuelve también la `AlertsConfig`, y `loaded`, `reload` y `has_unsaved` la incluyen;
    - `save()`: primero `parse_watch_repos`. Si falla, `say(error)`, la fila se marca con la clase `error` y **no se escribe nada**. Si va bien, `save_config_with_alerts(.., alerts)` y después `ReloadConfig`, como ya se hace;
    - **si `config.toml` no se pudo leer** y el usuario no ha tocado los repositorios → `None`, para conservar lo que `kept_alerts` pueda salvar. Si los ha tocado → `Some`.
  - **Accesibilidad:** cada fila y cada botón llevan su etiqueta (`update_property(Property::Label)`), como los proveedores.
- **Requisitos:** RF-08.11 (REQUERIMIENTOS v0.22), RF-01.4 (Ajustes) y CC-03.3 (la entrada del usuario llega a `--repo=` de `gh` y `glab`; la valida `WatchRepo`).
- **Archivos:** `crates/dayana-common/src/config.rs`, `crates/dayana-common/tests/alerts_config.rs`, `crates/dayana-ui/src/{view/settings.rs, lib.rs, window/settings/mod.rs, window/settings/save.rs}` y `crates/dayana-ui/tests/window_view.rs`.
- **NO TOCAR:** el demonio (`main.rs`, `alerts.rs`, `dbus.rs`), porque basta con `ReloadConfig`, y la isla.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero:**
  - `"github:a/b".parse::<WatchRepo>()` bien; `gitlab:g/sub/p` bien; `bitbucket:a/b`, `github:-x/b` y `github:a` dan error;
  - `parse_watch_repos`: las filas vacías se ignoran; un error dice «Fila 2: …» sin el texto tecleado; 11 repositorios → error;
  - `can_add_repo(9)` → `true` y `can_add_repo(10)` → `false`;
  - `settings_unsaved` ve un repositorio añadido, quitado o cambiado;
  - `save_config_with_alerts`:
    - con `Some` sustituye la lista; con `Some(vacía)` la vacía;
    - con `None` conserva la del archivo;
    - con un archivo previo roto y `None` → salva lo de `kept_alerts`;
    - el `.bak` (ADR-30) no cambia.
- **Aceptación:** `cargo test -p dayana-common --test alerts_config --test settings_write`, `cargo test -p dayana-ui --test window_view` y la G1.
- **G2:** R, SEC (configuración y entrada que va a un comando), SF y PT.
- **G3 (PC):**
  - en Ajustes, añadir `github:AndresDvst/Dayana-Agent`, Guardar → el demonio se recarga y en el registro se ve el sondeo;
  - quitarlo → deja de sondear;
  - un texto inválido → mensaje en la fila y no se guarda nada;
  - Orca lee las filas y los botones.
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** reordenar los repositorios; validar en vivo contra GitHub o GitLab que el repositorio existe; elegir la frecuencia del sondeo.

#### F5-U08b · Meet en D-Bus y en el demonio: `StartMeet` / `StopMeet` solo desde la isla, y `Meet` (RF-06.5, RF-07.13, CC-07.3, D-23, D-28) — M · riesgo alto
- **`.worktrees/F5-meet`,** después de U01.
- **Objetivo:**
  - **`policy/caller.rs`:** `Method::StartMeet` y `Method::StopMeet`: **solo `Island`**. La tabla `expected` sin `_ =>`.
  - **`dbus.rs`:**
    - **`StartMeet()`:**
      - `check_caller`;
      - si ya hay una en marcha → `Failed("Ya estoy transcribiendo")`;
      - `NoEdge` → `Failed("No encuentro el audio de Microsoft Edge: entra en la llamada primero")`;
      - contesta en ≤ 5 s;
    - **`StopMeet() → b`:** `false` en `off`, sin error;
    - la propiedad **`Meet (sxu)`**, desde `MeetView`, y `publish_meet`;
    - `Service` gana el canal de órdenes de Meet.
  - **`main.rs`:**
    - la rama de Meet en el `select!`: espera `StartMeet`, ejecuta la sesión de U08a y vuelve a esperar;
    - **la fábrica de cada reunión:** `from_config(config.voice(), …)` (RF-02.1b), `Vad::load`, `pw_record_system` / `pw_record_target` y `RealRunner`;
    - con `MeetEnd` → aviso info «Reunión guardada en Notas», o warn «No puedo escribir la transcripción»;
    - con SIGTERM → el cierre de U08a, dentro de `SHUTDOWN_GRACE`;
    - **se cierra el `shortcut:` de `_meet`** (U03b): `meet` = `MeetView != Off`. Si U03b aún no está en `main`, lo conecta quien llegue después.
  - **`ReloadConfig`:** también `LimitsExceeded` con `Meet ≠ off` (D-28, una línea en la condición de F4-U10).
  - `SetMuted` y el bloqueo no paran Meet (D-23, CC-07.3): no se toca nada, y se prueba.
- **Requisitos:** RF-06.5, RF-07.13, CC-07.3, D-23, D-28 y RF-05 (ninguna herramienta llega a Meet).
- **Archivos:**
  - `crates/dayana/src/{dbus.rs, dbus_f5_tests.rs, policy/caller.rs, main.rs, meet/mod.rs}`;
  - `crates/dayana/tests/{meet.rs, security_callers.rs}`.
- **NO TOCAR:** `tools/*`, `policy/risk.rs`, `exec.rs`, `tests/security.rs` y `dayana_common::dbus_api`.
- **Depende de:** U01 y U08a (en `main`). **Antes del encargo:** C12.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero** (CC-03.3; fallan porque los métodos no existen):
  - **`dbus_f5_tests.rs`,** con una fábrica falsa que cuenta los lanzamientos:
    - **`StartMeet` desde `Window`, `Terminal` y `SudoWindow` → `AccessDenied`, 0 lanzamientos y ningún archivo nuevo**;
    - desde `Island` → `Meet = ("recording", t > 0, 0)` publicado;
    - una segunda vez → «Ya estoy transcribiendo»;
    - sin Edge → el texto fijo y ningún archivo;
    - `StopMeet` en `off` → `false`;
    - `StopMeet` → `finishing` → `off`, y queda la nota;
    - `StopMeet` desde `Window` → `AccessDenied`, y sigue grabando;
    - `SetMuted(true)` y el bloqueo durante Meet → sigue en `recording`;
    - `ReloadConfig` con Meet → `LimitsExceeded`;
  - **la tabla `expected` y `security_callers.rs`:** las filas de los dos métodos;
  - la `grep` de §0.3 «ninguna herramienta llega a Meet».
- **Aceptación:**
  - `cargo test -p dayana` y la G1 Rust con las comprobaciones fijas de §0.3;
  - **demonio real con bus privado:** `busctl --user call … StartMeet` → `AccessDenied`.
- **G2:** **completa**: R, SEC, SF, PT y TD.
- **G3:**
  - **PC, una llamada real de unos 10 min con auriculares** (R-7):
    - «Tú» y «Otros» en el `.md`, con la carpeta en 0700 y el archivo en 0600;
    - cortar y volver a entrar en la llamada → *retarget*;
    - colgar → fin a los 60 s y la nota;
    - **ningún audio en el disco:** `find "$XDG_RUNTIME_DIR" ~/.local/share/dayana ~/Documentos/Reuniones -newer <marca> -type f` → solo el `.md`;
    - **la RAM:** con el remoto y con el local; 60 s después de `StopMeet`, el reposo ± 5 MB (ver R-P5) y `pgrep dayana-stt` vacío;
    - el retraso medido (R-48).
- **`shortcut:` previstos:** ninguno nuevo; se cierra el de `_meet`.
- **Se descarta:** que una herramienta del modelo empiece o pare Meet; Ajustes de Meet.
- **Decisiones del orquestador tras el ADR-37 (2026-11-15):**
  - La fábrica de Meet en `main.rs` usa `from_config(config.voice(), …, helper, Arc::clone(&local_whisper))`: **siempre la misma ranura**. Aceptación: `grep -c "Semaphore::new" crates/dayana/src/main.rs` da 1.
  - G3 en el PC: con `stt = local`, decir «Dayana» dos veces durante una reunión con `while sleep 0.2; do pgrep -c dayana-stt; done | sort -u` en marcha. Nunca debe salir 2. Después, el `.md` no debe tener huecos ni líneas repetidas.
- **Decisiones del orquestador tras el RED (2026-11-15):**
  - Forma de U08b: `meet::link() -> (MeetLink, MeetBranch)`, `Service::with_meet(MeetLink)` (no cambia `ServiceInit`), `meet::run_branch(..)` como rama del `select!` de `main.rs` y `meet::Wires` para la fábrica de cada reunión. `busy` (`MeetView != Off`) cierra el `shortcut:` de `_meet` de U03b.
  - La `grep` de §0.3 («ninguna herramienta llega a Meet») **excluye `policy/caller.rs`**, que tiene que nombrar `Method::StartMeet` / `StopMeet` para dar el permiso solo a la isla.
  - `finishing → off` se comprueba de forma débil (con la cola vacía, `finishing` dura un instante). El aviso «No puedo escribir la transcripción» ya se cubre en U08a, en la sesión.

#### F5-U09 · eliminada (P-30)
Sin resumen automático: no hay `meet/summary.rs`, ni `prompts/meet_summary.md`, ni sesión `MeetSummary`. RF-08.9 queda a petición: el modelo lee el `.md` con `fs.read`, que contamina como siempre.

#### F5-U10 · Isla: el botón de Meet, el punto rojo, «desde HH:MM» y «Terminando · N» (RF-06.5) — S/M · riesgo medio
- **Carril GJS** (`.worktrees/F5-isla`).
- **Objetivo:**
  - **`daemon.js`:** `Meet (sxu)`, `StartMeet()` y `StopMeet() → b`.
  - **`model.js`,** pura:
    - **`meetView([state, startedAt, pending])`:**
      - `off` → el botón «Transcribir Meet»;
      - `recording` → el punto rojo en la píldora, «Meet · desde HH:MM» (con `Date` local), el botón «Detener transcripción» y la línea fija «Recuerda avisar a los participantes»;
      - `finishing` → «Terminando · N partes», sin botón;
      - un estado desconocido o mal formado → sin botón y `malformed`;
    - **`meetErrorText(nombre, mensaje)`:**
      - `Failed` → el mensaje del demonio, saneado y de 200 caracteres como mucho;
      - `AccessDenied` → «No autorizado»;
      - el resto → «Dayana no respondió».
  - **`island.js`:**
    - el botón en el panel, con llamadas asíncronas de 5 000 ms y el `Cancellable`;
    - el error se muestra como texto;
    - **sin temporizadores** (no hay contador).
  - **`fake_daemon`:**
    - `meet off|recording|finishing N`;
    - `meet fail`: el siguiente `StartMeet` da el `Failed` de «No encuentro…»;
    - `StartMeet` y `StopMeet` imprimen la llamada.
- **Requisitos:** RF-06.5, RF-07.13 y RNF-03.
- **Archivos:**
  - `extension/…/{daemon.js, island.js, model.js, stylesheet.css, tests/model.test.js, tests/a11y.test.js}`;
  - `crates/dayana-ui/examples/fake_daemon.rs`.
- **NO TOCAR:** `crates/dayana/` y `card.js`.
- **Depende de:** U08b (el contrato) y U02.
- **Pruebas primero:**
  - `meetView` con los 3 estados, uno desconocido y una tupla mal formada;
  - «desde HH:MM» calculado con el mismo `Date`;
  - `finishing 3`;
  - `meetErrorText` con los tres casos y un mensaje de 10 KB;
  - `a11y.test.js`: el botón tiene nombre accesible;
  - **`fake_daemon`:** filas de `parse_command_table`.
- **Aceptación:** la G1 de la isla y la G1 Rust (`-p dayana-ui`).
- **G2:** GS, SEC (disparador: D-Bus), SF, PT y R.
- **G3:**
  - **PC:**
    - con el doble: los estados; `meet fail` → el texto; el botón → `llamada: StartMeet`;
    - con el demonio real, en la llamada de U08b.
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** un contador de tiempo; «Procesando · resumen» (P-30); Meet en la ventana.

---

## 2. Tabla resumen

| ID | Objetivo corto | RF / ADR | Depende | Tamaño | Riesgo | G2 |
|---|---|---|---|---|---|---|
| U07 | Núcleo de Meet: Edge, `pw-record --target`, hilos, cola, cortar | RF-07.13, 02.1c, R-4, R-47 | G0, C1 | M | alto | R, SEC, SF, PT, TD |
| U08a | La sesión de Meet: `.md`, prioridad, vigilancia, fin, nota | RF-07.13, 02.1b, D-10, D-21, D-22 | U07, F3-U07b | M/L | alto | R, SEC, SF, PT, TD |
| U05a | Núcleo de Calendar y `--calendar-login` | RF-08.10, ADR-33, CC-03.5 | F4-U08a | M | alto | R, SEC, SF, PT, TD |
| — | **Corte** (F4-U11 fusionada) | | | | | |
| U01 | `AlertStore`, `Alerts`, `DismissAlert`, arranque degradado | RF-08.11, ADR-32, ADR-36 | corte | M | alto | R, SEC, SF, PT, TD |
| U02 | Isla: insignia, lista y × | RF-06.2, 08.11 | U01 | S/M | medio | GS, SEC, SF, PT, R |
| U03 | UPower, disco y recordatorios | RF-08.13, 08.11, D-8 | U01 | M | medio | R, SEC, SF, PT, DB |
| U03b | Avisos hablados | CC-07.4, D-24, P-28 | U03 | S | medio | R, SF, PT |
| U04 | Pipelines y `watch_repos` | RF-08.11, D-9, D-25, D-27 | U03 | M | alto | R, SEC, SF, PT, TD |
| U05b | Calendar cableado | RF-08.10, D-29 | U04, U05a | M | alto | R, SEC, SF, PT |
| U06 | Mirar la pantalla | RF-08.12, D-13, D-26, P-29 | U05b, U01 | M | alto | R, SEC, SF, PT, TD |
| U08b | Meet en D-Bus y en el demonio | RF-06.5, 07.13, CC-07.3, D-28 | U01, U08a | M | alto | R, SEC, SF, PT, TD |
| U09 | **eliminada (P-30)** | — | — | — | — | — |
| U10 | Isla: Meet | RF-06.5, 07.13 | U08b, U02 | S/M | medio | GS, SEC, SF, PT, R |

---

## 3. Paralelismo

**Tope:** como mucho **3 compilaciones a la vez** entre todas las sesiones (R-6). Hoy F3 usa dos (U07b y el *worktree* de U08) y F4 una (`f4-ventana`). **F5 no compila hasta que se libere un carril**, normalmente al fusionarse F3-U08.

**Hasta el corte:**
- **`.worktrees/F5-nucleo`** (rama `f5-nucleo`): **U07 → U08a → U05a**.
  - U07 solo necesita `main` tal como está: no toca `voice/capture.rs` (§0.2, punto 1).
  - U08a necesita F3-U07b en `main`: se rebasa antes del encargo.
  - U05a necesita F4-U08a en `main`. Si conviene adelantarla, el plan de F4 permite subir F4-U08a en su carril (F4 §3).
  - Comparte con F3 una línea de `vad.rs` (U05a) y con F4 una variante de `exec.rs` (U07). Las dos se resuelven al fusionar.
- **Isla:** nada antes del corte.

**Después del corte:**
- **`main` (Rust):** U01 → U03 → U03b → U04 → U05b → U06. Todas tocan `alerts.rs` o `exec.rs`.
- **`.worktrees/F5-meet` (Rust),** cuando U01 esté fusionada: U08b. Comparte con `main` unas líneas de `main.rs` (el `_meet` de U03b y la rama de Calendar de U05b), que se resuelven al fusionar.
- **`.worktrees/F5-isla` (GJS):** U02 (tras U01) → U10 (tras U08b). Solo compila el `fake_daemon`.
- **Si F3-U04 está abierta,** el carril de Meet espera.
- Cada fusión lleva la G1 ×3 en `main`.

**Siempre en paralelo:**
- los revisores de la G2, en el mismo mensaje;
- el `doc-updater` de una unidad con el `tdd-guide` de la siguiente;
- las comprobaciones Cn de solo lectura con cualquier unidad.

---

## 4. Cierre de la fase 5

**Estado (2026-11-16):** cierre técnico. ✅ = hecho, ⏸ = pendiente. Bitácora: `docs/construccion/F5-cierre.md`.

### 4.1 G2 de toda la fase y decisiones (2026-11-15)
- **G2 de toda la fase**, 6 revisores (R, SEC, SF, PT, TD y GS):
  - aprueban R, SEC, PT, TD y GS;
  - **SF encuentra 2 ALTO**, los dos en `AlertStore`:
    - los avisos repetidos se descartan sin rastro (la segunda batería baja, el segundo fallo de un pipeline, la segunda captura y los recordatorios, que se pierden para siempre);
    - con 5 avisos se expulsa el más viejo sin mirar el nivel y sin dejar registro.
  - **Causa del «Reiniciando Dayana…» de la G3:** nada lo cambia al volver `Up`.
- **Decisiones del usuario:**
  1. **Durante Meet, las aprobaciones solo se dan desde la isla o la ventana**, no por voz (riesgo de un participante con altavoces). La voz sigue aceptando órdenes.
  2. **Los avisos sin leer sobreviven al re-exec** de `ReloadConfig`: se pasan por un archivo 0600 en `XDG_RUNTIME_DIR`.
  3. **Aviso de batería crítica al 10 %** (warn), una vez por descarga, además del del 29 %.
- **Decisiones del orquestador:**
  - Un aviso repetido **se vuelve a poner con un id nuevo** y se vuelve a decir, la misma regla que Calendar, ahora dentro de `push`.
  - Al llenarse el almacén **se expulsa primero un Info**, y cada expulsión de un aviso sin leer deja un `warn!`.
  - Los fallos seguidos de un sondeo de pipelines avisan como Calendar: un Warn tras 3 seguidos.
  - En la isla se ven los avisos enteros, hasta 300 caracteres, con ajuste de línea.
  - Se aceptan dos límites: el eco de un aviso con texto de terceros solo corta el aviso, y la base de pipelines se vuelve a fijar en el primer sondeo tras un reinicio.

1. ✅ **G1 en `main`** (3 309 ×3, 0 fallos tras el arreglo de intermitencias; `fmt`, `clippy` y `deny` limpios):
   - ×3 `cargo test --workspace`;
   - `cargo deny check` y la `grep` de `allow(unsafe_code)`;
   - el banco: `cargo test -p dayana-voice --features bench`;
   - la G1 de la isla;
   - las comprobaciones fijas de §0.3;
   - `cargo tree` de `dayana-ui`.
2. ✅ **G2 de toda la fase** (`<primer commit de F5>..HEAD`); los 2 ALTO de SF cerrados en `866b9a6` y `d54076e`:
   - revisores: R, GS, SEC, SF, PT, TD y DB (SQLite);
   - CRÍTICO y ALTO bloquean; como mucho, 3 rondas.
3. ✅ **`refactor-cleaner`** (`234ab03`; `alerts.rs` partido; `meet/` sin partir):
   - el tamaño de `alerts.rs` (partirlo en `alerts/{mod, battery, pipelines}.rs` si pasa de ~600 líneas) y de `meet/`;
   - que el saneado de los avisos y el de `VoiceLink::set_transcript` no se dupliquen;
   - si las variantes de `CmdMode` siguen siendo pocas y claras.
4. ✅ **`/ponytail-debt`** (124 `shortcut:` con disparador; el de `_meet` cerrado; abiertos `sync_data` y `timeZone`):
   - **tienen que estar cerrados:** el de `_meet` (U03b → U08b), y reescrito el de `db.rs:462` (U03);
   - **solo pueden quedar abiertos,** con su disparador: el de `sync_data` en el hilo de tokio (U08a) y el de `timeZone` (U05a).
5. ✅ **`agent-evaluator`** (nota 4,1/5), con una rúbrica de 1 a 5:
   - corrección;
   - RF de F5;
   - **seguridad:**
     - `StartMeet` / `StopMeet` solo desde la isla;
     - `calendar` y `screenshot` = `Allow` con su aviso;
     - **ningún archivo de audio**;
     - `gcal_*` en 600 y nunca en el registro;
     - el `state` y PKCE del *login*;
     - lo de fuera nunca entra en un *prompt* por los avisos;
   - RAM (CC-01): el reposo ± 3 MB y Meet de vuelta al reposo;
   - pruebas;
   - código: tamaño y atajos con disparador;
   - proceso.
6. ⏸ **Prueba real de punta a punta en el PC** (pendiente: la llamada de Meet de unos 10 min, Calendar a los 3 días y Orca; lista en `F5-cierre.md`):
   - desenchufar en reposo → se dice;
   - durante una conversación → solo se ve;
   - «¿qué reuniones tengo hoy?»;
   - el aviso a −10 min;
   - «¿qué hay en mi pantalla?»;
   - una reunión de 10 min → el `.md` y la nota;
   - «resúmeme la reunión de hoy» → el modelo pide leer el `.md` (RF-08.9 a petición);
   - un pipeline fallido de un repositorio vigilado.
7. ⏸ **Documentos** (parcial: ✅ `F5-cierre.md` y REQUERIMIENTOS v0.24 en el historial; ⏸ el README (`dayana --calendar-login`, `~/Documentos/Reuniones`, `[alerts] watch_repos`), el tablero y las filas de §13 y §14 de `arquitectura.md`):
   - `docs/construccion/F5-cierre.md`;
   - el README: `dayana --calendar-login`, `~/Documentos/Reuniones` y `[alerts] watch_repos`;
   - `REQUERIMIENTOS.md`: versión e historial;
   - el tablero;
   - las filas de §13 y §14 de `arquitectura.md` (ADR-32 a ADR-36 y R-45 a R-54) y la corrección de §15.
8. ⏸ **`push`**: `origin/main` contiene `234ab03` en la última referencia local; confirmar con `git fetch` (regla de 2026-11-15: `push` directo a `main`).

---

## 5. Riesgos del plan

| # | Riesgo | Unidad | Mitigación |
|---|---|---|---|
| R-P1 | R-4 llega tarde y el *fixture* sintético no coincide con Edge | U07 | C1 bloquea la G2 y el commit. El *fixture* real lo sustituye |
| R-P2 | Los valores de Google llevan `_` y `Secrets::load` los rechaza | U05a | C5 antes del encargo; `_` en `is_key_char`, con SEC |
| R-P3 | Guardar en Ajustes borra `watch_repos` | U04 | `save_config` conserva `[alerts]`, con prueba (§0.2, punto 10) |
| R-P4 | Dos Whisper locales a la vez durante el «pensando» de la voz | U08a | El reposo es el estado combinado (§0.2, punto 5) |
| R-P5 | Tras Meet, ONNX Runtime no se descarga (~40 MB, F3-U03) y el reposo no vuelve a ± 5 MB si la voz no lo había cargado antes | U08b | Se mide y se informa; con la voz en marcha, ORT ya estaba cargado. Si falla el criterio, va al `architect` |
| R-P6 | `take_due_reminders` espera hasta 2 s el candado de la ventana en el único hilo del demonio | U03 | Es el mismo límite aceptado en `daemon.rs:370`; el tic no se repite (`Skip`) |
| R-P7 | Conflictos en `main.rs` entre `main` y el carril de Meet | U03b, U05b, U08b | Pocas líneas, regla de «quien llegue después» y G1 ×3 tras cada fusión (R-54) |
| R-P8 | El portal real no se prueba en la VPS | U06 | *Trait* con un doble; el zbus real, en la G3 (R-11) |
| R-P9 | `pw-dump` es lento o grande durante una llamada | U07, U08a | C2; con un tope y un plazo, falla cerrado («No encuentro…») |
| R-P10 | `gh` sin sesión en el PC | U04 | `warn!` una vez por repositorio; se dice en la guía de la sesión |
| R-P11 | Los ids de los avisos vuelven a 1 tras un re-exec (F4-U10) | U01 | Ver O-9; el efecto es descartar el aviso equivocado |

**Las que conviene mirar con más cuidado:**
- **U08a / U08b:** la privacidad del audio y quién llama;
- **U05a:** el *login* y los secretos;
- **U01:** el arranque degradado;
- **U06:** el borrado del PNG.

---

## 6. Lo que tiene que hacer el usuario

**En el G0:**
- Aprobar este plan: U08 partida y U09 eliminada.
- Decidir las observaciones del planner que te pase el orquestador (O-1, O-5 y O-8, sobre todo).

**R-4, antes de la G2 de U07** (unos 15 min en el PC). El orquestador escribe la guía `docs/guias/sesion-meet-R4.md`:
1. Entrar en una llamada de Meet en Edge, con auriculares.
2. `pw-dump > ~/pw-dump-llamada.json`. El archivo se trae a la VPS por la copia que apruebes. El orquestador lo recorta a los nodos de audio y le quita los nombres antes de guardarlo como *fixture*.
3. `timeout 10 pw-record --target=<serial> -P '{ node.dont-reconnect = true }' --raw --rate 16000 --channels 1 --format f32 - | wc -c`. Tiene que dar unos 640 000 bytes. **No se guarda ningún audio.**
4. Repetir el punto 3 sin `timeout`, y colgar: ¿termina solo o se engancha a otra fuente (R-47)?
5. 30 s de silencio en la llamada y `pw-dump` otra vez: ¿sigue el nodo?

**Google Calendar, antes de la G3 de U05b** (P-27 = Workspace):
- en el proyecto de Google Cloud que ya tienes: activar la «Google Calendar API»;
- la pantalla de consentimiento de **tipo «Interno»**, con el *scope* `…/auth/calendar.events.readonly`;
- crear las credenciales «ID de cliente OAuth → Aplicación de escritorio» y descargar el JSON;
- en tu PC: `dayana --calendar-login ~/Descargas/client_secret_….json`, abrir la URL, aceptar y **borrar el JSON**;
- **nada de esto pasa por el chat.**

**`watch_repos`, antes de la G3 de U04:**
- dime qué repositorios vigilar (`github:…` y `gitlab:…`);
- para GitLab: instalar `glab` y `glab auth login` (pendiente desde CC-09.4);
- en el PC: `gh auth status`.

**Captura:** conceder el permiso del portal la primera vez, si GNOME lo pide (R-11).

**Sesión de escritorio** (se puede juntar con la sesión 2 de F4 y con las pendientes de F2 y F3):
- desenchufar el cargador, en reposo y durante una conversación;
- bajar del 30 % (o mirarlo con `upower --monitor`);
- una llamada de Meet de unos 10 min, con auriculares;
- «¿qué hay en mi pantalla?»;
- «¿qué reuniones tengo hoy?» y el aviso a −10 min;
- la RAM.

**Siempre:** aprobar el `push` o la copia del código al PC antes de cada sesión, y el `push` al cerrar la fase.

---

## 7. Notas del planner (lo que no comprobó)

- **No ejecuté nada.** C1–C9 y C11–C14 están sin comprobar.
- **Comprobé leyendo el código:**
  - C10 en parte (`IMAGE_MIMES`);
  - C7 en parte (`'utc'` ya se usa);
  - que `test_server` es `#[cfg(test)] pub(crate)`;
  - el tope de 8 KB de `RealRunner`;
  - que `Secrets` solo acepta nombres de `ProviderKind`;
  - que `is_key_char` no acepta `_`;
  - que `ensure_private_dir` sirve para `Reuniones`;
  - que `Router::new(vec![])` y `VoiceConfig::default()` existen;
  - que `base64` ya es dependencia;
  - que `Channel::MeetSummary` y `NoteSource::Meet` existen.
- **El código de referencia es el árbol actual**, con F3-U07b a medias (`voice/controller.rs` y `start.rs` sin commit), y sin F4-U04, U08a, U09, U10 ni U11. Las firmas que dependen de esas unidades están marcadas en C12.
- **Las decisiones son mías y no del `architect`:** §0.2 entero, partir U08 y los tres disparadores de SEC añadidos (U07, U03, U02 / U10).
- **Los tamaños (S, M, L) son estimaciones a ojo.**

---

## 8. Observaciones del planner al diseño

- **O-1 (seguridad / bloqueante si se confirma):** `is_key_char` (`dayana-common/src/secrets.rs:149`) no acepta `_`, y los *refresh tokens* y los `client_secret` de Google suelen llevarlo. Con F5.7 tal cual, `Secrets::load` rechazaría el archivo y Calendar no arrancaría. Propuesta: añadir `_`. `Debug` y JSON no lo escapan, así que el filtro del registro sigue funcionando. Afecta también a `is_valid_key` de F4-U08a (C5).
- **O-2:** el diseño pone `pw_record_target` en `voice/capture.rs`, que F3-U07b está cambiando ahora. Se puede construir en `meet/capture.rs` sobre `pw_record_system()` sin tocar ese archivo, y U07 queda libre de F3.
- **O-3:** `RealRunner` solo guarda 8 KB por canal (`exec.rs:51`), y el diseño pide 4 MiB para `pw-dump` y 64 KiB para `gh` / `glab`. El plan añade `CmdMode::CaptureUpTo(usize)` en lugar de un lanzador propio.
- **O-4:** `providers::test_server` es `#[cfg(test)] pub(crate)`, así que las pruebas con HTTP de Calendar y del *login* no pueden ir en `tests/calendar.rs`, como dice F5.11. Van dentro del crate, y en `tests/` solo lo puro.
- **O-5:** `VoiceState::Idle` también cubre la fase `Thinking` de una conversación por voz (`voice/mod.rs:83`). La regla de F5.5 («voz en reposo») dejaría a Meet cargar su Whisper local con el de la voz todavía vivo. El plan usa el estado combinado; a cambio, Meet espera también durante los turnos de texto.
- **O-6:** guardar el `Receiver` de `announce` en `VoiceLink` (que se comparte con un `Arc`) obliga a un `Mutex<Option<…>>`. El plan pone el `Sender` en `AlertStore` y el `Receiver` en `Controller`, y lleva «hay Meet» con un `watch` como `_lock`. U03b gana `voice/controller.rs` en sus archivos.
- **O-7:** el «portal doble sobre el par de sockets» de F5.10 necesita recibir `Response`, y la suscripción a señales pide `AddMatch`, que necesita un bus. El plan usa un *trait* de un método, con un doble en las pruebas, y deja el zbus real para la G3.
- **O-8 (pérdida de datos):** `save_config` de F4-U08a solo escribe `providers` y `voice`, así que guardar desde Ajustes borraría `[alerts] watch_repos`. U04 hace que se conserve, con su prueba.
- **O-9:** los ids de `AlertStore` vuelven a 1 tras el re-exec de `ReloadConfig`. Un `DismissAlert` viejo podría descartar un aviso nuevo. Arreglo barato: empezar en los milisegundos del arranque, como `ApprovalId` en F4-U10.
- **O-10:** hasta F3-U04, el aviso «La voz no arrancó: falta el detector» saldrá en cada arranque, además del estado «Voz no disponible» de F4-U11. Valorar omitirlo cuando la pieza que falta es el detector.
- **O-11:** el aviso de proveedores dice «La clave … no vale» también con `Payment`, que no es un problema de la clave. Propuesta: «<proveedor> pide pago» para `Payment`.
- **O-12:** con P-30, la línea «Recuerda avisar a los participantes» (U10) ya no la pide ningún RF. Se mantiene porque está en F5.11 y no cuesta nada; se puede quitar.
- **O-13:** se añade SEC a la G2 de U07 (ejecuta comandos), de U03 (D-Bus del sistema) y de U02 / U10 (D-Bus), por los disparadores de CLAUDE.md §7. El diseño no lo ponía.
- **O-14:** `Channel::MeetSummary` queda sin uso, pero se deja: está en el `CHECK` del esquema y quitarlo pide una migración.
- **O-15:** con P-27 = «Interno», ya no hacen falta la G3 de los 8 días (R-45) ni la comprobación de la regla de los 7 días. Solo queda la de los 3 días (R-46).

**Resolución (G0, 2026-11-14):** se aceptan todas tal como las aplica el plan. O-1: **sin efecto**, porque `_` ya era válido en `is_key_char` (`"._~+/=-"` lo contiene; lo detectaron SEC y PT en la G2 de F4-U08a). Quedan las pruebas de `_` como regresión. O-9: los ids de `AlertStore` empiezan en los ms del arranque (U01). O-10: sin aviso de la voz si solo falta el detector (U01). O-11: «<proveedor> pide pago» para `Payment` (U01). O-12: se mantiene la línea «Recuerda avisar a los participantes» (U10).
