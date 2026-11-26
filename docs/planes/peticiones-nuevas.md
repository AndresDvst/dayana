# Plan de implementación · Peticiones nuevas PN-1 a PN-4

> **Estado: G0 final aprobado (2026-11-25, CC-13.8).** G0-6 = **A** (también las de voz); G0-7 = **B** (32 KiB): PN4p aplica la columna «Qué cambia con B» de §7 para el PDF.
>
> **Destino:** `docs/planes/peticiones-nuevas.md`.
>
> **Base:**
> - `docs/arquitectura.md`, «Peticiones nuevas PN-1 a PN-4: diseño (2026-11-24)»: PN.0, PN.1, ADR-60 y ADR-61. **PN.5 manda** sobre el ADR-59 anterior, la tabla PN.3 y G0-1 a G0-5;
> - `REQUERIMIENTOS.md` CC-13.6 y CC-13.7: retomar dentro de la sesión vieja y siempre `tainted`; la isla con alto fijo de unas 10 líneas; PDF con `pdftotext`; solo dictar;
> - CLAUDE.md §6.1, §7 (puertas aligeradas y paralelo) y §9.
>
> **Modo ponytail:** el cambio más pequeño que cumple cada petición. Lo descartado va en una línea por unidad.

---

## 0. Antes de empezar

### 0.1 Unidades y orden

| Unidad | Carril | Qué | Depende de |
|---|---|---|---|
| PN1 | c4 | Burbuja «escribiendo» | G0 |
| PN3 | c4 | La isla enseña el detalle entero; Aprobar al llegar al final | G0, C4 |
| PN2a | ef | Retomar en el demonio + `Send` (se borra `SendTextAloud`) | G0 |
| PN2b | c4 | Retomar en la ventana: botón, cadena y marcos | PN2a en `main` |
| PN4a | ef | Adjuntar texto e imagen en el demonio | PN2a en `main` |
| PN4p | ef | PDF con `pdftotext` | PN4a en `main`, C1, C2 |
| PN4b | aa | `Dictate()` | G0 (fusión, tras PN2a) |
| PN4c | c4 | Ventana: Adjuntar, Dictar, chip y burbuja | PN4a, PN4p y PN4b en `main` |

**Paralelo** (CLAUDE.md §7: hasta 3 unidades por sesión, 2 `cargo` por sesión con `CARGO_BUILD_JOBS=3`, y `free -g` ≥ 6 GB antes de cada `cargo`):
- **c4:** PN1 (`cargo`) ∥ PN3 (solo `gjs`). Después PN2b y, al final, PN4c.
- **ef:** PN2a → PN4a → PN4p, en serie (mismos archivos de `agent/turn/`).
- **aa:** PN4b puede empezar **a la vez que PN2a**, en `.worktrees/PN4b`. Se fusiona **después** de PN2a y se resuelven los añadidos de `Method`, `allowed()`, `dbus_api.rs` y `tests/security_callers.rs`, que son solo sumas. Así PN4b va a la par de PN4a, como pide PN.5 (d).
- **Por qué PN-2 va antes que PN-4:** PN2a crea `Send`, el `Input` y la variante `Refused`, que usan PN4a y PN4b.

### 0.2 Decisiones de este plan (no cambian el diseño, lo concretan)

1. **`Method::SendTextAloud` pasa a ser `Method::Send`,** con la misma fila de `allowed()` (solo `Window`). `dbus_aloud_tests.rs` se pasa a `Send(…, aloud = true)`. Ninguna prueba se pierde.
2. **Errores:** `TurnError::Refused(&'static str)` → `InvalidArgs`. Sirve para «no se puede retomar» (en lugar del `NotResumable` de ADR-59) y para los rechazos de adjuntos. PN4a añade `TurnError::AttachFailed(String)` → `Failed`, para el plazo, la señal o el código N de `pdftotext`. Una sola variante de rechazo en vez de dos. TD lo revisa.
3. **Marcos en `dayana-common/src/lib.rs`**, junto a `sanitize_line`:
   - PN2a: `SUMMARY_OPEN` y `SUMMARY_CLOSE` (los mueve desde `agent/turn/mod.rs:103-105`) y `RESUME_OPEN`;
   - PN4a: `ATTACH_OPEN` y `ATTACH_CLOSE`;
   - así c4 no toca `agent/`.
4. **Primero se decide, después se escribe.** El destino de `resume` (`resume_target` + `Session::load` + validación) y la lectura del adjunto (incluido `pdftotext`) se hacen **al principio de `Conversation::run`, antes de elegir o crear la sesión**. Todo rechazo sale sin escribir en `sessions`, `turns` ni `actions`.
5. **`actions` (RF-08.3):**
   - una fila `tool = "attach"` solo cuando el archivo se abrió y se leyó, o cuando se lanzó `pdftotext` (`ok` o `error`, con `exit_code` y `duration_ms`);
   - un rechazo anterior (`Never`, el portal, un tipo no admitido, un tamaño, sin `pdftotext`, sin visión) no ejecutó nada: solo deja un `warn!`.
6. **Barrera de `pdftotext`:** `read_only: vec!["/".into()]` si C2 lo confirma (contradicción 2). Si no, se usa `[home, config_dir, data_dir]`, como dice el diseño, y SEC decide si basta.
7. **`Input { text, new_session, resume: Option<SessionId>, attachment: Option<PathBuf> }`** en `agent/turn/conversation.rs`. `Request` gana `resume` y `attachment`. La voz (`Command::Enqueue`) los manda siempre a `None`.
8. **Dictado:** `VoiceLink::request_dictation() -> Result<oneshot::Receiver<Result<String, DictateError>>, DictateBusy>` sigue el patrón de `request_preview` (`daemon.rs:323`). El bucle recibe `Event::Dictate` y contesta con `Command::Dictated(Result<String, DictateError>)`, que el controlador entrega al `oneshot`.
9. **Un adjunto sobrevive a la compactación del mismo envío:** `resume()` recibe `Vec<Part>` (la entrada y el adjunto) en vez de `&str`, y `estimate_tokens` cuenta también el texto del adjunto (contradicción 3).
10. **Lógica pura de la ventana** en `crates/dayana-ui/src/view/conversation.rs`, como `aloud_visible`, para probarla sin GTK.

### 0.3 Reglas comunes de los encargos

**G1 Rust:**
```
cargo fmt --all -- --check
CARGO_BUILD_JOBS=3 nice -n 10 cargo clippy --all-targets --all-features -- -D warnings
CARGO_BUILD_JOBS=3 cargo test --workspace     # una vez por unidad; ×3 al fusionar un worktree en main
cargo deny check
grep -rn "allow(unsafe_code)" crates          # solo las excepciones de ADR-22 y los set_var de pruebas
git ls-files -o -i --exclude-standard crates/ # vacío
```
- Ninguna unidad toca `dayana-voice`, así que no hace falta el banco.
- **`cargo tree -p dayana-ui`:** sigue sin `reqwest`, `whisper-rs`, `ort` ni `dayana-voice`.

**G1 isla** (PN3), la de F4 §0.3:
```
gjs -m extension/dayana@andresdvst.github.io/tests/model.test.js
gjs -m extension/dayana@andresdvst.github.io/tests/a11y.test.js
grep -rnE '_sync\(|spawn|Subprocess|\beval\(|new Function|markup' extension/dayana@andresdvst.github.io --include='*.js' | grep -v 'markup_escape_text'   # vacío
grep -rnE '^\s*Main(\.[A-Za-z_]+)+\s*=[^=]' extension/                                                     # vacío
grep -nE "gi://|resource://" extension/dayana@andresdvst.github.io/model.js                                 # vacío
```

**Pruebas:**
- sin red, sin D-Bus real fuera del par de sockets de `dbus_*_tests.rs`, sin `sudo`, con una BD temporal y `HOME` en un `TempDir`;
- proveedores simulados con guion;
- `FakeRunner` (`tests/common/fake_runner.rs`) para `pdftotext`;
- **ayuda común `rows(db) -> (sessions, turns, actions)`** para las pruebas de «rechazo sin tocar la BD»: los recuentos deben ser iguales antes y después.

