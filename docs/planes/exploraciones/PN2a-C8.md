# Exploración C8 de PN2a · 2026-11-26

La hizo `code-explorer` leyendo `main` en `f057b8b`, sin ejecutar nada.

Solo he leído. No he editado ni ejecutado nada.

### 1. Piezas a reutilizar y si dicen lo que el diseño supone

| Pieza | Dónde | ¿Coincide con el diseño? |
|---|---|---|
| `Db::last_turns(channel)` | `dayana-common/src/db/record.rs:50-67` | Solo en parte. Elige la sesión por `MAX(id)` del canal y devuelve la cola desde el último turno que no es `tool`. No sirve para una sesión concreta, así que `session_for_resume` es nuevo de verdad. |
| `Db::insert_turn` | `record.rs:123-147` | Sí. Recibe `seq` explícito y no mira la memoria. `close_cut_channel` ya lo usa directo. |
| `Db::insert_session` | `record.rs:26-46` | Sí. |
| Trigger `sessions_frozen` | `schema.sql:18-25` | Sí. Solo deja escribir `ended_at`, que nadie escribe (grep). Cargar no necesita migración. |
| Columnas de `sessions` y `turns` | `schema.sql:6-14`, `32-46` | Sí. `turns.seq` es `i64` en la BD y `Turn.seq` es `u32` (`agent/mod.rs:124`), así que la carga debe usar `u32::try_from`. |
| `UNIQUE(session_id, seq)` y `turns_no_replace` | `schema.sql:42`, `52-55` | Sí. Un `seq` repetido da `ABORT`. |
| `Channel` | `db/types.rs:93-110` | Hay que ampliar `db/types.rs`. `as_sql` es `pub(super)` y no existe `from_sql`. `session_for_resume` y `Session::load` necesitan convertir texto a `Channel`. |
| `ProviderKind::ALL` y `name()` | `dayana-common/src/config.rs:33-54` | Sí. No hay `from_name`, así que se busca con `ALL.iter().find(|k| k.name() == s)`. Los nombres coinciden con lo que guarda `store` (`session.rs:135`). |
| `notes.rs:42-49` | `tools/notes.rs` | Sí. `source_of(Channel)` usa `s.channel()` (`steps.rs:264`). Una sesión de voz retomada en la conversación de texto sigue siendo `Voice`, y sus notas salen como `voice`. |
| `close_cut_channel` | `finish.rs:70-112` | Sirve como regla. La lógica de llamadas pendientes está mezclada con `last_turns` y `insert_turn`, así que hay que sacarla a una función que reciba los turnos. |
| `cancelled_result` | `steps.rs:168-174` | Es `pub(super)`, visible solo dentro de `agent::turn`. `Session::load` vive en `agent/session.rs` y no la ve. El cierre debe quedar en `turn/finish.rs`, usando `Session::push`. |
| `Session::new`, `push`, `store` | `session.rs:41`, `69`, `107` | `Session` no tiene constructor desde BD, y todos sus campos son privados. `store` calcula `seq = turns.len()` (`:116`). El `shortcut:` está en `:115`. |
| Validaciones | `check_user`, `check_assistant` (`session.rs:236-287`), `check_tool` (`:157`), nativo `role == assistant` (`:79-84`) | Sí. `check_tool` es método de `&self`, así que cargar turno a turno solo en memoria exige reutilizar la misma lógica de `push` sin `store`. |
| `Conversation::send` / `run` | `conversation.rs:98-118`, `120-247` | Ambas funciones llevan 8 parámetros con `#[allow(clippy::too_many_arguments)]` y un `shortcut:` (`:96`, `:120`). |
| Rotación por día | `conversation.rs:136-153`, `268-274` | La condición está en `:139-143`. La rama que crea sesión nueva (`:146-152`) hace `self.tainted = false`. Ahí hay que limpiar también `resumed_at` y la nota pendiente. |
| `COMPACT_AT` y `resume()` | `compact.rs:7`, `conversation.rs:164-171`, `397-418` | `resume()` crea un solo `Text(SUMMARY…+input)` y se llama en `:205` y `:227`. `estimate_tokens(input)` está en `:164`. |
| `SUMMARY_OPEN` y `SUMMARY_CLOSE` | `agent/turn/mod.rs:103-105` | Son privados. Solo se usan en `conversation.rs:25` y `:414`. El traslado a `dayana-common/src/lib.rs` es limpio. |
| Trabajador y `Request` | `daemon.rs:381-390`, `474-504`, `514-601` | `run_worker` tiene `text` (parámetro) y `voice` (local, `:525`). Ambos son `Conversation` con `current()` (`conversation.rs:249`). Faltan `resume` en `Request` y `release()` en `Conversation`. |
| `Method::SendTextAloud` | `policy/caller.rs:421-422`, `allowed()` en `:557-561`, tabla `expected` en `:1376-1380` | Mismo patrón que `PreviewVoice`: solo `Window`. |
| `send_text_aloud` en `dbus.rs` | `dbus.rs:187-207`, cuerpo en `turn()` (`:695-784`) | `turn()` ya hace todo: `check_caller` primero, cola, `Message` doble, `aloud` → `voice.say_reply`. Para `Send` solo se añaden parámetros. |
| `turn_error_to_dbus` | `dbus.rs:1615-1627` | El `match` es exhaustivo y sin `_`. |
| `fail()` | `finish.rs:121-128` | También exhaustivo. Una variante nueva obliga a decidir el marcador. |
| Proxy `send_text_aloud` | `dayana-common/src/dbus_api.rs:193`, prueba en `:498-504` | Sí. |
| Llamada de la ventana | `dayana-ui/src/window/dbus.rs:515-526` | Solo `:520-524`, no `:517-523`. La rama `else` llama a `send_text`. |

