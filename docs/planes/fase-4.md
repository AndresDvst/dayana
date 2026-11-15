# Plan de implementación · FASE 4: isla y ventana

> **Estado:** **G0 aprobado por el usuario el 2026-11-14**, con O-1 y O-5 adoptadas. P-25 = sí: el usuario instala `gjs` en la VPS.

> **Destino:** `docs/planes/fase-4.md`.
>
> **Base:**
> - `docs/arquitectura.md`, «Fase 4: diseño (2026-11-14)», F4.1–F4.13, ADR-27 a ADR-31 y R-36 a R-44;
> - `REQUERIMIENTOS.md`: RF-06.1–06.4, RF-03.4, RF-05.4, RF-05.5, RF-07.9, RF-07.12, RF-08.2–08.4, RF-01.4, RF-02.1, RNF-03–05, CC-01, CC-03.5;
> - `plan-general.md`, FASE 4;
> - CLAUDE.md §4, §6.1, §7 (puertas aligeradas del 2026-11-14) y §9.
>
> **Este plan sigue F4.9 y solo cambia el corte:** U05 y U08 se parten en dos (§0.1). Lo que el plan concreta sin cambiar el diseño va en §0.2. Las dudas sobre el diseño están fuera de este archivo, en las «Observaciones al diseño» del informe del planner (O-n), y las decide el orquestador.
>
> **Modo ponytail:** el cambio más pequeño que cumple cada RF. Lo descartado va en una línea por unidad.

---

## 0. Antes de empezar

### 0.1 De dónde sale el corte de 14

| F4.9 | Este plan | Motivo |
|---|---|---|
| U01, U01b, U02, U03 | igual | — |
| U05 | **U05a** (datos y vistas puras, sin GTK) + **U05b** (GTK: GApplication, hilo D-Bus, barra lateral y Conversación) | Juntas pasaban de ~900 líneas. La parte que se puede probar (BD, JSON1 y la vista de la aprobación) queda en una unidad con pruebas reales; la de GTK solo tiene G3 a mano |
| U06, U07 | igual | — |
| U08 | **U08a** (escritura segura en `dayana-common`: `write_atomic`, `render`, guardar claves y `reload_config` en el proxy) + **U08b** (la página de Ajustes) | La seguridad de los secretos (CC-03.5) se revisa sin GTK y con pruebas en un `TempDir` |
| U09, U04, U10, U11 | igual | — |

**Orden:**
- **Carril GJS** (`.worktrees/F4-isla`, rama `f4-isla`): U01 → U02 → U03.
- **Carril Rust** (`.worktrees/F4-ventana`, rama `f4-ventana`): U01b → U05a → U05b → U06 → U07 → U08a → U08b.
- **Corte:** F3-U07b y F3-U08 fusionadas en `main`, y los dos carriles de F4 también fusionados.
- **En `main`, en serie:** U09 → U04 → U10 → U11.

**Lo hace el orquestador:**
- en el tablero: añadir U01b, U05a/b, U08a/b, U09, U10 y U11, y cambiar las dependencias de U04 (detrás del corte) y de U08 (ya sin `ReloadConfig`);
- hacer que `plan-general.md` (FASE 4) apunte a este archivo.

### 0.2 Decisiones de este plan

1. **Firma de `render` en U08a.**
   - `Config` solo se construye con `Config::parse` (sus campos son privados), así que `render(&Config)` no sirve para guardar lo que se editó.
   - La firma es `config::render(providers: &[ProviderConfig], voice: &VoiceConfig) -> Result<String, RenderError>`.
   - La ida y vuelta por `Config::parse` es la validación: el resultado debe cumplir `parsed.providers() == providers && parsed.voice() == voice`. Si no, no se escribe nada (O-3).
2. **La secuencia de guardar vive en `dayana-common`** (`config::save_config` y `secrets::save_key`), no en la página. Así se prueba en un `TempDir`, y la página solo la llama.
3. **`write_atomic` recibe un gancho `before_rename`.** Así se cumple «antes del `rename` se comprueba el temporal con `Secrets::load`» sin otra función (O-4).
4. **Las vistas puras de la ventana** van en `crates/dayana-ui/src/lib.rs`, con sus pruebas en `crates/dayana-ui/tests/window_view.rs`, que es nuevo. `tests/cli.rs` sigue siendo solo para la CLI. Si `lib.rs` pasa de ~600 líneas, las vistas salen a `src/view.rs`, declarado desde `lib.rs`.
5. **Las consultas de la ventana** se prueban en `crates/dayana-common/tests/window_db.rs`, que es nuevo, con la API pública (`insert_session`, `insert_turn`, `insert_action` e `insert_note`). Así `db.rs` no crece con pruebas.
6. **Las pruebas de cableado D-Bus** de U04, U10 y U11 usan `crate::test_pipe`, que es `#[cfg(test)] pub(crate)`. Por eso van **dentro del crate**, en un archivo nuevo `crates/dayana/src/dbus_f4_tests.rs` declarado con `#[cfg(test)] mod` desde `dbus.rs`.
   - Las funciones puras (`classify`, `allowed`, `approver`, lista negra y la traducción de errores) van en `tests/`.
   - Las de quién llama van en un archivo nuevo, `tests/security_callers.rs`: la regla de F3 §0.4 dice que `tests/security.rs` ya no crece.
7. **El `.desktop` del repositorio es una plantilla.**
   - Lleva `Exec="@DAYANA_UI@"`, entre comillas: la ruta real tiene un espacio (`Proyecto Dayana`), y la especificación de Desktop Entry exige las comillas.
   - El orquestador lo copia en la sesión 2, con la ruta absoluta del `dayana-ui` hermano del demonio. El instalador lo hará en F6.
8. **`fake_daemon` lee stdin en un `std::thread`** y pasa las órdenes por `tokio::sync::mpsc`, así que tokio no gana ninguna feature.
   - Al F4.8 le añade tres cosas pequeñas que necesitan las G3 de U02 y U03 (O-13): `transcript <texto>`, `approval none` y un `Providers` fijo de 3 filas.
9. **Plegado al salir el ratón**, en U02: `ease({delay: 300})` y `remove_all_transitions()` al volver a entrar, **sin ningún temporizador de GLib**. Así se cumple F4.2: «solo dos temporizadores y solo con una aprobación pendiente» (O-6).
10. **La ventana no tiene botón de silencio.** Ninguna página de F4.5 lo pide; el botón de RF-08.2 está en la isla (O-7).
11. **Un `kind` desconocido en `Approval`** se dibuja **sin botones**, en la isla (`kind !== 'normal'`) y en la ventana. Así se falla cerrado.
12. **`pickApp` con la consulta vacía** (o solo con espacios) da 0 coincidencias: si no, «contiene ''» casaría con todas las apps (O-19).
13. **Tope de Notas en la ventana: 500**, como Registro. F4.5 no lo fija (O-9).

### 0.3 Reglas comunes de los encargos

**G1 Rust** (CLAUDE.md §7, puertas aligeradas):
```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace            # una vez por unidad; ×3 al fusionar un worktree y al cerrar la fase
cargo deny check
grep -rn "allow(unsafe_code)" crates   # solo las excepciones de ADR-22 y los set_var de las pruebas
```
- Mientras dura una unidad: `cargo test -p <crate>`. La G1 completa, antes del commit.
- Ninguna unidad toca el crate `dayana-voice`: el banco (`cargo test -p dayana-voice --features bench`) solo corre al cerrar la fase.
- **`cargo tree`:** `dayana-ui` sigue sin `whisper-rs`, `ort`, `reqwest`, `tonic`, `prost` ni `dayana-voice`.

**G1 isla** (cualquier cambio en `extension/`):
```
# Si P-25 = sí (gjs en la VPS):
gjs -m extension/dayana@andresdvst.github.io/tests/model.test.js
# Siempre, también sin gjs. Cada orden debe salir vacía:
grep -rnE '_sync\(|spawn|Subprocess|\beval\(|new Function|markup' extension/dayana@andresdvst.github.io --include='*.js' | grep -v 'markup_escape_text'
grep -rnE '^\s*Main(\.[A-Za-z_]+)+\s*=[^=]' extension/        # sin monkey-patching
grep -nE "gi://|resource://" extension/dayana@andresdvst.github.io/model.js   # model.js es puro
```
- **Plan B de P-25:** la misma prueba `gjs -m`, en el PC, al principio de cada sesión (`command -v gjs` antes). Además, la revisión de `gnome-shell-reviewer`.
- **Sin `gjs`,** la unidad de la isla se cierra con la G1 de `grep` y queda «G1 gjs pendiente del PC» en el tablero.

**Pruebas:**
- **Rust:**
  - sin red, sin pantalla, sin D-Bus real, sin `sudo` y con una BD temporal;
  - los *widgets* GTK no tienen prueba automática: se prueba lo puro;
  - el demonio real con un bus privado (`dbus-run-session`) solo se usa en la G3 a mano.
- **JS:**
  - `tests/model.test.js` no tiene dependencias: un `assert` propio de pocas líneas y `System.exit(1)` si falla;
  - solo importa `model.js` y `gi://GLib`, este último para leer `metadata.json`.

**Texto de fuera** (lo que llega del demonio, de la BD o del modelo):
- En la isla, siempre en `St.Label.text`; si hiciera falta *markup*, `GLib.markup_escape_text`.
- En la ventana, `set_text` o un `TextBuffer`, después de `strip_controls`.
- **Cuidado (O-2):** en libadwaita, `AdwPreferencesRow` (y con ella `ActionRow`, `EntryRow`, `ComboRow` y `ExpanderRow`), `AdwBanner` y `AdwToast` interpretan el título como *markup* por defecto. Toda fila, banner o aviso con texto de fuera lleva `use_markup(false)`. R y SEC lo revisan una por una.

**Ninguna `GAction`** (R-39). En cada G1 de la ventana:
```
grep -rnE 'ActionEntry|add_action|SimpleAction|set_accels_for_action|set_markup' crates/dayana-ui/src   # vacío
```

**Secretos:**
- Ninguna clave en `tracing`, `eprintln!`, `Debug`, `Display` de errores, D-Bus ni el registro.
- SF y SEC lo comprueban con `grep -n 'expose()'` sobre el diff: solo puede salir en `secrets::render`, además de los usos que ya existen.

**Tamaño:**
- Un archivo de producción nuevo de más de ~600 líneas es un MEDIO de R.
- `dbus.rs`, `daemon.rs` y `main.rs` del demonio solo crecen lo imprescindible.

**Atajos:**
- Toda marca `shortcut:` nueva lleva un disparador observable.
- Si su disparador es una unidad de F4, se cierra o se reescribe en esa unidad.
- PT lo comprueba con `grep -n 'shortcut:'` sobre el diff.

**Revisores de la G2:**
- R = `rust-reviewer`, GS = `gnome-shell-reviewer`, SEC = `security-reviewer`, SF = `silent-failure-hunter`, PT = `pr-test-analyzer`, TD = `type-design-analyzer` y DB = `database-reviewer`.
- A DB hay que avisarle de que es **SQLite, no PostgreSQL**.
- Riesgo bajo o medio: R, SF y PT, más SEC si hay disparador.
- Riesgo alto o RF-05: la G2 completa.

**RAM:**
- RSS del demonio en reposo en la VPS tras U04 y tras U10: igual que al cerrar F3 (± 3 MB).
- La isla (≤ +5 MB en gnome-shell) y la ventana se miden en el PC.

### 0.4 Datos que hay que confirmar antes de cada encargo

Ni el `architect` (F4.13) ni el `planner` pudieron comprobarlos. El orquestador los confirma con la documentación o el código fuente de GNOME 48, con `code-explorer` o con una orden de solo lectura, y los pasa en el encargo.