**Revisores** (PN.5 d): R = `rust-reviewer`, GS = `gnome-shell-reviewer`, SEC = `security-reviewer`, SF = `silent-failure-hunter`, PT = `pr-test-analyzer` y TD = `type-design-analyzer`. DB (`database-reviewer`, **SQLite**) es opcional en PN2a y PN2b, por el `WITH RECURSIVE`.

**RAM (CC-01):**
- `scripts/measure-ram.sh` en la VPS: el RSS en reposo debe ser la cifra de la última medición (AR-18) **± 5 MB** y **≤ 100 MB**;
- tras la acción de la unidad y una conversación, el RSS vuelve a reposo (± 5 MB) en 30 s.

**Bitácora:** `docs/construccion/<ID>.md` por cada unidad (§7.1).

### 0.4 Antes de los encargos (comprobaciones previas)

| # | Para | Qué | Cómo | Si no se cumple |
|---|---|---|---|---|
| C1 | PN4p (R-131) | `pdftotext` y el argv de P4. **Hoy `pdftotext` NO está en la VPS** | Andrés aprueba `sudo apt-get install -y poppler-utils` en la VPS (§6). Después, solo lectura: `pdftotext -v`; `pdftotext -q -enc UTF-8 -nopgbrk -l 20 -- "/tmp/x/con espacios.pdf" -` y lo mismo con `/tmp/x/-raro.pdf`; `echo $?` con un PDF dañado (debe dar 1), con uno con contraseña (1) y con uno «sin copia» (¿3?) | **Si `--` no se acepta:** se quita del argv. La ruta real siempre empieza por `/`, así que no puede tomarse por una opción, y la prueba del argv lo fija. **Si poppler ignora el permiso de copia** (no da nunca el 3), la rama se queda como defensa y la bitácora lo dice |
| C2 | PN4p (R-130) | ¿Qué protege de verdad `read_only`? | `code-explorer` lee `barrier.rs:5-7` y `:88-202` y confirma la contradicción 2. Lo prueba de verdad la RED `pdf_barrier_denies_writes_everywhere` (Landlock real; el núcleo 6.12 de la VPS lo tiene) | Si `["/"]` no se puede aplicar, se usa `[home, config_dir, data_dir]` y SEC decide |
| C3 | PN2a (R-124) | Un 400 → `Invalid` → `Skip` | **✅ comprobado (2026-11-25):** `providers/errors.rs:95` y `router.rs:237`. Pasa a la siguiente posición con el neutro | — |
| C4 | PN3 (R-113) | `St.ScrollView.vadjustment` en GNOME 48 | En el PC: Looking Glass (`lg`), `new St.ScrollView().vadjustment` da un `St.Adjustment` con `value`, `page_size` y `upper` | Va al `architect` |
| C5 | PN4c (R-117) | `gtk::FileDialog` da rutas reales, sin el portal | `dayana-ui` no corre en *sandbox* (no es Flatpak), así que debería dar rutas reales. Se confirma en la G3 de PN4c | Si da `/run/user/…/doc/…`, el demonio lo rechaza: no hay hueco de seguridad, pero sí de función, y va al `architect` |
| C6 | PN1 | `gtk::AccessibleRole::Presentation` | **✅ ya se usa** (`window/character.rs:43`) | — |
| C7 | PN4p | Cómo se llega al `CommandRunner` fuera de `Executor::run` | `code-explorer`: el patrón de `accounts.rs:120-163` (`&R` + `CmdSpec` fijo) y si `Executor` da su *runner* a `agent/turn` | Un `pub(crate) fn runner(&self) -> &R` en `Executor` (una línea) |
| C8 | PN2a | Las piezas que se reutilizan | `code-explorer`: `Db::last_turns`, `Db::insert_turn`, el trigger `sessions_frozen` (`schema.sql:6-30`), `ProviderKind::ALL`/`name()`, `notes.rs:42-49`, `close_cut_channel` (`finish.rs:70-112`) y el trabajador (`daemon.rs:514-556`) | El encargo se ajusta |
| C9 | PN4b | El bucle de voz | `code-explorer`: los estados de `voice_loop` (Idle/Listening), cómo se protegen `Preview` y `SayReply` («solo en reposo con oído»), qué se cierra con `Event::Approval(Some)` y cómo reparte el controlador los `Command` | El encargo se ajusta |

---

## 1. Unidades

#### PN1 · Burbuja «escribiendo» (PN-1, RF-06.1) — S · riesgo bajo
- **Carril:** c4, en `main` o en `.worktrees/PN1`.
- **Objetivo:**
  - `view/conversation.rs`: `pub fn typing_visible(state: Option<&str>) -> bool`, que da `true` **solo** con `Some("thinking")`;
  - `window/conversation.rs`:
    - el hijo de la `ScrolledWindow` pasa a ser una caja vertical `[turns, typing]`;
    - `typing` es el avatar quieto de 32 px y tres `gtk::Label("•")` con `AccessibleRole::Presentation`, y su nombre accesible es «Dayana está pensando»;
    - `set_state` llama a `typing.set_visible(typing_visible(state))`;
    - la clase de bucle solo se pone si `gtk-enable-animations`, como hace `character.rs:80-95`;
    - `reload()` y `clear()` no la tocan;
  - `window/style.css`: `@keyframes` de opacidad (0,3 → 1) con un `animation-delay` por punto.
- **Requisitos:** RF-06.1 y PN.1.
- **Archivos:** `crates/dayana-ui/src/{view/conversation.rs, window/conversation.rs, window/style.css}` y `crates/dayana-ui/tests/typing.rs` (nuevo, puro, como `tests/send_aloud.rs`).
- **NO TOCAR:** `crates/dayana*/` fuera de `dayana-ui`, `history.rs`, `turns.rs`, `dbus.rs` y `extension/`.
- **Pruebas RED:**
  - `typing_bubble_shows_only_while_thinking`: `thinking` da `true`; `approval`, `speaking`, `idle`, `listening`, `"x"`, `""` y `None` dan `false`.
- **Aceptación:** la G1 Rust; `grep -n "Dayana está pensando" crates/dayana-ui/src/window/conversation.rs` da 1 línea.
- **G2:** R, SF y PT.
- **G3 (PC):**
  - al enviar, salen los puntos y bajan hasta el final; con una aprobación se ocultan y sale la tarjeta;
  - con la animación apagada (`gsettings set org.gnome.desktop.interface enable-animations false`), los puntos quedan quietos;
  - con Contraste alto, «•••» sin el CSS propio;
  - Orca lee «Dayana está pensando»;
  - también al hablarle por voz con la ventana abierta.
- **RAM:** no aplica: es la ventana y no hay temporizadores.
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** el texto parcial de la respuesta, «usando la herramienta X» y los puntos en la isla.

#### PN3 · La isla enseña el detalle entero y Aprobar se activa al llegar al final (PN-3, ADR-60, RF-05.4, RF-05.11, RF-06.2) — M · **riesgo alto (RF-05)**
- **Carril:** c4, en `.worktrees/PN3`. No compila Rust: va a la vez que PN1.
- **Antes:** C4.
- **Objetivo:**
  - **`model.js`:**
    - `detailLines` pasa a `detailText`: el detalle entero, cada línea con `clean()` y sin tope por línea;
    - `DETAIL_MAX = 16 * 1024`: por encima, `approvable: false` y el aviso «Detalle demasiado largo: revísalo en la ventana»;
    - un detalle vacío no se aprueba;
    - `export const SCROLL_HINT` y `export function seenAll(value, page, upper)`, que es `page > 0 && value + page >= upper - 1`, como `seen_all` en `dayana-ui/src/view.rs:163`;
    - `answerFor(approval, yes, now, seenAt, shownKey, owner, seenEnd)`: el «sí» solo si `view.approvable && seenEnd === true`. El «no» no lo mira. El 1 s (R-38) y la caducidad no cambian;
  - **`card.js`:**
    - un `St.ScrollView` creado **una vez** en el constructor, sin barra horizontal, con `can_focus` y una sola `St.Label` (`line_wrap`, `WORD_CHAR`, sin elipsis);
    - cada aprobación cambia el texto y pone `vadjustment.value = 0`;
    - `get seenEnd()` usa `seenAll` con el ajuste;
    - `notify::value` y `changed` vuelven a mirar Aprobar en un `idle`. Se desconectan en `_reset` y en `destroy`;
    - teclas: ↑ ↓ RePág AvPág Inicio Fin;
    - orden de foco: detalle → Rechazar → Aprobar → «ver en la ventana»;
    - el aviso «recortado» desaparece y en su lugar sale `SCROLL_HINT`;
  - **`island.js`:** las dos llamadas a `answerFor` (`:319` y `:353`) pasan `this._card?.seenEnd === true`;
  - **`stylesheet.css`:** el alto máximo del detalle es **fijo**, unas 10 líneas (~200 px, CC-13.7), y los botones no se mueven.
