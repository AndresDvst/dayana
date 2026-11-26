# Exploración previa de PN4a (adjuntos) · 2026-11-26

La hizo `code-explorer` sobre la rama `pn2a` (con el núcleo del PDF ya en `main`), sin ejecutar nada.

Solo he leído código, sin ejecutar nada. Las rutas son relativas a `crates/dayana/src/`.

### 1. Estado de `Input` tras PN2a
- `Input` está en `agent/turn/conversation.rs:84-92`. Tiene `text`, `new_session`, `resume: Option<Session>` y `attachment: Option<&'a str>` (`:91`). Ese campo es una reserva que hoy siempre vale `None`.
- Se construye en 4 sitios:
  - `daemon.rs:641-646`, en el trabajador, con `attachment: None`.
  - `agent/turn/resume_tests.rs:223-227`.
  - `tests/turn.rs:203-207`.
  - `tests/voice_channel.rs:153-157`.
- Si el campo conserva el nombre, los 4 sitios compilan igual con `None`. `Input` no es `Clone`. `Session` no es `Copy`, pero ya se mueve con `take()` en `:163`.
- `Request` (`daemon.rs:382-394`) no tiene `attachment`. `enqueue_with` (`:490-522`) rechaza `text.trim().is_empty()` con `Empty` en `:504`. Las llamadas a `enqueue_with` son `daemon.rs:485`, `dbus.rs:753` y las pruebas de `tests/daemon.rs` (7 apariciones) y `dbus_aloud_tests.rs` (6).
- `Send` está en `dbus.rs:194-246`. El `// shortcut:` está en `:227-233` y devuelve `InvalidArgs("los adjuntos aún no se admiten")` si `path` no está vacío.
- `Service::turn` (`dbus.rs:736-`) llama a `enqueue_with(&text, …, resume)` en `:753`. Después emite la señal del usuario con `text` en `:816-819`. Con un adjunto sin texto, esa señal saldría vacía.
- `TurnError::Refused(&'static str)` está en `agent/turn/mod.rs:137` y se mapea a `InvalidArgs` en `dbus.rs:1665`. `EmptyInput` y los demás errores van a `Failed` en `:1666-1671`.

### 2. Piezas a reutilizar
- **`read()`** (`tools/fs/read.rs:19-50`):
  - Hace `open_checked(path, Access::Read, &[RegularFile], ctx)`.
  - Después lee `READ_CAP + 1` bytes, valida UTF-8 y NUL y llama a `tail(st.st_size, len)` (`:54`).
  - Partirlo en `read_text(fd, st, path)` es trivial: solo `io_fail(path, …)` usa `path`.
  - Si se leen los 5 bytes mágicos del mismo fd antes, el desplazamiento del fd ya avanzó. Hay que usar `read_at`/`pread` o prefijar esos bytes. El plan no lo dice.
- **`open_checked`** (`tools/fs/guard.rs:124-133`):
  - Es `pub(super)`, así que un `attach.rs` dentro de `fs/` lo ve.
  - Pide un `&Ctx`. `Ctx` (`fs/mod.rs:88-93`) es privado y solo se construye con `Ctx::new(&Authorized, …)` (`:96`). En PN4a no hay `Authorized`, así que `attach.rs` debe armar `Ctx { env, approved: false, cancel }` a mano. Eso funciona porque es un módulo hijo.
  - Con `approved=false`, una ruta real en `Confirm` o `Never` devuelve `done(NotExecuted, CHANGED)` (`guard.rs:175-195`). Todos los errores son `ToolOutput`, no `Refusal`: hay que mapearlos.
- **`protection(path, Access::Read, &env)`** (`policy/paths.rs:143`):
  - Resuelve enlaces. Una ruta relativa da `Never`. Un error de E/S da `Confirm`. Nunca devuelve `Free` ante la duda.
  - No contempla el portal. No hay ningún `/doc/` ni «portal de documentos» en `policy/` ni en `tools/fs`. La regla `$XDG_RUNTIME_DIR/doc/` hay que escribirla en `attach.rs`, para la ruta pedida y para la real que devuelve `open_checked`.
  - `PolicyEnv` (`policy/risk.rs:80`) no tiene `runtime_dir` pero sí `uid`. Conviene usar `/run/user/{uid}/doc/` en vez de leer la variable de entorno, que puede faltar en el demonio.
  - `policy/paths.rs` está en NO TOCAR. Es coherente con hacerlo en `attach.rs`.
- **Visión:**
  - `Router::vision_available()` está en `providers/router.rs:386-392`. Una posición enfriada cuenta como disponible.
  - `Part::Image { mime: String, data: Arc<[u8]> }` está en `agent/mod.rs:50-54`. Es `#[serde(skip)]`, solo existe en memoria, y `Session::push` la guarda como `Text("[imagen]")` (confirmado en `session.rs:192`).
  - `IMAGE_MIMES` está en `agent/mod.rs:103`.
  - Así se envía una captura hoy (`agent/turn/steps.rs:233-255` y alrededor de `:140-150`): una `Part::Image` dentro de un turno `User` con `SHOT_NOTE` (`mod.rs:97`).
  - `check_user` (`session.rs:262-287`) rechaza `Text` vacío (`:268`), imagen vacía y MIME no admitido.