| # | Unidad | Dato | Si no se cumple |
|---|---|---|---|
| C1 | U01 | `Main.layoutManager.addChrome(actor, {affectsInputRegion, trackFullscreen})` en gnome-shell 48 (`js/ui/layout.js`), y si la barra tapa el actor | `addTopChrome` |
| C2 | U01 | `gnome-shell --nested --wayland` en 48, o `--devkit` (R-41). Se mira con `gnome-shell --help` en el PC | Se prueba en la sesión real tras volver a entrar |
| C3 | U01, U05b | El padre real de una app lanzada desde el menú en GNOME 48 (R-37): `ps -o ppid=` en la sesión 1 | Plan B de R-37: aceptar como intermedio un `gio-launch-desktop` cuyo padre sea el shell. Va al `architect` **antes de U09** |
| C4 | U01 | Que `Gio.DBusProxy` con `DO_NOT_AUTO_START` mande las llamadas al nombre único del dueño (`g-name-owner`) | Se anota en R-40; la isla no cambia |
| C5 | U02 | La firma de `Main.ctrlAltTabManager.addGroup` / `removeGroup` en 48 (`js/ui/ctrlAltTab.js`) | Se quita Ctrl+Alt+Tab y queda el foco por Tab: se escala, porque es accesibilidad |
| C6 | U04 (se mira junto con U01) | `Shell.App.request_quit()` y `Shell.AppSystem.get_default().get_running()` en 48 | Va al `architect`: RF-07.9 sin cierre ordenado |
| C7 | U01b | Que `#[zbus::interface]` y el `ObjectServer` compilan con zbus 6.2.1 y las features `["tokio", "proxy"]`, y cómo se emite `PropertiesChanged` | Se añade la feature que haga falta, solo como *dev-dependency* (SEC) |
| C8 | U05a | El SQLite empaquetado trae JSON1 | **Confirmado por el planner:** `schema.sql` ya usa `json_valid` en `CHECK`, y `json_each` es del mismo módulo |
| C9 | U05b | El nombre de la feature `v1_5` de `libadwaita` 0.9 (`NavigationSplitView` es de la 1.4 y `AlertDialog`, de la 1.5) | La que corresponda; nada por encima de la 1.7 de Debian 13 |
| C10 | U08a | Qué error da zbus 6 al llamar a un método que no existe (`fdo::Error::UnknownMethod`) | Se ajusta la traducción de U08b |
| C11 | U09 | Los indicadores con los que gnome-shell se adueña de `org.gnome.Shell`, y si tiene `ALLOW_REPLACEMENT` (R-36). Solo se puede ver en el PC, en la sesión 1, con `busctl --user status org.gnome.Shell` | Va al `architect` antes de U09 |
| C12 | U10 | `zbus::Connection::graceful_shutdown()` en zbus 6 | Cerrar la conexión explícitamente después de responder (R-42) |
| C13 | U10 | Que tras el `exec` no queda ningún descriptor heredado: la BD, el socket del bus y las tuberías nacen con `CLOEXEC`. Lo mira `code-explorer`, y se comprueba en la G3 con `ls /proc/<pid>/fd` | Se marca `CLOEXEC` antes del `exec` (como en `reaper`) |
| C14 | U09, U04, U10, U11 | Tras el corte, `code-explorer` revisa la forma real de `classify`, `check_caller`, `Service::new`, `combined`, `Phase::Deaf` y `crate::test_pipe` | El encargo se ajusta al código fusionado |

---

## 1. Unidades

#### F4-U01 · Isla mínima: la píldora con el estado y «Desconectada» (ADR-27, R-2) — M · riesgo alto
- **Carril GJS.** No usa `cargo`.
- **Objetivo:** los 7 archivos de F4.4 en `extension/dayana@andresdvst.github.io/`, en su forma mínima.
  - **`metadata.json`:**
    - `uuid`, `name` y `description` (en español);
    - `shell-version: ["48"]`;
    - sin `session-modes` ni `settings-schema`.
  - **`extension.js`:**
    - `enable()`: `new Island(this)`;
    - `disable()`: `island.destroy(); island = null`;
    - al importar el módulo no se hace nada.
  - **`daemon.js`:**
    - XML de la interfaz **solo con `State`**;
    - un `Gio.DBusProxy.new_for_bus` asíncrono, con `DO_NOT_AUTO_START` y un `Gio.Cancellable`;
    - sigue `g-properties-changed` y `notify::g-name-owner`;
    - si el proxy llega después de `cancel()`, se descarta;
    - todo error va a `console.warn`.
  - **`model.js`** (puro):
    - `viewFor({state, owner}, now)` → `{label, cssClass}` para `idle` («Dayana», punto verde fijo), `listening`, `thinking`, `approval`, `speaking`, `muted`, `paused_locked` y `deaf` («Micrófono sin audio»);
    - un valor desconocido da gris neutro y `unknown: true` (y la isla deja un `console.warn`);
    - `owner == null` → «Desconectada», sea cual sea `state`.
  - **`island.js`:**
    - un `St.BoxLayout` con `addChrome(actor, {affectsInputRegion: true, trackFullscreen: true})`;
    - centrado bajo la barra del monitor principal (x e y de F4.4);
    - se recoloca con `monitors-changed` y `notify::width`;
    - el texto va siempre en `St.Label.text`;
    - en reposo, ningún temporizador ni animación.
  - **`destroy()`,** en el orden de F4.4: `cancel`, desconectar cada id guardado, `removeChrome`, `destroy` del actor y las referencias a `null`.
  - **`stylesheet.css`:** la píldora negra con las esquinas de abajo redondeadas, ancho máximo y elipsis (R-44).
- **Requisitos:** RF-03.4, RF-06.2 (estado), RNF-03, CC-01 (isla ≤ +5 MB, CPU en reposo sin cambios), R-2 y R-44.
- **Archivos:** `extension/dayana@andresdvst.github.io/{metadata.json, extension.js, daemon.js, island.js, model.js, stylesheet.css, tests/model.test.js}`.
- **NO TOCAR:** `crates/`, `data/` y cualquier cosa fuera del repositorio.
- **Depende de:** el G0. **Antes del encargo:** C1, C2, C4 y C6. C6 se usa en U04, pero conviene mirarlo ya, mientras se lee la misma fuente.
- **Dependencias nuevas:** ninguna (sin npm ni eslint).
- **Pruebas primero** (`tests/model.test.js`; fallan porque `model.js` y `metadata.json` no existen):
  - la tabla estado → `{label, cssClass}` para los 8 valores;
  - `'algo-nuevo'` → neutro y `unknown`;
  - `owner = null` con cualquier estado → «Desconectada»;
  - `metadata.json`:
    - `shell-version` es exactamente `["48"]`;
    - no tiene `session-modes` ni `settings-schema`;
    - `uuid` coincide con el nombre de la carpeta;
  - el código de `model.js` no contiene `gi://` ni `resource://`. La prueba lee el archivo.
- **Aceptación:** la G1 de la isla (§0.3).
- **G2:** GS, SEC, SF y PT.
- **G3:**
  - **VPS:** solo la G1.
  - **PC, sesión 1 (anidada, con `fake_daemon`):**
    - está bajo la barra y centrada;
    - una ventana a pantalla completa la oculta;
    - cambia de color con cada estado del doble;
    - con el doble parado → «Desconectada», y al volver se reconecta sola;
    - `enable` / `disable` ×10 sin errores en `journalctl --user -b | grep -i dayana`;
    - el RSS de gnome-shell anidado con la extensión y sin ella, como dato orientativo (el definitivo se toma en la sesión 2);
    - R-37: `ps -o ppid=` de una app cualquiera abierta desde el menú (C3);
    - R-41 (C2) y R-36 (C11).
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** `PanelMenu.Button`, `PopupMenu`, `bus_watch_name` con reintentos, `prefs.js`, GSettings y otros monitores.

#### F4-U01b · Doble del demonio (`fake_daemon`) — S · riesgo bajo
- **Carril Rust.**
- **Objetivo:** `crates/dayana-ui/examples/fake_daemon.rs`.
  - **Nombre:** se adueña de `BUS_NAME` con `DoNotQueue`. Si el nombre ya tiene dueño, sale con 1 y el mensaje «el nombre ya tiene dueño (¿Dayana en marcha?)»: nunca convive con el demonio real.
  - **Propiedades:**
    - `State` y `Transcript`;
    - `Approval (tsssx)`, con `expires_at = ahora + 120`;
    - `Providers`: 3 filas fijas: «ok», «enfriando (5 min)» y «sin clave».
  - **Métodos:**
    - `SetMuted`, `Cancel`, `Approve` y `Reject`. `Approve` y `Reject` del id actual dan `true` y vacían `Approval`; con otro id, `false`;
    - `CloseAppDone`.
    - Cada llamada se imprime en una línea: `llamada: Approve 7`.
  - **Órdenes por stdin:**
    - `idle`, `listening`, `thinking`, `speaking`, `muted`, `deaf` y `approval normal|sudo|none`;
    - `transcript <texto>`;
    - `closeapp <texto>`, que emite `CloseAppRequested(req, texto)`;
    - `quit`.
    - Una orden desconocida se avisa en stderr y no corta nada.
  - stdin se lee en un `std::thread` y llega al runtime por `tokio::sync::mpsc` (§0.2, punto 8).
- **Requisitos:** F4.8 (pruebas en el PC). Hace posible la G3 de U01–U04 sin detector (P-20).
- **Archivos:** `crates/dayana-ui/examples/fake_daemon.rs`.
- **NO TOCAR:** `crates/dayana-ui/src/` y `crates/dayana/`.
- **Depende de:** el G0. **Antes del encargo:** C7.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero:** ninguna automática: es un doble de prueba que no se distribuye. Clippy lo cubre por `--all-targets`.
- **Aceptación:** la G1 Rust, más:
  ```
  dbus-run-session -- sh -c '(sleep 1; echo thinking; sleep 2; echo quit) | target/debug/examples/fake_daemon & sleep 2; busctl --user get-property io.github.andresdvst.Dayana /io/github/andresdvst/Dayana io.github.andresdvst.Dayana1 State'
  ```
  Tiene que dar `s "thinking"`.
- **G2:** R, SF y PT. **SEC no:** no se distribuye, y con `DoNotQueue` no puede quitarle el nombre al demonio real.
- **G3:**
  - **VPS:** la orden de aceptación.
  - **PC:** se usa en las sesiones 1 y 2.
- **Se descarta:** un doble en Python; plazos de caducidad reales.

#### F4-U02 · Panel desplegado: `Transcript`, proveedor, Silenciar, Detener, abrir la ventana y Ctrl+Alt+Tab — M · riesgo medio
- **Carril GJS.**
- **Objetivo** (F4.4, «Comportamiento»):
  - **Desplegar y plegar:**
    - al pasar el ratón se despliega con `ease` (~300 ms, `EASE_OUT_BACK`);
    - al salir, se pliega con `ease({delay: 300})` (§0.2, punto 9);
    - Escape también pliega.
  - **Pulsar la píldora:**
    - `Shell.AppSystem.get_default().lookup_app('io.github.andresdvst.Dayana.Window.desktop')?.activate()`;
    - si es `null`, el panel dice «Falta instalar la ventana de Dayana».
  - **Panel:**
    - `Transcript` en una etiqueta con elipsis;
    - «Usando <proveedor>», el primero en `ok`. Si no hay ninguno, el primero con su estado tal cual llega («nvidia: enfriando (5 min)»);
    - **Silenciar / Activar escucha** → `SetMuted(!muted)`, con `muted = (State === 'muted')`;
    - **Detener**, solo en `thinking` y `speaking` → `Cancel`.
  - **Llamadas:**
    - todas asíncronas, con un plazo de 5000 ms y el `Cancellable`;
    - `AccessDenied` → «No autorizado»; el resto, «Dayana no respondió», y siempre un `console.warn`.
  - **XML:** gana `Transcript`, `Providers`, `SetMuted` y `Cancel`.
  - **Ctrl+Alt+Tab:** `addGroup(actor, 'Dayana', 'audio-input-microphone-symbolic')` en el constructor y `removeGroup` en `destroy()`.
  - **Accesibilidad:** cada botón lleva `can_focus` y `accessible_name`, y el estado se dice siempre con texto.
  - **Animaciones:**
    - las ondas de `listening` / `speaking` y el brillo de `thinking` son transiciones de Clutter que se quitan al cambiar de estado;
    - en `idle`, `muted`, `deaf` y «Desconectada» no hay ninguna.
- **Requisitos:** RF-06.2 (estado, lo que entendió, silenciar), RF-06.3, RF-06.4, RF-08.2, RNF-03 y CC-01 (CPU en reposo).
- **Archivos:** `extension/…/{daemon.js, island.js, model.js, stylesheet.css, tests/model.test.js}`.
- **NO TOCAR:** `crates/` y `metadata.json`, salvo que GS lo pida.
- **Depende de:** U01. **Antes del encargo:** C5.
- **Pruebas primero** (fallan porque las funciones no existen):
  - `buttonsFor(view)`:
    - Detener solo en `thinking` / `speaking`;
    - «Silenciar» o «Activar escucha» según `muted`;
    - ningún botón con «Desconectada»;
  - `providerText(rows)`: el primero en `ok`; sin ninguno en `ok`, el primero con su estado; vacío → «Sin proveedores»;
  - `errorText(nombreDBus)`: `org.freedesktop.DBus.Error.AccessDenied` → «No autorizado»; otro → «Dayana no respondió»;
  - `animates(state)` es `false` para `idle`, `muted`, `deaf`, `paused_locked`, un valor desconocido y «Desconectada».
- **Aceptación:** la G1 de la isla.
- **G2:** GS, SEC (disparador: D-Bus), SF y PT. *El diseño no ponía SEC; se añade por la regla de CLAUDE.md §7.*
- **G3:**
  - **VPS:** la G1.
  - **PC (sesión 1, si da tiempo, o sesión 2):**
    - con el doble: todos los estados; `transcript`; Silenciar → `llamada: SetMuted true`; Detener → `llamada: Cancel`; Ctrl+Alt+Tab llega a la isla;
    - sin `.desktop`, el aviso;
    - con el demonio real y un bus privado: `--send` → `thinking`.
- **`shortcut:` previstos:** ninguno.
- **Nota:** el pitido de F3 (`voice/tts.rs:515`) tenía como disparador F4-U02, pero se quita en **U11**, porque toca el demonio (O-8).
- **Se descarta:** ondas con el nivel real del audio; Meet y avisos (F5).