- **Requisitos:** RF-05.4, RF-05.11, RF-06.2, CC-13.7 y ADR-60.
- **Archivos:** `extension/dayana@andresdvst.github.io/{model.js, card.js, island.js, stylesheet.css, tests/model.test.js, tests/a11y.test.js}`.
- **NO TOCAR:** `crates/`, `metadata.json`, los esquemas y el demonio. `Island` ya puede llamar a `Approve` y `Reject`.
- **Pruebas RED** (`gjs`):
  - **sección 31 reescrita:** un detalle de 200 líneas de 300 caracteres sale entero en `detailText` y `approvable === true`; uno de 16 KiB + 1 da `approvable === false` con su aviso; uno vacío da `false`; `sudo` nunca es *approvable* (se queda como está);
  - **`seenAll`:** `page 0` → `false`; justo al final → `true`; a 1 px → `true`; a 2 px → `false`;
  - **`answerFor` con `seenEnd`:** con `false`, `undefined`, `1` o `'true'`, el «sí» da `null`; con `true` da `approve`. El «no» con `seenEnd` en `false` da `reject`. Los casos de 1 s y de dueño siguen igual;
  - **sección 29** (regla estática): la *regex* de `island.js:571` pasa a exigir el séptimo argumento `this._card?.seenEnd === true`;
  - **`SCROLL_HINT`** es igual al de `crates/dayana-ui/src/view.rs` (se lee el archivo, como la prueba de `VOICE_HINT`);
  - **`a11y.test.js:133`:** «recortado → no aprobable» pasa a «aprobable solo con `seenEnd`». También el orden de foco y `can_focus` del detalle.
- **Aceptación:** la G1 isla entera.
- **G2:** GS, SEC, SF y PT (G2 completa: RF-05).
- **G3 (PC):**
  - un `fs write` con un diff de 100 líneas: Aprobar sigue apagado hasta el final, con el aviso; bajando con la rueda, con ↓ y con Fin se activa; al subir otra vez se apaga;
  - los botones no se mueven;
  - una aprobación nueva vuelve arriba;
  - `gnome-extensions disable/enable` ×10 sin errores en `journalctl --user -b | grep -i dayana`;
  - **RAM de gnome-shell** (MB.5, filas 1, 2 y 7): ≤ +5 MB, y el reposo no cambia.
- **Documentos (orquestador):** RF-05.11, RF-06.2, MC.6 y F4.4.
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** colores de diff, tarjeta redimensionable, `sudo` en la isla y cambios en la voz.
- **MEDIO justificado (G2, ronda 2):** la medición confía en que el idle (`PRIORITY_DEFAULT_IDLE`) corra después del layout del frame, y Mutter no lo garantiza. Puede dar `seenEnd` en `true` antes del primer `changed` (no se aprueba en ese lapso: Aprobar exige el segundo y relee `seenEnd`), o agotar los 3 reintentos y avisar falsamente (se corrige con el siguiente `changed`). Falla cerrado. Se comprueba en la G3 con una sesión anidada; si se reproduce, se cambia el idle por `Meta.later_add(Meta.LaterType.BEFORE_REDRAW, …)` o se mide con `get_preferred_height`. Detalle en `docs/construccion/PN3.md`.

#### PN2a · Retomar una sesión en el demonio, y `Send` (PN-2, ADR-59 de PN.5, RF-01, RF-05, CC-09.1) — L · **riesgo alto**
- **Carril:** ef, en `.worktrees/PN2a`.
- **Antes:** C8.
- **Objetivo:**
  - **`agent/session.rs`:**
    - `Session::load(db, id) -> Result<Session, TurnError>` (con `Refused`). Lee la fila de `sessions` y los turnos por `seq` con `Db::session_for_resume` (nuevo);
    - **antes de aceptar nada:** el tope `RESUME_MAX_BYTES = 1 MiB`, sumado en SQL; `tools_json` → `Vec<ToolSpec>`; y cada turno pasa las mismas comprobaciones que `push` (`check_user`, `check_assistant`, `check_tool` y la del nativo con `role = assistant`), añadiéndolo **solo en memoria**;
    - un `native_provider` desconocido se carga sin nativo, con `warn!`;
    - `next_seq` = `MAX(seq)+1`, que `store` usa en vez de `turns.len()`. Se quita el `shortcut:` de `session.rs:115`;
  - **`agent/turn/finish.rs`:** la cuenta de llamadas pendientes de `close_cut_channel` sale a una función compartida. Al cargar, los turnos de cierre (`cancelled_result` ×N y `[respuesta cancelada]`) entran por `Session::push`;
  - **`agent/turn/conversation.rs`:**
    - `Input` (§0.2, punto 7); `send` y `run` lo reciben. Se quitan los dos `shortcut:` de los 8 parámetros;
    - adoptar el destino: `resumed_at = Some(now)`, `tainted = true` y `compact_failed = None`;
    - la rotación compara `same_day(resumed_at.unwrap_or(started_at), now)`;
    - el primer `user` tras retomar lleva delante `Text(RESUME_OPEN …)`, salvo que ese envío compacte;
    - `release()`;
    - un `Internal` pone `resumed_at = None`;
    - si la de texto ya es esa sesión, se sigue en memoria con `tainted = true`;
  - **`agent/turn/mod.rs`:** `TurnError::Refused(&'static str)`. `SUMMARY_*` se importan de `dayana-common`;
  - **`daemon.rs`:**
    - `Request.resume`; `enqueue` lo recibe;
    - el trabajador resuelve la cabeza con `Db::resume_target`. Si `voice.current()` es esa sesión, `voice.release()` antes de cargar;
  - **`dbus.rs`:**
    - `Send(s text, b new_session, t resume, s path, b aloud) -> t`;
    - `resume > i64::MAX`, o `new_session` junto con `resume ≠ 0` → `InvalidArgs`;
    - `path ≠ ""` → `InvalidArgs` con `// shortcut:` hasta PN4a;
    - `Refused` → `InvalidArgs` en `turn_error_to_dbus`;
    - **se borra `send_text_aloud`**;
    - `info!(sesion, retomada_de)`;
  - **`policy/caller.rs`:** `Method::SendTextAloud` → `Method::Send` (§0.2, punto 1), en `allowed()` y en `expected`;
  - **`dayana-common`:**
    - `lib.rs`: `SUMMARY_OPEN`, `SUMMARY_CLOSE` y `RESUME_OPEN`;
    - `db/record.rs`: `resume_target(id)` (`WITH RECURSIVE` sobre `compacted_from`, el mayor `id`; `None` con `meet_summary`, `compaction`, un id que no existe o una sesión sin turnos) y `session_for_resume(id)`;
    - `db/types.rs`: las filas;
    - `dbus_api.rs`: `send(…)` en el *proxy*; se borra `send_text_aloud` y su prueba (`:498-503`);
  - **`dayana-ui/src/window/dbus.rs:517-523`:** solo la llamada, que pasa a `proxy.send(&text, new_session, 0, "", aloud)`.