- **`sanitize_line(text, max)`** está en `dayana-common/src/lib.rs:108`. `ATTACH_OPEN` y `ATTACH_CLOSE` no existen todavía. Los marcos `SUMMARY_*` y `RESUME_OPEN` están en `lib.rs:122-134`.
- **Compactación:**
  - `compact.rs:44-80` (`transcript`) no distingue ningún marco. Hay que añadir la rama en el `map` de `:57-66`.
  - `part_text` (`:84-98`) cuenta la imagen como `"[imagen]"`.
  - `estimate_tokens(input.text)` en `conversation.rs:207` no ve el marco.
  - `has_image(session)` en `:214` solo mira la sesión previa, no el turno nuevo.
- **`resume()`** (`conversation.rs:478-499`) recibe `input: &str` y arma un único `Text(SUMMARY_OPEN…\n\n{input})`. Se llama desde `:250` (compactar antes de enviar) y `:279` (reintento por `StillTooLong`, donde la entrada ya está guardada). Los dos sitios deben pasar las partes.
- **`actions`:**
  - `steps.rs:433-474` (`log`) arma `NewAction` y lo inserta con `ctx.db.insert_action`.
  - `log` es privada y exige `&Session`, `Entry` y `ToolOutput`.
  - `starting()` (`:398`) exige `&Authorized`, que un adjunto no tiene. Habrá que construir `NewAction` a mano: `risk = UNCLASSIFIED` y `needs_approval = false` vía `risk_columns(None)` (`:478`), con `approval = NotRequired`.
- **`pdf.rs` es distinto de lo que dice el plan** (`tools/fs/pdf.rs`):
  - `extract(runner, fd: OwnedFd, real, cancel) -> Result<String, PdfError>` está en `:75`. Recalcula el `fstat` dentro. El plan decía `(runner, fd, st, real, cancel) -> Result<String, Refusal>`.
  - `PdfError` (`:47-55`) tiene `Refused(String)`, `Failed { msg, exit_code }` y `Cancelled`.
  - `TurnError::Refused` es `&'static str`, así que no admite `Refused(String)` sin cambiar el tipo o sin un `match` por literal. Es una contradicción nueva.
  - `PDF_CAP` ya es 32 KiB, con `CaptureUpTo(PDF_CAP)` en `:169`. `PDF_READ_ONLY = "/"`.
  - Hay `#[cfg_attr(not(test), allow(dead_code))]` en `:59` y `:74`, y un comentario huérfano en `:10`, que PN4a quita.
  - `mod pdf;` es privado (`fs/mod.rs:239`). Con `Executor<R>` hay que exponer el runner (C7).

### 3. Contradicciones nuevas, además de las 14 del plan
- **Fila de `actions` frente a «los rechazos no escriben en la BD»:**
  - La fila necesita `session_id`, que existe tras elegir la sesión. Pero el plan lee el adjunto antes de elegir sesión.
  - Un rechazo no deja fila. `ok` o `error` solo se ve si la lectura tiene éxito o falla ya con sesión (`AttachFailed`).
  - Hay que fijar cuándo se escribe la fila.
- **Taint perdido en un camino de error:**
  - `conversation.rs:291` (`return fail(...)` por el reintento de `StillTooLong`) sale antes de `self.tainted |= ctx.tainted.get()` (`:298`).
  - Si `ctx.tainted` solo se inicializa a `true` (`:203`), un adjunto cuyo turno acaba en ese camino pierde su `tainted` en la conversación.
  - Hay que poner `self.tainted = true` justo al guardar el turno con adjunto.
- **Reabrir y reiniciar:** `self.tainted = false` en `:190` ocurre al abrir una sesión nueva. El adjunto debe marcar después de eso, no antes.
- **Tipo del adjunto:** `attachment: Option<&'a str>` es una ruta. `Attached`, con `Protected`, imagen o texto, debe vivir en el trabajador antes de `Input`. Hay que decidir si `Input` lleva `Attached` o la ruta y lee dentro. El plan dice leer «antes de elegir la sesión», o sea dentro de `run`.
- **`Request` literal:** `tests/daemon.rs:299` construye `Request { … }` a mano y se rompe al añadir `attachment`.