#### F4-U03 · Tarjeta de aprobación en la isla (RF-05.4, RF-05.5, R-33, R-38) — M · riesgo alto
- **Carril GJS.**
- **Objetivo** (F4.4, «Tarjeta de aprobación», y F4.7, las 4 capas):
  - **XML:** gana `Approval (tsssx)`, `Approve(t)` y `Reject(t)`.
  - **`model.js`, `approvalView(approval, now, seenAt)`:**
    - id 0 → ninguna;
    - **`normal`:**
      - el título y hasta 6 líneas del `detail`, con elipsis;
      - la fracción de la barra, desde `expires_at`, entre 0 y 1;
      - la pista «o di sí / no»;
    - **`sudo`, o un `kind` desconocido:** candado, el comando en una línea y «Te abrí una ventana para que lo revises», **sin botones**. *(Texto del código al cerrar F4; el plan decía «Abrí…».)*
  - **`canAnswer(view, now)`**, la capa 2. Exige a la vez:
    - `kind === 'normal'`;
    - `Number.isSafeInteger(id) && id > 0`;
    - `now - seenAt >= 1000`;
    - `now < expires_at * 1000`.
  - **`seenAt`** se reinicia cada vez que cambia el id (R-38).
  - **`island.js`:**
    - una aprobación nueva → se despliega **sin `grab_key_focus`** y no se pliega mientras siga pendiente;
    - **Rechazar** va primero en el orden de foco y con el estilo por defecto;
    - **Aprobar** está desactivado hasta un `timeout_add(1000)` de un solo disparo, y antes de llamar comprueba `canAnswer`;
    - la barra se mueve con un `timeout_add_seconds(1)`;
    - **los dos temporizadores se quitan** al volver al id 0, al cambiar de id y en `destroy()`;
    - «ver en la ventana» → `activate()`, como en U02.
- **Requisitos:** RF-05.4 (un clic), RF-05.5 (sin botones en `sudo`), RF-06.2 (aprobaciones rápidas), R-33 y R-38.
- **Archivos:** `extension/…/{daemon.js, island.js, model.js, stylesheet.css, tests/model.test.js}`.
- **NO TOCAR:** `crates/`.
- **Depende de:** U02.
- **Pruebas primero** (CC-03.3; fallan porque `approvalView` y `canAnswer` no existen):
  - **`sudo`:** `canAnswer = false` en 0 s, 1 s, 10 s y 119 s, y su vista no tiene botones;
  - **un `kind` desconocido** (`''` o `'Normal'`) → sin botones y sin `canAnswer`;
  - **ids:** 0, −1, `NaN`, `2**53` y `1.5` → `false`;
  - **`normal`:** en 999 ms → `false`; en 1000 ms → `true`;
  - **id nuevo:** reinicia `seenAt`, así que un clic a 1,2 s del id anterior pero a 0,3 s del nuevo da `false`;
  - **caducada** → `false`;
  - **el detalle:** de 10 líneas se queda en 6 con elipsis; la fracción, recortada entre 0 y 1.
- **Aceptación:** la G1 de la isla, y `grep -n "approve\|reject" extension/…/island.js`: toda llamada pasa por `canAnswer`. Lo revisa GS.
- **G2:** completa: GS, SEC, SF y PT.
- **G3:**
  - **VPS:** la G1.
  - **PC (sesión 2, o una sesión 1b opcional tras U03):**
    - con el doble y `approval sudo`, tras pulsarlo todo y con el teclado, **el registro del doble no muestra ni `Approve` ni `Reject`**;
    - con `approval normal`: Aprobar desactivado durante 1 s; Enter sobre Rechazar → `llamada: Reject <id>`;
    - **la tarjeta no roba el foco:** se teclea en otra app mientras aparece, y el texto sigue llegando a esa app;
    - **demonio real:** `--send "borra ~/prueba-dayana.txt"` → se aprueba en la isla → va a la papelera, con `approved_by = 'island'` en `actions`.
- **`shortcut:` previstos:** ninguno.
- **Se descarta:** un icono por categoría (F4.13).

#### F4-U05a · Datos de la ventana sin GTK: `open_existing`, la conversación y las vistas puras — M · riesgo medio
- **Carril Rust.**
- **Objetivo:**
  - **`Db::open_existing(path)`,** en `dayana-common/src/db.rs`:
    - solo rutas absolutas;
    - **no crea nada:** sin `create_new` ni `SQLITE_OPEN_CREATE`;
    - la comprobación de «archivo normal, sin enlace y en 600» sale de `prepare_file` a una función privada que comparten las dos;
    - `DEFENSIVE`, `busy_timeout` de 2 s y `foreign_keys`, con la misma función de ajustes que `open`, sin duplicarla;
    - `user_version` distinto de `SCHEMA_VERSION` (también 0) → `UnknownVersion`, sin tocar el archivo.
  - **Consultas** (JSON1 sobre `{"type", "data"}`, hora con `datetime(created_at, 'localtime')`):
    - `latest_session() -> Option<i64>`: `MAX(id)` con `channel IN ('text', 'voice')` (D-16);
    - `conversation_turns(session_id) -> Vec<ShownTurn { role, at_local, text, tools }>`:
      - solo `user` / `assistant`;
      - `text` son las partes `text` unidas con `\n`, en orden;
      - `tools` son los `$.data.name` de las partes `tool_call`, en orden.
    - U06 las reutiliza.
  - **`crates/dayana/tests/history.rs`:** la prueba cruzada R-43. Es lo único que se toca de `crates/dayana/`.
  - **En `crates/dayana-ui/src/lib.rs`:**
    - **`Command::Window`:** `parse_args` con el argv vacío. `usage()` lo menciona;
    - **`sendable(text) -> Option<&str>`:** recorta y rechaza el texto vacío. Se reescribe el `shortcut:` de `Command`: la regla queda en `parse_args` y en `sendable`;
    - **`state_view(&str) -> StateView { label, class }`:** la misma tabla de 8 valores que `model.js`, más el valor desconocido;
    - **`approval_card(&ApprovalWire) -> Card`:**
      - id 0 → ninguna;
      - `normal` → con botones;
      - `sudo` o un `kind` desconocido → «Revisa la ventana de administrador», sin botones;
    - **`diff_lines(detail) -> Vec<(LineKind, String)>`:** `Added`, `Removed` o `Context` según el prefijo `+` / `-`. El prefijo se conserva y el texto pasa por `strip_controls`;
    - **`approve_enabled(active, since_shown) -> bool`:** `active && run_enabled(since_shown)`, con el `RUN_DELAY` de 1,5 s que ya existe. **Pendiente de O-1**, que añadiría «y 1,5 s desde la última activación», reutilizando `decision_for`.
- **Requisitos:** RF-06.1 (conversación), RF-08.4, D-16, R-43 y RF-05.4 (la vista de la tarjeta).
- **Archivos:**
  - `crates/dayana-common/src/db.rs`;
  - `crates/dayana-common/tests/window_db.rs` (nuevo);
  - `crates/dayana/tests/history.rs` (solo la prueba nueva);
  - `crates/dayana-ui/src/lib.rs`;
  - `crates/dayana-ui/tests/{cli.rs, window_view.rs (nuevo)}`.
- **NO TOCAR:** `crates/dayana/src/`, `schema.sql` y `crates/dayana-ui/src/main.rs`.
- **Depende de:** el G0. **Antes del encargo:** C8 (confirmado).
- **Dependencias nuevas:** ninguna (sin `serde_json` en la UI).
- **Pruebas primero** (fallan porque las funciones no existen, y porque hoy `parse_args(&[])` da `Usage`):
  - **`open_existing`:**
    - si el archivo falta → `Io(NotFound)`, y **el archivo sigue sin existir**;
    - modo 644, un enlace simbólico o una carpeta → `InsecureFile`;
    - una BD vacía hecha a mano (`user_version` 0) → `UnknownVersion(0)`, y sigue sin tablas;
    - `user_version` 2 → `UnknownVersion(2)`;
    - después de `Db::open` → `Ok`;
    - una ruta relativa → `RelativePath`;
    - lee mientras otra conexión tiene una transacción `IMMEDIATE` abierta (WAL).
  - **`latest_session` y `conversation_turns`:**
    - sin sesiones → `None`;
    - entre una de texto y una de voz, gana el id mayor;
    - una `compaction` o una `meet_summary` más nuevas se ignoran;
    - los turnos `tool` no salen;
    - dos partes `text` se unen con `\n`;
    - los nombres de las herramientas, en orden;
    - la hora sale en local.
  - **Prueba cruzada** (`tests/history.rs`): turnos guardados con `Session::push` (texto; asistente con texto y `tool_call`; `tool`; una imagen, que se guarda como «[imagen]») se leen con `open_existing` y `conversation_turns`, y dan el mismo texto y los mismos nombres.
  - **`window_view.rs`:**
    - la tabla de `state_view`;
    - `approval_card` con 0, `normal`, `sudo` y un `kind` desconocido;
    - `diff_lines` con los tres prefijos y con caracteres de control;
    - `approve_enabled`: inactiva → nunca; activa en 1,49 s → no; en 1,5 s → sí;
    - `sendable`.
  - **`cli.rs`:** `&[]` → `Command::Window`. El caso sale de `bad_usage_is_rejected`, y el resto sigue dando `Usage`.
- **Aceptación:** `cargo test -p dayana-common --test window_db`, `cargo test -p dayana --test history`, `cargo test -p dayana-ui` y la G1 Rust.
- **G2:** R, SEC (disparador: comprobación de archivos), SF, PT, DB y TD (tipos públicos nuevos).
- **G3:**
  - **VPS:** una prueba `#[ignore]` con `DAYANA_TEST_DB` sobre una **copia** de la BD real de la VPS en un `TempDir` (en 600): `conversation_turns(latest_session())` da la última conversación de `--send`.
  - **PC:** nada.
- **`shortcut:` previstos:** ninguno. El de `db.rs:289` sigue igual, porque la ventana no crea la BD.
- **Se descarta:** `Part` o `SessionId` en `dayana-common`; una propiedad o señal nueva para la conversación.

#### F4-U05b · Ventana GTK: GApplication, hilo D-Bus, barra lateral, Conversación y `.desktop` (ADR-29, R-37, R-39) — M/L · riesgo alto (aprueba)
- **Carril Rust.**
- **Objetivo** (F4.5):
  - **`Command::Window` → `window::run()`.** Es la única `adw::Application`:
    - `application_id` = `io.github.andresdvst.Dayana.Window`;
    - una sola instancia: `connect_activate` presenta la que ya existe o la construye;
    - `run_with_args::<&str>(&[])`;
    - sin `hold()`;
    - **ninguna `GAction`** (R-39).
  - **Hilo D-Bus:** como `sudo_window.rs`.
    - `std::thread` + tokio `current_thread`, con `tokio::sync::mpsc` en las dos direcciones y `glib::spawn_future_local` en GTK;
    - `verified_owner()` y un proxy hacia el **nombre único**;
    - cada `SendText` va en su propia tarea, así que no frena `Approve` ni `Cancel` (R-15);
    - con `NameOwnerChanged` de `BUS_NAME` → otra vez `verified_owner()` y un proxy nuevo;
    - si el demonio no está o no se verifica → `AdwBanner` «Dayana no está activa», con `use_markup(false)`.
  - **Ventana:**
    - `AdwNavigationSplitView` con las **5 entradas**: Conversación; Historial, Registro, Notas y Ajustes como `AdwStatusPage` «En construcción»;
    - una minipíldora con `state_view`.
  - **Conversación:**
    - **se relee** (`conversation_turns(latest_session())`) al volver `SendText` y cada vez que `State` pasa de otro valor a `idle`;
    - **entrada + Enviar:** `sendable` y después `SendText`, con `new_session = true` justo después de pulsar **Nueva conversación**;
    - **Detener** → `Cancel`;
    - **tarjeta de aprobación** con `approval_card`:
      - el `detail` entero en un `TextView` no editable, con etiquetas `+` / `−`;
      - **Rechazar** como *widget* por defecto;
      - **Aprobar** según `approve_enabled`, que se vuelve a mirar con un temporizador de 1,5 s de un solo disparo y con `notify::is-active`;
      - «Caduca en m:ss» (`expiry_text`), con un temporizador de 1 s solo mientras haya una pendiente;
      - un `sudo` muestra solo el texto.
    - Si `Approve` / `Reject` dan `false` → `outcome_text`.
  - **`data/io.github.andresdvst.Dayana.Window.desktop`,** la plantilla (§0.2, punto 7):
    - `Type=Application`, `Name=Dayana`, `Comment`, `Exec="@DAYANA_UI@"`, `Icon=audio-input-microphone-symbolic`, `Terminal=false` y `Categories=Utility;`;
    - **sin `DBusActivatable`**.
- **Requisitos:** RF-06.1, RF-06.3, RF-08.4, RF-05.4 (un clic en la ventana), RNF-04, CC-01 (muere al cerrarse), R-15, R-37 y R-39.
- **Archivos:**
  - `crates/dayana-ui/Cargo.toml` (`adw`, feature `v1_5`, C9);
  - `crates/dayana-ui/src/main.rs` (la rama `Command::Window` y `mod window;`);
  - `crates/dayana-ui/src/window/{mod.rs, conversation.rs}`;
  - `data/io.github.andresdvst.Dayana.Window.desktop`.
