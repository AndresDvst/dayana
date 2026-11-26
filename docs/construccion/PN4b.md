# PN4b · `Dictate()`: dictar con el micrófono, sin encolar ni aprobar (CC-13.7, RF-02.1, RF-02.1c, RF-05.4)

**Fecha:** 2026-11-25 · **Fase:** peticiones nuevas (PN-4, carril aa, voz) · **Requisitos:** PN-4 (petición nueva de Andrés), CC-13.7, RF-02.1, RF-02.1c, RF-05.4, CC-10.2, CC-11.15, CC-01.3. **Plan:** `docs/planes/peticiones-nuevas.md`, unidad PN4b. **Exploración:** `docs/planes/exploraciones/PN4b-C9.md`. **Código:** `157bcc5` y `42951b2`, en la rama `pn4b` (con fusiones de `main`, `6093df0` y `f174088`).

**Estado:** RED, GREEN, ronda de arreglos de G2 y G1 en la rama ✅. **Pendiente de fusión en `main` tras PN2a** (las dos tocan `policy/caller.rs`, `dbus_api.rs` y `tests/security_callers.rs`). G1 ×3 en `main` y G3 en el PC pendientes (la G3 necesita la ventana de PN4c).

## Qué se construyó y por qué

Petición nueva de Andrés (PN-4): dictar con el micrófono y recibir el texto, para que la ventana lo meta en la entrada sin enviarlo. Es **solo dictar** (CC-13.7): no se guardan archivos de audio. Sigue RF-02.1 (Whisper de Ajustes, con respaldo local) y RF-02.1c (sin audio anterior al pulsar). RF-05.4 manda: un dictado **nunca** contesta una aprobación ni encola una orden. Afectan además CC-10.2 y CC-11.15 (pitidos de escucha), y CC-01.3 (RSS en reposo, que se mide en la G3).

## Qué hace

- **Método D-Bus `Dictate() -> s`**, solo para la ventana (`Method::Dictate`, en `policy/caller.rs`). Island, Terminal y SudoWindow reciben `AccessDenied`.
- **Solo abre en reposo, con oído, sin bloqueo, sin Meet, sin aprobación pendiente, sin turno de voz, sin aviso, sin muestra y sin «Con voz»**. Si no, responde `Busy`.
- **Abre igual que «Dayana»:** pitido de inicio, y pausa la música. Esto último **cambia el plan**: PN4b lo descartaba, pero el orquestador lo aceptó (exploración C9, §1). Es el mismo comportamiento que con «Dayana».
- **Sin el audio de antes de pulsar** (`Mode::Dictate` en `voice/capture/thread.rs`, RF-02.1c).
- **Transcribe** con el Whisper de Ajustes y respaldo local (RF-02.1).
- **Devuelve el texto saneado** (`clean_line`, 2 000 caracteres, `Dictation::into_clean`), **sin encolarlo ni contestar aprobaciones**. El brazo `Heard` del dictado va antes de `on_answer` y `on_heard`, y no pasa por `text::kind`: «para» o «sí» dictados no son órdenes.
- **Cortes:** una aprobación, `Cancel`, el bloqueo, Meet, silenciar, «Dayana» (solo corta: no abre otra escucha) y los fallos del micrófono. `Deaf` no tira una transcripción en curso.
- **El texto nunca va al registro:** `Dictation` tiene `Debug` redactado y su campo es privado.
- **Errores distinguibles por variante D-Bus** (`dbus.rs`, `dictate_error`):

| Motivo interno | Error D-Bus | Significado para la ventana |
|---|---|---|
| `Busy` | `LimitsExceeded` | Dayana está ocupada |
| `NothingHeard` | `TimedOut` | no te oí |
| `Cancelled` | `Disconnected` | el dictado se cortó |
| `Unavailable` | `NotSupported` | la voz no está disponible |
| `Failed` | `Failed` | no se pudo transcribir |

- **Ningún dictado queda sin respuesta:** `Exec::drop_dictation()` en `close()`, `stop_voice()` y `Drop`, y una doble comprobación en `request_dictation`. Si el demonio o la voz caen, quien llama recibe error y el hueco queda libre.

## Archivos

- `crates/dayana/src/voice/voice_loop/mod.rs`, `transition.rs` y `handlers.rs`: estado `dictating`, cortes, brazo `Heard` del dictado, `Dictation` con `Debug` redactado.
- `crates/dayana/src/voice/controller.rs` y `controller/exec.rs`: hueco único, `Command::Dictated`, `drop_dictation`, `cancel_dictation`.
- `crates/dayana/src/voice/controller/tests.rs`: pruebas del controlador.
- `crates/dayana/src/voice/capture/thread.rs`: `Mode::Dictate` (sin audio previo).
- `crates/dayana/src/daemon.rs`: `VoiceLink::request_dictation` y la vuelta del texto.
- `crates/dayana/src/dbus.rs` y `crates/dayana/src/dbus_dictate_tests.rs` (nuevo): método, `dictate_error` y 9 pruebas D-Bus.
- `crates/dayana/src/policy/caller.rs`: `Method::Dictate`, solo `Window`.
- `crates/dayana-common/src/dbus_api.rs`: proxy `dictate()` y su prueba de contrato.
- `crates/dayana/tests/voice_loop.rs`, `tests/voice.rs` y `tests/security_callers.rs`: pruebas de extremo a extremo y de permisos.