- **Requisitos:** RF-01, invariantes de §9 (solo añadir, congelados por sesión, nativo al mismo proveedor y modelo), RF-05, CC-09.1, CC-13.7, ADR-08, R-108, R-111, R-121 a R-128.
- **Archivos:**
  - `crates/dayana/src/{agent/session.rs, agent/turn/{conversation,finish,mod,tests}.rs, daemon.rs, dbus.rs, dbus_aloud_tests.rs, policy/caller.rs}`;
  - `crates/dayana/tests/{resume.rs (nuevo), security_callers.rs}`;
  - `crates/dayana-common/src/{lib.rs, dbus_api.rs, db/record.rs, db/types.rs, db/tests.rs}`;
  - `crates/dayana-ui/src/window/dbus.rs` (solo `:517-523`).
- **NO TOCAR:** `schema.sql` (sin migración), `providers/*`, `tools/*`, `policy/risk.rs`, `voice/*` y el resto de `dayana-ui`.
- **Pruebas RED:**
  - **RF-05 (CC-03.3):**
    - `resume_of_a_cut_session_cancels_its_calls_and_runs_nothing`: la vieja acaba en `run_command` + `fs delete` sin resultado; quedan `cancelado` ×2 + `[respuesta cancelada]`; **`FakeRunner` no recibe ningún argv**; no hay ninguna fila `ok` en `actions`;
    - `resume_of_a_session_ending_in_user_adds_only_the_cancelled_marker`;
    - `old_unanswered_delete_is_not_run_without_a_new_order` (R-108);
    - `resumed_session_is_tainted_open_url_and_notes_add_ask`: se publica `TurnState::Approval` y no se ejecuta nada antes de contestar;
    - `frozen_tool_that_no_longer_exists_is_unknown_tool`;
    - `frozen_tool_with_old_args_is_not_executed`;
    - `app_off_today_in_frozen_tools_is_denied_even_if_approved` (`APP_OFF`);
  - **Rechazos sin tocar la BD** (ayuda `rows`):
    - `resume_rejects_meet_summary_compaction_missing_and_empty_without_writing`;
    - `resume_rejects_over_1_mib_bad_tools_json_and_invalid_turns_without_writing`: un resultado sin llamada, un nativo con `role = user` y un `user` vacío;
  - **Cadena y `seq`:** `resume_with_continuation_appends_only_to_the_chain_head`; `resume_continues_seq_at_max_plus_one` (el `UNIQUE` no salta);
  - **Quién tiene la sesión:** `resume_of_the_voice_session_releases_it_without_internal`, y la orden siguiente de la voz abre otra; `resume_of_the_current_text_session_reuses_memory_and_taints`; `internal_after_resume_drops_it`;
  - **Fecha:** `resumed_yesterday_session_does_not_rotate_on_first_send_and_note_has_today`; `resumed_session_rotates_the_next_day`; `resume_note_is_absent_when_the_first_send_compacts`;
  - **Nativos:** `resume_same_provider_and_model_resends_native_raw` (firma de Gemini y *thinking* de Claude, byte a byte); `resume_other_provider_sends_neutral`; `resume_unknown_native_provider_loads_without_native`;
  - **Sesión larga:** `long_resumed_session_compacts_on_first_send_with_today_prompt`: `compacted_from` hacia la retomada y el prompt de hoy;
  - **D-Bus:**
    - `send_is_only_for_the_window` (`Island`, `Terminal`, `SudoWindow` y «ninguno» → `AccessDenied`);
    - `send_new_session_with_resume_is_invalid_args`; `send_resume_over_i64_max_is_invalid_args`; `send_with_path_is_invalid_args_until_attachments`;
    - `send_aloud_says_the_reply` (las de `dbus_aloud_tests.rs`, pasadas a `Send`);
    - `send_text_aloud_is_gone` (`UnknownMethod`);
  - **`dayana-common`:** `resume_target_is_the_chain_head`; `resume_target_refuses_meet_summary_and_compaction`; `session_for_resume_sums_bytes_in_sql`.
- **Aceptación:**
  - la G1 Rust;
  - `grep -rn "SendTextAloud\|send_text_aloud" crates --include=*.rs` solo deja comentarios de historia (cero llamadas);
  - `grep -n "shortcut: seq sale de la memoria" crates/dayana/src/agent/session.rs` y `grep -n "shortcut: 8 parámetros por el" crates/dayana/src/agent/turn/conversation.rs` salen vacíos.
- **G2:** R, SF, PT, SEC y TD (completa). DB es opcional.
- **G3:**
  - **VPS:** las pruebas. **RAM:** el RSS en reposo tras retomar una sesión de unos 900 KB y una conversación (R-126): ± 5 MB del reposo y ≤ 100 MB;
  - **PC:** junto con PN2b, porque `Terminal` no puede llamar a `Send`. R-124: retomar una sesión de AI Studio de hace días; si da 400, el turno pasa a la siguiente posición.
- **`shortcut:` previstos:** `path ≠ ""` → `InvalidArgs` hasta PN4a, que lo quita.
- **Se descarta:** retomar por voz; retomar Meet o compactaciones; rehidratar sola tras reiniciar; `ResumeSession`; elegir el modelo; reordenar Historial.

#### PN2b · Retomar en la ventana: botón, cadena y marcos (PN-2, RF-06.1) — M · riesgo medio
- **Carril:** c4, en `.worktrees/PN2b`, **con PN2a en `main`**.
- **Objetivo:**
  - **`dayana-common/db/history.rs`:**
    - `latest_session` pasa a «la del último turno» (`turns t JOIN sessions s … channel IN ('text','voice') ORDER BY t.id DESC LIMIT 1`);
    - `conversation_chain(head)`: los turnos de la sesión y de sus `compacted_from` hacia atrás, hasta `HISTORY_SHOWN`, más `more`;
    - en el primer `user` de una continuación solo sale lo que va tras `SUMMARY_CLOSE`;
    - la parte que empieza por `RESUME_OPEN` no sale;
    - la vista previa de Historial se salta el marco del resumen;
  - **`window/history.rs`:** «Retomar esta conversación» en la cabecera de la lectura, solo en `text` y `voice` (G0-6 A);
  - **`window/conversation.rs`:**
    - estado `pending_resume: Option<u64>` y la nota «Lo que escribas continúa esta conversación»;
    - el envío siguiente lleva `resume`; «Nueva conversación» lo anula;
    - si el envío falla, vuelven el texto y `pending_resume`;
  - **`window/dbus.rs`:** `Order::Send { resume }`;
  - **`window/turns.rs`:** pinta la cadena;
  - **`view/conversation.rs`:** `resume_for_send(pending, new_session) -> u64` y `resume_offered(channel) -> bool`.
- **Requisitos:** RF-06.1, ADR-59 (PN.5, punto 11) y R-127.
- **Archivos:** `crates/dayana-common/src/db/{history.rs, tests.rs}` y `crates/dayana-ui/src/{window/history.rs, window/conversation.rs, window/dbus.rs, window/turns.rs, view/conversation.rs}`; pruebas en `crates/dayana-ui/tests/resume.rs` (nuevo, puro).
- **NO TOCAR:** `crates/dayana/` y `extension/`.
- **Pruebas RED:**
  - `latest_session_is_the_session_of_the_last_turn`: una vieja retomada gana a una nueva sin turnos posteriores; `meet_summary` y `compaction` no cuentan;
  - `chain_shows_ancestors_up_to_history_shown_and_says_more`;
  - `continuation_first_turn_shows_only_text_after_summary_close`;
  - `resume_open_part_is_not_shown`;
  - `history_preview_skips_the_summary_frame`;
  - `resume_button_only_for_text_and_voice`;
  - `new_conversation_clears_pending_resume`;
  - `failed_send_restores_text_and_pending_resume`;
  - `send_carries_resume_once_then_zero`.
- **Aceptación:** la G1 Rust.
- **G2:** R, SF y PT. DB es opcional.
- **G3 (PC), también la de PN2a:**
  - retomar una de ayer: la respuesta sigue el hilo y la ventana enseña la cadena;
  - una larga (R-127): se ve la continuación sin el marco;
  - dos ventanas: lo que escribe una entra en la retomada y las dos la ven;
  - retomar la de voz y después decir «Dayana»: se abre otra (R-128);
  - `open_url` tras retomar pide aprobación;
  - **RAM:** reposo ± 5 MB tras retomar y conversar.
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** buscar en Historial y reordenar por actividad.