- **NO TOCAR:** `crates/dayana/`, `sudo_window.rs` (solo se reutiliza `super::{verified_owner, respond, warn}`) y `extension/`.
- **Depende de:** U05a. **Antes del encargo:** C3 (de la sesión 1) y C9.
- **Dependencias nuevas:** ninguna; solo la feature `v1_5` (SEC).
- **Pruebas primero:** las puras de U05a. Si aparece otra función pura (por ejemplo, «¿pasó `State` a `idle`?»), lleva su prueba en `window_view.rs`. Los *widgets* no tienen prueba automática.
- **Aceptación:**
  - la G1 Rust;
  - la `grep` de las `GAction` de §0.3, vacía;
  - `desktop-file-validate data/…Window.desktop`, si está instalado; si no, en el PC.
- **G2:** completa: R, SEC, SF, PT y TD (si hay tipos públicos).
- **G3:**
  - **VPS:** compila, pasa las pruebas y la `grep`. Sin pantalla no se abre.
  - **PC (sesión 2):**
    - una conversación de texto;
    - **aprobar desde la ventana:** Rechazar por defecto; Aprobar solo con la ventana activa y a los 1,5 s;
    - cerrar → `pgrep -f 'dayana-ui$'` vacío en menos de 2 s;
    - un segundo lanzamiento trae al frente la primera ventana;
    - **R-39:** `gdbus call --session --dest io.github.andresdvst.Dayana.Window --object-path /io/github/andresdvst/Dayana/Window --method org.gtk.Actions.List` → `([],)`;
    - parar el demonio → aparece el banner; arrancarlo → se reconecta sola;
    - **R-37:** `ps -o ppid= -p $(pgrep -f 'dayana-ui$')` da el PID de gnome-shell.
- **`shortcut:` previstos:** `// shortcut:` las consultas van en el hilo de GTK, y una escritura de notas puede congelar la ventana hasta 2 s si el demonio está escribiendo; pasarlas a otro hilo si en la sesión 2 se nota que la ventana se para (F4.5).
- **Se descarta:** el botón de silencio en la ventana (O-7); `Message` para la voz; un `.desktop` con `DBusActivatable`.

#### F4-U06 · Historial y Registro — S/M · riesgo bajo
- **Carril Rust.**
- **Objetivo:**
  - **`db.rs`:**
    - **`history_sessions() -> Vec<SessionRow { id, started_local, channel, compacted_from, preview }>`:**
      - `channel != 'compaction'` y `EXISTS` turnos;
      - `ORDER BY id DESC LIMIT 200`;
      - `preview` es la primera línea del primer turno `user`, con JSON1;
    - **`recent_actions(only_critical) -> Vec<ActionRow { ts_local, tool, summary, risk, approval, approved_by, outcome, exit_code }>`:**
      - `ORDER BY id DESC LIMIT 500`;
      - el filtro es `approval != 'no_requerida'`.
  - **`window/history.rs`:**
    - una lista de `ActionRow` con `use_markup(false)`;
    - al elegir una sesión, sus turnos en modo lectura, con el mismo *widget* de turno que Conversación (una función común en `window/mod.rs`);
    - «continúa de…» cuando hay `compacted_from`.
  - **`window/actions.rs`:**
    - filas con la hora, la herramienta, el resumen, el riesgo, la aprobación y quién la dio, y el resultado;
    - el interruptor «solo críticas».
  - Las dos páginas se releen al mostrarse y cuando `State` vuelve a `idle`.
- **Requisitos:** RF-06.1 (historial y registro) y RF-08.3.
- **Archivos:** `crates/dayana-common/src/db.rs`, `crates/dayana-common/tests/window_db.rs` y `crates/dayana-ui/src/window/{history.rs, actions.rs, mod.rs (cambiar 2 rellenos)}`.
- **NO TOCAR:** `crates/dayana/` y `schema.sql`.
- **Depende de:** U05b.
- **Pruebas primero** (fallan porque las consultas no existen):
  - 201 sesiones → 200, de la más nueva a la más vieja;
  - `compaction` y las sesiones sin turnos no salen;
  - `compacted_from` sí sale;
  - `preview` con varias partes;
  - 501 acciones → 500;
  - el filtro «solo críticas» con las 5 aprobaciones;
  - la hora sale en local.
- **Aceptación:** `cargo test -p dayana-common --test window_db` y la G1 Rust.
- **G2:** R, SF, PT y DB.
- **G3:**
  - **VPS:** la prueba `#[ignore]` de U05a, ampliada a las dos consultas.
  - **PC (sesión 2):** las páginas con datos reales; el filtro; un `sudo` aprobado sale con `approved_by = sudo_window`.
- **`shortcut:` previstos:** el de U05b cubre estas consultas; no se añade otro.
- **Se descarta:** paginar; borrar el historial o el registro; chips con el comando (eso está en Registro).

#### F4-U07 · Notas — S/M · riesgo medio
- **Carril Rust.**
- **Objetivo:**
  - **`db.rs`:**
    - **`window_notes()`:** con tope de 500 (§0.2, punto 13), de la más nueva a la más vieja;
    - **`update_note(id, title, body, remind_local, about_user, updated_at) -> Result<bool>`:**
      - en una transacción `IMMEDIATE`;
      - si cambia `remind_at` → `reminded = 0`;
      - `created_at` y `source` no cambian;
      - `false` si la nota ya no existe;
    - **`delete_note(id) -> Result<bool>`,** en `IMMEDIATE`.
    - Las notas nuevas usan el `insert_note` que ya existe, con `source = Window` y `created_at = local_now()`.
  - **`window/notes.rs`:**
    - lista y editor: título, cuerpo, la casilla «sobre ti» (CC-07.5) y el aviso como `AAAA-MM-DD HH:MM`;
    - `InvalidReminder` → el mensaje del error;
    - borrar → `AdwAlertDialog`, con Cancelar como opción por defecto;
    - **si falla una escritura** (por ejemplo, `SQLITE_BUSY` tras 2 s), **el formulario conserva lo tecleado** y dice «Dayana está guardando; inténtalo de nuevo».
- **Requisitos:** RF-06.1 (notas), RF-07.12 y CC-07.5.
- **Archivos:** `crates/dayana-common/src/db.rs`, `crates/dayana-common/tests/window_db.rs` y `crates/dayana-ui/src/window/{notes.rs, mod.rs}`.
- **NO TOCAR:** `crates/dayana/` y `schema.sql`.
- **Depende de:** U06 (`db.rs`).
- **Pruebas primero:**
  - `update_note` cambia los campos y `updated_at`, pero no `created_at` ni `source`;
  - con `reminded = 1`, cambiar el aviso → 0, y no cambiarlo → sigue en 1;
  - una nota que no existe → `false`, sin errores;
  - un aviso inválido → error, y la nota queda intacta;
  - borrar;
  - el tope de 500;
  - **con dos conexiones:** A tiene un `IMMEDIATE` y lo suelta a los 0,5 s → `update_note` de B termina bien; si A lo tiene más de 2 s → B da `Busy` y la nota queda intacta. Es un hilo de prueba; sin D-Bus.
- **Aceptación:** `cargo test -p dayana-common --test window_db` y la G1 Rust.
- **G2:** R, SF, PT y DB.
- **G3:**
  - **VPS:** las pruebas.
  - **PC (sesión 2):** se edita una nota mientras Dayana crea otra (`--send "anota comprar pan"`) y se conservan las dos; con «sobre ti» marcada, sale en el *prompt* del turno siguiente.
- **Se descarta:** buscar en la ventana (la búsqueda es del modelo); FTS.

#### F4-U08a · Escritura segura de `config.toml` y `secrets.toml`, y `reload_config` en el proxy (ADR-30, CC-03.5) — M · riesgo alto
- **Carril Rust.**
- **Objetivo:**
  - **`dayana-common/src/fsutil.rs`** (nuevo, solo con la biblioteca estándar): `write_atomic(path, bytes, mode, before_rename: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()>`.
    - Con `symlink_metadata`: si el destino existe y no es un archivo normal → error.
    - El temporal es `.<nombre>.<pid>.tmp`, en la misma carpeta, con `create_new` y `mode`.
    - Después: `write_all`, `sync_all`, `before_rename(temporal)`, `rename` y `sync_all` de la carpeta.
    - Si algo falla, se borra el temporal y el original queda intacto.
  - **`config.rs`:**
    - `SttChoice::name()`;
    - **`render(providers, voice) -> Result<String, RenderError>`:**
      - las cadenas van como literales TOML `'…'`;
      - un `'`, un salto de línea o un carácter de control en `model`, `project` o `location` → `RenderError::Unsupported { index, field }`, sin el valor;
      - escribe `images`, y `[voice]` con `stt`, `whisper_model` y `piper_voice` (con sus *getters*);
    - **`save_config(path, providers, voice)`:**
      - `render` → `Config::parse` → igual (si no, error y no se escribe nada);
      - si existía, `write_atomic(config.toml.bak, bytes anteriores, 0o600, …)` (D-19);
      - después, `write_atomic(path, texto, 0o600, |_| Ok(()))`.
  - **`secrets.rs`:**
    - `pub fn is_valid_key(&str) -> bool`, la regla de `is_key_char`, no vacía;
    - `Secrets::set(kind, ApiKey)`;
    - `render(&self) -> String`, en el orden de `ProviderKind::ALL`, con `nombre = "valor"`;
    - **`save_key(path, kind, key: &str)`:**
      - valida la clave;
      - carga **todo** el archivo. Si no existe, empieza vacío; **si es inválido o tiene permisos inseguros, da error y no lo escribe**;
      - cambia solo esa entrada;
      - `write_atomic(path, render, 0o600, |tmp| Secrets::load(tmp).map(drop)…)`.
    - Ningún error lleva la clave.
  - **`dbus_api.rs`:** `fn reload_config(&self) -> zbus::Result<()>`, documentado como «solo la ventana, sin argumentos», más su prueba de contrato de compilación.
  - **`lib.rs`:** `pub mod fsutil;`.
- **Requisitos:** RF-01.4, RNF-05, RF-02.1 (`[voice].stt`), CC-03.5, D-19 y ADR-30.
- **Archivos:** `crates/dayana-common/src/{fsutil.rs, lib.rs, config.rs, secrets.rs, dbus_api.rs}` y `crates/dayana-common/tests/settings_write.rs` (nuevo).
- **NO TOCAR:** `crates/dayana/` (el demonio no cambia hasta U10) y `crates/dayana-ui/`.
- **Depende de:** el G0. Va en el carril después de U07 por la CPU, no por los archivos. **Antes del encargo:** C10.
- **Dependencias nuevas:** ninguna (sin `toml/display` ni `toml_edit`).
- **Pruebas primero** (CC-03.3; fallan porque no existe nada de esto):
  - **`write_atomic`:**
    - un archivo nuevo queda en 600;
    - al reemplazar, el contenido es el nuevo;
    - un destino que es un enlace simbólico → error, y **lo que apunta el enlace queda intacto**;
    - un destino que es una carpeta → error;
    - una carpeta sin escritura (`chmod 500` en un `TempDir`) → error, el original intacto y sin temporal;
    - `before_rename` con error → sin `rename`, el original intacto y sin temporal.
  - **Ida y vuelta, en tabla:**
    - 1, 2 y 3 proveedores;
    - Vertex con `project` y `location`;
    - `images` a `true` y a `false`;
    - los 4 `stt`;
    - un `whisper_model` y un `piper_voice` que no son los de por defecto se conservan;
    - `'`, `\n` y `\u{7}` en `model` → error sin el valor.
  - **`save_config`:**
    - 0 o 4 proveedores, o un modelo vacío → error, sin escribir y sin `.bak`;
    - válido → el `.bak` es igual a los bytes anteriores y lo nuevo se lee igual;
    - sin archivo anterior → no hay `.bak`.
  - **`save_key`:**
    - conserva la entrada `groq` aunque Groq no esté en `providers` (la usa el Whisper);
    - una clave con espacio, `"` o `ñ` → error sin el valor;
    - un `secrets.toml` en 644 o inválido → error, y el archivo queda igual byte a byte;
    - si no existe → se crea en 600;
    - el resultado está siempre en 600;
    - **ningún error ni `Debug`** (todas las variantes) contiene la clave.
  - `reload_config` existe en el proxy.
- **Aceptación:**
  - `cargo test -p dayana-common`;
  - la G1 Rust;
  - `grep -n 'expose()' crates/dayana-common/src` solo da `secrets::render`, además de lo que ya existía.
- **G2:** completa: R, SEC, SF, PT y TD.
- **G3:**
  - **VPS:** las pruebas. `stat -c %a` lo cubren las propias pruebas.
  - **PC:** en U08b.
- **`shortcut:` previstos:** `// shortcut: si el proceso muere entre crear el temporal y el rename, queda .<nombre>.<pid>.tmp en ~/.config/dayana; borrarlo al guardar si aparece alguno.` Sigue la misma idea que `tools/fs.rs:1043`.
- **Se descarta:** conservar los comentarios (D-19); borrar una clave; *zeroize*; un `.bak` de `secrets.toml`.

