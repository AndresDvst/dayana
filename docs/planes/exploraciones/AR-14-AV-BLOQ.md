# AR-14 (parte de voz) y AV-BLOQ · 2026-11-23

Exploración de `code-explorer`, solo leyendo, sobre la rama `integ-ar` (que incluye AR-03 y AR-06).

## A · AR-14: con los 3 proveedores caídos, la voz no avisa

- **Lo que hace hoy el bucle:** sí habla. Un `TurnError::Router(NoneAvailable)` llega como `ReplyError::Other(texto)` (`voice/controller/exec.rs:~467`). En `Thinking` dice el **texto técnico del router**, que es largo, lleva `;` y nombres internos.
- **El silencio del 17-11 seguramente era de STT:** sin red, Groq agotaba su plazo. Eso ya lo arregla AR-06 (`STT_FAILED`). Hay que confirmarlo en el registro del PC buscando `la voz no pudo transcribir`.
- **Decisión mínima:**
  - en `exec.rs`, un `TurnError::Router(_)` se convierte para la voz en una frase corta y fija, `NO_PROVIDERS` («Ningún proveedor de IA me contesta; inténtalo en un rato»), con el detalle en `warn!`;
  - la ventana y `--send` siguen con el texto del router (carril ef);
  - `Cancelled` sigue en silencio, y `TimedOut` y `Internal` siguen con su texto.
- **Pruebas:**
  - el mapeo de `reply()` con `NoneAvailable` da `NO_PROVIDERS`;
  - la frase no dice «Dayana» y tiene 80 caracteres o menos;
  - controles para `Cancelled` y `TimedOut`.

## B · AV-BLOQ: un aviso sonando termina al bloquear la pantalla (decisión de Andrés)

- **Lo que pasa hoy:** `on_lock` en `Idle` con un aviso sonando llama a `leave` → `rest`, que manda `ReleaseHelpers`. Eso mata a Piper y pone `announcing = 0`, así que el aviso se corta en seco.
- **Decisión mínima:** en `on_lock`, si `announcing > 0 && !replying`, quitar el `ReleaseHelpers`.
  - El micrófono se cierra igual (D-6).
  - El estado pasa a `PausedLocked`.
  - Los avisos encadenados también se dicen (P-28, CC-07.4).
  - El último `SpeechDone` suelta a Piper.
  - Con la pantalla bloqueada se ignora cualquier `Wake`.
  - Las respuestas «Con voz» se siguen cortando, como pide Andrés.
- **Pruebas:**
  - `(Idle, Locked)` con un aviso: hay `CloseMic` y no hay `StopSpeaking` ni `ReleaseHelpers`;
  - dos avisos encadenados;
  - un `Wake` ignorado;
  - `SpeechFailed`;
  - se reescribe `cancel_lock_or_a_resolved_approval_at_rest_forget_the_announcement` (es la única prueba que contradice la decisión).