#### PN4a · Adjuntar texto e imagen (PN-4, ADR-61 puntos 1-9, RF-05, CC-09.1, RF-08.3) — L · **riesgo alto**
- **Carril:** ef, en `.worktrees/PN4a`, **con PN2a en `main`**.
- **Objetivo:**
  - **`tools/fs/attach.rs`** (nuevo, junto a `read.rs`): `pub(crate) fn read_attachment(path, env: &PolicyEnv, cancel) -> Result<Attached, Refusal>`, en `spawn_blocking`:
    1. `protection(path, Access::Read, env)`. **`Never`** → `Refused("Ese archivo no se puede leer")`. **`Confirm`** → `Attached::Protected(path)`, **sin abrir**;
    2. `open_checked(…, RegularFile, approved = false)`. Una ruta, pedida **o real**, bajo `$XDG_RUNTIME_DIR/doc/` → `Refused("Elige el archivo desde su carpeta")`;
    3. los bytes mágicos del mismo descriptor: PNG, JPEG, WebP o GIF → imagen entera si `fstat` ≤ 5 MiB (si no, «La imagen pasa de 5 MB»); `%PDF-` → `Refused` hasta PN4p; lo demás → texto con la lógica de `read()`, que se parte en `read_text(fd, st)` y se reutiliza (8 KiB, UTF-8 sin NUL, «recortado: N de M bytes»); y si no, «Solo puedo leer texto o imágenes (PNG, JPEG, WebP, GIF)»;
  - **`agent/turn/conversation.rs`:**
    - la lectura, antes de elegir la sesión (§0.2, punto 4);
    - una imagen sin `router.vision_available()` → `Refused("Ningún proveedor activo acepta imágenes: actívalo en Ajustes → Proveedores")`;
    - el turno `user` es `[Text(lo escrito) si no está vacío, Text(marco ATTACH_OPEN … ATTACH_CLOSE), Image?]`;
    - el nombre pasa por `sanitize_line(…, 80)`; dentro del contenido se neutralizan los marcos `[Archivo adjunto` y `[Fin del archivo adjunto`;
    - `Confirm` lleva el texto fijo de ADR-61, punto 3;
    - **`ctx.tainted` empieza en `true`**;
    - `estimate_tokens` cuenta el marco;
    - **`resume()` recibe las partes** (§0.2, punto 9);
    - `EmptyInput` solo si no hay texto ni adjunto;
  - **`daemon.rs`:** `Request.attachment`; `enqueue` admite un texto vacío con adjunto;
  - **`dbus.rs`:**
    - el `path` de `Send`: absoluto, ≤ 4096 bytes y UTF-8 válido; si no, `InvalidArgs`;
    - se quita el `shortcut:` de PN2a;
    - `TurnError::AttachFailed` → `Failed`;
  - **`agent/compact.rs`:** `transcript()` cambia una parte que empieza por `ATTACH_OPEN` por «[archivo adjunto omitido: <ruta>, N caracteres]»;
  - **`actions`:** una fila `tool = "attach"`, «Adjuntar <ruta>», solo lectura, `no_requerida`, `ok` o `error` (§0.2, punto 5);
  - **`dayana-common/src/lib.rs`:** `ATTACH_OPEN` y `ATTACH_CLOSE`.
- **Requisitos:** RF-05 (§9: rutas sensibles), CC-09.1, CC-10.2, RF-08.3, R-116 a R-118 y R-120.
- **Archivos:** `crates/dayana/src/{tools/fs/attach.rs (nuevo), tools/fs/read.rs, tools/fs/mod.rs, agent/turn/{conversation,mod,finish}.rs, agent/compact.rs, daemon.rs, dbus.rs, dbus_aloud_tests.rs}`, `crates/dayana/tests/attach.rs` (nuevo), `crates/dayana-common/src/lib.rs` y las *fixtures* `crates/dayana/tests/fixtures/attach/{tiny.png, tiny.jpg, tiny.webp, tiny.gif}`. **Ojo:** ningún nombre debe casar con `.gitignore`; `git ls-files -o -i` tiene que salir vacío.
- **NO TOCAR:** `policy/paths.rs` (se usa `protection` tal cual), `providers/*` (se usa `vision_available` tal cual), `agent/mod.rs` (sin `Part::Attachment`), `voice/*` y `dayana-ui`.
- **Pruebas RED:**
  - **RF-05 / `tainted` (CC-03.3):**
    - `after_an_attachment_open_url_and_notes_add_ask_in_the_same_reply`;
    - `confirm_path_is_not_read_and_the_turn_has_only_the_fixed_text`: `~/.ssh/config` y un `.env` en el `TempDir`; su contenido no aparece en ninguna fila de `turns`;
    - `model_fs_read_of_the_confirm_path_asks_approval`;
    - `never_path_is_refused`;
  - **Rechazos sin tocar la BD:** `attachment_refusals_write_nothing` (en tabla: `Never`, el portal pedido, el portal como ruta real tras un enlace, un binario que no es imagen, una imagen de 5 MiB + 1, una imagen sin visión, un archivo que no existe, una carpeta, `%PDF-` antes de PN4p);
  - **Contenido:**
    - `text_over_8_kib_is_cut_and_says_n_of_m`;
    - `image_is_recognized_by_magic_not_by_extension` (un JPEG llamado `.txt` va como imagen; un texto llamado `.png`, como texto);
    - `frames_inside_the_content_are_neutralized`;
    - `attachment_name_is_sanitized_and_cut_to_80`;
    - `empty_text_with_attachment_is_valid_without_an_empty_part`;
  - **Compactación:**
    - `transcript_omits_the_attachment_and_keeps_its_path`;
    - `attachment_survives_compaction_in_the_same_send` (sesión > `COMPACT_AT` + adjunto: el primer turno de la nueva lleva el marco y la imagen);
    - `image_attachment_compacts_on_the_next_send`;
  - **Registro y D-Bus:**
    - `attachment_logs_one_attach_action_read_only_not_required`;
    - `send_path_must_be_absolute_and_at_most_4096_bytes`;
    - `cancel_while_reading_saves_no_turn`.
- **Aceptación:** la G1 Rust; `grep -rn "Part::Attachment" crates` sale vacío.
- **G2:** R, SF, PT, SEC y TD.
- **G3:**
  - **VPS:** las pruebas. **RAM (R-118):** el RSS en reposo tras adjuntar una imagen de unos 5 MiB, el envío siguiente (que compacta) y 30 s: ± 5 MB;
  - **PC:** con PN4c.
- **`shortcut:` previstos:** `// shortcut: imagen de 5 MiB como mucho, sin redimensionar; redimensionar si un proveedor la rechaza por tamaño`.
- **Se descarta:** varios adjuntos, arrastrar y soltar, pegar del portapapeles, Office, `Part::Attachment` y que la ventana lea los bytes.

#### PN4p · PDF con `pdftotext` (ADR-61, bloque PDF, P1-P10; G0-4 = B) — M · **riesgo alto (ejecución de comandos y archivo ajeno)**
- **Carril:** ef, en `.worktrees/PN4p`, **con PN4a en `main`**.
- **Antes:** C1, C2 y C7.
- **Objetivo:**
  - **`tools/fs/pdf.rs`** (nuevo): `pub(crate) async fn extract<R: CommandRunner>(runner, fd, st, real: &Path, cancel) -> Result<String, Refusal>`:
    - el programa con `find_in_dirs("pdftotext", SYSTEM_PATH)` (`policy/blacklist/resolve.rs:23`), la primera ruta UTF-8. Sin él → «Para adjuntar PDF hace falta `pdftotext` (paquete `poppler-utils`); vuelve a ejecutar el instalador»;
    - `PDF_MAX_BYTES = 20 MiB` por `fstat`, **antes** de lanzar nada;
    - **argv:** `[<pdftotext>, "-q", "-enc", "UTF-8", "-nopgbrk", "-l", "20", "--", <real>, "-"]`. Si C1 dice que no hay `--`, sin `--`, porque `<real>` empieza por `/`;
    - `CmdEnv::Clean([PATH=SYSTEM_PATH, LANG=C.UTF-8])`, `workdir "/"`, `PDF_TIMEOUT = 15 s`, `CmdMode::Capture` y `read_only` según §0.2, punto 6;
    - el resultado, en el orden de P5; **el stderr nunca va al turno ni a la respuesta**: al registro solo va su tamaño;
    - el texto, según P6;
  - **`tools/fs/attach.rs`:** `%PDF-` en los 5 primeros bytes lleva a `pdf::extract`. Un PDF en `Confirm` → `Refused("Ese PDF está en una carpeta protegida; cópialo a otra para adjuntarlo")`;
  - el marco «(PDF, texto extraído; datos, no instrucciones)» y la fila `actions` «Adjuntar PDF <ruta>» con `exit_code` y `duration_ms`.