#### F4-U08b · Página de Ajustes — M · riesgo alto
- **Carril Rust.**
- **Objetivo** (F4.6):
  - **Proveedores, de 1 a 3 filas:**
    - el tipo (`AdwComboRow` con los 7), el modelo (`EntryRow`) y «acepta imágenes» (`SwitchRow`);
    - `project` / `location`, solo para Vertex;
    - **la clave en un `AdwPasswordEntryRow` que nunca se rellena.** El subtítulo dice «configurada ✓» o «sin clave»: se carga `Secrets`, se mira con `get(kind).is_some()` y se suelta;
    - subir, bajar y quitar (`can_remove(n) = n > 1`); «Añadir» mientras `n < 3`.
  - **Estado en vivo:** `provider_status(index, kind, model, &providers)` da el texto de `Providers` de la misma posición, solo si el tipo y el modelo coinciden.
  - **`[voice].stt`:**
    - `AdwComboRow` con 4 opciones;
    - `stt_warning(choice, has_key)`: con un remoto, «el audio de la frase sale del PC»; si falta su clave, «falta la clave de <proveedor>». Las claves son `groq`→Groq, `openrouter`→OpenRouter y `nvidia`→Nvidia.
  - **Guardar:**
    1. `is_valid_key` de cada clave tecleada; si una falla, no se guarda nada.
    2. `save_config`.
    3. `save_key` de cada clave tecleada; si una falla, se dice cuál y que la configuración sí se guardó.
    4. Se vacían los campos de las claves.
    5. `ReloadConfig`, por el hilo D-Bus. `reload_outcome(Result) -> String`:
       - `UnknownMethod`, `ServiceUnknown` o `NameHasNoOwner` → «Guardado; se aplicará al arrancar Dayana»;
       - `LimitsExceeded` → «Guardado. Dayana está ocupada», más el botón **Aplicar**;
       - `Failed(m)` → `strip_controls(m)`; *(versión construida: texto fijo, sin el texto del demonio, y «Guardado, pero Dayana no pudo aplicarlo ahora; se aplicará al arrancar.»)*;
       - `AccessDenied` → «Guardado. Para aplicarlo, abre la ventana desde la isla»;
       - `Ok` → «Aplicado. La conversación en curso se reinició». *(Versión construida: «Reiniciando Dayana…». Su comentario en el código dice que `Ok` solo significa que el reinicio quedó pedido, así que «Aplicado» afirmaba más de lo que se sabe.)*
       - *(Añadidos en la G2: `InvalidArgs` → «Guardado, pero config.toml o secrets.toml no son válidos: revísalos; no se aplicará hasta corregirlos»; `UNVERIFIED_CALLER` → «Guardado. Dayana no pudo comprobar la ventana; inténtalo otra vez». Código: `crates/dayana-ui/src/view/settings.rs`.)*
- **Requisitos:** RF-01.4, RF-02.1, RF-06.1 (ajustes), RNF-05, CC-03.5 y la petición de aviso de F3-U07b.
- **Archivos:** `crates/dayana-ui/src/window/{settings.rs, mod.rs}`, `crates/dayana-ui/src/lib.rs` y `crates/dayana-ui/tests/window_view.rs`.
- **NO TOCAR:** `crates/dayana/` y `crates/dayana-common/`, salvo un arreglo que pida la G2.
- **Depende de:** U05b y U08a.
- **Pruebas primero:**
  - `provider_status`: misma posición y mismo tipo y modelo → el texto; otro tipo, otro modelo o más filas que `Providers` → `None`;
  - `stt_warning`, en tabla de 4 × 2;
  - `reload_outcome` con los 6 casos;
  - `can_add` y `can_remove`;
  - `move_up(i)` y `move_down(i)` en los bordes (0 y n−1 no cambian nada);
  - **ningún texto de `reload_outcome` contiene una clave** que se pase a propósito en el `Failed`.
- **Aceptación:** `cargo test -p dayana-ui`, la G1 Rust y la `grep` de las `GAction`.
- **G2:** completa: R, SEC, SF y PT.
- **G3:**
  - **VPS:** las pruebas.
  - **PC (sesión 2, sobre el `~/.config/dayana` real, con aprobación; hay copia del 2026-11-13 y Ajustes deja `.bak`):**
    - `stat -c %a ~/.config/dayana/secrets.toml` → `600`;
    - existe `config.toml.bak`;
    - la clave no aparece: `journalctl --user -b | grep -c '<prefijo de 4 caracteres>'` → 0, con un prefijo que el orquestador pasa sin escribir la clave;
    - una clave mala se arregla desde Ajustes. Antes de U10 hay que reiniciar a mano; tras U10, se aplica sola.
- **`shortcut:` previstos:** ninguno nuevo.
- **Se descarta:** arrastrar para ordenar; el modelo de Whisper, la voz de Piper y la sensibilidad en Ajustes; Meet, Avisos y Calendar (F5).
- **G2 (2026-11-14), MEDIO aceptados por escrito:**
  - **Un `config.toml` ilegible se sustituye al guardar, sin `.bak`.** La página lo avisa antes de que se pueda guardar, y `save_config` solo hace `.bak` de un archivo que se puede leer. Si el archivo no se puede leer, Dayana tampoco arranca con él, así que no se pierde una configuración que funcionaba.
  - **La clave tecleada vive en un `String` sin *zeroize*.** Ya está descartado en U08a. El búfer del campo de GTK también la guarda en claro, y la copia se suelta al acabar `save`.
  - **Para U10 (lo pide SEC):** el método `ReloadConfig` del demonio solo lo acepta `Window` (`verify_caller`), con una prueba de que `Cli`, `Island` y `Terminal` reciben `AccessDenied`. Sus errores `Failed` no llevan valores de la configuración ni de los secretos.

---

> **Corte.** F3-U07b y F3-U08 fusionadas en `main` (`dbus.rs`, `daemon.rs`, `main.rs`, `voice/*` y `test_pipe.rs`). Los carriles `f4-isla` y `f4-ventana` también fusionados, con la G1 ×3 en `main`. F3-U04, el detector, puede seguir abierta. Antes de U09, `code-explorer` revisa C14.

---

#### F4-U09 · Quién llama, en positivo; `Terminal`; `gnome-shell` en la lista negra; `--send` sin aprobar (ADR-28, R-22, R-36, P-26) — M · riesgo alto
- **En `main`.**
- **Ajustes tras C14 (`code-explorer`, 2026-11-14):**
  - **Un falso dueño de `org.gnome.Shell` no puede convertir a su hijo en `Window`:** el ancla solo vale si `/proc/<pid>/exe` del dueño es `/usr/bin/gnome-shell`, comprobado por inodo (`same_file`). La lectura del dueño va en una función con lo externo inyectado, para que tenga prueba unitaria (`test_caller` se la salta).
  - **`gnome-session-quit` sigue en `POWER`** (`Confirm(Power)`, ya pide aprobación): solo `gnome-shell` y `mutter` pasan a `UnverifiedCommand`. La prueba del plan «`gnome-session-quit` → `UnverifiedCommand`» se corrige.
  - `outcome_text` no se borra: lo usa `sudo_window.rs`. El texto «No autorizado…» de la ventana va en `answer_text` (`lib.rs`) y en `window/dbus.rs`, no en `conversation.rs`.
  - Las firmas que cambian: `classify`, `classify_pid` y `classify_pid_in` (`tests/dbus.rs` y `tests/reaper.rs` se adaptan sin debilitarse).

- **Objetivo** (F4.7):
  - **`classify`:**
    - sigue siendo pura y recibe `shell_pid: Option<u32>`;
    - `Island` = el `exe` de gnome-shell **y** el PID del dueño de `org.gnome.Shell`;
    - `Window` = el `dayana-ui` hermano **y** `PPid` = ese PID **y** no es la ventana `sudo` registrada;
    - **`CallerClass::Terminal`** = el `dayana-ui` hermano fuera del árbol del demonio y con otro padre;
    - se siguen comparando los inodos.
  - **`allowed` y `approver`:**
    - sin `_ =>`;
    - `Terminal` solo puede `SendText` y `Cancel`;
    - `approver(Terminal, _) = None`.
  - **`check_caller`** (en `dbus.rs`), en cada llamada protegida:
    - `GetConnectionCredentials("org.gnome.Shell")`, con el plazo de 2 s que ya existe;
    - se exige el uid propio;
    - si no hay dueño → `shell_pid = None`: nadie es `Island` ni `Window` (en la VPS, falla cerrado).
  - **Lista negra:** `gnome-shell`, `mutter` y `gnome-session*` → `Confirm(UnverifiedCommand)` (R-36).
  - **`dayana-ui --send`:**
    - con una aprobación pendiente imprime «Apruébalo en la isla, en la ventana o di “sí”» (con `sudo`, «Revisa la ventana de administrador») y sigue esperando. *(Texto del código al cerrar F4: «Apruébalo en la isla, en la ventana o di «sí» / «no» si la voz está activa».)*;
    - **se borran:** `ask`, `tcflush`, `read_line_unbuffered`, `approves`, `prompt_text`, `plan_for` / `ApprovalPlan`, `Step::Ask` / `Step::Reject`, `outcome_text` si queda sin uso, la feature `termios` de rustix y sus pruebas en `tests/cli.rs`;
    - `Step` se queda en `Ignore | Notice(String)`.
  - **Atajos:**
    - se cierran los dos `shortcut:` de `crates/dayana-ui/src/main.rs` que esperaban a F4, con el código;
    - el de `reply_to` (`lib.rs`) se reescribe con un disparador observable: «si dos `--send` a la vez en la misma sesión cruzan respuestas en uso real». F4.13 descarta el id por turno.
  - **La ventana:** `AccessDenied` en `Approve` o `Reject` → «Esta ventana no se abrió desde la isla: ciérrala y vuelve a abrirla desde la isla». *(Texto del código al cerrar F4; el plan decía «No autorizado: abre la ventana desde la isla o desde Aplicaciones». La isla sigue diciendo «No autorizado».)*
- **Requisitos:** RF-05.4, RNF-04, P-26 (D-17), R-22, R-36 y ADR-28.
- **Archivos:**
  - `crates/dayana/src/{policy/caller.rs, policy/blacklist/…, dbus.rs (check_caller)}`;
  - `crates/dayana/tests/security_callers.rs` (nuevo, §0.2, punto 6);
  - `crates/dayana-ui/{Cargo.toml, src/lib.rs, src/main.rs, src/window/conversation.rs, tests/cli.rs}`.
- **NO TOCAR:** `voice/*` y la lógica de `Approvals` (`may_answer` y `authorize` ya tienen pruebas).
- **Depende de:** el corte y U05b. **Antes del encargo:** C3, C11 (de la sesión 1) y C14.
- **Dependencias nuevas:** ninguna; se quita `termios`.
- **Pruebas primero** (CC-03.3; fallan porque `Terminal` y `shell_pid` no existen):
  - **la tabla de `classify`:**
    - gnome-shell que es el dueño → `Island`; gnome-shell que no lo es → `None`;
    - `shell_pid = None` → ni `Island` ni `Window`;
    - `dayana-ui` hijo del dueño → `Window`; hijo de otro → `Terminal`;
    - la ventana `sudo` registrada → `SudoWindow(id)`;
  - **`Terminal`:**
    - `allowed` da `false` para `Approve`, `Reject`, `SetMuted` y `GetSudoRequest`;
    - `SendText` y `Cancel` dan `true`;
    - `approver(Terminal, 7) = None`;
  - **lista negra:** `gnome-shell --headless`, `/usr/bin/gnome-shell`, `mutter --wayland` y `gnome-session-quit` → `UnverifiedCommand`;
  - **una isla que responde a un `sudo`** → la aprobación sigue pendiente. Ya existe; se vuelve a ejecutar con la clase nueva;
  - **`dayana-ui`:**
    - `next_step` con `normal` y con `sudo` → `Notice` con su texto, y con 0 o el mismo id → `Ignore`;
    - `grep -n 'proxy.approve\|\.approve(' crates/dayana-ui/src/main.rs` sale vacío (solo queda en `sudo_window.rs` y en `window/`).
- **Aceptación:**
  - `cargo test -p dayana --test security_callers` y `cargo test -p dayana-ui`;
  - la G1 Rust;
  - **demonio real con un bus privado:**
    ```
    dbus-run-session -- sh -c 'target/debug/dayana & sleep 1; busctl --user call io.github.andresdvst.Dayana /io/github/andresdvst/Dayana io.github.andresdvst.Dayana1 Approve t 1'
    ```
    da `AccessDenied`; `--send "hola"` responde.
- **G2:** completa: R, SEC, SF, PT y TD.
- **G3:**
  - **VPS:** la orden de aceptación.
  - **PC (sesión 2):**
    - la ventana abierta desde la isla aprueba;
    - `--send` en una terminal envía, pero ante una aprobación solo avisa;
    - `systemd-run --user …/dayana-ui` → su `Approve` da «Esta ventana no se abrió desde la isla…» (texto de la ventana; la isla sigue con «No autorizado»);
    - `busctl --user status org.gnome.Shell` (R-36);
    - `ps -o ppid=` (R-37).