### 4. Archivos de PN4a
**Producción (`crates/dayana/src/` salvo indicación):**
- Nuevo: `tools/fs/attach.rs`.
- `tools/fs/read.rs`: partir `read_text`.
- `tools/fs/mod.rs`: `mod attach` expuesto a `agent/turn`, y quizá `Ctx`.
- `agent/turn/conversation.rs`: `Input`, `run`, `resume()`, `estimate_tokens`, `EmptyInput`, `tainted`.
- `agent/turn/mod.rs`: `TurnError::AttachFailed`.
- `agent/turn/steps.rs`: visibilidad de `log` o una variante nueva.
- `agent/turn/finish.rs:131`: el `match` de `TurnError` debe incluir `AttachFailed`.
- `agent/compact.rs`: `transcript` y `part_text`.
- `daemon.rs`: `Request.attachment`, `enqueue_with` (`:504`) y `Input` (`:641`).
- `dbus.rs`: validar `path` en `:227`, pasar el adjunto a `turn` y `turn_error_to_dbus` (`:1662-1671`).
- `crates/dayana-common/src/lib.rs`: `ATTACH_OPEN` y `ATTACH_CLOSE`.

**Pruebas y fixtures:**
- Nuevos: `crates/dayana/tests/attach.rs` y `tests/fixtures/attach/{tiny.png,tiny.jpg,tiny.webp,tiny.gif}`.
- Se rompen o hay que adaptar: `dbus_aloud_tests.rs:335-343` (`send_with_path_is_invalid_args_until_attachments`, hay que invertirla), `tests/daemon.rs:299` (`Request` literal) y los helpers de `call_send_body`.
- `tests/daemon.rs:171-172` y `:311` no se rompen mientras `attachment=None` siga dando `Empty` y `EmptyInput`.

**PN4p-integración:**
- `tools/fs/attach.rs`.
- `tools/fs/pdf.rs`: quitar los `allow(dead_code)`, y ajustar la firma o el mapeo de `PdfError`.
- `tools/fs/mod.rs`.
- `exec.rs`, una línea: `pub(crate) fn runner()`.
- `tests/attach.rs`.

### 5. Riesgos RF-05
1. **Taint perdido:** ver el camino de `fail()` en `:291`. Es el único hueco real de `tainted`. Además, la política evalúa con `policy_env(ctx.tainted.get())` en `steps.rs:219`, así que el valor inicial `true` basta para los pasos siguientes.
2. **Imagen y texto de archivos «libres» pero sensibles** (por ejemplo `credentials.txt` fuera de las listas): van al proveedor y se guardan en `turns.parts_json` como texto. La imagen no, porque se serializa como `[imagen]`. Es una decisión de diseño; conviene anotarla.
3. **Ruta en el marco y en el texto fijo de `Confirm`:**
   - El plan sanea el nombre (80), pero no la ruta completa.
   - Una ruta con saltos de línea o bidi (válida en Linux) puede inyectar líneas en `ATTACH_OPEN`, en el texto `Confirm` o en `transcript` («[archivo adjunto omitido: <ruta>…»).
   - Hay que pasar también la ruta por `sanitize_line`. Con `\n`, el transcript se sangra, pero el marco del turno no.
4. **Portal y enlaces:**
   - La regla del portal debe comprobarse sobre la ruta pedida y sobre `real` de `open_checked`.
   - Un enlace a `~/.ssh`, o a un archivo que pasa a `Confirm`, da `CHANGED` con `approved=false`, que es seguro. Hay que mapearlo a un mensaje fijo, sin la ruta real.
5. **Lectura de la imagen:** `fstat ≤ 5 MiB` no basta si el archivo crece. Hay que leer con `take(5 MiB + 1)` y rechazar si se pasa. Es el mismo patrón que el `READ_CAP + 1` de `read()`.
6. **Magic bytes con `O_NONBLOCK`:** `REOPEN` (`fs/mod.rs:59`) ya incluye `NONBLOCK`, y `want=[RegularFile]` descarta FIFO y dispositivos. Es seguro.
7. **Compactación y neutralizado de marcos:**
   - `resume()` neutraliza `[Fin del resumen`, pero el contenido del adjunto no pasa por ahí. Hay que neutralizar `[Archivo adjunto` y `[Fin del archivo adjunto` en el contenido y en el nombre.
   - Con `transcript` se omite la parte que empieza por `ATTACH_OPEN`. Un `Text` del usuario que empiece igual también se omite, lo que el ADR acepta como inofensivo.
8. **Ventana:** el contenido del adjunto vive en `turns` (PN4c lo muestra como `attach`). Si el `Send` emite `text` (`dbus.rs:817`) sin sanear con un texto vacío, no pasa nada raro, pero conviene que la ventana nunca reciba el marco.
9. **PDF (PN4p):** `pdftotext` abre por ruta, no por fd (R-129). `PDF_READ_ONLY="/"` solo impide **escribir**, así que un poppler explotado aún podría leer `~/.ssh` (R-130, ya anotado en `pdf.rs:32-34`). Un PDF en `Confirm` debe rechazarse sin lanzar nada, como pide el plan.

Qué no comprobé: no he ejecutado `cargo` ni pruebas, y solo he leído `arquitectura.md` en ADR-61 puntos 1-9 y no el bloque PDF P1-P10.

Riesgo para quien decida: el punto 3 (taint perdido en `fail()`) y el de la ruta sin sanear, porque el plan no los menciona.