### 2. Contradicciones entre el código y el plan

1. **`enqueue` es `pub fn` con 5 parámetros posicionales.**
   - Tiene muchos llamadores: `voice/controller/exec.rs:251`, `tests/daemon.rs` (unas 14 llamadas), `tests/voice_channel.rs:176`, `:519` y `:523`, y `tests/common/voice_rig.rs:628`.
   - Si se le añade `resume`, todos se rompen. `voice/*` está en NO TOCAR, y `exec.rs` es de `voice/`.
   - Mejor dejar `enqueue` como está y añadir `enqueue_with(…, resume)`, que `enqueue` llama con `None`.

2. **`Request` se construye con literal en `tests/daemon.rs:298`.** Un campo nuevo lo rompe. Ese archivo no está en la lista de PN2a.

3. **`Conversation::send` tiene 3 llamadores: `daemon.rs:565`, `tests/turn.rs:203` (la ayuda central `send_full`, así que basta cambiarla ahí) y `tests/voice_channel.rs:154`.** Los dos archivos de `tests/` no están en la lista de PN2a.

4. **`SessionId(pub(crate) i64)` (`agent/mod.rs:17`) no se puede construir desde `tests/`.**
   - Ningún test de integración lo hace (grep).
   - `tests/resume.rs` no puede pasar `Input.resume = Some(SessionId)` para filas hechas con `Db` crudo.
   - Hay dos salidas: poner esas pruebas dentro del crate (`agent/turn/tests.rs`, que lo permite) o añadir un constructor `pub`.
   - `dbus.rs` sí puede construirlo, por ser del mismo crate.

5. **Decisiones 2 y 3 del plan contradicen una frase del diseño.** El diseño dice `NotResumable`. El plan usa `Refused(&'static str)`, que además cubre los rechazos de adjuntos. Hay que seguir el plan.

6. **El destino se resuelve dos veces.**
   - El bullet de `daemon.rs` dice que el trabajador resuelve la cabeza con `Db::resume_target` para decidir `voice.release()`.
   - El punto 4 de §0.2 dice que `run` resuelve el destino.
   - Conviene que el trabajador la resuelva una vez y pase la cabeza en `Input.resume`.
   - `resume_target` = `None` o un error de BD debe responder `Refused` o `Internal` desde el trabajador, sin tocar la voz.

7. **`release()` antes de cargar rompe «rechazo sin efectos».** El plan dice «`voice.release()` antes de cargar». Si la carga falla después (historial no válido, más de 1 MiB), la voz ya perdió su sesión en memoria. Orden seguro: resolver la cabeza, leer y validar sin escribir, `release()` de la voz, escribir el cierre y adoptar.