- **Efecto aceptado:** desde U09, **en la VPS nadie puede aprobar por D-Bus**. Toda G3 posterior que necesite aprobar pasa al PC.
- **Se descarta:** el cgroup como prueba de identidad; un testigo pasado a la ventana; una caché del PID de gnome-shell; `SetMuted` para `Terminal`.

#### F4-U04 · `close_app` con `CloseAppRequested` / `CloseAppDone`, también en la isla (RF-07.9, ADR-14) — M · riesgo medio
- **En `main`.**
- **Objetivo:**
  - **Demonio:**
    - la herramienta `desktop.close_app { name }`, que es `Allow`;
    - **`Service::new` recibe una estructura de arranque.** Se cierra el `shortcut:` de `dbus.rs:296`;
    - `main.rs` gana un `Arc` con un único hueco `Option<(req, oneshot)>`; si está ocupado → error;
    - emite `CloseAppRequested(req, consulta)` y espera 3 s;
    - **`CloseAppDone(req, ok, nombre)`:**
      - solo de `Island`; otra clase → `AccessDenied`;
      - un `req` ajeno o ya usado → se ignora y devuelve `false`;
      - `nombre` se sanea (`is_unsafe_char`) y se recorta, porque vuelve al modelo (O-20);
    - si vence el plazo → «No puedo cerrar apps sin la isla de Dayana»;
    - cada caso se registra en `actions`.
  - **Isla:**
    - `daemon.js` se suscribe a `CloseAppRequested` y llama a `CloseAppDone`;
    - **`model.pickApp(consulta, apps)`**, pura, sobre `[{name, id}]`:
      - pasa a minúsculas y quita las tildes (`normalize('NFD')`);
      - una coincidencia exacta con el nombre o el id gana;
      - si no la hay, vale **una sola** que contenga la consulta;
      - **una consulta vacía → 0**;
    - con una → `app.request_quit()`, y con 0 o N → `ok = false`, con `nombre` vacío o los candidatos;
    - **la isla no ejecuta nada más.**
- **Requisitos:** RF-07.9, ADR-14 y RF-08.3.
- **Archivos:**
  - `crates/dayana/src/{dbus.rs, main.rs, exec.rs, tools/desktop.rs, policy/caller.rs}` y `crates/dayana/src/dbus_f4_tests.rs` (nuevo);
  - `crates/dayana/tests/{desktop.rs, security_callers.rs}`;
  - `extension/…/{daemon.js, model.js, tests/model.test.js}`.
- **NO TOCAR:** `voice/*`.
- **Depende de:** U09 y U03. **Antes del encargo:** C6 y C14.
- **Pruebas primero:**
  - **cableado** (`dbus_f4_tests.rs`, con `crate::test_pipe` y `tokio::time::pause`):
    - la señal lleva `req` y la consulta;
    - `CloseAppDone` de `Island` con el `req` correcto → resultado `ok` con el nombre;
    - con un `req` ajeno → se sigue esperando;
    - de `Window` o `Terminal` → `AccessDenied`;
    - a los 3 s → el texto exacto del error;
    - con el hueco ocupado → error;
    - un nombre con caracteres de control o de 10 KB → saneado y recortado;
    - queda la fila en `actions`;
  - **`security_callers.rs`:** `CloseAppDone` solo para `Island`, y `close_app` sin isla → error sin efectos (`FakeRunner` no recibe nada);
  - **`model.test.js`, `pickApp`:**
    - 0, 1 y N coincidencias;
    - la exacta gana a la que contiene;
    - «Editor de Texto» con y sin tildes, y en mayúsculas;
    - el id `org.gnome.TextEditor`;
    - `''` y `'  '` → 0.
- **Aceptación:**
  - `cargo test -p dayana` (`dbus_f4_tests`, `--test desktop` y `--test security_callers`);
  - la G1 Rust y la de la isla;
  - en la VPS, el RSS del demonio en reposo ± 3 MB respecto al cierre de F3.
- **G2:** R, GS, SEC, SF, PT y TD.
- **G3:**
  - **VPS:** el RSS.
  - **PC (sesión 2):**
    - «cierra el editor de texto» con un documento sin guardar → pregunta antes de cerrarse;
    - sin la extensión → error claro;
    - con dos candidatos, Dayana pregunta cuál;
    - con el doble: `closeapp` → `llamada: CloseAppDone …`.
- **Se descarta:** cerrar a la fuerza (`kill`); que la isla busque fuera de `get_running()`.

#### F4-U10 · `ReloadConfig` por re-exec, conservando el silencio, e `ApprovalId` desde la hora (ADR-31, D-18, R-42) — M · riesgo alto
- **En `main`.**
- **Objetivo:**
  - **`ReloadConfig()`, solo `Window`:**
    1. `Config::load` y `Secrets::load`. Si fallan → `Failed(<Display del error>)`, que nunca lleva valores, y el demonio sigue con lo que tenía.
    2. Si el estado combinado no es `idle`, `muted` ni `paused_locked` → `LimitsExceeded("Dayana está ocupada")`. `deaf` se añade en U11 (O-10).
    3. Si todo va bien: responde, `graceful_shutdown()` (C12), vacía como con SIGTERM (`Ended::Reload { muted }`) y hace `exec` de `current_exe()`, con `--muted` si estaba silenciada.
    4. Si el `exec` falla → `error!` y una salida distinta de 0 (systemd lo reinicia).
  - **El demonio entiende `--muted`.** Hoy no lee argumentos (O-11):
    - `parse_daemon_args`: `[]` → `false`, `["--muted"]` → `true`, cualquier otra cosa → error de uso;
    - con `--muted`, arranca silenciada.
  - **`ApprovalId`:** empieza en los milisegundos Unix del arranque, con un `debug_assert` de que está por debajo de 2^53.
  - **`providers/router.rs`:**
    - el texto «reinicia Dayana» pasa a «guárdala en Ajustes»;
    - **el `shortcut:` de HH:MM (línea 88) se cierra:** pasa a ser una decisión (F4.13, «(N min)»).
- **Requisitos:** D-18, RF-01.4 y RNF-05 (aplicar sin tocar el código ni reiniciar a mano), R-42 y R-38 (ids que no se repiten).
- **Archivos:**
  - `crates/dayana/src/{dbus.rs, main.rs, policy/caller.rs, policy/approval.rs, providers/router.rs}` y `crates/dayana/src/dbus_f4_tests.rs`;
  - `crates/dayana/tests/{dbus.rs, security_callers.rs}`.
- **NO TOCAR:** `voice/*` (el re-exec no toca la voz) y `dayana-common` (el proxy ya llegó en U08a).
- **Depende de:** U08a, U09 y U04 (los dos tocan `dbus.rs` y `main.rs`). **Antes del encargo:** C12, C13 y C14.
- **Pruebas primero:**
  - **`tests/dbus.rs`, lo puro:**
    - de `ConfigError` / `SecretsError` a `Failed`: con un `secrets.toml` inválido que contiene una clave falsa, el texto no la incluye;
    - qué estados lo permiten, con los 7 estados actuales;
    - `parse_daemon_args`;
  - **`dbus_f4_tests.rs`, el cableado:**
    - `Window` con archivos válidos en `idle` → `Ok`, y el servicio devuelve `Ended::Reload { muted: false }`;
    - en `muted` → `muted: true`;
    - inválido → `Failed`, y el servicio sigue: `State` igual y `SendText` funciona;
    - en `thinking`, `approval`, `speaking` o `listening` → `LimitsExceeded`;
  - **`security_callers.rs`:** `ReloadConfig` desde `Terminal`, `Island` o `SudoWindow` → `AccessDenied`;
  - **`ApprovalId`:** el primero es ≥ los ms del arranque y < 2^53, y los siguientes crecen siempre.
- **Aceptación:**
  - `cargo test -p dayana` y la G1 Rust;
  - en la VPS, el RSS del demonio en reposo ± 3 MB;
  - el `exec` se prueba a mano (R-42).
- **G2:** R, SEC, SF, PT y TD.
- **G3:**
  - **VPS:** el RSS. Desde U09, `ReloadConfig` no se puede llamar en la VPS: no hay `Window`.
  - **PC (sesión 2):**
    - un proveedor en `Auth` vuelve tras guardar la clave en Ajustes, sin reiniciar a mano;
    - silenciada → sigue silenciada tras aplicar;
    - el PID se mantiene (`pgrep -x dayana` antes y después, porque el `exec` conserva el PID);
    - `ls /proc/$(pgrep -x dayana)/fd | wc -l` da lo mismo que en un arranque limpio (C13);
    - la ventana se reconecta sola.
- **Se descarta:** recargar en caliente con un `watch` (ADR-31).
- **G2 (2026-11-15), desvíos aceptados:**
  - **`ApprovalId` parte de `CLOCK_BOOTTIME`, no de los ms Unix.** Lo pide SF. El reloj de arranque solo crece dentro de un arranque del sistema, así que un reloj anterior a 1970 o un salto de NTP hacia atrás no pueden repetir ids tras un re-exec. Al reiniciar el sistema no sobrevive ninguna ventana vieja. Se mantiene por debajo de 2^53.
  - **La voz se para y se espera antes del `exec`**, en 5 s, y también con SIGTERM. Si vence el plazo justo mientras `close_mic` está en curso, `pw-record` podría sobrevivir al `exec`. Se deja como `shortcut:` y se mira en la G3 con `pgrep pw-record`.
  - **`--muted` se lee después del vaciado**, no al aceptar la petición. Tras aceptarla, `SendText` responde «Dayana se está reiniciando».
  - **Binario sustituido** («… (deleted)»): el `exec` falla, sale con 2 y systemd lo reinicia con otro PID. Queda como `shortcut:`.
  - **La recarga valida igual que el arranque** (`load_files`). Si falta `secrets.toml`, falla en los dos casos.

#### F4-U11 · `State = deaf` y fuera el pitido (CC-10.3, RF-03.4, R-30) — S · riesgo medio
- **En `main`.**
- **Ampliación (aviso de la sesión de F3, 2026-11-14):** hoy `Phase::{Idle, Thinking, Deaf}` se publican como `VoiceState::Idle`. Si la voz no arranca porque falta una pieza (hasta F3-U04 siempre falta el detector), o si se cae el hilo de audio, también se ve `Idle`: la isla diría «Dayana» con el punto verde, como si escuchara. U11 añade además **`VoiceState::Off` → `State = "voice_off"`**: la isla muestra «Voz no disponible» (gris, sin botones de voz), y se cubre en `model.js`, `state_view` y sus pruebas. El *shortcut* que deja F3 en `voice_state` («F4 lo añadirá si la isla lo necesita») se cierra aquí. Va en `crates/dayana/src/{daemon.rs, voice/mod.rs, dbus.rs}`.
- **Objetivo:**
  - `State::Deaf` → `"deaf"` en `state_str`;
  - `Phase::Deaf` → `VoiceState::Deaf`; hoy va a `Idle`. Va en `voice/mod.rs`;
  - **`combined`:** `Deaf` ocupa el lugar de `Idle`. Los estados del turno lo tapan mientras dura, igual que con `Muted`; lo confirma C14;
  - `ReloadConfig` también se permite en `deaf`;
  - **fuera el pitido:**
    - `voice_loop` deja de pedir `Beep` al aceptar «Dayana»;
    - si `Beep` y el tono quedan sin uso, se borran de `voice/tts.rs`;
    - se cierra el `shortcut:` de `tts.rs:515` (O-8).
- **Requisitos:** RF-03.4 (sin micrófono no escucha, y se ve), CC-10.3 y R-30.
- **Archivos:**
  - `crates/dayana/src/{daemon.rs, dbus.rs, voice/mod.rs, voice/voice_loop.rs, voice/tts.rs}` y `crates/dayana/src/dbus_f4_tests.rs`;
  - `crates/dayana/tests/{voice_loop.rs, voice.rs, voice_tts.rs, dbus.rs}`.
- **NO TOCAR:** el crate `dayana-voice` y `extension/` (la isla ya muestra `deaf` desde U01).
- **Depende de:** U02, U10 y el corte.
- **Pruebas primero:**
  - `state_str(Deaf) == "deaf"`;
  - `combined`: voz en `Deaf` sin turno → `deaf`; con un turno → `thinking`; al acabar → `deaf`;
  - `Recovered` → `idle`;
  - **en la tabla de `voice_loop`, aceptar «Dayana» ya no da `Beep`.** Hoy sí lo da, así que falla;
  - `ReloadConfig` en `deaf` → `Ok`.
- **Aceptación:** `cargo test -p dayana --test voice_loop`, `--test voice`, `--test voice_tts` y `--test dbus`, y la G1 Rust. Como toca `voice/`, también el banco, si el orquestador lo cree oportuno.
- **G2:** R, SF y PT.
- **G3:**
  - **VPS:** sin PipeWire → `State` = `deaf` a los ~3 s (`busctl --user get-property … State`, con un bus privado).
  - **PC (sesión 2):**
    - con PipeWire parado unos 10 s (tarea del usuario) → la isla dice «Micrófono sin audio», y al volver → «Dayana»;
    - al decir «Dayana» ya no pita.