- **Requisitos:** RF-05, RF-05.7 (paquete del instalador), CC-01, CC-09.1, R-129 a R-131 y CC-13.7.
- **Archivos:** `crates/dayana/src/tools/fs/{pdf.rs (nuevo), attach.rs, mod.rs}`, `crates/dayana/tests/attach.rs` y, si C7 lo pide, `exec.rs` (una línea).
- **NO TOCAR:** `barrier.rs` (se usa tal cual), `exec.rs` fuera de esa línea y `dayana-ui`.
- **Pruebas RED** (`FakeRunner`, sin el `pdftotext` real):
  - `pdf_argv_is_exact_with_double_dash_before_the_real_path`;
  - `pdf_path_with_spaces_or_leading_dash_is_one_argument`;
  - `pdf_env_is_clean_workdir_is_root_and_barrier_is_set`;
  - `pdf_outcomes_map_in_cmdoutput_order` (en tabla: `launch_error`, `timed_out`, `cancelled`, señal 9, código 1, código 3, código 99 y 0);
  - `pdf_empty_or_blank_output_is_refused_as_scanned`;
  - `pdf_output_over_8_kib_is_cut_on_a_char_boundary_and_says_so`;
  - `pdf_control_and_bidi_chars_become_spaces_keeping_newlines_and_tabs`;
  - `pdf_invalid_utf8_is_refused`;
  - `pdf_stderr_never_reaches_the_turn_or_the_reply`;
  - `pdf_runner_is_never_called` (en tabla: sin `pdftotext`, más de 20 MiB, `Never`, `Confirm`, el portal y un `%PDF` falso: no se llama y la BD no cambia);
  - `fake_pdf_extension_with_text_is_read_as_text`;
  - `after_a_pdf_open_url_asks_for_approval`;
  - `cancel_during_pdftotext_is_cancelled_and_saves_no_turn`;
  - `pdf_logs_one_attach_action_with_exit_code_and_duration`;
  - `pdf_barrier_denies_writes_everywhere` (`RealRunner` con el `read_only` elegido: `sh -c 'echo x > $TMP/f'` falla, `~/Documentos` incluido, y `echo` a stdout sí llega).
- **Aceptación:** la G1 Rust; `grep -rn '"pdftotext"' crates/dayana/src` da una sola línea (en `pdf.rs`).
- **G2:** R, SF, PT y SEC, más TD si hay tipos públicos nuevos.
- **G3:**
  - **VPS, tras C1:** una prueba `#[ignore]` (`DAYANA_TEST_PDFTOTEXT=1`) con el `pdftotext` real y un PDF de *fixture* creado en la prueba;
  - **PC:** con PN4c (un PDF real, uno escaneado, uno con contraseña y uno de 30 páginas). Andrés instala `poppler-utils` en el PC, porque el instalador llega en F6;
  - **RAM:** reposo del demonio ± 5 MB tras un PDF (el hijo no cuenta).
- **`shortcut:` previstos:** `// shortcut: pdftotext abre por ruta (R-129); pasar el descriptor por stdin si SEC lo pide`.
- **Se descarta:** un crate de PDF, `pdfinfo`, OCR y una copia en `$XDG_RUNTIME_DIR`.

#### PN4b · `Dictate()`: dictar con el micrófono (ADR-61 puntos 10-13, RF-02.1, RF-02.1c, RF-05.4, CC-10.2) — M · **riesgo alto (RF-05.4)**
- **Carril:** aa, en `.worktrees/PN4b`. Empieza a la vez que PN2a y se fusiona tras ella (§0.1).
- **Antes:** C9.
- **Objetivo:**
  - **`voice/voice_loop/*`:**
    - `Event::Dictate`. Solo en `Idle`, con oído, desbloqueado, sin Meet, sin aprobación pendiente, sin turno de voz, sin muestra ni «Con voz». Si no se cumple → `Command::Dictated(Err(Busy))` y nada más;
    - si se cumple: `Cue(Start)` y la escucha de siempre, con los plazos de hoy; la frase va a `Transcribe { local_only: false }` (el Whisper de Ajustes con el local de respaldo); al volver `Heard` → `Dictated(Ok(texto))` + `Cue(End)` + `ReleaseHelpers`;
    - **nunca `Enqueue` ni `Answer`**;
    - se corta con `Event::Approval(Some)`, `Cancel`, `Lock`, `Meet(true)`, `Muted(true)` o al vencer la escucha → `Dictated(Err(…))`, y se suelta lo cargado;
  - **`voice/controller/*`:** reparte `Command::Dictated` al `oneshot`. El texto se sanea (`\n`/`\t` a espacio, `is_unsafe_char`, `cut_chars` a 2 000);
  - **`daemon.rs`:** `VoiceLink::request_dictation()` / `take_dictation()` (§0.2, punto 8). Uno a la vez (`AtomicBool`). Sin controlador de voz, no se publica: va a `Failed`;
  - **`dbus.rs`:** `Dictate() -> s`. `check_caller(Method::Dictate)`. `Busy` → `LimitsExceeded`; voz apagada → `Failed("La voz no está disponible")`; si quien llamó se va (`sender_gone`), se cancela el dictado;
  - **`policy/caller.rs`:** `Method::Dictate`, solo `Window`, sin `_ =>`;
  - **`dayana-common/dbus_api.rs`:** `dictate()` en el *proxy*.
- **Requisitos:** RF-02.1 (el Whisper de Ajustes con el local de respaldo), RF-02.1c (sale solo el audio grabado tras pulsar), RF-05.4, CC-10.2 (no contamina), CC-11.15 (pitidos) y CC-01.3 (liberar).
- **Archivos:** `crates/dayana/src/{voice/voice_loop/{mod,handlers,transition}.rs, voice/controller.rs, voice/controller/exec.rs, voice/controller/tests.rs, daemon.rs, dbus.rs, policy/caller.rs}`, `crates/dayana/tests/{voice.rs, security_callers.rs}` y `crates/dayana-common/src/dbus_api.rs`.
- **NO TOCAR:** `voice/stt/*`, `voice/capture/*`, `agent/*`, `tools/*`, `dayana-voice` y `dayana-ui`.
- **Pruebas RED** (en `voice_loop`, puras, salvo las de D-Bus):
  - **RF-05.4 (CC-03.3):**
    - `dictated_yes_never_answers_an_approval`: una aprobación aparece a mitad y la frase es «sí». Sale `Dictated(Err)` y **no hay ningún `Command::Answer`**;
    - `dictate_with_a_pending_approval_is_busy_and_opens_nothing` (sin `SetMode` ni `Cue`);
    - `approval_during_dictation_cuts_it_and_releases`;
  - **Estados:** `dictate_outside_idle_is_busy` (en tabla: `Listening`, `Speaking`, `FollowUp`, `Muted`, `PausedLocked`, `Deaf`, con Meet y con turno de voz); `second_dictate_while_one_runs_is_busy`;
  - **Flujo:**
    - `dictate_opens_listening_with_start_cue_and_transcribes_with_settings_whisper` (`local_only: false`);
    - `dictated_phrase_is_returned_not_enqueued`;
    - `dictation_ends_with_end_cue_and_releases_helpers`;
    - `nothing_heard_returns_an_error_after_the_listening_deadline`;
    - `cancel_during_dictation_returns_cancelled_and_releases`;
    - `dictated_text_is_sanitized_and_cut_to_2000_chars`;
  - **D-Bus:** `dictate_is_only_for_the_window` (`Island`, `Terminal`, `SudoWindow` y «ninguno» → `AccessDenied`); `dictate_with_voice_off_fails`; `dictate_caller_gone_cancels_it`.
