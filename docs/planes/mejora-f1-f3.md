# Mejora de las fases 1, 2 y 3 (objetivo: ≥ 4,5)

**Origen.** El 2026-11-15, tres `agent-evaluator` dieron estas notas: F1 4,2, F2 4,2 y F3 3,9. No encontraron ningún error CRÍTICO ni ALTO. El usuario pide «corregir todo».

**Reglas:** las de siempre (CLAUDE.md §7): pruebas primero, G1, G2 con R, SF, PT y SEC cuando toca, y una bitácora por unidad.
- Cada unidad va en su propio worktree y se borra al fusionarse, con aprobación.
- La otra sesión (F4/F5) trabaja en `segment.rs`, `voice/capture.rs`, `meet/*`, `voice_stt.rs`, `config.rs` y los Ajustes de `dayana-ui`. Estas unidades no los tocan.

## Unidades

| ID | Fase | Qué | Archivos | Revisores |
|---|---|---|---|---|
| M1 | F1 | **Respaldo entre proveedores.** (a) Enfriamiento escalonado de `Transient`: 30 s → 2 min → 10 min por posición, que vuelve a 30 s tras un éxito. (b) El tercer proveedor siempre se prueba dentro de `TURN_BUDGET`: el reintento lento solo se hace si queda tiempo para las posiciones que faltan. (c) `NoneAvailable` da el último error real si nadie está enfriando. (d) `ContextTooLong` prueba la siguiente posición antes de compactar. | `providers/router.rs`, `tests/router.rs` | R, SF, PT, SEC |
| M2 | F2 | **Ejecución.** (a) Tras SIGKILL, la espera tiene plazo. Si no se puede matar el grupo (un hijo root lanzado con `pkexec`, que da EPERM), no se espera al hijo: el turno vuelve con «sigue en segundo plano» y el *subreaper* lo recoge al terminar. (b) `drain` con tope de volumen: pasado el tope se mata el grupo. | `exec.rs`, `tools/command.rs`, pruebas | R, SF, PT, SEC |
| M3 | F2 | **Registro antes de apagar.** La fila de `actions` de `poweroff`, `reboot` y `logout` se escribe ANTES de lanzar la orden, como «pedido», y se completa después si el demonio sigue vivo (RF-08.3). | `tools/system.rs`, `agent/turn.rs`, `dayana-common/db.rs` si hace falta | R, SF, PT, SEC |
| M4 | F3 | **Robustez de la voz.** (a) La vigilancia del bloqueo reintenta con espera si `org.gnome.ScreenSaver` no responde al arrancar. (b) Un fallo al cargar Silero se reintenta con espera, en lugar de quedar sorda la voz hasta reiniciar. (c) El «sí» por voz solo acepta confirmaciones explícitas: se quitan «vale», «claro», «ok» y «dale», y quedan «sí», «sí, hazlo», «adelante», «confirmo» y «apruebo». | `voice/lock.rs`, `voice/start.rs`, `voice/text.rs`, pruebas | R, SF, PT, SEC |
| M5 | F3 | **Pruebas de la voz.** (a) Prueba de la cadena real detector → Silero → segmentador con audio sintético. Si necesita ONNX Runtime y el modelo, va con `#[ignore]` y se ejecuta aparte en la G1. (b) Las esperas de reloj real de `tests/voice.rs` pasan a `until(...)` donde se pueda. | `tests/voice*.rs`, nuevo `tests/voice_chain.rs` | R, PT |
| M6 ✅ | — | **Documentos** (hecho el 2026-11-15; TD B2-B6 quedan «a verificar», porque no está el informe original). F1-cierre (la aserción contra `REPLY_TIMEOUT` ya no existe), la fila de F2 en el tablero, las cifras de F3-cierre (líneas y número de `shortcut:`) y el estado de TD B2-B6 en el plan de F2. | `docs/` | — (orquestador) |
| M7 | F1-F3 | **Partir los archivos grandes y repasar los 113 `shortcut:`**, sin cambios de comportamiento. Añadido por M6: unificar el literal `UNKNOWN_TOOL` (`tools/mod.rs:133`) y el segundo `CANCELLED` (`tools/system.rs:36`): `turn.rs`, `db.rs`, `fs.rs`, `blacklist/mod.rs`, `voice_loop.rs`, `capture.rs`, `tts.rs` y `vad.rs`. | varios | R, PT |

