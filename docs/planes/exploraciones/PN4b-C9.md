# Exploración C9 de PN4b (`Dictate()`) · 2026-11-25

La hizo `code-explorer` leyendo `main` en `05a7634`, sin ejecutar nada.

**Decisión del orquestador:** se acepta que `step` pause la música al abrir la escucha del dictado, igual que con «Dayana» (§1, choque con el plan).

### 1. El bucle de voz

**Estados** (`voice_loop/mod.rs:250-275`): `Idle`, `Listening{deadline, speech, cap}`, `Transcribing{deadline, start}`, `Thinking`, `Speaking`, `FollowUp`, `Muted` y `PausedLocked`.
- `Phase` (`mod.rs:96-108`) añade `Deaf`, que no es un estado. `phase()` lo da en `Idle` cuando `lp.deaf` (`mod.rs:371`, `handlers.rs:440`).

**Idle a Listening hoy** (`transition.rs:228-256`):
- `(S::Idle, Event::Wake)` pone `lp.state = listening(now)` (`transition.rs:478`: 8 s sin voz, tope de 60 s).
- Emite `SetMode(Listen)` y `PublishState(Listening)`, más `StartHelper` si `stt_local` o hay una aprobación pendiente.

**Eventos y órdenes:** `step(lp, now, Event) -> Vec<Command>` (`mod.rs:386`) es puro. Llama a `transition` y después pone en un solo sitio:
- **`Cue(Start)`:** delante de todo `SetMode(Listen)` (`mod.rs:408-419`).
- **`Cue(End)`:** cuando se deja de escuchar con `SetMode(DetectorOnly)` (`mod.rs:420-435`).
- **`PauseMedia` / `ResumeMedia`:** al salir y volver al reposo (`mod.rs:438-445`).

**Choque con el plan:** el plan descarta «pausar la música al dictar», pero `step` la pausa sola al pasar de `Idle` a `Listening`.
- Hay que aceptarlo o excluirlo en `step`. Mi recomendación es aceptarlo: es el mismo comportamiento que con «Dayana».

### 2. Patrón de `Preview` y `SayReply`

- **`Preview`:**
  - Se admite en `(Idle | Muted | PausedLocked, Preview) if lp.phase() != Deaf` (`transition.rs:134-148`).
  - Cualquier otro caso cae en `(_, Preview(_))` y devuelve `vec![]` con un `debug!` (`transition.rs:149-152`).
- **`SayReply`:**
  - La condición `ready` está en `transition.rs:160-182`: sin `Deaf`, `!lock_closed`, `lock == Unlocked`, `!meet`, `pending.is_none()` y `!previewing`.
  - Fuera de ella, `(_, SayReply)` hace `vec![]` (`:183`).
- **Qué copiar y qué cambiar para `Dictate`:**
  - **Orden de los brazos:** el brazo de `Dictate` debe ir **antes** de `(S::Muted | S::PausedLocked, _) => vec![]` (`:210`). Si no, un `Dictate` en `Muted` se traga sin contestar.
  - **Respuesta obligada:** `Dictate` nunca puede devolver `vec![]`. Si no se cumple la condición, debe devolver `vec![Dictated(Err(Busy))]`. Si no, el `oneshot` y la llamada D-Bus quedan colgados.
  - **Condiciones que añadir** a las de `SayReply`:
    - `state == Idle`;
    - `announcing == 0` y `!replying`;
    - `own_turn.is_none()`: si no, hay un `Reply` guardado o un turno vivo.

### 3. Cada evento mientras se dicta

| Evento | Qué hace hoy | Qué hay que hacer |
|---|---|---|
| `Approval(Some)` | `on_approval` (`handlers.rs:198-275`) anota `pending`. En `Listening{speech:Some}` y `Transcribing` marca `start.approval = true`. | Cortar el dictado en la entrada. |
| `Cancel` | `transition.rs:107-118` llama a `rest` y sube `turn`, así que un `Heard` rezagado se ignora (`:65-77`). | Añadir `Dictated(Err(Cancelled))`. |
| `Lock` | `on_lock` (`handlers.rs:111`). `Locked` hace `leave` → `rest`. `Unknown` **no cierra** y la escucha sigue. | Cortar con cualquier valor distinto de `Unlocked`. |
| `Meet(true)` | `on_meet` (`handlers.rs:178`) no toca `Listening`. | Cortar. |
| `Muted(true)` | `transition.rs:91-106`: estado `Muted`, `CloseMic`, `StopSpeaking`, `ReleaseHelpers`. | Añadir `Dictated(Err)`. |
| Vencimiento | Tick en `Listening` (`:359-372`) y `Transcribing` (`:373-376`): `deliver().unwrap_or_else(rest)`. | Añadir `Dictated(Err)`. |
| `Deaf`, `VadFailed`, `Recovered` | `:387-390`, a `rest`. | Añadir `Dictated(Err)`. |
| `Wake` | `(Transcribing, Wake)` (`:257-295`) abre `Listening` normal. | Cortar el dictado. |