8. **La nota de retomada necesita estado propio.** `resumed_at` no basta, porque tiene que persistir para la rotación. Hace falta algo como `resume_note: Option<…>` que se consuma solo al empujar el `user`. Así, una cancelación durante el resumen (`:181`) no la gasta. Hay tres sitios donde el `user` se empuja:
   - rama `None` en `:207-212`: lleva la nota;
   - `Some(summary)` en `:205`: no la lleva;
   - reintento por `StillTooLong` en `:227`: no la lleva.

9. **Una sesión retomada nunca debe quedar sin `Session::load` validado.**
   - `check_user` y `check_assistant` no comprueban llamadas pendientes entre turnos.
   - Una BD con `assistant(c1,c2)`, `tool(c1)` y luego un `user` en medio pasa todas las validaciones del plan.
   - Después, cada proveedor la rechaza con 400 (`Invalid` → `Skip`, `router.rs:237`) y la sesión queda inservible para siempre (solo se añade).
   - El código actual no la produce salvo en la cola, pero conviene exigirlo al cargar: toda llamada debe tener resultado antes del siguiente turno que no sea `tool`, salvo en la cola, que se cierra.

10. **`tools_json` solo se valida como `Vec<ToolSpec>`.** `ToolSpec` (`tools/specs.rs:10`) no valida nombres. Un nombre fuera de `valid_tool_name` (`agent/mod.rs:106`) daría 400 en cada proveedor. Conviene validarlo al cargar.

11. **La nota `RESUME_OPEN` y la compactación posterior son coherentes.** `transcript()` (`compact.rs:44`) la incluye como texto de `Usuario`. No daña, pero PN2b debe saltarla en pantalla (ya previsto).

12. **El acceptance `grep SendTextAloud` dejará comentarios actuales, no «de historia».** Hay comentarios en `daemon.rs:198`, `:343`, `:364`, `voice/controller/exec.rs:125` y `tests/voice.rs:1509`. Los dos últimos están en archivos de NO TOCAR. Hay que reescribirlos o relajar el grep.

13. **`SendText` sigue vivo para `Terminal`** (`caller.rs`, `security_callers.rs:70`). La rama `else` de `window/dbus.rs:523` puede quedarse con `send_text`. El plan dice que ambas ramas pasen a `proxy.send(…, aloud)`. Es decisión de diseño: usar `Send` para todo es más simple, pero entonces la ventana ya no usaría `SendText`.

14. **CC-13.8 (G0-6 A, voz incluida).**
    - Con G0-6 A, `resume_target` no rechaza `voice`. Conviene confirmarlo en el encargo.
    - El plan ya trae las pruebas de voz (`resume_of_the_voice_session_releases_it…`).
    - La compactación de una voz retomada en la conversación de texto pasa a `SYSTEM_TEXT` (`conversation.rs:315-326`, contradicción 8 del plan).

### 3. Archivos que tocará PN2a y pruebas que se romperán

**Lista del plan (correcta salvo lo marcado):**
- `crates/dayana/src/agent/session.rs`
- `crates/dayana/src/agent/turn/{conversation,finish,mod,tests}.rs`
- `crates/dayana/src/daemon.rs`
- `crates/dayana/src/dbus.rs`
- `crates/dayana/src/dbus_aloud_tests.rs`
- `crates/dayana/src/policy/caller.rs`
- `crates/dayana/tests/{resume.rs (nuevo), security_callers.rs}`
- `crates/dayana-common/src/{lib.rs, dbus_api.rs, db/record.rs, db/types.rs, db/tests.rs}`
- `crates/dayana-ui/src/window/dbus.rs`

**Faltan, o hay que tocar:**
- `crates/dayana/tests/turn.rs:203` (ayuda `send_full`).
- `crates/dayana/tests/voice_channel.rs:154`.
- `crates/dayana/tests/daemon.rs:298` (literal de `Request`; si cambia `enqueue`, también sus llamadas).
- Si se cambia la firma de `enqueue`: `voice/controller/exec.rs:251` y `tests/common/voice_rig.rs:628`. Evitable con `enqueue_with`.
- `agent/mod.rs` si se añade un constructor de `SessionId`.
- `dayana-ui/src/window/dbus.rs:520-524` y su comentario de `:47`.

