# Exploración de MB-17e, «Con voz» (carril 2) · 2026-11-16

`code-explorer` hizo esta exploración solo leyendo código. Los números de línea son de `main` y del worktree de MB-07b de ese día: sirven para orientarse, pero pueden cambiar.

## Decisiones del orquestador

- **Se parte en dos:**
  - **MB-17e-d**, el demonio, después de fusionar MB-07b, porque toca los mismos sitios: `Event`, `transition.rs`, el `select!` del controlador, `VoiceLink` y las tablas de `caller.rs`.
  - **MB-17e-u**, la ventana (`window/dbus.rs` y `window/conversation.rs`), cuando exista el método en el proxy.
- **Nombre:** ya existe `Event::Reply { turn, result }`, la respuesta de un turno de voz. El evento nuevo se llama **`Event::SayReply(String)`** y reutiliza `Command::Speak`. Hay que corregir los nombres del plan, de ADR-47 §7 y de R-91, que hablaban de `Reply`.
- **Canal:** se copia el patrón de MB-07b. Es un `watch<Option<String>>` en `VoiceLink`, que se vacía al recogerlo con `send_replace(None)`, por CC-01 y por privacidad. Si llegan dos respuestas, gana la última. Es un desvío del «capacidad 1, `try_send`» del plan. No se usa el canal de `announce`, porque los avisos sí hablan en `PausedLocked`.
- **Cuándo se dice:** solo en `Idle` y `Muted`, y si la fase no es `Deaf`. NO se dice:
  - si `lock_closed` está puesto; un `Muted` con la pantalla bloqueada lo tiene, y el plan no lo mencionaba;
  - si el bloqueo no es `Unlocked`, es decir, también si es `Unknown`: así falla cerrado, como las aprobaciones, porque el plan dice «nunca con la pantalla bloqueada»;
  - con Meet activo;
  - con una aprobación pendiente (`pending`);
  - mientras suena una muestra (`previewing`).
  - En esos casos se descarta con un `debug!` sin el texto.
- **Cómo se dice:** igual que un `Announce`: `announcing += 1`, `announce_echo |= names_dayana`, `Speak` y ningún cambio de fase.
  - No pasa a `Speaking`. Si lo hiciera, el `SpeechDone` abriría `FollowUp`, que es escucha, y saldría del reposo.
  - Por tanto, **no pausa la música (MA-06)**, igual que un aviso. Se comprueba en la G3.
- **RF-05 / ADR-25:** `SayReply` no toca `asking` ni `asked`. Una pregunta solo cuenta como oída en `(Speaking, SpeechDone)` mediante `say_it`. Un «sí» después de un `SayReply` no aprueba nada; lo fijan las pruebas de `voice_approval.rs`.
- **El demonio** (`dbus.rs`): el cuerpo de `send_text` pasa a un método privado de `Service` con `(method, aloud)`. `send_text_aloud` lo llama con `(Method::SendTextAloud, true)`. Solo se habla si el turno salió bien y la respuesta no está vacía: un error o un emisor que desaparece no hablan.
- **Permisos:** solo `Window`. `Terminal` puede usar `SendText`, pero no puede hacer hablar al PC.
- **El corte:** `spoken_reply(&str) -> Option<String>` en `voice/text.rs`. Toma frases enteras (con `tts::sentences`) hasta 800 caracteres y, si sobra algo, añade «El resto está en la ventana». Si no queda ninguna frase, da `None` y no habla.
  - `// shortcut:` los bloques de código se leen en voz alta, porque `sentences` solo quita los marcadores de markdown.
- **Riesgos para la G3:**
  - una respuesta que contenga «Dayana» y «sí»: el eco solo se ignora mientras suena;
  - `pgrep piper` vacío al terminar;
  - RSS en reposo ± 1 MB.

## Pruebas RED (resumen)

- **`tests/voice_loop.rs`:**
  - se dice en `Idle` y `Muted`, y no en el resto de estados ni con bloqueo, Meet, `pending` o `previewing`;
  - al terminar, `ReleaseHelpers`; `Cancel` y «Dayana» cortan; el eco se ignora;
  - ni `PauseMedia` ni `ResumeMedia`;
  - el corte a 800 caracteres; un texto sin frases no habla.
- **`tests/voice_approval.rs`:** después de `SayReply`, un «sí» no da `Answer`, y `asked` sigue en `None`.
- **`caller.rs` y `tests/security_callers.rs`:** `Method::SendTextAloud` solo para `Window`, en las tres tablas.
- **`dbus_tests.rs`:**
  - un llamador sin permiso no llega a la cola;
  - un turno bueno publica el texto, y un error, un emisor que desaparece o un texto vacío no;
  - `SendText` no publica nada.
- **El controlador:** recoge, habla y libera Piper; con Meet descarta; el texto se vacía del enlace.
- **`dayana-common`:** la prueba de contrato del proxy.

## La ventana (MB-17e-u)

- `Order::Send` gana `aloud: bool` (es más pequeño que un `Order::SendAloud`), y hay que tocar `refuse` y `call`.
- El `ToggleButton` «Con voz» (`conversation.rs:67-77`) pasa a ser un campo de `Conversation`.
- Se oculta con la voz apagada (`heard`) y está apagado al abrir.

## G2 de MB-17e-d: lo que se justifica por escrito (2026-11-16)

- **El ALTO de SF: «`SendTextAloud` devuelve `Ok` aunque la respuesta no se diga».** Se justifica por la decisión del plan aprobada en el G0 (mejoras-pc-plan.md, MB-17e, «Se descarta: … un aviso de "no lo dije"»).
  - «Con voz» es de mejor esfuerzo, y la respuesta siempre aparece escrita en la ventana.
  - El caso principal, la voz apagada, lo cubre MB-17e-u ocultando el botón «Con voz».
  - Los otros casos tampoco se dicen, a propósito: pantalla bloqueada, Meet, una aprobación pendiente o una muestra sonando.
  - **Su parte de privacidad SÍ se arregla:** sin receptor no se publica, así que la respuesta no se queda en memoria.
  - Si el usuario quiere el aviso, sería un cambio del contrato: una señal `VoiceSkipped` con un motivo fijo y solo para el emisor.
- **Frases de más de 800 caracteres:** no pueden darse. `tts::sentences` ya corta cada frase a `MAX_SENTENCE_CHARS` (200).