**Recomendación:** poner un único «cierre del dictado» en `step()` (`mod.rs:386`), como el de `Cue`.
- Con el flag `lp.dictating` activo y sin `Dictated` ya emitido, si el estado ya no es `Listening` ni `Transcribing`, se añade `Dictated(Err(Cancelled))` y se apaga el flag.
- Así no depende de que cada brazo se acuerde.
- Cubre `Cancel`, `Muted`, `Lock` y los plazos. `Wake` y `Approval(Some)` no cambian el estado y piden corte explícito.

**Dónde se emiten `Cue` y `ReleaseHelpers`:**
- **`Cue`:** `step` lo pone solo (`mod.rs:408-435`).
- **`ReleaseHelpers`:** viene de `rest()` (`handlers.rs:475-483`).
- El `Cue(End)` solo se inserta si hay `SetMode(DetectorOnly)`, y `rest` lo trae siempre. Para el éxito hay que devolver por `rest` igualmente.

**`Transcribe` y `Heard`:**
- **Petición:** sale en `Phrase` con `{local_only: start.approval || pending.is_some(), turn}` (`transition.rs:333-358`).
- **Vuelta:** `Heard` llega a `transition.rs:398-403`.
  - Con aprobación en la frase va a `on_answer` (**produce `Command::Answer`**, `handlers.rs:335`).
  - Si no, va a `on_heard`, que produce `Enqueue` (`handlers.rs:49-65`).
- **Riesgo crítico:** el brazo `Heard` del dictado debe ir **antes** de esos dos, con `if lp.dictating`, y no puede llegar a `on_heard` ni a `on_answer`.
  - Tampoco debe tocar `text::kind`, que convierte «para» o «¿estás ahí?» en acciones.

### 4. Controlador y `VoiceLink::request_preview`

**`request_preview` (`daemon.rs:323-330`):**
1. Hace `previewing.swap(true)`, y si ya era `true` devuelve `Err(PreviewBusy)`.
2. Publica con `preview.send_replace(Some(sample))`.
3. En el controlador, `() = changed(&mut x.previews)` (`controller.rs:89-98`) recoge la muestra y entrega `Event::Preview`. Con Meet suelta el hueco.
4. `exec.rs:179-186` libera el hueco con `finish_preview` cuando `previewing()` pasa a `false`.
5. `stop_voice` también lo libera (`exec.rs:434`).

**Sin controlador de voz:** `Preview` no lo comprueba. `say_reply` sí (`daemon.rs:345-351`, `receiver_count() == 0`), y es el patrón a copiar.

**`take_say_reply` (`daemon.rs:354-362`):** usa `send_if_modified` + `take()`, que sirve con un valor que no sea `Clone`.
- El `oneshot::Sender` es `!Clone`, y `watch::Sender<Option<oneshot::Sender<..>>>` funciona igual.

**Reparto de `Command` (`exec.rs:204-343`):** hay que añadir un brazo `Command::Dictated(r) => self.dictated(r)`.
- Necesita un campo `dictation: Option<oneshot::Sender<Result<String, DictateError>>>` en `Exec`, y saneado y `finish_dictation()` al responder.
- `Exec::stop_voice` y `close` deben contestar `Err` y liberar el hueco, y `Drop` del sender debe dar error (`RecvError`).

**Ramas del `select!` (`controller.rs:99-114`):** copiar la de `say`, incluido `catch_up(&mut x).await` (`controller.rs:179-207`).
- Es obligatorio por RF-05.4: entrega antes Meet, bloqueo y aprobación pendientes, para no abrir el micro con una aprobación ya pendiente.

**Detección de «quien llamó se fue»:** hay que añadir una vía de cancelación. Mejor un `cancel_dictation()` propio que `voice.cancel()`, para no cortar habla ajena. El controlador lo traduce a `Event::Cancel` solo si `dictation.is_some()`.

### 5. Método D-Bus nuevo

**Definición en `dbus.rs`:**
- Los métodos van en `#[zbus::interface] impl Service` (`dbus.rs:164`). El modelo es `preview_voice` (`:284-315`).
- Empieza con `self.check_caller(Method::X, &hdr, conn).await?` (`:293`).
- `check_caller` está en `dbus.rs:983-1045`.

**Detección de que quien llamó se fue:**
- **`sender_gone(&hdr, conn)`** (`dbus.rs:929`): `tokio::select!` con `biased` (`dbus.rs:739-749`).
- **En pruebas:** se simula cancelando `service.test_gone` (`dbus.rs:160`, `:836`).
  - Ejemplos en `dbus_aloud_tests.rs:232` y `dbus_voices_tests.rs:402`.

**`policy/caller.rs`:**
- Añadir `Method::Dictate` en el enum (`:420-428`).
- En `allowed()` (`:483-572`), sin `_ =>`, solo `Window`:
  - `(Method::Dictate, Window) => true`;
  - `(Method::Dictate, Island | Terminal | SudoWindow(_)) => false`.