## Pruebas y verificación

- **RED:** 33 pruebas nuevas que fallaban por la razón correcta: 18 del bucle, 6 del controlador y 9 de D-Bus.
- **GREEN:** las 33 pasan tras la implementación.
- **Tras la ronda de arreglos, G1 en la rama:** `cargo fmt --all -- --check` ✅, `cargo clippy --all-targets --all-features -- -D warnings` ✅, `cargo deny check` ✅, **4 511 pruebas del workspace sin fallos**, `git ls-files -o -i --exclude-standard crates/` vacío y 3 `allow(unsafe_code)` (solo las excepciones de ADR-22).
- **Banco de voz:** no hace falta. PN4b no toca `dayana-voice`.
- **G1 ×3:** se hace al fusionar en `main`, tras PN2a.

## Hallazgos de la revisión y cómo se resolvieron

G2 completa (R, SF, PT, SEC y TD).

- **Ronda 0:**
  - TD: APTO, con 4 MEDIO.
  - SF: APTO, con 3 MEDIO.
  - SEC: APTO, con 2 MEDIO.
  - **PT: NO APTO, ALTO.** Ninguna prueba pasaba por `run`, así que se podía quitar `catch_up` sin que fallara nada.
  - **R: NO APTO, ALTO.** Un `Dictate` durante el apagado de la voz se quedaba sin respuesta y dejaba el hueco ocupado para siempre.
- **Ronda 1 (`42951b2`):**
  - Los 2 ALTO.
  - Los MEDIO: audio previo al pulsar, texto vacío → `NothingHeard`, marca de cancelación vieja → `mark_unchanged`, campo privado de `Dictation`, y errores distinguibles con `Unavailable`.
  - El BAJO: `Deaf` en `Transcribing`, `SttError::Cancelled` y un comentario recolocado.
  - Mutaciones comprobadas por el implementador: quitar `catch_up`, el barrido del `Drop`, `mark_unchanged` o el anillo vacío hace fallar una prueba.
- **Re-revisión de los ALTO:** R y PT, APTO.

**MEDIO justificados sin arreglar:**

- **TD M4:** `dictating` es un `bool` paralelo al estado. Queda marcado con `// shortcut:` en su declaración (`voice_loop/mod.rs`).
- **SEC M2:** no hay límite de dictados por minuto. Solo la ventana puede llamar, y siempre suenan el pitido y la isla muestra «escuchando».

**BAJO pendientes:**

- No hay prueba de la carrera entre publicar y `Drop` con hilos reales. Está cubierta por razonamiento.
- Las variantes `fdo` reutilizadas (`TimedOut`, `Disconnected`) también las podría dar el bus, así que un error de bus con ese nombre se confundiría con un dictado fallido.
- Un aviso de corte de un dictado A podría cortar un dictado B en una carrera muy estrecha.
- Los ayudantes `request_dictation_for_test` y `cancel_dictation_for_test` son `pub` con `#[doc(hidden)]`, como los existentes.
- `DictationSlot` aún lleva `String`.

## Atajos (`shortcut:`) y pendientes

- `shortcut:` de `dictating` en `crates/dayana/src/voice/voice_loop/mod.rs`: un `bool` paralelo al estado. Pasarlo a un propósito dentro de `Listening` y `Transcribing` cuando se toque el bucle.

## Para c4 (PN4c)

- El cliente necesita un **plazo de más de 105 s**: 60 s de escucha más 45 s de transcripción. zbus usa 25 s por defecto.
- Distinguir los errores por variante, según la tabla de «Qué hace».
- Ya está escrito en `docs/planes/peticiones-nuevas.md`, en el objetivo de PN4c.

## Cómo comprobarlo a mano

Hasta que esté la ventana de PN4c no hay botón. La G3 en el PC se hace con PN4c. Pasos en `ENELPC.md`, sección «PN4b»:

1. Dictar con el Whisper de Ajustes (NVIDIA) y con `stt = local`. El texto debe aparecer sin enviarse.
2. Con una aprobación pendiente, dictar → «ocupada» (`LimitsExceeded`).
3. Aparece una aprobación a mitad de un dictado → el dictado se corta.
4. Decir «Dayana» a mitad → se corta y no abre otra escucha.
5. Silenciar a mitad → se corta y el botón se apaga.
6. Medir RSS en reposo tras dictar y 30 s: **≤ 100 MB** (CC-01.3).

## Fusión en `main` (2026-11-26)

- Se fusionó tras PN2a (`9129f3d`) en `c94307b`. Al traer `main` hubo un conflicto solo en los comentarios de `crates/dayana/tests/security_callers.rs`; lo resolvió `build-error-resolver` dejando las dos pruebas (`dictate_is_only_for_the_window` y `send_is_only_for_the_window`) y `METHODS` con 21 métodos.
- G1 ×3 en la rama con `main` dentro: fmt ✅, clippy ✅, `cargo deny` ✅, **4 584 pruebas ×3 sin fallos**. No toca `dayana-voice`, así que no hace falta el banco.