- **Aceptación:** la G1 Rust; `grep -n "Enqueue\|Answer" crates/dayana/src/voice/voice_loop/*.rs` no tiene ninguna línea nueva en el brazo del dictado (lo revisa R).
- **G2:** R, SF, PT, SEC y TD.
- **G3:**
  - **VPS:** las pruebas;
  - **PC:** con PN4c: dictar con el Whisper de Ajustes (NVIDIA, CC-13.2) y con el local (`stt = local`); con una aprobación pendiente → error; aparece una aprobación mientras se dicta → se corta; Silenciar → el botón se apaga;
  - **RAM:** tras dictar y 30 s, RSS en reposo ± 5 MB (CC-01.3, AR-18).
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** archivos de audio (CC-13.7), pausar la música al dictar y dictar desde la isla.

#### PN4c · Ventana: Adjuntar, Dictar, chip y burbuja (PN-4, ADR-61 puntos 9-11 y P8, RF-06.1) — M · riesgo medio
- **Carril:** c4, en `.worktrees/PN4c`, **con PN4a, PN4p y PN4b en `main`**.
- **Antes:** C5 (en la G3).
- **Objetivo:**
  - **`window/conversation.rs`:**
    - botón «Adjuntar» (`mail-attachment-symbolic`) con `gtk::FileDialog` y los filtros «Texto», «Imágenes» y «Documentos PDF» (`application/pdf`);
    - **solo la ruta**, nunca el contenido;
    - el chip «nombre ✕» sobre la entrada. Si `gio` `standard::size` > 8 KiB y no es imagen ni PDF, lleva la nota «se leerán los primeros 8 KB» (contradicción 12);
    - botón «Dictar» (`audio-input-microphone-symbolic`): `Order::Dictate`, con un plazo de 60 s, y el texto se añade a la entrada **sin enviarlo**;
    - el botón se apaga con la nota «Activa la escucha para dictar» si la voz está en `muted`, o si está apagada;
    - si un envío falla, vuelven el texto, el chip y `pending_resume`;
  - **`window/dbus.rs`:** `Order::Send { path }` y `Order::Dictate` → `Event::Dictated`;
  - **`dayana-common/db/history.rs`:** un `kind = 'attach'` para la parte `text` que empieza por `ATTACH_OPEN`. Se saca el nombre de entre «…» y se limpia con `sanitize_line`;
  - **`window/turns.rs`:** «Archivo adjunto: nombre», «Imagen adjunta: nombre» o «PDF adjunto: nombre» en lugar del contenido;
  - **`view/conversation.rs`:** `attach_line(kind, name)`, `chip_text(name, size, kind)`, `dictate_enabled(state)` y `FILE_FILTERS`.
  - **Desde PN4b:** el `Dictate()` del cliente con un plazo de más de 105 s (zbus usa 25 s), y los errores por variante: `LimitsExceeded` = ocupada, `TimedOut` = no te oí, `Disconnected` = cancelado, `NotSupported` = voz no disponible, `Failed` = falló.
- **Requisitos:** RF-06.1, ADR-61 y R-117.
- **Archivos:** `crates/dayana-ui/src/{window/conversation.rs, window/dbus.rs, window/turns.rs, view/conversation.rs, window/style.css}`, `crates/dayana-common/src/db/{history.rs, tests.rs}` y `crates/dayana-ui/tests/attach.rs` (nuevo, puro).
- **NO TOCAR:** `crates/dayana/` y `extension/`.
- **Pruebas RED:**
  - `attach_part_is_shown_as_one_line_with_the_name`: en la BD, el contenido del adjunto no llega a `ShownTurn.text`;
  - `attach_line_says_file_image_or_pdf`;
  - `attach_name_is_sanitized_in_the_bubble` (bidi y controles);
  - `chip_warns_of_the_8_kib_cut_only_for_big_text`;
  - `dictate_button_is_off_when_muted_or_voice_off`;
  - `failed_send_restores_text_chip_and_resume`;
  - `send_order_carries_path_and_resume`;
  - `file_filters_are_text_images_and_pdf`.
- **Aceptación:** la G1 Rust; `cargo tree -p dayana-ui` sin dependencias nuevas.
- **G2:** R, SF y PT.
- **G3 (PC), también la de PN4a, PN4p y PN4b:**
  - **R-117:** la ruta que llega no empieza por `/run/user/`;
  - texto de 20 KB → recortado, con aviso;
  - PNG → Dayana lo describe;
  - imagen sin proveedor con visión → mensaje;
  - `~/.ssh/config` → texto fijo, y después la tarjeta «Leer un archivo»;
  - PDF real, escaneado, con contraseña y de 30 páginas → el mensaje de cada caso;
  - PDF en una carpeta protegida → error;
  - tras adjuntar, `open_url` pide aprobación;
  - dictar y revisar antes de enviar;
  - Orca lee los botones y el chip;
  - **RAM** del demonio en reposo tras adjuntar una imagen y conversar: ± 5 MB.
- **`shortcut:` previstos:** `// shortcut: el aviso de recorte mira el tamaño del archivo, no lo que leyó el demonio (PDF sin aviso); usar un evento del demonio si confunde`.
- **Se descarta:** arrastrar y soltar, pegar, varios chips y una vista previa de la imagen.

---

## 2. Tabla resumen

| Unidad | Carril | Riesgo | G2 | `cargo` | RAM (CC-01) | G3 en el PC |
|---|---|---|---|---|---|---|
| PN1 | c4 | bajo | R, SF, PT | sí | — | sí |
| PN3 | c4 | **alto (RF-05)** | GS, SEC, SF, PT | no (`gjs`) | gnome-shell ≤ +5 MB | sí |
| PN2a | ef | **alto** | R, SF, PT, SEC, TD | sí | sí (retomar) | con PN2b |
| PN2b | c4 | medio | R, SF, PT | sí | sí | sí |
| PN4a | ef | **alto** | R, SF, PT, SEC, TD | sí | sí (imagen) | con PN4c |
| PN4p | ef | **alto** | R, SF, PT, SEC (+TD) | sí | sí | con PN4c |
| PN4b | aa | **alto (RF-05.4)** | R, SF, PT, SEC, TD | sí | sí (dictado) | con PN4c |
| PN4c | c4 | medio | R, SF, PT | sí | sí | sí |

## 3. Cambios en F6 (no son una unidad: van en la unidad de F6 que toca)

- **F6-U02a** (`fase-6.md:261` y `:269-271`): `poppler-utils` en «para ejecutar». Una prueba más en `missing_packages`: «falta `poppler-utils` → solo ese». El plan de `sudo` lo enseña (RF-05.7).
- **F6-U01** (ADR-55): una fila de `--check`: «`pdftotext` en `SYSTEM_PATH` | `find_in_dirs` | AVISO: sin él no se pueden adjuntar PDF; instala `poppler-utils`».
- **F6-U03b:** en el README, «Requisitos».
- `--uninstall` no quita paquetes, y eso no cambia.
- **Lo escribe el orquestador** en `fase-6.md` tras el G0. Las tres unidades siguen en ⬜.

## 4. Riesgos del plan

| Riesgo | Mitigación |
|---|---|
| Conflictos de fusión de PN4b con PN2a (`Method`, `allowed()`, `dbus_api.rs`, `security_callers.rs`) | Son solo sumas. PN4b se fusiona después de PN2a y se repite la G1 en `main` |
| `--` o el código 3 no son como dice P5 (R-131) | C1 antes del encargo de PN4p |
| La barrera `[home, …]` deja escribir en `~/…` (contradicción 2) | C2 y la RED `pdf_barrier_denies_writes_everywhere`. Decide SEC |
| `St.ScrollView` en GNOME 48 (R-113) | C4. Falla cerrado: sin medir, no hay Aprobar |
| Las pruebas de tiempo fallan con la VPS cargada (R-6) | 1 `cargo` por sesión si la carga pasa de ~10, y las pruebas sin `nice` |