**Pruebas que se rompen al borrar `SendTextAloud`:**
- `dbus_aloud_tests.rs:152, 175, 205, 221, 241`: llaman a `"SendTextAloud"`. La ayuda `call` (`:76-82`) manda `(text, false)`. Con `Send` el cuerpo es `(text, false, 0u64, "", aloud)`, y `send_text_publishes_nothing` (`:191`) sigue usando `SendText` con 2 argumentos, así que necesita su propia ayuda.
- `policy/caller.rs:422, 557-561, 1376-1380, 1413, 1464`: la tabla `expected` es exhaustiva y no compila hasta renombrar.
- `tests/security_callers.rs:49` (`METHODS: [Method; 20]`, se queda en 20), `:85` y `:676-679`.
- `dayana-common/src/dbus_api.rs:193` y `:498-504`.
- `dayana-ui/src/window/dbus.rs:521` y su comentario de `:47`.
- Por la variante nueva de `TurnError`: los `match` exhaustivos de `finish.rs:121-128` y `dbus.rs:1617-1626`.

### 4. Riesgos

**Dónde un turno viejo con llamadas sin resultado podría ejecutarse.**
- `answer()` solo recorre `turn.parts()` de la respuesta nueva (`steps.rs:67-78`). Nunca mira las llamadas de turnos guardados, así que una vieja no se ejecuta por ahí.
- Si el cierre falla a medias y la sesión queda con `assistant(c1)` sin resultado, no se ejecuta nada, pero cualquier proveedor devolvería 400. Por eso el cierre debe ir antes del primer `ask`, y un fallo debe dar `Internal` (`current = None`).
- Una herramienta con el mismo nombre que hoy tiene otro esquema pasa por `Action::parse` y `gate` de hoy (`steps.rs:208-218`), y la app apagada da `Deny(APP_OFF)`. Falla cerrado.
- Lo que hay que impedir en el código nuevo es una tercera vía que ejecute `ToolCall` leídos de la BD. `Session::load` y el cierre solo deben leer y empujar.

**Dónde podría saltar `UNIQUE(session_id, seq)`.**
1. **Dos `Session` en memoria de la misma fila.** Es el caso de la voz con la misma sesión (ver abajo). Si falta el `release()`, ambos empujan con `turns.len()` y el segundo choca.
2. **`store` con `turns.len()` tras cargar.** Funciona mientras no haya huecos, pero el plan exige `next_seq = MAX+1`. Todo turno de cierre debe pasar por `Session::push`, no por `insert_turn` suelto como hace `close_cut_channel`, para mantener `next_seq` al día.
3. **Cierre al arrancar.** `close_cut_turn` (`finish.rs:54`) corre antes del bucle y solo repara la última sesión del canal por `MAX(id)`. No choca con la carga, porque el trabajador es único y sale primero.
4. **Una sesión retomada y repetida.** Retomar la misma sesión dos veces seguidas en la de texto debe reutilizar la memoria (punto 7 del diseño). Si en cambio se recarga, la copia de memoria queda obsoleta.
5. **`u32`.** `MAX(seq)+1` fuera de `u32` debe dar `TooManyTurns` o `Refused`, no un desbordamiento silencioso.
6. **Fallo en mitad de cargar los cierres.** Si falla uno de los varios turnos de cierre, la sesión queda con cierre parcial. La siguiente carga lo recalcula bien porque la cola ya cambió, pero la prueba `resume_of_a_cut_session…` debe cubrirlo.

**Cómo saber si la voz tiene la misma sesión.**
- En `run_worker`, `voice.current().map(|s| s.id()) == Some(head)`.
- `voice` es local del trabajador (`daemon.rs:525`) y `Conversation::current()` existe (`conversation.rs:249`).
- Hay que comparar con la **cabeza** de la cadena, no con el id pedido. La conversación viva siempre está en la cabeza: la compactación reemplaza `current` por la hija.
- `release()` no existe. Debe poner `current = None`, y de paso `resumed_at = None` y la nota.
- `tainted` del `Conversation` de voz se reinicia solo al abrir sesión nueva (`conversation.rs:150`), así que no hace falta tocarlo.

### Lo que no comprobé
- No ejecuté `cargo` ni las pruebas.
- No miré `docs/` más allá de los pasajes citados ni los `.js` de la isla. El grep de `SendTextAloud` fuera de `docs/` solo da los 9 archivos de Rust de arriba, sin JS.
- El riesgo está en el punto 7 (orden de `release()` y carga) y en el 8 (estado de la nota).