- En la tabla de pruebas internas (`:1300-1470`):
  - el `match` `expected` (`:1369-1390`);
  - la lista de métodos (`:1397-1416`);
  - la lista de `Terminal` (`:1447-1467`).

**`tests/security_callers.rs`:**
- `METHODS: [Method; 20]` (`:32-53`): pasa a 21, o más según cómo quede PN2a.
- El `match` de `terminal_can_only_send_text_and_cancel` (`:69-89`).
- El test de «solo la ventana» (`:671`).

**Proxy en `dbus_api.rs`:** junto a `preview_voice` (`:220-226`) va `fn dictate(&self) -> zbus::Result<String>;` y su prueba de contrato (`:506-512`).

### 6. Pruebas modelo y dónde poner las nuevas

- **`crates/dayana/tests/voice_loop.rs`** (unas 3 000 líneas). Es el mejor sitio para las pruebas puras del bucle.
  - El *harness* `H` (`:37-107`) tiene `reach(h, Phase)` (`:195`) y `ALL` (`:158`).
  - Hay bloques de `Preview` en `:2856-3074`.
  - Los helpers `enqueues()` (`:148`) y `transcribes()` (`:140`) sirven directamente para `dictated_yes_never_answers_an_approval`.
- **`voice/controller/tests.rs`:** `exec()` (`:91`) y `Sampler`.
  - `start_preview` (`:454`) y las pruebas de `:459-580` son el modelo de la prueba del hueco y de la liberación al parar la voz.
- **`dbus_preview_tests.rs`:** la prueba D-Bus modelo.
  - Crear un `dbus_dictate_tests.rs` nuevo, registrado con un `#[path]` nuevo junto a `dbus.rs:1786-1811`.
  - Usa `test_caller` y `test_gone`.
- **`tests/voice_approval.rs`:** el modelo de RF-05.4 de aprobaciones por voz, para consultar.

### 7. Riesgos y choques

1. **Un «sí» dictado:** los caminos a `Answer` (`handlers.rs:335`) y a `Enqueue` (`handlers.rs:58`) son los dos brazos `Heard` de `transition.rs:398-403`.
   - El brazo del dictado debe ir antes de ellos.
   - Una aprobación que aparece a mitad también marca `start.approval`, así que el dictado debe cortarse en `on_approval`.
   - `Wake` en `Transcribing` abre una escucha normal y mantendría el flag. Hay que apagarlo.
2. **`Fallback::transcribe` con `local_only: false`:** respeta RF-02.1.
   - `fallback.rs:71-130` usa el remoto de Ajustes si hay y no está enfriado, y cae al local si falla.
   - `Fallback::new` / `has_remote` (`fallback.rs:49-61`) lo confirman.
   - Con el remoto, solo sale el audio grabado tras el botón (RF-02.1c).
3. **CC-01.3:** `rest()` trae `ReleaseHelpers`, que llama a `release_stt` y `speaker.release` (`exec.rs:222-226`).
   - Si el dictado acaba por un camino que no pase por `rest`, el ayudante se queda cargado.
   - El cierre centralizado en `step` debe asegurar un `ReleaseHelpers`.
4. **Texto en el registro:** `Command` deriva `Debug`. Un `Dictated(Ok(String))` volcaría el texto dictado a cualquier `{:?}`.
   - Envolverlo en un tipo con `Debug` redactado, como `Audio` (`mod.rs:88`).
5. **`StartHelper`:** con `stt_local`, `Dictate` también debe emitirlo, como `Wake` (`transition.rs:244`).

### Archivos y firmas propuestas

**Archivos que toca PN4b:** los de la lista del plan, más `crates/dayana/src/dbus_dictate_tests.rs` (nuevo) y el `#[path]` en `dbus.rs`. Las pruebas del bucle van en `tests/voice_loop.rs` (sin `voice_loop/mod.rs` aparte del tipo). La lista del plan (`tests/voice.rs`) no es el sitio.

```rust
// voice_loop/mod.rs
Event::Dictate                                   // sin payload
Command::Dictated(Result<Dictation, DictateError>) // Dictation(String) con Debug redactado
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictateError { Busy, Cancelled, NothingHeard, Failed }
// VoiceLoop: campo dictating: bool

// daemon.rs
pub struct DictateBusy;   // opcional; o reutilizar DictateError::Busy
impl VoiceLink {
  pub(crate) fn request_dictation(&self)
      -> Result<oneshot::Receiver<Result<String, DictateError>>, DictateError>; // Busy | sin controlador
  pub(crate) fn take_dictation(&self) -> Option<oneshot::Sender<Result<String, DictateError>>>;
  pub(crate) fn finish_dictation(&self);   // libera el AtomicBool
  pub(crate) fn cancel_dictation(&self);   // la ventana se fue
}

// dayana-common/dbus_api.rs
fn dictate(&self) -> zbus::Result<String>;
```

**Errores D-Bus:** `Busy` → `LimitsExceeded`, voz apagada → `Failed("La voz no está disponible")`.