| M8 | F3 | **G3 de voz en el PC (2026-11-15): fallos silenciosos y ruido.** (a) Una frase que se descarta (pasa de `MAX_PHRASE_FRAMES`, ~29 s, o se cierra demasiado corta) y un texto oído que `text::kind` no reconoce (`None`, `voice_loop.rs` ~779) vuelven a reposo sin ninguna línea en el registro, ni con `DAYANA_DEBUG`: deben registrar un `info!` con el motivo y la duración. (b) Al cargar Silero, onnxruntime escribe unas 567 líneas «Schema error: … already registered»: bajar su nivel de registro a aviso o error. | `voice/voice_loop.rs`, `voice/capture.rs`, `dayana-voice/src/vad.rs` | R, SF, PT |
| M9 🔄 | F3 | **P-20 por el micrófono limpio (WebRTC).** *Hecho en el PC el 2026-11-15: umbral 0,60, 90 % y 0 falsas en 10 min; falta confirmarlo en el uso real.* Era la entrada y la ganancia, no el micrófono (ver fase-3 §4.2). Hay que grabar referencias, positivos, parecidas y ambiente por `dayana_microfono_limpio`, con la guía `docs/guias/grabar-microfono-limpio-P20.md`, pasar el banco en el PC y fijar el umbral. | `~/.local/share/dayana/models/wake/` del PC, con aprobación; documentos | — |
| M10 | F3 | **Dayana graba del micrófono limpio.** `pw-record --target dayana_microfono_limpio`. Si esa fuente no existe, la entrada por defecto, con un `warn!` que lo diga. El instalador (F6) instala `60-dayana-microfono-limpio.conf` y reinicia PipeWire, con aprobación. Así la entrada por defecto del usuario no cambia. | `voice/capture.rs`, pruebas; F6 | R, SF, PT, SEC |

| M11 | F3 | **Silenciar y reactivar deja la voz sorda (reproducible, G3 en el PC, 2026-11-15).**
  - **Cómo se reproduce:** con la voz funcionando, Silenciar en la isla y luego Activar escucha; ningún «Dayana» se detecta hasta reiniciar el demonio. Visto dos veces con el demonio *release* de `faabe7f` y el micrófono limpio.
  - **Lo que muestra el registro** (`target/daemon-silencio-fallo-2.log` del PC):
    - el primer `SetMuted true` llega con un turno en marcha, y a la 1,5 s llega otro;
    - un `Cancel()` y la «respuesta» del turno llegan con la voz silenciada;
    - **nace un `pw-record` nuevo estando silenciada**, antes del `SetMuted false`;
    - desde ahí no hay detecciones ni avisos del vigilante.
  - **Estado del proceso:** los hilos de ese `pw-record` están en `epoll_wait`, sus enlaces con la fuente limpia están activos y el hilo `dayana-audio` sigue en `poll` con la tubería abierta. Otro `pw-record` lanzado a mano sí recibe datos.
  - **Qué hay que hacer:** encontrar qué lanza la captura con la voz silenciada (¿una carrera entre `stop_thread` y el vigilante, o la ruta de `Reply`/`Cancel`?) y por qué al reactivar no se vuelve a leer. Primero una prueba con dobles que lo reproduzca.
  | `voice/controller/*`, `voice/capture.rs`, `voice/voice_loop.rs`, pruebas | R, SF, PT |

| M12 | F1 | **El plazo de 60 s por proveedor es demasiado para una conversación** (G3 en el PC, 3.ª parte, `F4-cierre.md`). NVIDIA agota los 60 s y además da «content safety screening is temporarily unavailable». `TOTAL_TIMEOUT` pasa a 25 s y `TURN_BUDGET` se ajusta a 3 × 25 s más margen, manteniendo su aserción y M1 (`retry_fits`). Con un respaldo así, el siguiente proveedor contesta antes. Si una respuesta larga legítima (mucho código) necesita más, `shortcut:` con el límite, para medirlo en el uso real. | `providers/http.rs`, `agent/turn.rs` (si hace falta), pruebas | R, SF, PT, SEC |
| M13 | F1 | **El modelo se inventa quién es:** con DeepSeek dice que es «Claude, de Anthropic». El *system prompt* (texto y voz) le pide que no afirme qué modelo ni qué empresa es; si se lo preguntan, es Dayana, y el modelo activo se ve en la isla («Usando …»). **Además (error 18 de `mejoras-pc-2026-11-15.md`, acordado con la sesión `proyecto-dayana-ef`):** el prompt le pide que no dé por hecho que algo salió bien sin comprobarlo en el resultado de la herramienta, y que no invente enlaces, IDs ni URL (por ejemplo, un `watch?v=` leído de una captura). La parte de la respuesta de la herramienta la lleva `ef`. Hay que respetar el presupuesto de tokens del prompt (R-9) y que el prompt quede congelado por sesión (CLAUDE.md §9). | `crates/dayana/prompts/system_text.md`, `system_voice.md`, pruebas del presupuesto | R, PT |