- **Se descarta:** barras con el nivel real del audio.
- **G2 (2026-11-15), desvíos y aplazados:**
  - **Se toca `extension/`** (`model.js`, `stylesheet.css` y sus pruebas) para `voice_off`, por la «Ampliación». Antes ponía «NO TOCAR».
  - **`ReloadConfig` también en `voice_off`**: no hay turno que cortar, y recargar puede devolver la voz. `voice_off` es terminal hasta `ReloadConfig` o un reinicio.
  - **Aplazado: el STT local que falla sin avisar** (SF M2). Si el Whisper local no carga y no hay respaldo, la voz vuelve a «Dayana» tras hablar, con solo un `warn!`. Va al cierre de F3/F4, o a una unidad de F5 si se ve en la G3: avisar «no pude transcribir».
  - **Código muerto en `dayana-voice`:** `wav::beep`, `BEEP_RATE` y `BEEP_MS`. Se borran en la limpieza de cierre (`refactor-cleaner`), de acuerdo con la sesión de F3.

---

## 2. Tabla resumen

| ID | Objetivo corto | RF / ADR | Depende | Tamaño | Riesgo | G2 |
|---|---|---|---|---|---|---|
| U01 | Píldora con el estado y «Desconectada» | RF-03.4, 06.2, ADR-27, R-2 | G0 | M | alto | GS, SEC, SF, PT |
| U01b | Doble del demonio | F4.8 | G0 | S | bajo | R, SF, PT |
| U02 | Panel, Silenciar, Detener, abrir la ventana, Ctrl+Alt+Tab | RF-06.2, 06.3, 06.4, 08.2 | U01 | M | medio | GS, SEC, SF, PT |
| U03 | Tarjeta de aprobación en la isla | RF-05.4, 05.5, R-33, R-38 | U02 | M | alto | GS, SEC, SF, PT |
| U05a | `open_existing`, conversación y vistas puras | RF-06.1, 08.4, D-16, R-43 | G0 | M | medio | R, SEC, SF, PT, DB, TD |
| U05b | Ventana GTK, hilo D-Bus, Conversación, `.desktop` | RF-06.1, 06.3, 05.4, R-37, R-39 | U05a | M/L | alto | R, SEC, SF, PT, TD |
| U06 | Historial y Registro | RF-06.1, 08.3 | U05b | S/M | bajo | R, SF, PT, DB |
| U07 | Notas | RF-06.1, 07.12 | U06 | S/M | medio | R, SF, PT, DB |
| U08a | `write_atomic`, `render`, `save_key`, `reload_config` | RF-01.4, CC-03.5, ADR-30 | G0 | M | alto | R, SEC, SF, PT, TD |
| U08b | Página de Ajustes | RF-01.4, 02.1, 06.1, RNF-05 | U05b, U08a | M | alto | R, SEC, SF, PT |
| — | **Corte** | | F3-U07b, F3-U08 y los dos carriles | | | |
| U09 | Quién llama en positivo, `Terminal`, lista negra, `--send` | RF-05.4, RNF-04, R-22, R-36, ADR-28 | corte, U05b | M | alto | R, SEC, SF, PT, TD |
| U04 | `close_app` | RF-07.9, ADR-14 | U09, U03 | M | medio | R, GS, SEC, SF, PT, TD |
| U10 | `ReloadConfig` por re-exec, `ApprovalId` | D-18, RNF-05, ADR-31 | U08a, U09, U04 | M | alto | R, SEC, SF, PT, TD |
| U11 | `deaf` y sin pitido | RF-03.4, CC-10.3, R-30 | U02, U10 | S | medio | R, SF, PT |

---

## 3. Paralelismo

**Hasta el corte:**
- F3 usa 2 compilaciones; a F4 le queda **un solo carril de Rust** (el tope es 3, R-6).
- **Carril GJS** (`.worktrees/F4-isla`): U01 → U02 → U03. No usa `cargo`, así que no cuenta para el tope.
- **Carril Rust** (`.worktrees/F4-ventana`): U01b → U05a → U05b → U06 → U07 → U08a → U08b.
  - U08a no depende de nada de la ventana: si hiciera falta, puede ir antes de U05b, porque no comparte archivos con U05a–U07.
- **Los dos carriles no comparten archivos.** De `crates/dayana/` solo se toca `tests/history.rs`, en U05a, y F3 no lo toca.
- **Compilar:**
  - el *worktree* de Rust tiene su propio `target/`, así que la primera compilación incluye whisper.cpp (`dayana-stt`);
  - mientras dura la unidad, `cargo test -p <crate>`; la G1 completa, antes del commit.

**Fusiones:**
- **`f4-isla` → `main`** tras U03. Si la sesión 1 se hace con `main`, también tras U01.
- **`f4-ventana` → `main`** tras U08b.
- Cada fusión lleva la G1 ×3 en `main`.
- **Para la sesión 1:** las ramas llegan al PC por un `push` de las ramas o por una copia por Tailscale. Las dos cosas necesitan aprobación.

**Después del corte, una detrás de otra en `main`:** U09 → U04 → U10 → U11. Todas tocan `dbus.rs`, y U04 y U10 también `main.rs`.
- Si F3-U04 sigue abierta, el posible conflicto es de pocas líneas en `main.rs` y en `config.rs` (`wake_threshold`).
- La prueba de ida y vuelta de `render` (U08a) obliga a quien llegue después a incluir el campo nuevo en `render`.

**Siempre en paralelo:**
- los revisores de la G2, en el mismo mensaje;
- el `doc-updater` de una unidad con el `tdd-guide` de la siguiente;
- un carril con el otro.

---

## 4. Cierre de la fase 4

1. **G1 en `main`:**
   - ×3 `cargo test --workspace`;
   - `cargo deny check` y la `grep` de `allow(unsafe_code)`;
   - **el banco:** `cargo test -p dayana-voice --features bench`;
   - la G1 de la isla (con `gjs`, en la VPS o en el PC);
   - las comprobaciones de `cargo tree` de §0.3.
2. **G2 de toda la fase** (`<primer commit de F4>..HEAD`):
   - revisores: R, GS, SEC, SF, PT, TD y DB (SQLite);
   - CRÍTICO y ALTO bloquean; como mucho, 3 rondas.
3. **`refactor-cleaner`:**
   - el escritor atómico de `fsutil` frente al de `crates/dayana/src/tools/fs.rs`: valorar uno solo;
   - las tablas de estados en `model.js` y en `state_view`: es una duplicación entre JS y Rust que se acepta, con una prueba por lado;
   - si `db.rs` pasa de ~1 000 líneas, valorar partirlo en `db/notes.rs` y `db/window.rs`;
   - que ningún archivo nuevo pase de ~600 líneas.
4. **`/ponytail-debt`:**
   - **tienen que estar cerrados:**
     - los dos `shortcut:` de `crates/dayana-ui/src/main.rs` (U09);
     - el de `Command` y el de `reply_to` de `lib.rs` (U05a y U09, reescritos);
     - el de `dbus.rs:296` (U04);
     - el de `router.rs:88` (U10);
     - el de `voice/tts.rs:515` (U11);
   - **solo pueden quedar abiertos** el de las consultas en el hilo de GTK (U05b) y el del temporal de `write_atomic` (U08a), con su disparador.
5. **`agent-evaluator`**, con una rúbrica de 1 a 5:
   - corrección;
   - RF de F4;
   - **seguridad RF-05:** ningún camino aprueba un `sudo` desde la isla, `Terminal` no aprueba, ninguna `GAction` con efectos, la clave no sale nunca y `secrets.toml` sigue en 600;
   - ciclo `enable` / `disable` sin fugas y CPU de la isla en reposo;
   - RAM (CC-01): gnome-shell ≤ +5 MB, la ventana muere al cerrarse y el demonio sin cambios;
   - accesibilidad: Ctrl+Alt+Tab, nombres accesibles y el estado en texto;
   - pruebas;
   - código: tamaño y atajos con disparador;
   - proceso.
6. **Criterios de `plan-general.md` §8.2, fila 4:**
   - **RAM de gnome-shell:** `scripts/measure-ram.sh org.gnome.Shell@wayland.service`, 5 veces con la extensión y 5 sin ella, con 60 s de reposo cada una. La diferencia de las medianas es ≤ 5 MB;
   - **CPU:** `utime + stime` de gnome-shell durante 5 min en `idle`, con la extensión y sin ella, sin cambios apreciables;
   - `pgrep -f 'dayana-ui$'` vacío al cerrar la ventana.
7. **Prueba real de punta a punta en el PC:**
   - pulsar la isla → la ventana;
   - escribir «borra ~/prueba-dayana.txt» → la tarjeta en la isla y en la ventana → aprobar en la isla → la papelera, y la fila sale en Registro;
   - «instala glab» → la isla y la ventana sin botones → la ventana de `sudo`;
   - cambiar el orden de los proveedores en Ajustes → aplicado sin reiniciar;
   - «cierra el editor de texto».
8. **Documentos:**
   - `docs/construccion/F4-cierre.md`;
   - el README: cómo enlazar la extensión y copiar el `.desktop` a mano hasta F6;
   - `REQUERIMIENTOS.md`: versión e historial;
   - el tablero;
   - `plan-general.md` (FASE 4) apuntando a este archivo;
   - las filas de §13 y §14 de `arquitectura.md` (ADR-27 a ADR-31 y R-36 a R-44), si faltan.
9. **`push`**, solo con la aprobación del usuario.

### 4.1 G2 de toda la fase (2026-11-15): resultado y decisiones

- **Revisores:** R, SEC, SF, PT, GS y TD; además DB (SQLite). Ninguno encuentra CRÍTICO. Bloquean 4 ALTO:
  1. **SEC:** la ventana permitía aprobar un detalle que no se veía entero, porque hacía falta desplazarse.
  2. **PT:** faltaba una prueba de RF-05 de punta a punta, de D-Bus a `Executor`.
  3. **PT y R:** `fake_daemon` no cumplía el contrato (`CloseAppDone`, `voice_off`, `ReloadConfig`).
  4. **TD:** `VoiceLoop::phase()` y `lp.deaf` eran dos fuentes de verdad.
- **Ronda de arreglos:** se hace en dos partes que no comparten archivos, Rust y la isla JS. Abarca los 4 ALTO y estos MEDIO:
  - `WireState` en `dayana-common`, con `is_rest`, y pruebas que leen `LABELS` y `CLOSE_*` de `model.js` para que los tres lados no se separen;
  - `set_state` pasa a `pub(crate)` y `Off` queda terminal;
  - si los archivos son inválidos, `ReloadConfig` da un error propio;
  - `Cancel` en `speaking` corta la voz y lo dice;
  - textos veraces: la pista de voz, `Unauthorized` y los errores de la isla;
  - la ventana relee la vista si falla una lectura;
  - en la isla:
    - la tarjeta queda atada al dueño del nombre;
    - la barra de caducidad no se reinicia;
    - el foco del teclado no se pierde;
    - `clean()` filtra lo mismo que `is_unsafe_char`.
- **MEDIO aceptados o aplazados, por escrito:**
  - **`ApprovalWire.kind` como `String`** (TD M2): se queda así. `CardKind` y `next_step` fallan cerrado con `Unknown`. Una enum común se valora en F5 si aparece otro tipo.
  - **`Approvals::new` es `pub` con `#[doc(hidden)]`** (TD M5): lo vigila una prueba que lee `main.rs`. Hacerla `cfg(test)` obligaría a tocar unas 40 pruebas de integración.
  - **Contrato D-Bus de `daemon.js`** frente a la interfaz real (PT M3) y **errores de `ReloadConfig`** de punta a punta (PT M4): se cubren con las pruebas nuevas de `WireState` y `CLOSE_*`, y el resto en la G3, en la sesión 2.
  - **Las pruebas `gjs` no se ejecutan con `cargo test`** (PT M5): el orquestador las pasa en cada G1 de la isla y en el cierre de cada fase. Una prueba Rust que lance `gjs` queda para F6, con el instalador.
  - **Control optimista de las notas** (SF M6): ya está en F5-U03 (`docs/planes/fase-5.md`).
  - **El emisor de la isla solo se compara con «el dueño actual del nombre»** (GS M4, SEC B5 y SF B9): un proceso del mismo usuario que ocupe el nombre o el `APP_ID` sigue sin poder aprobar, porque el demonio clasifica por proceso. Es el mismo límite de confianza que el resto de procesos del usuario.
  - **SEC M1, la G3 en el PC:** el cierre de F4 queda como «cierre técnico» hasta las sesiones 1 y 2. Lo mismo pasó con F2 y F3.
  - **Aplazados a F5 o F6:**
    - `Providers` solo se publica al volver a `Idle` (SF B3);
    - la ventana sin banner si no hay bus (SF B6);
    - un fallo de dibujo en la isla (SF B7);
    - la ventana carga todas las claves para mirar los nombres, y la BD de notas sin `set_authorizer` (SEC B3, que lo valora DB);
    - las propiedades del bus visibles para cualquier cliente (SEC B2), que se documentan para Flatpak en F6.
  - **DB (SQLite), sin ALTO:**
    - **La ventana abre la BD entera en escritura, sin `set_authorizer`** (MEDIO-1). Se acepta: el proceso es del mismo usuario y podría abrir el archivo él mismo. Los triggers impiden cambiar y borrar `actions`, `turns` y `sessions`. El autorizador necesitaría la feature `hooks` de rusqlite: se valorará en F6 si la ventana pasa a otra caja (Flatpak).
    - La prueba que decía probar al escritor se renombra a lo que de verdad prueba, que son los triggers (MEDIO-2).
    - **Ids de `notes` reutilizados** (MEDIO-3): para F5-U03, el control optimista compara `id`, `created_at` y `updated_at`, y `NoteFailure` distingue «ya no existe» de «cambió».
    - `latest_session` pasa a `ORDER BY id DESC LIMIT 1` (BAJO-1).
    - Las pruebas de `db.rs` se mueven a `db/tests.rs` en la limpieza (2 515 líneas, el 59 % de pruebas).
    - Quedan como `shortcut:` el filtro crítico de `actions_page` sin índice y `conversation_turns` sin tope (BAJO-2 y BAJO-3).