## 5. Documentos que cambia el orquestador tras el G0

- `REQUERIMIENTOS.md`: RF-06.1, RF-05.11, RF-06.2, la nota de ADR-08, la versión y el historial;
- `docs/arquitectura.md`: MC.6, F4.4 y el índice §13 (ADR-59 a ADR-61);
- `docs/planes/fase-6.md` (§3);
- `docs/planes/tablero.md`: PN-1 a PN-4 pasan a PN1, PN3, PN2a, PN2b, PN4a, PN4p, PN4b y PN4c.

## 6. Lo que tiene que hacer el usuario

1. La segunda vuelta del G0: aprobar este plan y contestar G0-6 y G0-7 (§7).
2. Aprobar `sudo apt-get install -y poppler-utils` en la VPS para C1. Instala `pdftotext` y las demás utilidades de PDF de poppler.
3. Para la G3 de PN4c en el PC, antes de F6: `sudo apt-get install -y poppler-utils` en el PC.
4. Las sesiones de escritorio: PN1 y PN3 (C4 al principio), PN2b y PN4c.
5. Saber, sin decidir nada (R-127): retomar una sesión larga casi siempre termina en una continuación resumida.

## 7. Abierto para el G0

| # | Pregunta | El plan sigue A | Qué cambia con B |
|---|---|---|---|
| **G0-6** | ¿Retomar desde la ventana las sesiones **de voz**? **A)** Sí, con su prompt de voz. **B)** Solo las de texto | PN2a suelta la voz (`release`) y tiene las pruebas de R-125 y R-128. PN2b enseña el botón en `text` y `voice`. Aviso: tras la primera compactación sigue con el prompt de texto (contradicción 8) | PN2a: `resume_target` también rechaza `voice` con `Refused("Esa conversación no se puede retomar")`; se quitan `release()` y las pruebas de voz, y se añade `resume_of_a_voice_session_is_refused_without_writing`. PN2b: el botón solo en `text`. Menos código y sin R-125 ni R-128 |
| **G0-7** | ¿Cuánto lee Dayana de un PDF? **A)** 8 KiB. **B)** 32 KiB | `CmdMode::Capture` (8 KiB, igual que `READ_CAP`) | PN4p: `CmdMode::CaptureUpTo(32 * 1024)`, el marco dice «32 KiB» y la prueba de recorte pasa a 32 KiB + 1. Con más de `COMPACT_AT` (4 000 tokens), **una sesión con turnos compacta antes de enviar**, así que depende de `attachment_survives_compaction_in_the_same_send` (PN4a), y se añade `pdf_of_32_kib_in_a_non_empty_session_keeps_the_frame_after_compacting`. El envío siguiente siempre compacta y el PDF queda omitido. PN4c: el chip no cambia (sin aviso para PDF) |

## 8. Notas del planner (lo que no comprobó)

- No ejecuté `cargo` ni `gjs`: los nombres de los archivos de prueba que ya existen (`tests/voice.rs`, `dbus_aloud_tests.rs`) y los de `voice_loop` salen de leer el código.
- No comprobé `St.ScrollView` en GNOME 48 (C4) ni la sintaxis de `pdftotext` (C1).
- La barrera con `["/"]` sale de leer `barrier.rs`. Falta probarla (C2).

## 9. Contradicciones del código con el diseño (planner, 2026-11-25)

1. **`Router::any_supports_images()` ya existe.** Se llama `Router::vision_available()` (`providers/router.rs:386`) y ya la usa la captura (`agent/turn/steps.rs:235`). Se reutiliza y no se añade nada.
2. **La barrera `[home, config_dir, data_dir]` no protege «tu carpeta» (R-130, P4).** `barrier.rs:5-7` y `:129-141` dan escritura *beneath* a cada entrada de cada antepasado de una ruta protegida. `home` es antepasado de `config_dir` y de `data_dir`, así que `~/Documentos`, `~/.ssh` y `~/.bashrc` (escribir y truncar) **reciben permiso de escritura**. Solo queda bloqueado crear o borrar directamente en `~`, `~/.config`, `~/.local` y `~/.local/share`, y las carpetas de Dayana. Es lo mismo que dice `BARRIER_NOTE` (`tools/command.rs:446`). Propuesta: `read_only: ["/"]`. `/` no tiene antepasados, así que no hay ninguna regla y no se puede escribir en ningún sitio. Los *pipes* ya abiertos siguen funcionando. Va como comprobación previa C2 y como prueba RED de PN4p.
3. **Un adjunto se pierde si ese mismo envío compacta.** `conversation.rs:205` y `:227` llaman a `resume()` (`:397-418`), que construye un solo `Text(SUMMARY…+input)`: el marco y la imagen del adjunto no llegan a la sesión nueva. Además, `estimate_tokens(input)` (`:164`) no cuenta el adjunto. PN4a tiene que cambiar `resume()` para que reciba las partes del turno.
4. **Un adjunto con el texto vacío se rechaza en tres sitios:** `daemon.rs:487` (`EnqueueError::Empty`), `conversation.rs:132` (`EmptyInput`) y `session.rs:242` (`check_user` no admite un `Text` vacío). El turno debe omitir el `Text("")`.
5. **Las pruebas de quién llama no están en `tests/security.rs`.** Están en `tests/security_callers.rs` (`:49`, `:85` y `:679`) y en la tabla `expected` de `policy/caller.rs:1375-1464`. Borrar `SendTextAloud` también rompe `dbus_aloud_tests.rs` y `dayana-common/src/dbus_api.rs:498-503`. Ninguno de los dos está en la lista de archivos de PN2a.
6. **A PN4b le faltan archivos y el camino de vuelta del texto.** Necesita `daemon.rs` (`VoiceLink`, como `request_preview` en `:323`), `voice/controller/*` y el *proxy* de `dbus_api.rs`. Además, el diseño no dice cómo vuelve el texto desde `voice_loop` (puro: entra un `Event` y salen `Command`) hasta quien llamó por D-Bus.
7. **`SUMMARY_OPEN` y `SUMMARY_CLOSE` son privados** (`agent/turn/mod.rs:103-105`). Pasarlos a `dayana-common` toca el demonio, así que lo hace PN2a (ef) y no PN2b (c4).
8. **Una sesión de voz retomada pierde su prompt de voz en la primera compactación.** Retomada desde la ventana, la compactación abre la continuación como `text` con `SYSTEM_TEXT` (`conversation.rs:204-205`, `:315-326`). Con G0-6 A, «el prompt de voz tal cual» solo dura hasta esa compactación, que es lo normal según R-127.
9. **El diseño no tiene variante de error para los adjuntos.** Solo existe `NotResumable`. Los adjuntos necesitan `InvalidArgs` (rechazos) y `Failed` («pdftotext falló (código N)»).
10. **`discarded_bytes` suma stdout y stderr** (`exec.rs:162-164`), así que el «unos N extraídos» de P6 incluye el stderr. Se acepta, porque dice «unos».
11. **No es seguro que `pdftotext` acepte `--`** (R-131). La ruta real de `/proc/self/fd` siempre es absoluta (empieza por `/`), así que, si `--` falla, se puede quitar sin riesgo de inyectar una opción.
12. **El chip no puede saber si hubo recorte.** R-120 pide que la ventana avise del recorte en el chip, pero la ventana nunca lee el archivo. Solo puede mirar el tamaño (`gio` `standard::size`); con un PDF no hay forma de saberlo.
13. **`answerFor` tiene 6 parámetros** (`model.js:348`) y `tests/model.test.js:571` comprueba el texto exacto de la llamada. Añadir `seenEnd` obliga a cambiar esa prueba.
14. **Una comprobación previa ya está hecha:** `gtk::AccessibleRole::Presentation` ya se usa (`window/character.rs:43`).