**Decisiones de M12 y M13 (2026-11-15, tras el RED):**
- `TURN_BUDGET` pasa a **80 s** (y no 90), con `TOTAL_TIMEOUT` de 25 s. Con 90 s cabría el reintento del escenario de M1 y esa prueba dejaría de probar algo; el rango válido era de 76 a 85 s.
- El tope de tokens del prompt (R-9, desde F1-U13) pasa de 1 500 a **1 600**. Hoy medía 1 466 en texto y 1 487 en voz, y las instrucciones de M13 no cabían. El tope salió del cupo gratuito de Groq (unos 8K TPM), y Groq ya no está entre los proveedores activos (REQUERIMIENTOS v0.17). Recortar las descripciones de las herramientas podría empeorar cómo las usa el modelo.

**Decisión sobre M8 (b) (2026-11-15, comprobado en la VPS):** las 567 líneas «Schema error: Trying to register schema … already registered» salen **igual con `ORT_LOG=error`**. Las escribe directamente en stderr el registro estático de esquemas de ONNX, dentro de `libonnxruntime.so` de Debian, al cargarse y antes de que exista el logger de ORT. Ni `set_log_level` ni un filtro de `tracing` las quitan. **Se llevan a F6:** el `dayana.service` las filtra con `LogFilterPatterns=~^Schema error`. M8 se queda con la parte (a).

**Orden.** M1 y M2 en paralelo; luego M3 y M4; luego M5. M7 va **después del cierre de F5**, porque la otra sesión toca `turn.rs`, `voice_loop.rs`, `tts.rs` y `capture.rs`.

**No entra (decisiones del usuario o aplazado con motivo):**
- El pitido al oír «Dayana»: se quitó por CC-10.3.
- Los avisos dichos con la pantalla bloqueada: decisión de REQUERIMIENTOS v0.22.
- El pánico de la voz que tumba el texto: va a F6 con `Restart=` y `KillMode=control-group`.
- `config.toml` en 664: lo fija el instalador en F6.
- Los enfriamientos que se pierden al recargar: BAJO y documentado.
- Sobrescribir con `uniq` o `iconv -o` sin aprobación: CC-09.9.

**Lo que depende del usuario (G3):**
- **F1:** probar en real Groq, OpenRouter, OpenAI y Anthropic, con sus claves.
- **F2:** la sesión de escritorio de `docs/guias/sesion-escritorio-F2.md`, con `pkexec` real para comprobar M2.
- **F3:**
  - la voz real;
  - la RAM tras varias conversaciones;
  - 1 h de ambiente y «parecidas» reales;
  - la CPU del detector en el i5-7300U.

## Punto de pausa (2026-11-15, ampliación de la VM)

- **M8 (a):** commit WIP `5baeee4` en la rama `m8` (worktree `.worktrees/M8`), con `main` ya fusionado dentro. G1 completa ✅: 3 147 pruebas, banco 219, `cargo deny` bien y 3 `allow(unsafe_code)`. **Falta:** la re-revisión de PT de su ALTO (las pruebas de las líneas del registro, que ahora usan duraciones únicas y comparan la línea entera). Se paró a medias y se repite al volver. Después: fusión en `main`, G1 ×3, push, borrar el worktree y bitácora `M8.md`.
- **Siguiente:** M10, o MB-08a.
- **Exploración de MB-08a** (las notas estaban en `/tmp` y pueden perderse):
  - **Lo que se reutiliza:**
    - `providers::http::{client_builder, CONNECT_TIMEOUT, MSG_TIMEOUT, error_chain}`;
    - `test_server::{serve, reply, Mode::Raw/Hang}`, con una conexión por `serve`;
    - los patrones de `rustix` para archivos: `tts.rs:550`, `meet/session.rs:860`, `unlinkat` y `statvfs` en `alerts.rs:318`;
    - `CancellationToken` y `reqwest::Url`.
  - **Las redirecciones se siguen a mano:** Hugging Face da un 307 relativo dentro de `huggingface.co`, y los `.onnx` dan un 302 a `us.gcp.cdn.hf.co/xet-bridge-us/…`.
  - **md5 incremental**, probado con los vectores del RFC 1321.
  - **El resto:**
    - se duplica la regla de `file_name`;
    - los nombres de las voces protegidas llegan como parámetro;
    - `pub mod voices;` en `lib.rs`;
    - tokio no tiene la feature `fs`, así que se usa `std::fs` dentro de `spawn_blocking`.