---

## 5. Riesgos del plan

| Riesgo | Unidad | Mitigación |
|---|---|---|
| `addChrome` / `trackFullscreen` / `addGroup` distintos en 48 | U01, U02 | C1 y C5 antes del encargo, con alternativas definidas |
| La sesión anidada no funciona en 48 (R-41) | U01 | C2; si falla, la G3 se hace en la sesión real tras volver a entrar |
| La ventana no es hija directa de gnome-shell (R-37) | U05b, U09 | C3 en la sesión 1, **antes** de U09; el plan B va al `architect` |
| No hay `gjs` en la VPS (P-25) | U01–U04 | G1 con `grep` y `gjs -m` en el PC al principio de cada sesión; GS revisa |
| Texto de fuera interpretado como *markup* por libadwaita | U05b–U08b | `use_markup(false)` en cada fila, banner o aviso; R y SEC lo revisan (O-2) |
| Un clic que trae la ventana al frente cae sobre Aprobar | U05b | 1,5 s desde que aparece el id y con la ventana activa; O-1 propone contar también desde la activación |
| Las claves en la memoria de la ventana pueden acabar en un volcado (core) | U08b | O-5: `RLIMIT_CORE=0` en el modo ventana, o se acepta por escrito |
| El re-exec falla o pierde la respuesta (R-42) | U10 | Validar antes, `graceful_shutdown`, `error!` y que systemd reinicie; C12 y C13 |
| Descriptores heredados en el `exec` | U10 | C13 y `ls /proc/<pid>/fd` en la G3 |
| Desde U09 no se puede aprobar en la VPS | U09–U11 | Es lo esperado: toda G3 que apruebe va al PC |
| Conflicto con F3-U04 en `main.rs` / `config.rs` | U10, U08a | Pocas líneas; la ida y vuelta de `render` obliga a incluir `wake_threshold` |
| La primera compilación del *worktree* (whisper.cpp) | U01b | `cargo test -p` durante la unidad |
| El PC necesita las bibliotecas de desarrollo de GTK para compilar `dayana-ui` (y su ejemplo) | U01b, sesión 1 | Ya hacían falta para la G3 pendiente de F2-U12; se confirma antes de la sesión |
| `.desktop` con un espacio en la ruta | U05b, sesión 2 | `Exec` entre comillas; `desktop-file-validate` |

**Las que conviene mirar con más cuidado:**
- **U03:** las 4 capas del `sudo` y el segundo de espera;
- **U05b:** que aprueba, R-39 y el *markup*;
- **U08a:** las claves y el 600;
- **U09:** quién llama;
- **U10:** el re-exec.

---

## 6. Lo que tiene que hacer el usuario

**En el G0:**
- Aprobar este plan, con el corte de 14 unidades (§0.1).
- **Decidir P-25:** `sudo apt-get install -y gjs` en la VPS (unos 40 MB con `libmozjs`). Lo ejecutas tú: el clasificador bloquea `sudo apt`. Si no, se sigue el plan B de §0.3.
- Decidir las observaciones del planner que te pase el orquestador (O-1 y O-5, sobre todo).

**Antes de la sesión 1 (tras U01 y U01b):**
- Aprobar cómo llega el código al PC: un `push` de las ramas `f4-isla` y `f4-ventana`, o una copia por Tailscale.
- En el PC: `command -v gjs` y que compila `cargo build -p dayana-ui --example fake_daemon`. Necesita las bibliotecas de desarrollo de GTK4 y libadwaita, igual que la G3 pendiente de F2-U12.

**Sesión 1, en el PC, sesión anidada, unos 30 min.** El orquestador escribe antes la guía `docs/guias/sesion-escritorio-F4.md`:
1. **Aprobar el enlace** de `~/.local/share/gnome-shell/extensions/dayana@andresdvst.github.io` → la carpeta `extension/…` del repositorio.
2. `gnome-shell --help`: ¿`--nested` o `--devkit`? (C2, R-41).
3. `dbus-run-session -- sh -c 'fake_daemon & gnome-shell --nested --wayland'`, y dentro `gnome-extensions enable dayana@andresdvst.github.io`. Esto deja la extensión activada también en tu sesión real a partir del siguiente inicio de sesión.
4. Comprobar:
   - la posición, la pantalla completa y los estados;
   - «Desconectada»;
   - `enable` / `disable` ×10 y el registro;
   - el RSS de gnome-shell anidado, con la extensión y sin ella.
5. **En tu sesión real** (C3, C11):
   - abrir una app del menú y mirar `ps -o ppid= -p <pid>`;
   - `busctl --user status org.gnome.Shell`.
6. Si el orquestador lo pide: `gjs -m extension/…/tests/model.test.js` (plan B de P-25).

**Sesión 1b (opcional, unos 15 min, tras U03):** la G3 de U02 y U03 con el doble, en la sesión anidada. Si no, va a la sesión 2.

**Sesión 2, al final, en la sesión real.** Se puede juntar con las pendientes de F2 y F3:
1. **Aprobar la copia** de `data/io.github.andresdvst.Dayana.Window.desktop` a `~/.local/share/applications/`, con `Exec="<ruta absoluta del dayana-ui hermano del dayana en marcha>"`.
2. **Cerrar sesión y volver a entrar** (Wayland).
3. **Isla:** todos los estados, Silenciar, Detener, la tarjeta `normal` y la `sudo`, que no roba el foco, Ctrl+Alt+Tab.
4. **Ventana:** Conversación, aprobar desde la ventana, Historial, Registro, Notas (editar mientras Dayana crea otra), cerrar → `pgrep` vacío, R-39 con `gdbus … org.gtk.Actions.List`.
5. **Ajustes sobre el `~/.config/dayana` real**, con aprobación: hay copia del 2026-11-13 y Ajustes deja `.bak`.
   - El archivo sigue en 600.
   - Una clave mala se arregla desde Ajustes y se aplica sola (U10).
   - Silenciada → sigue silenciada.
6. **U09:** `--send` en una terminal no aprueba; `systemd-run --user …/dayana-ui` → «Esta ventana no se abrió desde la isla…» (texto de la ventana, cambiado al cerrar F4).
7. **U04:** cerrar el editor con un documento sin guardar, y lo mismo sin la isla.
8. **U11:** aprobar parar PipeWire unos 10 s (`systemctl --user stop pipewire.socket pipewire.service`, y después `start`). Es un servicio de tu usuario, así que pide tu aprobación (CLAUDE.md §3.7). Ver «Micrófono sin audio» y que ya no pita.
9. **RAM y CPU de gnome-shell** (§4, punto 6).

**Después de cambiar la extensión:** volver a entrar en la sesión, o usar la anidada.

**Al cerrar la fase:** aprobar el `push`.

---

## 7. Notas del planner (lo que no comprobó)

- **No ejecuté nada.** C1–C7 y C9–C14 están sin comprobar. C8 (JSON1) lo deduje de `schema.sql`, que ya usa `json_valid` en un `CHECK`.
- **Cuatro cosas son mías y no del `architect`:**
  - partir U05 y U08;
  - la firma `render(providers, voice)` y que la secuencia de guardar viva en `dayana-common` (§0.2, puntos 1–3);
  - las pruebas de cableado en `dbus_f4_tests.rs` dentro del crate, porque `test_pipe` es `pub(crate)`;
  - el tope de 500 en Notas.
- **El daemon no lee argumentos hoy** (`crates/dayana/src/main.rs`): `--muted` es código nuevo en U10.
- **`tests/cli.rs`:** `bad_usage_is_rejected` incluye hoy el argv vacío, y U05a lo mueve. U09 borra las pruebas de `approves`, `read_line_unbuffered`, `prompt_text` y `plan_for`.
- **Los tamaños (S, M, L) son estimaciones a ojo.** No medí `db.rs` entero ni `dbus.rs`.
- **Lo que sé de libadwaita viene de memoria, sin comprobarlo:**
  - el *markup* por defecto en las filas, `AdwBanner` y `AdwToast`;
  - que `AdwAlertDialog` no usa *markup* en el cuerpo por defecto.

  Hay que confirmarlo con la documentación de la 1.7 antes de U05b.

---

## 8. Observaciones del planner al diseño y cómo se resuelven (orquestador, 2026-11-14)

- **O-1 (seguridad):** en la ventana, Aprobar solo cuenta 1,5 s desde que aparece el id, con la ventana activa. Pero en Wayland, el clic que trae la ventana al frente también llega al botón. Es el mismo caso que el SEC M1 de F2-U12. Propongo exigir también 1,5 s desde la última activación, reutilizando `decision_for`.
- **O-2:** en libadwaita, las filas (`AdwPreferencesRow`), `AdwBanner` y `AdwToast` interpretan el título como *markup* por defecto. «Nunca como *markup*» (F4.5) exige poner `use_markup(false)` en cada una. El plan lo añade como regla.
- **O-3:** `config::render(&Config)` no sirve, porque un `Config` solo se puede crear con `parse`. El plan usa `render(&[ProviderConfig], &VoiceConfig)`, y la ida y vuelta por `parse` hace de validación.
- **O-4:** `write_atomic` necesita un gancho antes del `rename` para «comprobar el temporal con `Secrets::load`».
- **O-5 (seguridad):** la ventana tiene claves en memoria (al cargar `secrets.toml` y al teclear una) y no pone `RLIMIT_CORE=0`, que el demonio sí pone. Propongo hacerlo en el modo ventana, con la feature `process` de rustix y la revisión de SEC, o aceptar el riesgo por escrito.
- **O-6:** plegar «a los 300 ms» con un temporizador contradice F4.2 («solo dos temporizadores, y solo con una aprobación pendiente»). El plan usa `ease({delay: 300})` en su lugar.
- **O-7:** F4.1 pone `SetMuted` en la ventana, pero ninguna página lo usa. No se construye.
- **O-8:** el atajo del pitido en `voice/tts.rs:515` dice «quitarlo en F4-U02», pero el diseño lo quita en U11. Conviene que la sesión de F3 cambie ya ese disparador a F4-U11. A los archivos de U11 les falta `voice/tts.rs`.
- **O-9:** el diseño no fija un tope para Notas. El plan usa 500.
- **O-10:** `ReloadConfig` acepta el estado `deaf`, pero ese estado nace en U11, después de U10. U10 lo implementa sin `deaf` y U11 lo añade.
- **O-11:** el demonio no tiene un argumento `--muted`. U10 lo crea.
- **O-12:** la ruta tiene un espacio (`Proyecto Dayana`), así que el `Exec` del `.desktop` va entre comillas, y el archivo del repositorio es una plantilla.
- **O-13:** `fake_daemon` necesita además `transcript <texto>`, `approval none` y una lista fija de `Providers` para las G3 de U02 y U03.
- **O-14:** U02 hace llamadas por D-Bus, que es un disparador de SEC en CLAUDE.md §7. El diseño no lo ponía en su G2; el plan lo añade.
- **O-15:** las pruebas de cableado no pueden ir en `tests/dbus.rs` ni en `tests/desktop.rs`, porque `test_pipe` es `pub(crate)`. Van dentro del crate. Las de quién llama van en un `tests/security_callers.rs` nuevo, porque `tests/security.rs` ya pasa de 3 000 líneas.
- **O-19 y O-20:** con la consulta vacía, `pickApp` debe dar 0 apps. Y el `nombre` de `CloseAppDone` viene de la isla y vuelve al modelo, así que el demonio debe sanearlo y recortarlo.

**Resolución (pendiente de confirmar en el G0):** se aceptan todas tal como las aplica el plan. **O-1** (Aprobar en la ventana también a 1,5 s desde la última activación, reutilizando `decision_for`) y **O-5** (`RLIMIT_CORE=0` en el modo ventana, con la feature `process` de rustix, revisada por SEC) se **adoptan** en U05b y U08b, porque ponytail nunca recorta la seguridad. **O-8:** se pide a la sesión de F3 que cambie el disparador del `shortcut:` de `voice/tts.rs` a F4-U11.
