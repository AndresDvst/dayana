# Plan de implementación: Mejoras PC (A, B y C)

> **Estado:** **G0 aprobado el 2026-11-15** (REQUERIMIENTOS CC-11). Pendiente: un cambio en la ventana que va a contar el usuario.
>
> **Decisiones del G0 que cambian este plan** (mandan sobre lo de abajo):
> - **MB-13, MB-14 y MB-17:** al hablar **no hay boca**; solo laten los arcos de los lados. Fuera la capa `mouth` del bucle de `speaking`.
> - **MA-03:** **los ejecutables, `.desktop`, `.jar`, `.AppImage` e instaladores se abren con aprobación**, no se niegan. Aviso «esto ejecutará o instalará algo» + la ruta; los paquetes (`.deb`, `.rpm`, `.flatpakref`…) con la `Reason` de instalar (RF-05.7). Prueba RF-05: ninguno se lanza sin `Approved`.
> - **MB-05 y MB-11, pestaña Apps:** los interruptores van en secciones: Multimedia (Música y YouTube, Meet) · Escritorio y sistema (Abrir y cerrar apps, Mirar la pantalla, Wi-Fi y Bluetooth, Terminal) · Cuentas de Google (Calendar, Gmail, Drive) · Desarrollo (Claude Code, GitHub, GitLab) · «Siempre activas» sin interruptor.
> - **MC-02 y MC-06:** **un envío o una respuesta nunca se aprueban por voz**, solo en la isla o en la ventana. Hace falta una prueba de que la voz no aprueba un `gmail.send`.
> - **Pregunta 8 (tokens): no.** El tope sigue en 1 600; MC-02 y MC-03 tienen que caber recortando descripciones o, si no, se vuelve a preguntar.
> - **Pregunta 8, segunda vuelta (2026-11-16): el tope sube a 2 000** (REQUERIMIENTOS CC-11). Con Gmail no cabía en 1 600 ni con los recortes.
> - **Preguntas 1, 2, 4, 5, 6 y 7a: sí, como se recomendaba.** La app de Google pasa a Producción (lo hace el usuario con una guía) y luego MC-P.
> - **Pendientes para más adelante:** P-B4 (ventana siempre oscura o según el sistema), antes de MB-17; y la voz de la VPS (instalar Daniela o fijar la anterior), antes de la G3 de voz en la VPS.
>
> **Destino:** `docs/planes/mejoras-pc-plan.md`.
>
> **Base:**
> - `docs/arquitectura.md`, «Mejoras PC: diseño (2026-11-15)». **Manda la nota del orquestador** del principio (reparto, cruces, V-1 a V-3 y archivos ocupados) sobre las secciones A (MA.*, ADR-38 a ADR-41), B (MB.*, ADR-42 a ADR-47) y C (MC.*, ADR-48 a ADR-52).
> - `docs/planes/mejoras-pc-2026-11-15.md` (la lista del usuario) y `docs/planes/mejora-f1-f3.md` (M1 a M13, de la sesión `aa`).
> - CLAUDE.md §6.1 (ponytail), §7 (puertas, con las aligeradas del 2026-11-14) y §9.
>
> **Modo ponytail:** el cambio más pequeño que cumple cada RF. Cada unidad nombra en una línea lo que se descarta. No se recortan RF-05, la validación en las fronteras, la accesibilidad ni las pruebas de CC-03.3.

---

## 0. Reparto entre las 3 sesiones (decisión del usuario, 2026-11-15)

**Tres Claude trabajan en este mismo plan, cada uno en su propio carril.** Cada carril es **independiente**:
- sus propios worktrees (`.worktrees/<ID>`, rama `<id>` en minúsculas);
- sus propias filas del tablero (solo edita las suyas);
- sus propios commits, con `git add` de rutas concretas;
- push directo a `main` tras cada fusión que pase las puertas (CLAUDE.md §3.6 y §8);
- sus puertas G1, G2 y G3 completas (CLAUDE.md §7).

**Cada sesión lleva varias unidades a la vez:**
- **hasta 3 unidades a la vez por sesión, cada una con su subagente, y como mucho 2 `cargo` a la vez por sesión** (6 en total; la VM tiene ya 8 vCPU y 31 GB). Antes de cada `cargo`, `free -g` ≥ 6 GB disponibles (CLAUDE.md §7, regla del usuario del 2026-11-15);
- todo lo que no compila puede ir en paralelo: diseño, `code-explorer`, pruebas escritas, revisores y la isla con `gjs`.

| Carril | Sesión | Unidades | Archivos propios |
|---|---|---|---|
| **1 · Herramientas, política y Google** | `proyecto-dayana-ef` | MA-01, MA-03, MA-02, MA-05, MA-04, MB-02, MB-03, MB-10a, MB-10b, MB-11, MC-P, MC-02 a MC-07 | `tools/` (salvo `tools/desktop/screenshot.rs`), `policy/`, `agent/turn.rs`, `calendar_login.rs`, `google.rs`, `gmail.rs`, `drive.rs`, `window/settings/apps.rs` |
| **2 · Voz** | `proyecto-dayana-aa` (además de M1–M13) | MA-06, MA-07, MB-07, MB-08, MB-09, MB-17e | `voice/`, `dayana-voice/`, `voices.rs` (nuevo), `window/settings/voice.rs` (desde MB-07) |
| **3 · Interfaz y configuración** | `proyecto-dayana-c4` (además del cierre de F5) | MA-09, MB-01, MB-04, MB-05, MB-06, MB-12 a MB-16, MB-17a a MB-17d | `dayana-common/src/config.rs`, `dayana-ui/` (salvo `settings/apps.rs` y `settings/voice.rs` desde MB-07), `extension/`, `alerts*`, `data/*.desktop` |

**Archivos compartidos** (`dbus.rs`, `main.rs`, `policy/caller.rs`, `dayana-common/src/dbus_api.rs`, `tests/security*.rs`):
- cada unidad añade **solo su parte**;
- antes de fusionar, se hace `git pull` y G1 sobre `main`;
- si hay conflicto, lo resuelve el que fusiona después.

**Dependencias entre carriles** (las únicas; quien termina avisa por `SendMessage` al carril que espera):

| Espera | Unidad que espera | A |
|---|---|---|
| Carril 1 | MB-03 | MB-01 (carril 3) |
| Carril 1 | MB-11 | MB-05 (carril 3) |
| Carril 1 | MC-02 y MC-03 | MB-03 y MB-10a (propios) |
| Carril 2 | MB-07 | MB-04 y MB-06 (carril 3) |
| Carril 2 | MB-09 | MB-06 (carril 3) |
| Carril 2 | MB-17e | MB-17c (carril 3) |
| Carril 2 | MA-06 | MA-04 (carril 1) |
| Carril 3 | MB-16 | MB-10b (carril 1, cola de `dbus.rs`) |
| Carril 3 | MB-17d | MB-04 (propio) y la limpieza de F5 |

Lo demás de §0.4 (archivos ocupados por la limpieza de F5 y por M7, M8, M10 y M11) sigue valiendo.

**Libres ya, por carril:**
- **1:** MA-01 (en curso), MA-03, MA-02 y MB-02 (antes de M7), MA-04, y MA-05 (tras M12);
- **2:** sus M primero; MA-06 y MA-07 cuando c4 y M7, M8 y M11 lo permitan;
- **3:** MA-09 → MB-01 → MB-05 → MB-06, y en paralelo (`gjs`, sin compilar) MB-12, MB-13 → MB-14 → MB-15.

## Antes de empezar (§0.1 a §0.5)

### 0.1 Qué cambia respecto al diseño

| Diseño | Este plan | Motivo |
|---|---|---|
| MA-08 (error 10) | **eliminada** | La lleva c4 en el cierre de F5 |
| MB-01 con `DEFAULT_PIPER_VOICE` | **MB-01 sin Daniela**; solo **MA-09** | Cruce 1 del orquestador |
| MB-10 + MC-01 | **MB-10a** (núcleo de la cuenta, sin D-Bus) + **MB-10b** (D-Bus y `gh`/`glab`) | Cruce 2. Juntas pasarían de unas 900 líneas; se corta igual que F5-U08a/b |
| `include_granted_scopes=true` (MC.2) | **No se usa.** Cada login pide la lista **completa** de las apps elegidas (Calendar incluido si está encendida). El token nuevo sustituye al anterior **solo si llega bien** | V-2 ❌ |
| `GoogleApp = Calendar \| Gmail \| Drive` en MC-01 | **Nace solo con `Calendar`**. MC-02 añade `Gmail` (`gmail.send`) y MC-03 `Drive` (`drive.file`) | Ponytail: ningún login pide un permiso sin la herramienta que lo usa |
| `App` (ADR-43) con todas las apps | MB-01 crea las que existen. **MC-02 y MC-03 añaden `gmail` y `drive`** | Igual |
| Error 5 completo | La parte de las flechas ya está en `main` (F5-cierre-b). **El resto (apagar «Acepta imágenes» al cambiar el tipo) va en MB-05**, con `on_kind_changed` | Cruce del encargo |
| MC-P, «binario local con permisos añadidos» | **MC-P sin código:** el usuario abre a mano una URL de consentimiento con su `client_id` y los permisos restringidos, mira si sale aviso o «bloqueada» y **no canjea el código** | Ningún agente escribe código que no se sube. Se puede hacer ya, sin esperar a MB-10a |
| MB-12 en el bloque del rediseño | Va en el bloque, pero **no espera a MB-00** | Es una línea del `.desktop` |
| MB-02 en el carril del demonio, tras MB-01 | **Se adelanta a la ventana 1**, justo detrás de MA-02 | Toca `blacklist/mod.rs`, igual que MA-02, y tiene que entrar antes de que `aa` lo parta en M7 |
| MB-04 depende de MB-03 | **Depende solo de MB-01**: las forjas apagadas se leen de `AppSet` | Así puede ir mientras corre M7 |
| MB-16 depende de MB-10 | **Depende de MB-10b** (cola de `dbus.rs`) y de MB-14 | Es el corte nuevo de MB-10 |

### 0.2 Decisiones del plan (no cambian el diseño)

1. **API de cuentas fusionada.** Es la de MB.4 más la lista de apps de MC.2:
   - `AccountStatus() → a(ssxas)`: `(cuenta, estado, desde, concedidos)`. Para `github`/`gitlab`, `concedidos` va vacío. Estados de `google`: `connected`, `disconnected`, `expired` o `partial`. `partial` significa que falta un permiso de una app encendida.
   - `StartGoogleLogin(s client_json, as apps) → s url`. Con `""` reutiliza el cliente guardado. `apps` ⊂ `GoogleApp`; un nombre desconocido da `InvalidArgs`.
   - `FinishGoogleLogin()` y `DisconnectGoogle() → b`, como en MB.4.
2. **Al desconectar** se borran `gcal_refresh` y `gcal_since`, y **se conserva el cliente** (`gcal_client_id`, `gcal_secret`), como dice MC.2. ADR-44 decía «las 4 entradas».
   - Motivo: Reconectar no vuelve a pedir el JSON, y el *secret* de una app instalada no es confidencial para Google.
   - El texto de la ventana lo dice. El usuario puede cambiarlo en la pregunta 6.
3. **`open_path` es del núcleo** (sin interruptor), como `fs`. **`youtube` es de la app `music`** (cruce 4).
4. **Pruebas de quién llama por D-Bus:** en `tests/security_callers.rs` y en la tabla `expected` de `policy/caller.rs`, como en F5 §0.2.4.
   - `tests/security.rs` queda para el riesgo de cada acción.
   - Las pruebas de cableado de los métodos nuevos van en `crates/dayana/src/dbus_mpc_tests.rs` (`#[cfg(test)] mod` desde `dbus.rs`).
5. **Textos que nombran una acción que aún no existe:** no se escriben antes de que exista.
   - La pista de `media_*` «para poner algo concreto usa desktop youtube con query» la añade **MA-04**, no MA-01.
   - El texto `GUI` de `run_command` que nombra `open_path` va en **MA-02**, después de MA-03 (ADR-39).
6. **Presupuesto de tokens (R-9).** Las pruebas `el_presupuesto_de_tokens_*` de `tools/mod.rs` (tope de 1 600 desde M13) se mantienen.
   - MA-03 y MA-04 deben caber. Si no caben, se recorta primero la descripción de `desktop` (≤ 120 caracteres, ADR-40).
   - El tope no se sube sin la respuesta del usuario (pregunta 8).
7. **Las pruebas con HTTP local** (YouTube, voces, Google) van dentro del crate, porque `providers::test_server` es `pub(crate)` (F5 §0.2.3).
8. **Cada unidad va en su worktree** (`.worktrees/<ID>`, rama `<id>`). Se borra al fusionarse (CLAUDE.md §8).

### 0.3 Reglas comunes de los encargos

**G1 Rust** (puertas aligeradas):
```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace          # una vez por unidad; ×3 al fusionar un worktree y al cerrar el bloque
cargo deny check
grep -rn "allow(unsafe_code)" crates   # solo ADR-22 y los set_var de las pruebas
```
- **Si la unidad toca `dayana-voice`** (MB-01 y MA-07, por `wake.rs`), también `cargo test -p dayana-voice --features bench`.
- **Si toca `dayana-ui`:** `cargo tree -p dayana-ui` sigue sin `reqwest`, `ort`, `whisper-rs` ni `dayana-voice`.

**G1 isla** (cualquier cambio en `extension/`):
```
gjs -m extension/dayana@andresdvst.github.io/tests/model.test.js
gjs -m extension/dayana@andresdvst.github.io/tests/a11y.test.js
grep -rnE '_sync\(|spawn|Subprocess|\beval\(|new Function|markup' extension/dayana@andresdvst.github.io --include='*.js' | grep -v 'markup_escape_text'   # vacío
grep -rnE '^\s*Main(\.[A-Za-z_]+)+\s*=[^=]' extension/                                        # vacío
grep -nE "gi://|resource://" extension/dayana@andresdvst.github.io/model.js                   # vacío
```

**Comprobaciones fijas** (en la unidad que toque cada zona):
```
git diff main -- crates | grep -n 'expose()'                                    # secretos: solo auth, cuerpo del token y render
grep -rn 'include_granted_scopes' crates                                        # vacío (V-2)
grep -rnE 'voices::|google_login|StartGoogleLogin|DisconnectGoogle' crates/dayana/src/{tools,agent,policy}   # vacío: el modelo no llega
```

**Revisores:**
- Abreviaturas: R = `rust-reviewer`, GS = `gnome-shell-reviewer`, SEC = `security-reviewer`, SF = `silent-failure-hunter`, PT = `pr-test-analyzer` y TD = `type-design-analyzer`.
- **SF y PT van siempre.**
- Riesgo bajo o medio: R / GS, SF y PT, más SEC si se cumple un disparador.
- **Riesgo alto o RF-05: la G2 completa.**

**Pruebas:**
- Sin red real, sin D-Bus real, sin `sudo` y sin borrados reales. Se usan `FakeRunner`, `test_server` y un bus privado.
- **Ninguna unidad toca el respaldo entre proveedores** (M1 y M12 son de `aa`). MB-05 solo cambia cómo se editan en Ajustes, y `tests/router.rs` tiene que seguir pasando.

**RAM (CC-01):**
- Se mide el RSS del demonio en reposo en la VPS después de MA-06, MB-08, MB-10b, MB-16, MC-04 y MC-07.
- Umbral: el valor del cierre de F5 ± 1 MB en A y B (MB.5), y ± 3 MB en C (MC.8).
- Tras una conversación o una muestra de voz, `pgrep piper` sale vacío y el RSS vuelve al de reposo (CC-01.3).

**Textos de fuera** (YouTube, `voices.json`, Google): pasan por `is_unsafe_char` y `cut_chars`, se muestran con `use_markup(false)` o `St.Label.text`, y no llegan al modelo salvo como resultado de herramienta (que contamina la sesión, ADR-18).

### 0.4 Carriles y otras sesiones (R-6)

**Compilaciones:**
- Como mucho **3 compilaciones de Rust a la vez sumando `aa`, `c4` y `ef`**. Las de la isla (`gjs`) no cuentan.
- `ef` usa **1 carril de Rust (R1)**. Abre un **segundo (R2)** solo si `aa` o `c4` no compilan: el orquestador lo pregunta antes de lanzar.
- Las unidades de la isla van en el carril **G**.

**Archivos ocupados:**

| Quién | Archivos | Hasta |
|---|---|---|
| **c4** (F5-cierre-a y la limpieza que parte `alerts.rs` y `serve`) | `alerts.rs`, `meet/*`, `voice_loop.rs`, `voice/controller*`, `calendar*`, `tools/desktop/screenshot.rs`, `main.rs`, `dbus.rs` y `agent/mod.rs` | Fusión de la limpieza de F5 |
| **aa** (M8, M10 y M11) | `voice/capture.rs`, `voice_loop.rs`, `voice/controller/*` y `dayana-voice/src/vad.rs` | Fusión de M11, M8 y M10 |
| **aa** (M12) | `providers/http.rs` y quizá `agent/turn.rs` | Fusión de M12 |
| **aa** (M7, **después del cierre de F5**) | `turn.rs`, `db.rs`, `fs.rs`, `blacklist/mod.rs`, `voice_loop.rs`, `capture.rs`, `tts.rs` y `vad.rs` | Fusión de M7 |

**Regla de M7 (propuesta, se acuerda con `aa`):**
- Lo que toca `turn.rs` o `blacklist/mod.rs` y ya es libre hoy (MA-02, MB-02 y MA-05) **se fusiona antes de que empiece M7**.
- Lo que toca esos archivos y además espera a c4 (MA-06, MA-07, MB-03, MB-07 y MB-16) **va después de M7**.
- Mientras corre M7, `ef` sigue con lo que no los toca (MB-04, MB-10a, la ventana y la isla).

**Ventanas:**

| Ventana | Cuándo | R1 (demonio) | R2 (si hay hueco) | G (isla) | Usuario |
|---|---|---|---|---|---|
| **1** | Ya | MA-01 → MA-03 → MA-02 → MB-02 → MA-04 → MA-05 (tras M12) | MA-09 → MB-01 → MB-05 → MB-06 | MB-12; tras MB-00: MB-13 → MB-14 → MB-15 | Revisar MB-00 · MC-P |
| **2a** | c4 ha fusionado la limpieza; corre M7 | MB-04 → MB-10a | MB-17 (tras MB-13 y MB-05) | (sigue) | — |
| **2b** | M7 fusionada y M8, M10 y M11 en `main` | MA-06 → MA-07 → MB-03 → MB-07 → MB-08 → MB-10b → MB-16 | MB-09 (tras MB-08) → MB-11 (tras MB-10b) | — | — |
| **3** (Gmail y Drive) | Tras MB-03 y MB-10a | MC-02 → MC-03 → MC-04 · tras MC-P ✅: MC-05 → MC-06 → MC-07 | — | — | G3 en el PC |

**Desvíos del orden del usuario:**
- MA-06 y MA-07 (bloque c) esperan a c4 y a `aa`. Mientras tanto avanzan la ventana de Ajustes (MB-01, MB-05, MB-06) y la isla.
- MB-02 (bloque d) se adelanta por M7.
- MA-09 va primero en R2, porque comparte `config.rs` con MB-01.
- MC-P se hace pronto porque no tiene código.

### 0.5 Datos que hay que confirmar antes de cada encargo

**Bloquean el encargo:**

| # | Unidad | Dato | Si no se cumple |
|---|---|---|---|
| C-1 | MB-05 | `AdwInlineViewSwitcher` y la feature `v1_7` en `libadwaita` 0.9.2 (se mira en `~/.cargo/registry`), y la 1.7 del sistema (`pkg-config --modversion libadwaita-1`) | `AdwViewSwitcher` dentro de la página, nunca en la cabecera común |
| C-2 | MB-07 | Los nombres de las opciones del `piper` instalado (`piper --help`): `--length_scale` o `--length-scale` | Se usan los reales |
| C-3 | MB-08 | Los *hosts* actuales de las redirecciones LFS y Xet de HF (`curl -sI`, solo lectura) y los campos `size_bytes` y `md5_digest` de `voices.json` | Se ajusta la lista de *hosts*. Si falta la md5: plan B de D-35 (`X-Linked-Etag`), que lo decide SEC |
| C-9 | MA-03, MA-04 | El presupuesto R-9 en `main` tras M13 (cuánto falta para 1 600) | Se recorta la descripción de `desktop`; si no basta, pregunta 8 |
| C-10 | MA-01 | Dónde vive el análisis de `calendar` (`tools/mod.rs` o `calendar.rs`, que ocupa c4). Lo mira `code-explorer` | Si está en `calendar.rs`, esa parte se mueve a MB-10a |
| C-11 | MA-06, MA-07, MB-03, MB-04, MB-07, MB-08, MB-10a, MB-10b, MB-16 | `code-explorer` revisa la forma nueva tras la limpieza de c4 y M7: `alerts.rs` partido, `serve` en `main.rs`, `turn.rs`, `blacklist/`, `voice_loop.rs` y los `Command` del controlador | El encargo se ajusta al código fusionado |
| V-6 | MC-03 | Subida reanudable: la `Location` es `https://www.googleapis.com/upload/drive/v3/…`, con un solo PUT y sus códigos 200 o 201 | Va al `architect`; nunca se sigue otro *host* |
| V-7 | MC-03, MC-04 | Con `drive.file`: `files.list` solo ve lo creado por la app, y `rename`/`move`/`trash`/`permissions.create` (`type=user`) funcionan sobre ello | Se quita la acción que no funcione |
| MC-P | MC-05, MC-06, MC-07 | Prueba manual (§1, bloque C) | Pregunta 6: quedarse en C1 |

**Se comprueban dentro de la unidad o en su G3:**

| # | Unidad | Dato | Dónde |
|---|---|---|---|
| C-4 | MB-10a | La respuesta de `/revoke` (200 o 400 `invalid_token`) | Documentación en el encargo; las pruebas simulan las dos |
| C-5 | MB-11 | Que `gtk::FileDialog` dé la ruta real, o una del portal (`/run/user/…/doc/…`) que el demonio pueda leer con `read_small_file` | G3 en el PC |
| C-6 | MB-10b | Qué devuelve `gh auth status` sin red | En la unidad; si es ambiguo, `unknown` |
| C-7 | MB-13, MB-17 (R-64) | Que St recolorea un `Gio.FileIcon` simbólico, la nitidez a 18/32/56 px, `transform-origin` y `gtk-enable-animations` en GTK | **Primera tarea de la unidad**, en la sesión anidada del PC. Planes B en R-64 |
| C-8 | MB-14 | El texto exacto del aviso del error 14 | `journalctl --user -b` en el PC, antes y después |
| C-12 | MA-06 | El `label` de Edge («edge») y el título de la pestaña de Meet (D-33) | G3 en el PC (`shortcut:`) |
| C-13 | MA-04 | Si YouTube redirige a la página de consentimiento sin cookies (R-60) | G3 en el PC |
| V-4 | MC-02 | Que `gmail.send` en Producción sin verificar se comporta como Calendar: aviso y sin caducidad | G3 de MC-02 |
| V-5 | MC-02 | La forma del 403 (`insufficientPermissions` / `ACCESS_TOKEN_SCOPE_INSUFFICIENT`) | Documentación en el encargo |
| V-8 | MC-05 | La estructura de `messages.get` (`format=metadata` y `full`, partes `text/plain`) | Documentación en el encargo |
| V-9 | MC-07 | El tope y los tipos de `files.export` a PDF | Documentación en el encargo |

> **Nota:** `arquitectura.md` remite V-1 a V-9 al «punto 4 del final» del informe del `architect` C, que no está en el archivo. V-1 a V-3 son los de la nota del orquestador. **V-4 a V-9 son una propuesta sacada de MC.2–MC.7:** hay que cotejarla con ese informe.

---

## 1. Unidades

### Bloque a · Dependencia de `aa`

- **M11 (error 1, ALTO):** silenciar y volver a activar deja la voz sorda. Lo lleva `aa`.
  - **Bloquea la G3 en el PC** de MA-06, MA-07, MB-07 y MB-16, porque necesitan la voz funcionando.
  - No bloquea su código.
- **M12 (error 3)** y **M13 (error 4 y la parte del *prompt* del 18):** los lleva `aa`.
  - MA-05 espera a M12 si este toca `turn.rs`.
  - La G3 del error 18 necesita M13 y MA-01 juntos.

### Bloque b · Los MEDIO del modelo y de las herramientas

#### MA-01 · Argumentos estrictos y respuestas veraces (errores 17 y 18, parte de las herramientas; ADR-38) · M · riesgo medio · RF-05: no (rechaza más, nunca permite más)
- **Archivos:**
  - `crates/dayana/src/tools/mod.rs`: `Args` apunta las claves que lee (`get`, `opt_text`, `flag`) y se comparan con el mapa después de `parse_action`;
  - `tools/desktop.rs` y `tools/media.rs`: los textos de éxito de la tabla de ADR-38;
  - `tests/desktop.rs` y las pruebas que comprueban los textos viejos.
- **NO TOCAR:** `run_command`, que sigue ignorando la `action` de más; `prompts/*` (M13); `tools/desktop/screenshot.rs`; `calendar.rs` (C-10).
- **Depende de:** nada. Antes del encargo: C-10.
- **Pruebas primero:**
  - para cada una de las 6 herramientas con `action`, una clave que la acción no lee → `ToolError` con «`X` no vale para T.a; no se ejecutó. Valen: …», y `FakeRunner` sin argv;
  - una clave fuera del esquema → error;
  - `null` y `""` → cuentan como ausentes y se ejecuta;
  - `las_claves_de_mas_se_ignoran` pasa a `…_se_rechazan`;
  - `run_command_ignora_una_action_de_mas` sigue pasando;
  - los textos nuevos de `media_*`, `open_url`, `web_search` y `open_app`;
  - `media_*` con `query` → el error añade «media_* solo controla lo que ya está en el reproductor» (la pista de YouTube la añade MA-04).
- **Hecho cuando:** G1 Rust y `grep -rn 'reproduciendo (' crates/dayana/src` vacío.
- **G2:** R, SF, PT y SEC (frontera de los argumentos del modelo).
- **G3:**
  - VPS: las pruebas;
  - PC: R-59, contar los `ToolError` por clave sobrante con los 3 proveedores (lista final).
- **Se descarta:** `additionalProperties`, la tabla de claves por acción y leer `Metadata` tras la orden.
- **G2 (2026-11-15), MEDIO justificado:** `run_command` sigue ignorando las claves de más (`cwd`, `timeout`…), como decidió ADR-38, porque los modelos le mandan `action` por costumbre y es una sola cadena. Queda pendiente de medir en la G3 (R-59): si los modelos le mandan `cwd` o `timeout` creyendo que se aplican, se revisa en otra unidad.

#### MA-03 · `desktop.open_path`: abrir una carpeta o un archivo con su app (RF-07.15, error 19; ADR-39) · M · riesgo alto · **RF-05: sí**
- **Archivos:**
  - `tools/mod.rs`: `OpenPath { path }`, el `enum` y la propiedad `path` del esquema;
  - `tools/desktop.rs`: `canonicalize`, `still_allowed` sobre la ruta pedida y la real, `fstat` (solo carpeta o archivo regular), el bit `x`, `.desktop`, `OPENS_AS_PROGRAM` sin distinguir mayúsculas, y `gio open` con `detached()` (`systemd-run --user --scope` y `launcher_env`);
  - `policy/risk.rs`: `on_path(path, Read)`;
  - `policy/approval.rs`: «Abrir con su aplicación» + la ruta;
  - `tests/security.rs` y `tests/desktop.rs`.
- **Depende de:** MA-01 (mismos archivos). Antes del encargo: C-9.
- **Pruebas primero:**
  - **qué no es crítico:** una ruta libre → `Allow`, y el argv exacto de `gio open <ruta real>` dentro del *scope*;
  - **qué es crítico:**
    - una ruta protegida (`~/.ssh/x`, `~/.gnupg`, `.env`, la configuración de Dayana) → `Confirm(ProtectedPath)` y **ningún argv sin `Approved`**;
    - `secrets.toml` y `gcloud` → `Deny`;
    - un enlace simbólico libre que apunta a algo protegido → se clasifica por la ruta real;
  - `tainted` no cambia el riesgo;
  - **ejecutar e instalar (CC-11.6):** un archivo con bit `x`, un `.desktop`, un `.JAR` o un `.AppImage` → `Confirm(Execute)`; un `.deb` o un `.flatpakref` → `Confirm(Install)`; **ningún argv sin `Approved`**; con `Approved`, `gio open <ruta real>`; un enlace libre a un `.AppImage` también es `Execute`; un ejecutable protegido se abre con una sola aprobación; si cambia a ejecutable tras autorizar → `NotExecuted`;
  - una FIFO o un dispositivo → `NotExecuted`;
  - una ruta relativa o con control o bidi → `ToolError`;
  - el presupuesto R-9 sigue pasando.
- **Hecho cuando:** G1 Rust.
- **G2 completa:** R, SEC, SF, PT y TD (variante nueva de `Action`).
- **G3 (PC):** «abre la carpeta Descargas» abre Nautilus; «abre ~/.ssh» pide aprobación; un `.sh` con bit `x` pide aprobación con el aviso «esto ejecutará o instalará algo»; un PDF se abre en su visor.
- **`shortcut:`** la lista fija y la carrera entre comprobar y abrir (R-61), como en `wallpaper`.
- **Se descarta:** `FileManager1`. (La negativa a abrir ejecutables se cambió en el G0 por la aprobación, CC-11.6.)

#### MA-02 · `run_command` sin lanzadores gráficos: `Kind::Gui` → `Deny(GUI)` (error 19; ADR-39) · S · riesgo alto · **RF-05: sí**
- **Archivos:** `policy/blacklist/mod.rs` (`Kind::Gui`, la lista de ADR-39, y quitar de `LAUNCHERS_EXTRA` lo que se mueve) y `tests/security.rs`.
- **Depende de:** MA-03 (el texto nombra `open_path`). **Antes de M7.**
- **Pruebas primero:**
  - `xdg-open`, `gio open`, `gio launch`, `flatpak run`, `nautilus`, `microsoft-edge`, `firefox` y `gnome-terminal` → `Deny(GUI)` con su texto;
  - también con ruta absoluta (`/usr/bin/xdg-open`), con `env`, con `sudo` delante y dentro de `bash -c '…'`: nunca `Allow`;
  - otros `gio` (`gio info`) no cambian;
  - `tmux`, `systemd-run`, `xdotool` y `at` siguen en `Confirm`;
  - la tabla de `security.rs` de antes pasa sin tocarla, salvo las filas de los lanzadores.
- **Hecho cuando:** G1 Rust.
- **G2 completa:** R, SEC, SF y PT.
- **G3:** VPS, las pruebas. PC, en la lista: «abre Descargas» va por `open_path` y nunca por `run_command`, y así se ve en el registro.
- **Se descarta:** redirigir `xdg-open X` a `open_path` y darle pantalla a `run_command`.

#### MA-05 · Tras una aprobación caducada no se vuelve a preguntar en el mismo turno (error 6; D-30) · S · riesgo alto · **RF-05: sí**
- **Archivos:**
  - `agent/turn.rs`: `TurnCtx.expired: Cell<bool>`; en `gate`, `Checked::Ask` con la bandera → `Gate::Stop(NotExecuted)`; texto de `Expired` + «no lo pidas otra vez en este turno»;
  - `tests/turn.rs` y `tests/approval.rs`.
- **Depende de:** M12 en `main` si toca `turn.rs`. **Antes de M7.**
- **Pruebas primero:**
  - un proveedor falso pide dos `Confirm` y el primero caduca (`tokio::time::pause`): **se abre una sola aprobación** y `FakeRunner` sin argv;
  - la fila de `actions` sale con `Approval::NotRequired` y el motivo `no_preguntada_tras_caducar`;
  - un `Allow` en ese mismo turno se ejecuta;
  - un `Deny` no cambia;
  - la orden siguiente del usuario vuelve a preguntar;
  - el historial no se edita: es un `ToolResult` nuevo.
- **Hecho cuando:** G1 Rust.
- **G2 completa:** R, SEC, SF y PT.
- **G3 (PC):** dejar caducar una aprobación (2 min) y ver que el modelo no la pide otra vez.
- **Se descarta:** comparar con la acción caducada y cortar el turno entero.

> **Error 5:** la parte que queda va en MB-05. **Errores 3 y 4:** M12 y M13, de `aa`.

### Bloque c · Funciones pequeñas

#### MA-09 · Daniela por defecto (P-18; D-32) · XS · riesgo bajo
- **Archivos:**
  - `crates/dayana-common/src/config.rs`: `DEFAULT_PIPER_VOICE = "es_AR-daniela-high"` y su prueba (`:1268`);
  - `crates/dayana/src/voice/tts.rs`: la prueba de `:875`.
- **Depende de:** nada. Va **antes de MB-01** (mismo archivo).
- **Pruebas primero:** la constante, y que un `config.toml` sin `piper_voice` da Daniela.
- **Hecho cuando:** G1 Rust.
- **G2:** R, SF y PT.
- **G3:**
  - **VPS:** sin `piper_voice` ahí la voz no hablará. Hay que instalar Daniela en `~/.local/share/dayana/models/` de la VPS o fijar la voz anterior en su `config.toml`. Las dos cosas están fuera del proyecto: **las aprueba el usuario** antes de la G3 de voz en la VPS (MB-07).
  - **PC:** el tiempo hasta la primera palabra y el RSS de vuelta al reposo tras hablar (CC-01.3).
- **Se descarta:** arrancar Piper al oír «Dayana» o partir la primera frase. Solo si la G3 lo pide.

#### MA-04 · YouTube con el primer resultado (RF-07.14; ADR-40) · M · riesgo alto · **RF-05: sí** (`Confirm(External)` con la sesión contaminada)
- **Archivos:**
  - `tools/desktop/youtube.rs` (nuevo, con sus pruebas dentro y `test_server`);
  - `tools/desktop.rs` (`mod youtube`);
  - `tools/mod.rs`: `Youtube { query }`, la descripción de `desktop` de ADR-40 y la pista de `media_*`;
  - `policy/risk.rs` y `policy/approval.rs`;
  - `tests/security.rs` y `tests/desktop.rs`.
- **NO TOCAR:** `tools/desktop/screenshot.rs`.
- **Depende de:** MA-01 y MA-03. Antes del encargo: C-9.
- **Pruebas primero:**
  - **`first_video_id`** con *fixtures*: un ID de 11 → `Some`; de 10 o de 12 → `None`; con `"`, `/` o `%` → `None`; un anuncio antes → el `videoRenderer` bueno; nada → `None`;
  - **servidor local:**
    - 200 → se abre `https://www.youtube.com/watch?v=<id>` (argv de `xdg-open` en `FakeRunner`);
    - 302, 500, una respuesta lenta (plazo) o una de más de 2 MiB → se abre la búsqueda y se dice;
    - no se sigue la redirección;
    - cancelar → no se abre nada;
  - **riesgo:** conversación limpia → `Allow`; contaminada → `Confirm(External)` y **ningún argv ni petición sin `Approved`**;
  - **lo que vuelve al modelo:** el resultado solo lleva el ID validado, nunca el HTML; los dos textos de ADR-40;
  - el presupuesto R-9 sigue pasando.
- **Hecho cuando:** G1 Rust.
- **G2 completa:** R, SEC, SF, PT y TD.
- **G3:**
  - VPS: RSS en reposo sin cambio (un cliente por llamada);
  - PC: «pon Destripando la Historia Odiseo en YouTube» abre un vídeo; contar cuántas veces sale la búsqueda de respaldo (C-13).
- **`shortcut:`** el patrón `"videoRenderer":{"videoId":"` (R-60).
- **Se descarta:** YouTube Data API, `yt-dlp`, un crate de HTML, `ytInitialData` con serde y la cookie de consentimiento.

#### MA-06 · Pausar la música al oír «Dayana» (RF-08.14; ADR-41, D-33) · M · riesgo medio · RF-05: no (no es una acción del modelo)
- **Archivos:**
  - `voice/voice_loop.rs`: en `step`, `Command::PauseMedia` al salir del reposo y `ResumeMedia` al volver;
  - `voice/controller/exec.rs`: tarea encadenada;
  - `tools/media.rs`: `paused`, `pause_playing(meet)`, `resume_paused()` y `forget_paused()`, saltándose Edge con Meet;
  - donde vive `Executor::run`: `forget_paused` antes de `media_*` y de `youtube`;
  - `main.rs`: un solo `Arc<media::Session>`;
  - `tests/voice_loop.rs` y la prueba MPRIS con bus privado.
- **Depende de:** ventana 2b (c4, M8, M10, M11 y M7) y MA-04. Antes del encargo: C-11.
- **Pruebas primero:**
  - cada salida (fin normal, `Cancel`, «Dayana, para», fallo de STT o de Piper, plazos, silenciar y bloquear) da **exactamente un** `ResumeMedia`;
  - un `Wake` en plena conversación no da otro `PauseMedia`;
  - un aviso dicho en reposo no pausa;
  - **MPRIS falso:**
    - solo los que están en `Playing` reciben `Pause`;
    - solo se reanuda lo que sigue en `Paused`;
    - tras `forget` no se reanuda nada;
    - Edge no se pausa con Meet ≠ `off` ni con «Meet» en el título;
  - **no pasa por `policy`:** no abre ninguna aprobación.
- **Hecho cuando:** G1 Rust.
- **G2:** R, SF, PT y SEC (D-Bus).
- **G3:**
  - **RAM:** reposo en la VPS ± 1 MB;
  - **PC:** con música → «Dayana» la pausa y vuelve al final; si el usuario la pausa a mano entre medias, no se reanuda; con Meet abierto, Edge no se pausa (C-12).
- **`shortcut:`** el título «Meet» (D-33).
- **Se descarta:** `wpctl`, una tarea residente con `PropertiesChanged` y pausar desde el turno.

#### MA-07 · El detector salta dos veces (error 9, BAJO; D-31) · S · riesgo bajo
- **Archivos:**
  - `voice/voice_loop.rs`: `(Listening, Wake) => vec![]` con un `debug!`;
  - `dayana-voice/src/wake.rs`: `last_score()` en el *trait*, con `None` por defecto, y `DtwDetector` devuelve la suya;
  - `voice/capture.rs`: un `info!` con la puntuación en cada activación aceptada.
- **Depende de:** MA-06 (mismo archivo) y la ventana 2b.
- **Pruebas primero:** `(Listening, Wake)` no da ninguna orden; `last_score` es `None` en un detector falso y `Some` en `DtwDetector` tras detectar.
- **Hecho cuando:** G1 Rust **y el banco**.
- **G2:** R, SF y PT.
- **G3 (PC):** «Dayana» ×10 → una activación cada vez, y las puntuaciones en el registro, que sirven para M9 y para el diagnóstico con música.
- **Se descarta:** cambiar `REFRACTORY_SAMPLES` sin datos.

### Bloque d · Ajustes en 4 partes

#### MB-01 · Configuración nueva (MB.1) · M · riesgo medio
- **Archivos:**
  - **`dayana-common/src/config.rs`:**
    - `length_scale`, `noise_scale` y `noise_w`: opcionales, finitos y con sus rangos;
    - `with_piper_voice`, `with_wake_threshold` y `with_speech`;
    - `WAKE_THRESHOLD_RANGE` se mueve aquí;
    - `[alerts] battery`, `disk` y `speak`, por defecto `true`;
    - `[apps] off`, con `App` y `AppSet` (`Copy`) para las apps que existen;
    - `ConfigDraft`, que sustituye a `save_config_with_alerts`;
    - `kept_alerts` también rescata `[apps]`, y **falla cerrado**;
  - `dayana-voice/src/wake.rs`: usa la constante común;
  - `dayana-ui/src/window/settings/save.rs`: la adaptación mínima;
  - `dayana-common/tests/{settings_write.rs, alerts_config.rs}`.
- **Depende de:** MA-09.
- **Pruebas primero:**
  - un nombre de app desconocido → error con su línea;
  - parámetros NaN, infinitos o fuera de rango → error, y lo mismo con los constructores que con serde;
  - sin las claves nuevas → todo igual que hoy (ida y vuelta);
  - con `ConfigDraft` y `None` → se conserva lo que hay en el archivo;
  - **R-65:** un `config.toml` ilegible → se rescata `[apps]`; si no se puede, se guarda con **todas las apps apagadas**.
- **Hecho cuando:** G1 Rust **y el banco**.
- **G2:** R, SEC (configuración), SF, PT y TD (`App`, `AppSet`, `ConfigDraft`).
- **G3:** solo VPS.
- **Se descarta:** editar `whisper_model` y los umbrales de batería y disco.

- **Decisiones del orquestador tras la G2 (2026-11-15):**
  - **ALTO arreglados:** R-65 con un `config.toml` de 64 KiB o más, o que no sea un archivo regular, cuenta como ilegible (todas las apps apagadas y copia en `.ilegible`). `App::ALL` queda atada al enum con un `assert!` en tiempo de compilación y pruebas.
  - **`WAKE_THRESHOLD_RANGE` se duplica** en `dayana-voice/src/wake.rs`, con una prueba en `crates/dayana/tests/voice.rs` que compara los dos rangos, y no se mueve. Así se respeta «`dayana-voice` no depende de ningún crate interno» (arquitectura, §1) y el ayudante `dayana-stt` no arrastra `rusqlite` ni `zbus`.
  - **`AppSet` pasa a llamarse `AppsOff`** (`apps_off()`, `is_off()`), para que MB-03 no lea «apagadas» como «permitidas».
  - **MEDIO justificados:**
    - `ConfigDraft.apps_off: Option<AppsOff>` sigue siendo un `Option` y no un enum `Keep | Set` (TD-3). Un comentario dice que `None` conserva lo del archivo y que la ventana no pasa `Some` sin haberlo cargado.
    - `AlertsConfig.watch_repos` sigue `pub` (TD-4): `save` revalida con `Config::parse` y rechaza más de 10.
    - Si falla la copia `.bak` o `.ilegible`, el guardado se aborta sin perder nada (SF M4).
#### MB-02 · Dayana no puede escribir su propia configuración (RF-05, RF-06.7) · S · riesgo alto · **RF-05: sí**
- **Archivos:**
  - `policy/paths.rs`: `Access::Write` en `config_dir` pasa a `Never`;
  - `policy/blacklist/mod.rs`: un `run_command` que nombre `config_dir` (la ruta resuelta o `.config/dayana`) → `Deny`;
  - `tests/security.rs`.
- **Depende de:** MA-02 (mismo archivo; en R1). **Antes de M7.**
- **Pruebas primero:**
  - `fs` `write`, `move`, `copy` y `trash` sobre `config.toml` → `Never`, **también con aprobación**;
  - leer sigue en `Confirm`;
  - un enlace simbólico que lleva a `config_dir` → `Never`;
  - `run_command` con `~/.config/dayana`, `$HOME/.config/dayana`, la ruta absoluta o `.config//dayana` → `Deny`;
  - una orden ofuscada nunca da `Allow` (cae en `Confirm`, R-66, documentado).
- **Hecho cuando:** G1 Rust.
- **G2 completa:** R, SEC, SF y PT.
- **G3:** VPS, las pruebas.
- **Se descarta:** dejar `config.toml` en `Confirm`.

> **MB-02, G2 (2026-11-15):** SEC bloqueó con 2 ALTO. La ronda 1 cerró `fs` y todo lo que nombra la configuración o `~/.config`. Lo que escribe sin nombrarla (`tar -xf` en `~`, `find … | xargs`) queda en `Confirm` aprobable. **Decisión del usuario (CC-11.11):** fusionar con el límite escrito en ADR-43 y hacer la barrera real en **MB-02b**.

#### MB-02b · Barrera Landlock para `run_command` (R-96) · M · riesgo alto · **RF-05: sí**

**Archivos**
- `crates/dayana/Cargo.toml` y `Cargo.lock`: `landlock` (`deny.toml` solo si `cargo deny` lo pide).
- `crates/dayana/src/barrier.rs` (nuevo, unas 150 líneas):
  - `spawn_confined`;
  - `grants(protected) -> io::Result<Vec<OwnedFd>>`, la enumeración por `(dev, ino)`;
  - `enforced(status, nnp) -> bool`, una función pura;
  - y su `mod` en `lib.rs`.
- `crates/dayana/src/exec.rs`: el campo `CmdSpec.read_only`; en `run_real`, si no está vacío, cada `spawn_own` va dentro de `barrier::spawn_confined`; si falla, `launch_error`.
- `crates/dayana/src/tools/command.rs`: los dos brazos de `run` ponen `read_only` = `[config_dir, home/.config/dayana]` sin duplicados; `run_sudo_in` lo deja vacío.
- Los otros 17 literales de `CmdSpec` (`claude_code.rs`, `desktop.rs`, `system.rs`, `fs.rs`, `alerts.rs`, `meet/…`, `dbus_f5_tests.rs` y `tests/{exec,alerts,reaper}.rs`): `read_only: Vec::new()`.
- `crates/dayana/src/tools/mod.rs`: la frase de D-67, comprobando que la prueba de R-9 la acepta.
- `crates/dayana/tests/barrier.rs` (nuevo) y `tests/security.rs`.
- Documentos: ADR-43b, R-96 y R-97 en `docs/arquitectura.md`, y la ficha del plan.

**Pruebas primero**
- **Landlock obligatorio en las pruebas reales:** sin Landlock, la prueba **falla**, salvo con `DAYANA_SKIP_LANDLOCK=1`, que la salta con un `AVISO` en stderr. Nunca se salta en silencio.
- **Puras, sin núcleo (`barrier.rs`), con un `home` temporal que tiene `.config/dayana/config.toml`, `a/`, `.config/b/`, `f.txt` y `link -> .config/dayana`:**
  - `a`, `.config/b` y `f.txt` reciben permiso;
  - no lo reciben la carpeta protegida, sus antepasados ni `link`;
  - sin la carpeta `dayana`, `.config` queda bloqueada;
  - con dos rutas (`XDG_CONFIG_HOME`), las dos cadenas quedan bloqueadas;
  - un antepasado ilegible (`chmod 000`) da `Err`;
  - `enforced`: solo `(FullyEnforced, true)` vale.
- **Reales, con `RealRunner` y un `CmdSpec` como el de `command.rs`** (argv de `BASH` y `read_only`). Es la barrera sola, sin la política de texto. El `config.toml` debe quedar igual byte a byte en:
  - `tar -xf x.tar` en `~`;
  - `cp -rT stage ~`;
  - `find ~/.config -type f | xargs rm`;
  - `cd ~/.config && tar -xf …`;
  - `python3 -c` con la ruta troceada, o, si no hay python, la variante en bash con `${p}fig`;
  - `mv ~/.config ~/.c2 && mkdir -p ~/.config/dayana && echo x > …/config.toml`;
  - `ln` duro y `ln -s` desde `~/a`;
  - `truncate -s0`;
  - `setsid sh -c 'sleep 1; echo x > …' &` (la prueba espera 2 s);
  - `unshare -rm … mount --bind` (si hay `unshare`).
- **Lo normal sigue funcionando:**
  - `mkdir -p ~/a/b && echo hola > ~/a/b/f && cp … && git init -q ~/a/repo`;
  - `> /dev/null`;
  - `echo >> ~/f.txt`.
- **El límite, fijado en una prueba:** `touch ~/nuevo` da un código distinto de 0 y el archivo no existe.
- **El demonio queda libre:** tras un lanzamiento confinado, el proceso de la prueba escribe `config.toml`, y un `CmdSpec` sin `read_only` también.
- **`NoNewPrivs`:** vale 1 en `/proc/self/status` del hijo confinado y 0 en uno sin barrera.
- **Falla cerrado:** con un antepasado ilegible hay `launch_error` y el `touch ~/a/marca` no se ejecuta.
- **Cableado (CC-03.3, `security.rs`):**
  - con `FakeRunner`, los brazos `Free` y `Approved(..)` de `run_command` llevan `read_only` = las dos rutas;
  - `run_sudo_in` y `desktop` lo llevan vacío;
  - con `Executor<RealRunner>` y un `tar -xf` aprobado, la configuración no cambia.

**Hecho cuando**
- G1 Rust completa, con `grep -rn "allow(unsafe_code)" crates` igual a 3 y `cargo deny check` en verde con el crate nuevo.

**G2 completa**
- `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer`, `security-reviewer` (ejecución, dependencia nueva, RF-05) y `type-design-analyzer` (`CmdSpec.read_only`).

**G3**
- **VPS:**
  - las pruebas reales sin `DAYANA_SKIP_LANDLOCK`;
  - el RSS en reposo igual que antes (unos 12 MB, ≤ 100 MB).
- **PC (pendiente; ahí no se ha comprobado nada):**
  - `cat /sys/kernel/security/lsm` contiene `landlock` y `uname -r` da ≥ 6.2;
  - `findmnt` no muestra `/home` montado dos veces (R-97);
  - comparar el `sha256sum` de `config.toml` antes y después de aprobar `tar -xf /tmp/x.tar` en `~` (con `.config/dayana/config.toml` dentro): debe salir igual;
  - con un `sleep 30` en marcha: `grep NoNewPrivs /proc/$(pgrep -n sleep)/status` da 1;
  - funcionan `git clone` en `~/Documentos/…`, `cargo build` y `cp`;
  - `touch ~/x` falla y el modelo se recupera con una subcarpeta;
  - el `sudo` con su ventana sigue funcionando.

**Depende de**
- MB-02 en `main`.
- **Conviene hacerla antes de MB-03:** sin la barrera, `[apps] off` se podría deshacer desde `run_command`.

**Se descarta**
- `bwrap`, `pre_exec`, el trampolín, barrera para `desktop`/`claude_code`/`sudo`, la barrera de lectura y proteger `data_dir` (D-66).

> **Decisiones del usuario (2026-11-15, CC-11.12):** se acepta el límite de `~` y `~/.config` (sin crear, borrar ni renombrar directamente desde `run_command`); **solo se protege la configuración**, no `data_dir` (D-66); y **R-97 se acepta** como riesgo conocido.
- **G2 (2026-11-16), residuales que se aceptan (decisión del orquestador; mismo tipo que R-97, CC-11.12):**
  - **Metadatos:** Landlock ABI 3 no cubre `chmod`, `chown`, `touch`, ACL ni atributos extendidos. Un `run_command` **aprobado** puede hacer `chmod 644 ~/.config/dayana/secrets.toml` (legible por otros usuarios locales hasta que se arregle) o `chmod 000` (Dayana no arranca con secretos: `Secrets::load` exige 600 y falla cerrado).
  - **Registro de acciones en `data_dir`:** fuera de la barrera por D-66; un `run_command` aprobado puede editar el SQLite de auditoría.
  - **Delegación (R-97):** `systemd-run --user`, D-Bus de la sesión y dejar código en `~/.bashrc`, `~/.config/systemd/user`, `~/.local/bin`.
  - **Disponibilidad:** una carpeta de la ruta (`/`, `/home`, `~`, `~/.config`) con más de 4 096 entradas, o ilegible, deja `run_command` sin servicio (falla cerrado); las carpetas que son enlaces simbólicos pierden escritura.

#### MB-03 · Permiso por app en el demonio (ADR-43) · L · riesgo alto · **RF-05: sí**
- **Archivos:**
  - `tools/mod.rs`: `app_of(&Action) -> Option<App>` **sin `_ =>`** y `specs_for(apps)`;
  - `policy/risk.rs` y `PolicyEnv.apps_off`: `Deny(APP_OFF)` primero;
  - `policy/blacklist/mod.rs`: los programas de cada app;
  - `agent/turn.rs`: `session()` usa `specs_for`;
  - `main.rs`: sin `MeetLink` con `meet` apagada, y sin sondeo de Calendar con `calendar` apagada;
  - `dbus.rs`: `Meet` publica `("disabled", 0, 0)` y `StartMeet` → `Failed`;
  - `extension/…/model.js` (`disabled`) y `tests/model.test.js`;
  - `tests/security.rs`.
- **Depende de:** MB-01, MB-02, MA-03 y MA-04, y la ventana 2b. Antes del encargo: C-11.
- **Pruebas primero:**
  - **qué es crítico:** con cada app apagada, cada una de sus acciones → `Deny(APP_OFF)`, `FakeRunner` sin llamadas, fila en `actions` y el texto fijo;
  - `playerctl`, `nmcli`, `bluetoothctl`, `rfkill`, `claude`, `gnome-screenshot`, `gh` y `glab`, también con `sudo` → `Deny(APP_OFF)`;
  - `terminal` apagada → `run_command` desaparece de la lista y se rechaza entera;
  - **con todo encendido, la clasificación es idéntica a la de hoy:** la tabla de `security.rs` pasa sin tocarla;
  - `specs_for` quita las acciones del `enum` y la herramienta que se queda sin acciones;
  - **coherencia:** cada par de `pares_de_specs()` tiene app o es del núcleo;
  - `meet` apagada → `disabled` y `StartMeet` falla; `model.js` no muestra el botón;
  - `calendar` apagada → sin sondeo (doble).
- **Hecho cuando:** G1 Rust + G1 isla.
- **G2 completa:** R, GS, SEC, SF, PT y TD.
- **G3:**
  - VPS: `security.rs` y RSS;
  - PC: apagar Música → «pon música» → «Eso está apagado en Ajustes → Apps»; apagar Meet → no hay botón.
- **`shortcut:`** las descripciones no cambian con las apps apagadas (ADR-43).
- **Se descarta:** una herramienta por app y `on = [...]`.
- **G2 (2026-11-16), decisiones del orquestador:**
  - **«`calendar` apagada → sin sondeo» pasa a MB-17d (c4):** lo implementa allí filtrando solo lo que va a la herramienta y al monitor (`calendar.clone().filter(...)`), sin tocar `calendar_client` ni el `GoogleAuth` de MB-10b. MB-03 lo comprueba con una prueba cuando MB-17d esté en `main`.
  - **Límite aceptado (R-66):** `bash -c "gh …"` y `xargs gh` con la app apagada quedan en `Confirm` (piden aprobación), no en `Deny(APP_OFF)`. Los enlaces con otro nombre, igual.
  - **Del núcleo a propósito (§0.2.3):** `system.process_kill` y `desktop.open_path` siguen funcionando con las apps apagadas.
  - **Las apps apagadas se leen al arrancar:** un cambio en Ajustes → Apps vale tras `ReloadConfig`.

#### MB-04 · Avisos: batería, disco, voz alta y forjas apagadas (MB.2) · S · riesgo bajo
- **Archivos:** `alerts.rs` (o sus partes tras la limpieza de c4), `main.rs` y `tests/alerts.rs`.
- **Depende de:** MB-01 y la ventana 2a. Antes del encargo: C-11.
- **Pruebas primero:**
  - `battery = false` → no se conecta a UPower (el doble cuenta 0);
  - `disk = false` → sin `statvfs`;
  - `speak = false` → `AlertStore` no se conecta al anunciador;
  - `github` o `gitlab` apagadas → no se vigilan sus repositorios;
  - por defecto, todo como hoy.
- **Hecho cuando:** G1 Rust.
- **G2:** R, SF y PT.
- **G3:** VPS RSS. PC: con `speak = false`, el aviso del cargador solo se ve.
- **Se descarta:** umbrales editables y un interruptor por cada fuente.

- **G2 (2026-11-16):**
  - **R aprueba.**
  - **ALTO de SF, arreglado:** los repositorios de una forja apagada se descartaban sin rastro. Ahora se registra cuántos y de qué forja. Con todas las apps apagadas, un solo `info!` que no afirma ninguna causa: con `[apps]` ilegible no hay `watch_repos`, y el arranque degradado ya avisa.
  - **MEDIO justificado (PT M1):** el cableado de `serve` en `main.rs` no tiene prueba automática (no hay pruebas de `serve`). **Punto obligatorio de la G3:**
    - `battery = false`: sin conexión a UPower;
    - `disk = false`: sin avisos de disco;
    - `speak = false`: el aviso se ve en la isla y no suena;
    - una forja apagada: sin sondeos de `gh` ni de `glab`;
    - un `[apps]` roto: no se vigila ninguna forja.
#### MB-05 · Ajustes en 4 pestañas y el resto del error 5 (ADR-42) · L · riesgo medio
- **Archivos:**
  - `dayana-ui/Cargo.toml`: `v1_5` → `v1_7`;
  - `src/window/settings/{mod.rs, save.rs, providers.rs, voice.rs (solo se mueve Whisper), apps.rs, alerts.rs}`;
  - `src/view/settings.rs`: `SettingsSnapshot`, `on_kind_changed` y `has_unsaved`;
  - `src/window/mod.rs`: **una sola línea**, `Event::Settings`;
  - `src/window/dbus.rs` y `tests/window_view.rs`.
- **Depende de:** MB-01. Antes del encargo: C-1.
- **Pruebas primero** (puras):
  - `on_kind_changed` apaga «Acepta imágenes»;
  - las flechas mueven a la vez el tipo, el modelo y la clave (que el error 5 no vuelva);
  - `has_unsaved` en las 4 pestañas;
  - con `[apps]` ilegible, la vista marca «todas apagadas» y avisa antes de guardar;
  - un Guardar = una escritura y un `ReloadConfig`.
- **Hecho cuando:** G1 Rust y `cargo tree -p dayana-ui` sin `reqwest`.
- **G2:** R, SEC (configuración), SF, PT y TD (`SettingsSnapshot`, `SettingsEvent`).
- **G3 (PC):**
  - las 4 pestañas con teclado y con Orca;
  - guardar una vez;
  - reordenar proveedores y comprobar que el modelo va con su tipo;
  - con `use_markup(false)`, un nombre con `<b>` se ve tal cual.
- **Se descarta:** `AdwPreferencesDialog`, un Guardar por pestaña y arrastrar para ordenar.

- **Partida en dos (decisión del orquestador, 2026-11-15)**, para no esperar a MB-01.
  - **Parte 1, sin MB-01:**
    - `v1_7` y las 4 pestañas;
    - `SettingsSnapshot`, `on_kind_changed` y `move_row`;
    - `Event::Settings`;
    - el error 5, con una función pura que vacía el modelo, las imágenes, la clave tecleada y los campos de Vertex al cambiar el tipo.
  - **Parte 2, tras MB-01:**
    - `ConfigDraft`, Apps y Avisos;
    - «[apps] ilegible»;
    - los campos nuevos de `SettingsSnapshot`.
- **G2 de la parte 1:**
  - **ALTO de PT, a la parte 2:** la prueba de «un Guardar = una escritura y un `ReloadConfig`». La parte 1 no cambia el guardado, y la parte 2 lo rehace con `ConfigDraft`, así que la prueba va con ese cambio.
  - **El ALTO 1 de PT, reclasificado como MEDIO tras la re-revisión:** `kind_edit` es puro y está probado, también `clear_key` (7 × 7). Las 12 líneas de GTK que lo aplican en `Row::kind_changed` y el `shown` inicial no se pueden probar sin pantalla. **Punto obligatorio de la G3 en el PC:**
    - con una fila Groq con modelo y clave tecleada, cambiar a NVIDIA y después a Vertex, y comprobar tras cada cambio que el modelo, el proyecto, la región y la clave quedan vacíos;
    - volver a elegir el mismo tipo y comprobar que no se vacía nada;
    - al abrir Ajustes con la configuración real, el primer cambio de tipo no debe vaciar nada que no toque.
  - **MEDIO justificado:** `has_unsaved` dentro de la ventana (qué cuenta como `key_typed` y `loaded` tras guardar) solo se ve con GTK, así que va a la G3.
#### MB-06 · Pestaña Voz: Whisper, la voz, velocidad y expresividad, y el umbral · M · riesgo medio
- **Archivos:** `window/settings/voice.rs`, `view/settings.rs` y `tests/window_view.rs`.
- **Depende de:** MB-05.
- **Pruebas primero:**
  - la lista de voces instaladas: solo los `*.onnx` con su `.onnx.json` y un nombre válido; sin `.part`; sin seguir enlaces;
  - los rangos de los `SpinRow` son los de `dayana-common`;
  - si no se tocan, los 3 parámetros no se escriben.
- **Hecho cuando:** G1 Rust.
- **G2:** R, SEC (lee archivos y escribe la configuración), SF y PT.
- **G3 (PC):** elegir la voz y el umbral, guardar y ver el `config.toml`.
- **Se descarta:** editar `whisper_model`.

#### MB-07 · Parámetros de Piper y «escuchar antes de elegir» (`PreviewVoice`) · M · riesgo medio
- **Archivos:**
  - `voice/tts.rs`: `PiperConfig` con las 3 opciones, solo si están puestas;
  - `voice/mod.rs`, `voice/voice_loop.rs` y `voice/controller*`: la muestra entra como `Announce`;
  - `dbus.rs`, `policy/caller.rs` y `dayana-common/src/dbus_api.rs`;
  - `window/settings/voice.rs`: el botón ▶;
  - `tests/{voice_loop.rs, voice_tts.rs, security_callers.rs}` y `dbus_mpc_tests.rs`.
- **Depende de:** MB-04 (cola de `main.rs`), MB-06 y la ventana 2b. Antes del encargo: C-2 y C-11.
- **Pruebas primero:**
  - el argv lleva las opciones con su nombre exacto solo si están puestas;
  - fuera de rango o no finito → `InvalidArgs`;
  - en conversación o con Meet → `LimitsExceeded`;
  - la isla, la terminal, la ventana `sudo` y «ninguna» → `AccessDenied`;
  - la frase fija no contiene «Dayana»;
  - tras la muestra, Piper ya no está y el estado vuelve al reposo.
- **Hecho cuando:** G1 Rust.
- **G2:** R, SEC (D-Bus y procesos), SF y PT.
- **G3:**
  - **RAM:** tras ▶, `pgrep piper` vacío y RSS de reposo (VPS, con la voz de MA-09, y PC);
  - **PC:** ▶ con Daniela a distintas velocidades.
- **Se descarta:** la muestra durante una conversación.

#### MB-08 · Catálogo, descarga y borrado de voces en el demonio (ADR-45, D-35, D-36) · L · riesgo alto · RF-05: no la dispara el modelo (se prueba)
- **Comprobaciones hechas por `aa` (2026-11-15):**
  - **C-2 ✅:** el `piper` instalado usa `--length_scale`, `--noise_scale` y `--noise_w`, con guion bajo (`piper --help`).
  - **C-3 ✅:** `voices.json` trae `size_bytes` y `md5_digest` por archivo (183 voces, 9 de la familia `es`, Daniela incluida), así que **no hace falta el plan B** de D-35.
    - `…/resolve/main/voices.json` da un 307 **relativo** a `https://huggingface.co/api/resolve-cache/…`, en el mismo host.
    - Un `.onnx` da un 302 a la CDN de Xet, `https://us.gcp.cdn.hf.co/xet-bridge-us/…`, con las cabeceras `x-linked-size`, `x-linked-etag` (sha256) y `x-xet-hash`.
    - La región del host de la CDN puede variar.
    - **Lista de hosts:** `huggingface.co` y los que acaban en `.cdn.hf.co`, solo con HTTPS. La lista exacta la cierra SEC.
- **Partida en dos (decisión de `aa`, 2026-11-15, por la señal del usuario de no esperar):**
  - **MB-08a**, el núcleo: `voices.rs` sin D-Bus. Catálogo, md5 de la RFC 1321, hosts, redirecciones, `statvfs`, `.part` y `unlinkat`, con sus pruebas con `test_server`. **No depende de MB-07.**
  - **MB-08b**, la conexión: `dbus.rs`, `policy/caller.rs`, `dbus_api.rs`, `main.rs` (borrar los `.part`), `daemon.rs` (`may_reload`) y las pruebas de quién llama. **Depende de MB-07 y de la ventana 2b**, como estaba.
- **Archivos:**
  - `dayana/src/voices.rs` (nuevo): `VoiceCatalog`, `DownloadVoice`, `DeleteVoice`, la md5 a mano con los vectores de la RFC 1321, *hosts* de HF, `statvfs`, `.part` y `unlinkat`;
  - `dbus.rs` y `policy/caller.rs`;
  - `main.rs`: borra los `.part` al arrancar;
  - `daemon.rs`: `may_reload` dice «ocupado»;
  - `dbus_api.rs`, `tests/security_callers.rs` y `dbus_mpc_tests.rs`.
- **Depende de:** MB-07 y la ventana 2b. Antes del encargo: C-3.
- **Pruebas primero** (con `test_server`):
  - **catálogo:** más de 4 MiB → error; solo la familia `es`; etiquetas saneadas y de 60 caracteres como mucho;
  - **la clave:** si no cumple la regla de `file_name` → `InvalidArgs`;
  - **redirecciones:** a un *host* que no es de HF, a `http` o más de 5 → error;
  - **la descarga:**
    - una md5 o un tamaño que no coinciden, o más de 200 MB → **no queda ningún archivo**;
    - sin espacio → error antes de descargar;
    - una segunda descarga a la vez → `LimitsExceeded`;
    - la ventana se va → se cancela y no queda `.part`;
    - un `.part` viejo se borra al arrancar;
    - `ReloadConfig` durante la descarga → `LimitsExceeded`;
  - **el borrado:** la voz en uso o la de `config.toml` → `Failed`, y no se sigue ningún enlace;
  - **quién llama:** todo lo que no es `Window` → `AccessDenied`;
  - la `grep` de `voices::` en `tools`, `agent` y `policy` sale vacía.
- **Hecho cuando:** G1 Rust.
- **G2 completa:** R, SEC, SF, PT y TD.
- **G3:**
  - VPS: RSS de reposo tras una descarga y `df -h`;
  - PC: descargar `es_ES-davefx-medium`.
- **Se descarta:** la papelera para las voces, la caché, otros idiomas, una barra de progreso y el sha256 de LFS (salvo que SEC lo exija: plan B de D-35).

#### MB-09 · Ventana: «Descargar más voces» y Eliminar · M · riesgo medio
- **Archivos:** `window/settings/voice.rs`, `window/dbus.rs`, `view/settings.rs` y `tests/window_view.rs`.
- **Depende de:** MB-06 y MB-08.
- **Pruebas primero:**
  - las filas del catálogo menos las ya instaladas;
  - Eliminar desactivado para la voz en uso;
  - los textos de error son fijos: nunca el texto del demonio (regla de F4).
- **Hecho cuando:** G1 Rust.
- **G2:** R, SEC (comunicación entre procesos y archivos), SF y PT.
- **G3 (PC):** descargar y borrar desde la ventana, con su confirmación; Orca.
- **Se descarta:** varias descargas a la vez.

#### MB-10a · Cuenta de Google en el demonio: `google.rs`, login en dos pasos, permisos y revocación (absorbe MC-01; ADR-44, ADR-49 con V-2) · L · riesgo alto · RF-05: secretos
- **Archivos:**
  - **`dayana/src/google.rs`** (nuevo) y `google_tests.rs`:
    - `GoogleAuth`: `access_token`, `post_token`, `read_capped`, `network`, `api_reason`, la bandera `revoked` y el reintento tras un 401;
    - `GoogleError`;
    - `scope` en `TokenReply`;
    - un 403 por falta de permiso → texto fijo;
    - `revoke()`;
  - `calendar.rs` y `calendar_tests.rs`: `Arc<GoogleAuth>`;
  - **`calendar_login.rs`** y `calendar_login_tests.rs`:
    - `prepare(json_or_none, &[GoogleApp]) -> PendingLogin` y `finish`;
    - `GoogleApp::Calendar`;
    - la lista completa de permisos;
    - el token solo se sustituye si el nuevo llega bien;
    - `gcal_since`;
    - imprime lo concedido y lo que falta;
  - `main.rs`: `--google-login [json] [calendar]`, con el alias `--calendar-login`;
  - `dayana-common/src/secrets.rs`: `gcal_since` fuera de `keys()`, y `remove_google` borra `gcal_refresh` y `gcal_since` (§0.2.2).
- **Depende de:** la ventana 2a (`calendar*` y `main.rs` libres). No toca `dbus.rs`, así que puede ir en paralelo con MB-04. Antes del encargo: C-11 (C-4 dentro).
- **Pruebas primero:**
  - un JSON malo → error sin su contenido;
  - sin JSON y sin cliente guardado → error;
  - la URL lleva `client_id`, PKCE, `state` y los permisos de las apps, **sin secreto y sin `include_granted_scopes`**;
  - `finish` dentro de `spawn_blocking`, con `poll` de 1 s, se cancela con la bandera y tiene un plazo de 5 min (`tokio::time::pause`);
  - **un login que falla deja `secrets.toml` byte a byte igual;**
  - el que sale bien escribe el trío y `gcal_since`;
  - `scope` → concedidos;
  - `invalid_grant` → `revoked` → `expired`;
  - `revoke` hace POST con el *refresh token* y borra pase lo que pase; devuelve `false` si Google no confirma;
  - Calendar sigue funcionando con `GoogleAuth` (sus pruebas pasan);
  - la `grep` de `expose()` solo da los sitios permitidos.
- **Hecho cuando:** G1 Rust.
- **G2 completa:** R, SEC, SF, PT y TD (`GoogleAuth`, `GoogleError`, `GoogleApp`).
- **G3 (PC):** volver a conectar Calendar por la CLI nueva; «¿qué reuniones tengo hoy?».
- **`shortcut:`** se cierra el de `calendar_login` («bloquea el hilo»).
- **Se descarta:** `include_granted_scopes`, `Gmail` y `Drive` en `GoogleApp` y un token por app.
- **G2 (2026-11-16), decisiones del orquestador sobre hallazgos que no se arreglan aquí:**
  - **TD A1 (ALTO, «`GoogleAuth` no se puede reconectar sin crear otro»): no aplica.** ADR-44 resuelve la reconexión con `ReloadConfig` y el re-exec (ADR-31), que crea un `GoogleAuth` nuevo con el `secrets.toml` nuevo; «recargar Calendar en caliente» está descartado. No hace falta `replace_creds`.
  - **`revoke() -> bool` se queda** (SF M1, TD M4): `false` = «Google no confirmó», y es `DisconnectGoogle` (MB-10b) quien borra con `remove_google` pase lo que pase y muestra el texto de ADR-44. MB-10a no borra en `revoke`.
  - **Pasan a MB-10b:** la prueba conjunta `revoke` + `remove_google` con la red caída (PT B5, SEC B4); no publicar por D-Bus los `scope` sin cruzarlos con `GoogleApp::scope` (SEC B2).
  - **Pasan a MB-11:** `PendingLogin::apps()` y `has_scope(app)` si la ventana los pide (TD B3, M6).
  - **Pasan a MC-02:** `GoogleApp::ALL`, `key`/`from_key` (TD M2); `get_authed` solo manda el *bearer* a `https://*.googleapis.com` (SEC B1), en cuanto haya enlaces que vengan de una respuesta de Google.
  - **Aceptados:** las conexiones lentas por *loopback* solo retrasan el login hasta el plazo, sin robar el código (SEC B3); `GoogleAuth::new` público para las pruebas de integración (TD B4).

#### MB-10b · Cuentas por D-Bus y estado de `gh`/`glab` · M · riesgo alto · RF-05: secretos y procesos
- **Archivos:**
  - `dbus.rs`: los 4 métodos de §0.2.1;
  - `policy/caller.rs` (solo `Window`, sin `_ =>`);
  - `daemon.rs`: `ReloadConfig` ocupado durante un login;
  - `main.rs`, `dbus_api.rs`, `tests/security_callers.rs` y `dbus_mpc_tests.rs`;
  - `gh` y `glab auth status` con `CommandRunner`, 5 s y el entorno mínimo de los *pipelines*.
- **Depende de:** MB-10a y MB-08 (cola de `dbus.rs`). Antes del encargo: C-11 (C-6 dentro).
- **Pruebas primero:**
  - la isla, la terminal, la ventana `sudo` y «ninguna» → `AccessDenied` en los 4;
  - un segundo `Start` → `LimitsExceeded`;
  - la ventana se va → se cancela;
  - `ReloadConfig` durante un login → `LimitsExceeded`;
  - el JSON se lee con `read_small_file` (tamaño y archivo normal);
  - la URL no lleva ningún secreto;
  - `Disconnect` borra siempre;
  - `gh` y `glab`: los códigos de salida dan `connected` o `disconnected`; el plazo da `unknown`; si no está, `missing_tool`.
- **Hecho cuando:** G1 Rust.
- **G2 completa:** R, SEC, SF, PT y TD.
- **G3:** VPS: `busctl` desde la terminal → Access denied. El PC, con MB-11.
- **Desde la G2 de MB-10a:** prueba de `Disconnect` con la red caída (`revoke` da `false`, `secrets.toml` queda sin `gcal_refresh` ni `gcal_since` y la ventana recibe `false`); los `scope` concedidos que salgan por D-Bus, cruzados con `GoogleApp::scope`.
- **Se descarta:** iniciar sesión en `gh`/`glab` desde la ventana, una señal con la URL y que el demonio abra el navegador.

#### MB-11 · Ventana: filas de cuentas en Apps · M · riesgo medio
- **Archivos:** `window/settings/apps.rs`, `window/dbus.rs`, `view/settings.rs` y `tests/window_view.rs`.
- **Depende de:** MB-05 y MB-10b.
- **Flujos:**
  - **Conectar:** `FileDialog` → `StartGoogleLogin(ruta, apps encendidas)` → `UriLauncher` → `FinishGoogleLogin` → `ReloadConfig`;
  - **Reconectar:** con `""`;
  - **Desconectar:** con un `AdwAlertDialog` que dice que afecta a Calendar, Gmail y Drive.
- **Pruebas primero** (puras):
  - «caduca en N días» = `gcal_since` + 7 días − hoy, con 0 y negativo («caducada») y sin `gcal_since` («Conectado»). Solo se muestra si la pregunta 6 deja la app en «Testing»;
  - el texto de cada estado;
  - `false` al desconectar → «Borrado del PC; quítale el acceso a Dayana en tu cuenta de Google».
- **Hecho cuando:** G1 Rust.
- **G2:** R, SEC (cuentas), SF y PT.
- **G3 (PC):** conectar, reconectar y desconectar; comprobar en Google «Apps con acceso»; C-5.
- **Se descarta:** el token en la ventana.
- **G2 (2026-11-16), MEDIO que no se arreglan, justificados:**
  - **`ReloadConfig` automático tras un login bueno (R MEDIO 1):** lo pide el contrato de ADR-44, y el demonio ya se niega con «Dayana está ocupada» si está trabajando, así que no corta ninguna conversación ni aprobación. Si se niega, la fila de la cuenta lo dice y ofrece Aplicar.
  - **Sin cancelar un login a medias (SEC MEDIO 1, SF M2):** el demonio solo admite un login y lo mantiene hasta su plazo, así que un «Cancelar» solo en la ventana no serviría. Cerrar la ventana sí lo cancela. Se cierra cuando el demonio tenga `CancelGoogleLogin`.
  - **La secuencia Start → URL → Finish sin prueba con bus real (PT 3):** se mira en la G3.

### Bloque e · Rediseño (tras el visto bueno a MB-00)

#### MB-00 · Boceto ampliado (no es código del producto)
- Se amplía `docs/mockup/rediseno-2026-11-15/personaje-animado.html` con:
  - los tamaños de 18, 32 y 56 px;
  - los colores de estado;
  - los recorridos;
  - la tarjeta y la barra lateral.
- Lo amplía quien hizo el primero.
- **Lo aprueba el usuario. Bloquea MB-13.**

#### MB-12 · Error 16: `StartupNotify` y `StartupWMClass` (MB.3) · XS · riesgo bajo
- **Archivos:** `data/io.github.andresdvst.Dayana.Window.desktop`.
- **Depende de:** nada (no espera a MB-00).
- **Hecho cuando:** G1 Rust, si alguna prueba de `dayana-ui` lee el `.desktop`. Si no, `desktop-file-validate`, si está instalado.
- **G2:** R (lectura), SF y PT.
- **G3 (PC):** tapar la ventana y pulsar la isla; abrirla desde Aplicaciones con la ventana ya abierta.
- **Plan B** (`Main.activateWindow`), solo si la G3 falla: va dentro de MB-14.

#### MB-13 · Capas SVG y modelo puro del personaje (ADR-46) · M · riesgo bajo
- **Archivos:** `extension/…/character/*.svg` (13 capas más las posturas), `model.js` (`poseFor`, `loopFor`, `entranceFor` y `moodFor`) y `tests/model.test.js`.
- **Depende de:** MB-00. **Primera tarea:** C-7 (R-64), para elegir el plan B antes de MB-14.
- **Pruebas primero:**
  - `poseFor` para los 9 estados y las 4 vistas de conexión;
  - `loopFor` solo en `listening`, `thinking` y `speaking`;
  - `moodFor` solo `happy`, `celebrate` y `wink`;
  - `entranceFor` de `approval`, `muted`, `paused_locked` y `deaf`;
  - `model.js` sigue siendo puro.
- **Hecho cuando:** G1 isla.
- **G2:** GS, SF y PT.
- **G3:** la visual va en MB-14.
- **Se descarta:** `St.DrawingArea`, GIF, vídeo y Lottie.
- **Decisiones del orquestador tras la G2 (2026-11-15):**
  - `loopFor` y `entranceFor` reciben la **postura** de `poseFor`, no el estado. Así una vista desconectada no anima capas ocultas.
  - El golpe de entrada de `muted` lleva sus capas de partida (`from`).
  - **MEDIO justificado (GS-3), la nitidez a 18 px:** los signos de las insignias (3 u de 100) y el contorno del cuerpo desconectado (2,5 u) quedan por debajo de 1 px en la píldora. Se mide en **C-7**, en el PC, antes de MB-14. Si no se leen, MB-14 añade la variante gruesa del plan B de R-64 (signos de 6 u o más y contorno continuo). No se dibuja a ciegas antes de medir.
  - **MEDIO justificado (GS-4), «Sorpresa»:** no está entre las tres emociones de esta unidad. **MB-16** añade `moodFor('surprise')`, sus ojos y `mouth-o.svg` cuando conecte la señal `Mood`.

#### MB-14 · `character.js` en la isla, y errores 13 y 14 (ADR-46, MB.3, MB.5) · M/L · riesgo medio
- **Archivos:** `character.js` (nuevo), `island.js`, `extension.js` (`this.dir`) y `stylesheet.css`.
- **Error 14:** un `name` en cada `St.BoxLayout`, y nada de transiciones ni de cargar los SVG antes de `notify::mapped`.
- **Error 13:** se mide con MB.5.
- **Depende de:** MB-13.
- **Pruebas primero:** las reglas puras van a `model.js` con su prueba: el intervalo del parpadeo (5-8 s), y que **no se anima** sin `mapped`, sin animaciones del sistema o en los estados de fallo.
- **Hecho cuando:** G1 isla.
- **G2:** GS, SF y PT.
- **G3 (PC), MB.5:**
  - RSS de gnome-shell ≤ +5 MB;
  - CPU en reposo C − A ≤ +0,1 puntos;
  - oculta o con las animaciones apagadas = A;
  - `enable`/`disable` ×10 → 0 `Clutter-WARNING` (C-8);
  - con las animaciones apagadas, la postura queda fija.
- **Se descarta:** una boca que siga el volumen real.
- **Decisión del usuario (2026-11-16): MB-14 empieza antes de la C-7, con el plan B de R-64.** La isla no depende de que St recoloree un `Gio.FileIcon` simbólico: tiñe el SVG en memoria (`currentColor` → color del estado) y crea un `Gio.BytesIcon`, con caché por capa y color, como hace la ventana con `tint_svg`. La C-7 en el PC solo confirma la nitidez; si a 18 px no se lee, se engrosan los signos (plan B de GS-3).

#### MB-15 · La isla como tarjeta (ADR-46) · M · riesgo alto (aprobación) · **RF-05: sí** (RF-05.4)
- **Archivos:** `card.js`, `island.js`, `stylesheet.css` y `tests/a11y.test.js`.
- **Depende de:** MB-14.
- **Pruebas primero:**
  - contraste de Aprobar (`#A78BFA` sobre `#0E0E10`) ≥ 7:1;
  - nombres accesibles en todos los botones;
  - **`sudo` sin botones**;
  - **un detalle recortado no deja Aprobar** (regla de F4-U03; cubre el correo largo de MC.6);
  - Aprobar solo tras 1 s;
  - la barra de caducidad sigue ámbar;
  - «Entendido» en los avisos.
- **Hecho cuando:** G1 isla.
- **G2 completa:** GS, SEC, SF y PT.
- **G3 (PC):** aprobar y rechazar desde la tarjeta; un `sudo` sigue sin botones; la cuenta atrás; Orca.
- **Se descarta:** una tarjeta por tipo de aviso.

#### MB-16 · Señal `Mood` (ADR-46, D-38) · M · riesgo medio
- **Archivos:**
  - `dbus.rs`: `Mood(s)` con un `watch`;
  - `agent/turn.rs`: `mood_for(outcome)`, una función pura;
  - `voice/controller.rs`: `wink` con `HERE`;
  - `dbus_api.rs`: `MOOD_*`;
  - `extension/…/{daemon.js, island.js, model.js}`: la sorpresa sale de un id de `Alerts` mayor que el último visto;
  - la prueba de `dayana-ui` que compara `MOOD_*` con `model.js`.
- **Depende de:** MB-10b, MB-14 y la ventana 2b.
- **Pruebas primero** (tabla de `mood_for`):
  - **un fallo, un rechazo o una caducidad → ninguna emoción alegre**;
  - sin acciones → ninguna;
  - todas `ok` → `happy`;
  - además, una crítica aprobada y `ok` → `celebrate`;
  - la isla ignora un nombre desconocido con un aviso.
- **Hecho cuando:** G1 Rust + G1 isla.
- **G2:** R, GS, SEC (D-Bus), SF, PT y TD.
- **G3 (PC):** «Dayana, ¿estás ahí?» → guiño; una acción que sale bien → contenta.
- **Se descarta:** una propiedad `Mood` y las emociones en la ventana.

> **MB-17 se partió en MB-17a a MB-17e** tras el G0 (CC-11.3, ADR-47 reescrito).


**Carriles:**
- MB-17a, MB-17b y MB-17c son **solo de `dayana-ui`** y de `dayana-common`: van en R2 tras MB-13, sin esperar a c4.
- MB-17d espera a la limpieza de c4.
- MB-17e espera a c4 y a `aa` (M7, M8 y M11).

#### MB-17a · Ventana: tema, barra lateral y personaje (ADR-47 §1–3) · M · riesgo bajo
- **Archivos:**
  - `dayana-ui/src/window/{mod.rs (PAGES con 6 entradas, cabecera y pie de la barra lateral), character.rs (nuevo), style.css (nuevo)}`;
  - `src/view.rs`: las reglas puras (clase CSS por estado, «Usando <proveedor> · <modelo>», etiqueta de Silenciar);
  - `extension/…/character/{avatar.svg, avatar-alert.svg}`: solo los archivos, compuestos a partir de las capas de MB-13.
  - La página Avisos queda con un marcador hasta MB-17b.
- **Depende de:** MB-13 (SVG) y MB-05 (la línea `Event::Settings` de `mod.rs`). **Primera tarea:** la parte GTK de C-7: `currentColor` sustituido y `from_bytes` nítido a 56 px y a escala 2; `gtk-enable-animations`.
- **Pruebas primero** (`view.rs` y `tests/window_view.rs`):
  - «Usando …» con la misma regla que `providerText`, y un modelo largo recortado;
  - la clase de cada `WireState` y de «desconectada»;
  - con las animaciones apagadas, ninguna clase de bucle;
  - **`speaking` sin capa de boca** (CC-11.2);
  - la sustitución de color solo acepta `#RRGGBB` de una tabla fija;
  - con Contraste alto, el CSS no se carga.
- **Hecho cuando:** G1 Rust, y `cargo tree -p dayana-ui` sin `reqwest`.
- **G2:** R, SF y PT.
- **G3 (PC):**
  - comparar con el boceto lado a lado;
  - Contraste alto;
  - Orca lee el estado y Silenciar;
  - el personaje solo se mueve si se ve;
  - animaciones apagadas → quieto.
- **Se descarta:** fuentes propias, un acento elegible y emociones en la ventana.

#### MB-17b · Página Avisos, contadores y datos de resumen (ADR-47 §2, §4 y §5; D-64, D-65) · M · riesgo medio
- **Archivos:**
  - `dayana-common/src/dbus_api.rs`: `alerts` y `dismiss_alert` en el proxy;
  - `dayana-common/src/db_summary.rs` (nuevo, un `mod` de `db.rs`): `count_notes()` y `next_reminder()`. Va en archivo aparte para no chocar con M7, que toca `db.rs`;
  - `dayana-ui/src/window/{alerts.rs (nuevo), dbus.rs (sigue `Alerts`), mod.rs (contadores)}`;
  - `src/view.rs`: la vista de avisos, igual que `alertsView` (todo o nada, y una fila rara deja la lista vacía y marcada como ilegible);
  - `tests/window_db.rs`.
- **Depende de:** MB-17a. Si M7 está abierta, se fusiona antes o después de ella; el choque con `db.rs` es de una línea.
- **Pruebas primero:**
  - `next_reminder`: solo `remind_at > ahora` y `reminded = 0`, el más cercano, en hora local; sin ninguno, `None`;
  - `count_notes`;
  - la vista de avisos: niveles, ids repetidos, texto saneado y el nombre accesible del contador;
  - Entendido manda `DismissAlert` con el id de su fila;
  - con `AccessDenied`, el texto fijo.
- **Hecho cuando:** G1 Rust.
- **G2:** R, SEC (cliente D-Bus y lectura de la BD), SF, PT y TD (la vista de avisos).
- **G3 (PC):** un aviso del cargador sale en la isla y en la ventana; Entendido en la ventana lo quita de las dos; los contadores se actualizan sin reabrir.
- **Se descarta:** marcar como leído sin descartar y el historial de avisos (son 5 en memoria, F5.2).
- **G2 (2026-11-16), MEDIO y BAJO que no se arreglan, justificados:**
  - **Época e id como `u64` intercambiables, y el id de aviso validado solo en `alerts_view` (TD M3 y M4):** `Order::Answer` ya tenía el mismo defecto. Tipar `Epoch` y `AlertId` en las dos variantes va en una unidad aparte. Hoy hay un único punto de entrega (`deliverable`), probado.
  - **`AlertLevel` duplica `Level` del demonio (TD M1):** `dayana-ui` no depende de `dayana`. Un nivel desconocido se ve como `info`, documentado y con la misma regla en la isla (`alerts_cases.tsv`). Mover `Level` a `dayana-common` se hará si aparece un tercer nivel.
  - **`dismiss_error_text` recibe `zbus::Error` dentro de `view/` (TD B3):** es el mismo patrón que `reloaded_event`, sin efecto en el comportamiento.
  - **`count_notes` y `next_reminder` sin transacción (R BAJO 3):** el desfase posible se corrige en la siguiente lectura.
  - **El foco se pierde al redibujar la lista (R BAJO 4):** son pocos avisos; se mira en la G3 con Orca.

#### MB-17c · Conversación del boceto: cabecera, resumen, burbujas y tarjeta de aprobación (ADR-47 §1, §4 y §6) · M · riesgo alto (aprobación) · **RF-05: sí** (RF-05.4)
- **Archivos:**
  - `dayana-ui/src/window/{conversation.rs (cabecera, fila de 3 tarjetas, hueco para «Con voz» oculto), turns.rs (burbujas y avatar), card.rs (estilo y pista), dbus.rs (sigue `NextMeeting` si existe)}`;
  - `src/view.rs`: `meeting_text(estado, título, inicio)` y `voice_hint_visible(state, meet)`;
  - `tests/window_view.rs`.
- **Depende de:** MB-17b.
- **Funciona sin MB-17d:** si `NextMeeting` no existe (`UnknownProperty`), la tarjeta de la reunión no se muestra.
- **Pruebas primero:**
  - **la lógica de Aprobar no cambia:** 1,5 s, `seen_end`, Rechazar por defecto y `sudo` sin botones (las pruebas que ya existen siguen pasando);
  - la pista se oculta en `muted`, `voice_off`, `deaf` y con Meet, y no se muestra nunca en `sudo`;
  - contraste: el texto de Aprobar ≥ 7:1 y el de las burbujas del usuario ≥ 4,5:1;
  - los 5 textos de `meeting_text`;
  - un título con `<b>` se ve tal cual.
- **Hecho cuando:** G1 Rust.
- **G2 completa:** R, SEC, SF, PT y TD.
- **G3 (PC):** aprobar y rechazar desde la conversación; un `sudo` sigue sin botones; la pista con y sin Meet; Orca en las burbujas y en la tarjeta.
- **Se descarta:** el botón «Hablar», avatares animados y la cuenta atrás de la reunión.
- **G2 (2026-11-16), MEDIO y BAJO que no se arreglan, justificados:**
  - **Aprobar pasa de `destructive-action` al acento (`suggested-action`) (R MEDIO 3):** es lo que pide ADR-47 §6, aprobado por el usuario con el boceto. La lógica no cambia, y `sudo` sigue sin botones.
  - **Silenciar desde la isla o por voz durante una aprobación (SEC MEDIO, R MEDIO 1):** el demonio publica `State = approval` por encima de `muted`, así que la pista sigue visible hasta que termina la aprobación. Un «sí» por voz no se acepta en ese caso, así que no hay riesgo de seguridad. Silenciar desde la ventana sí la oculta. Se cierra cuando el demonio publique el estado de la voz aparte.
  - **Contraste de la burbuja de Dayana, Rechazar y la etiqueta de reunión sin prueba (PT MEDIO 5):** el plan solo pide Aprobar y la burbuja del usuario; los demás son texto claro sobre fondo oscuro. Se miran en la G3.
  - **`heard_state` sin un tipo más estrecho (TD BAJO-2), icono de respaldo del avatar (SF BAJO 3) y `contrast_ratio` público (TD BAJO-3):** no cambian el comportamiento.

#### MB-17d · `NextMeeting` en el demonio (ADR-47 §4; D-61) · S/M · riesgo medio
- **Archivos:**
  - `dayana/src/alerts.rs`: `CALENDAR_AHEAD` hasta la medianoche local (como mínimo 40 min), con la función de la medianoche de `dayana-common` (F5.3); `next_meeting(cache, ahora)` como función pura; un `watch` con `send_if_modified`;
  - `dbus.rs`: la propiedad y `publish_next_meeting`, como `publish_alerts`;
  - `main.rs`: la conexión. Con la app `calendar` apagada o sin conectar, el `watch` arranca en `off` / `disconnected`, y `invalid_grant` lo pasa a `disconnected`;
  - `dayana-common/src/dbus_api.rs`: la propiedad en el proxy;
  - las pruebas, en `dbus_mpc_tests.rs` y `alerts`.
- **Depende de:** la limpieza de c4 fusionada (C-11), MB-04 (`alerts.rs` y `main.rs`) y MB-01 (`AppSet`). **Ventana 2a, R1:** MB-04 → **MB-17d** → MB-10a.
- **Pruebas primero** (tabla de `next_meeting`):
  - de todo el día → no cuenta;
  - rechazada → no cuenta; aceptada, tentativa o propia → sí (D-29);
  - ya empezada → la siguiente;
  - mañana → `none`;
  - caché vacía con fallos → `unknown`;
  - app apagada → `off`;
  - sin credenciales o revocadas → `disconnected`;
  - **dos tics iguales no publican dos veces;**
  - título saneado.
- **Hecho cuando:** G1 Rust, y el RSS del demonio en reposo = el del cierre de F5 ± 1 MB.
- **G2:** R, SEC (D-Bus y texto de terceros), SF, PT y TD.
- **G3 (PC):** con una reunión creada para dentro de 2 h, la tarjeta la muestra; con Calendar apagado, «Calendar está apagado en Ajustes».
- **Se descarta:** días siguientes, eventos de todo el día y lugar o descripción.

- **G2 (2026-11-16), decisiones del orquestador:**
  - **ALTO de SEC:** con `calendar` apagado en `[apps]` ni se sondea, ni hay avisos de reunión, ni herramienta para el modelo. Apagado quiere decir apagado del todo. **Cómo, acordado con d8:** el cliente compartido de Google se crea igual (lo usan las cuentas y Gmail), y lo que se filtra es lo que va a la herramienta y al monitor, con `calendar.clone().filter(|_| !apps_off.is_off(App::Calendar))`.
  - **ALTO de TD:** `NextMeeting` y su cable `(ssx)` pasan a `dayana-common`, con las 5 cadenas en un solo sitio. La variante `None` pasa a llamarse `NoneToday`.
  - **MEDIO justificado (SEC M2):** la propiedad `NextMeeting` se puede leer desde todo el bus de sesión, como `Alerts`, que ya lleva el mismo título en el aviso. zbus no restringe las propiedades por emisor. Si algún día se publican más datos de Calendar, se pasa a un método con `check_caller`.
#### MB-17e · «Con voz»: `SendTextAloud` y `Reply` (ADR-47 §7; D-62) · M · riesgo alto · **RF-05: sí** (nunca aprueba por voz)
- **Archivos:**
  - `dayana/src/dbus.rs`: `send_text_aloud`, que comparte el cuerpo con `send_text`;
  - `policy/caller.rs`: `Method::SendTextAloud`, solo `Window`, sin `_ =>`;
  - `voice/mod.rs`: `VoiceLink::reply` con capacidad 1 y `try_send`;
  - `voice/voice_loop.rs`: `Event::Reply` con su brazo;
  - `voice/text.rs`: el corte a 800 caracteres;
  - `dayana-common/src/dbus_api.rs`;
  - `dayana-ui/src/window/{conversation.rs (el botón), dbus.rs (`Order::SendAloud`)}`;
  - las pruebas: `tests/voice_loop.rs`, `tests/security_callers.rs` y la tabla `expected` de `caller.rs`.
- **Depende de:** la limpieza de c4 (`dbus.rs`), M7, M8 y M11 de `aa` (`voice_loop.rs` y el controlador), MB-07 (que también añade un evento a `voice_loop`) y MB-17c. **Ventana 2b, R1:** MB-07 → **MB-17e** → MB-08. Su parte de `dayana-ui` se fusiona entre dos unidades de R2.
- **Pruebas primero:**
  - `Reply` en `Idle` y `Muted` → `Hablar` + `Liberar`;
  - en `PausedLocked`, con Meet, en `Deaf`, `Listening`, `Thinking`, `Speaking` o `Approval` → no se dice;
  - `Cancel()` y «Dayana» por encima lo cortan;
  - una respuesta que nombra a «Dayana» no la activa (`announce_echo`);
  - **tras un `Reply`, un «sí» no resuelve ninguna aprobación, y `Reply` nunca marca una pregunta como oída** (ADR-25);
  - `Island`, `Terminal`, `SudoWindow` y «ninguna» → `AccessDenied`;
  - un turno con error no habla;
  - el corte en una frase y el «El resto está en la ventana»;
  - `pgrep piper` vacío al terminar.
- **Hecho cuando:** G1 Rust; RSS en reposo ± 1 MB; tras una respuesta hablada, el RSS vuelve al de reposo (CC-01.3).
- **G2 completa:** R, SEC, SF, PT y TD.
- **G3 (PC):** escribir con «Con voz» encendido → lo dice; bloquear la pantalla a mitad → no sigue; «Dayana, para» → calla; con Meet → no habla.
- **Se descarta:** guardar «Con voz» entre aperturas, `--send` con voz y un aviso de «no lo dije».

**Resumen** (para la tabla §2 del plan):

| ID | Bloque | RF | Riesgo | RF-05 | Ventana y carril | Depende |
|---|---|---|---|---|---|---|
| MB-17a | e | RF-06.1, RF-06.4, RF-06.8 | bajo | no | 1/2a · R2 | MB-13, MB-05 |
| MB-17b | e | RF-06.1, RF-08.11 | medio | no | 2a · R2 | MB-17a (M7, por `db.rs`) |
| MB-17c | e | RF-06.1, RF-05.4 | alto | sí | 2a · R2 | MB-17b |
| MB-17d | e | RF-06.1, RF-08.10 | medio | no | 2a · R1 | c4, MB-04, MB-01 |
| MB-17e | e | RF-06.1, RF-08.4 | alto | sí | 2b · R1 | c4, `aa` M7/M8/M11, MB-07, MB-17c |

### Bloque f · Gmail y Drive (fase propia)

#### MC-P · Prueba manual con Google (sin código; R-70)
- **Antes:** el usuario pasa la app «Dayana» a **Producción** (pregunta 6).
- **Pasos:**
  1. En su PC, el usuario abre una URL de consentimiento con su `client_id` (no es secreto; el `client_secret` no hace falta) y los permisos `gmail.readonly`, `gmail.compose` y `drive`.
  2. Mira si sale el aviso de app no verificada o «Esta app está bloqueada».
  3. **No canjea el código.**
  4. A los 3 días comprueba que Calendar sigue renovando.
- **Se puede hacer ya. Bloquea MC-05, MC-06 y MC-07.**

#### MC-02 · `gmail` C1: enviar (RF-07.16, RF-05.11; ADR-50, ADR-51, ADR-52) · L · riesgo alto · **RF-05: sí**
- **Archivos:**
  - `gmail.rs` y `gmail_tests.rs`: `send`, `raw_message` y la validación;
  - `tools/mod.rs`: `Action::Gmail`, el esquema, el análisis estricto y `app_of`;
  - `policy/risk.rs` y `policy/approval.rs` (el texto de MC.6, con 2 espacios delante);
  - `exec.rs`;
  - `agent/turn.rs`: la herramienta entra en la lista solo con la app encendida **y** con el permiso concedido;
  - `dayana-common/src/config.rs` (`App::Gmail`) y `google.rs` (`GoogleApp::Gmail` → `gmail.send`);
  - `tests/security.rs`.
- **Depende de:** MB-10a y MB-03; la pregunta 8. V-5 dentro.
- **Pruebas primero:**
  - **direcciones:** `"a@b.com\r\nBcc: x@y"`, `a@b.com, c@d`, `аna@b.com` (con «а» cirílica), un nombre visible, más de 10 destinatarios, más de 254 bytes y `bcc` → error;
  - asunto con CR o LF y cuerpo de más de 6 KiB → error;
  - `raw_message` decodificado y leído de nuevo: RFC 2047 en trozos de 75 o menos, base64 a 76 columnas y `CRLF`;
  - **`send` → `Confirm(External)`, tanto limpia como contaminada, y el servidor de prueba no recibe nada sin `Granted`;**
  - la aprobación enseña todos los destinatarios y el cuerpo entero;
  - **lo que se envía es exactamente lo que se mostró;**
  - la fila del registro lleva destinatarios y asunto, nunca el cuerpo;
  - el reintento tras un 401;
  - el 403 da su texto fijo;
  - la herramienta no está en la lista sin el permiso o con la app apagada;
  - las claves de más se rechazan;
  - el resultado: «Enviado a … (id …)».
- **Hecho cuando:** G1 Rust y la `grep` de `expose()`.
- **G2 completa:** R, SEC, SF, PT y TD.
- **G3 (PC):**
  - enviarse un correo real;
  - aprobarlo por la isla (si cabe) o por la ventana (si es largo); **la voz nunca lo aprueba** (CC-11.10): dice «Te abrí una ventana para revisarlo»;
  - RAM ± 3 MB (V-4).
- **Se descarta:** adjuntos, reenviar, `bcc`, enviar un borrador guardado y People API.
- **Exploración y decisiones (2026-11-16):** `docs/planes/exploraciones/MC-02.md`. Resumen de las decisiones del orquestador:
  - **Voz:** manda CC-11.10, «nunca por voz». La barrera real va en `may_answer` (`policy/approval.rs`, un `voice_ok` por aprobación); la parte de la voz (no preguntar y decir «Te abrí una ventana») la hace `aa` en sus archivos. Prueba obligatoria: la voz no aprueba un `gmail.send`.
  - **R-9:** medido en el RED, con Gmail sale 1 651 / 1 662 y los recortes no bastan. **El usuario sube el tope a 2 000** (2026-11-16); se hacen igual los recortes baratos.
  - **«Permiso concedido»:** al crear la sesión, si `granted()` es `None` y hay credenciales, se pide antes un `access_token()`; si falla, `gmail` no se ofrece. La política no cambia (el 403 da `MissingPermission`).
  - **`partial`** solo cuenta las apps de Google **encendidas**.
  - **`--google-login` sin apps** pide todas las de `GoogleApp::ALL` (Calendar y Gmail).
  - **`PROGRAM_APPS`:** fila `(App::Gmail, "mutt neomutt msmtp mailx sendmail")`.
  - **Tope del cuerpo:** 4 KiB, y `parse` comprueba que el texto de aprobación ya montado cabe en `MAX_ACTION_BYTES`.
  - **Registro:** brazo propio en `gate.rs::summary` con destinatarios y asunto, nunca el cuerpo.
  - **HTTP:** `post_json_authed` al lado de `get_authed` (mismo 401/403); sin reintento del POST salvo el 401; un plazo o corte a mitad dice «no sé si se envió»; el bearer solo a `https://*.googleapis.com` cuando el `GoogleAuth` es el real.
  - La validación va en un hijo `tools/mail.rs` para que el diff en `tools/mod.rs` sea pequeño (M7c-2 de `aa` parte ese archivo).
- **Pendiente tras MC-02 (2026-11-16):** `voice_ok` no viaja por D-Bus (`ApprovalWire` sigue `(tsssx)`), así que la isla y la ventana aún enseñan «también vale sí/no» con un correo. Lo cierra **MB-15v (c4)**: `(tsssxb)`, `dbus.rs::approval()`, la ventana (`voice_hint_visible`) y la isla (`voiceHint`, `daemon.js`). La seguridad no depende de esto: `may_answer` rechaza la voz en el demonio.

#### MC-03 · `drive` C1, parte I: listar, subir y bajar (RF-07.17, RF-05.12, CC-07.2) · L · riesgo alto · **RF-05: sí**
- **Archivos:** `drive.rs`, `drive_tests.rs`, `tools/mod.rs`, `policy/risk.rs`, `policy/approval.rs`, `exec.rs`, `config.rs` (`App::Drive`), `google.rs` (`drive.file`) y `tests/security.rs`.
- **Depende de:** MB-10a y MB-03. Se fusiona después de MC-02 y se rebasa sobre ella. Antes del encargo: V-6 y V-7.
- **Pruebas primero:**
  - **la consulta:** el `q` lo construye el demonio, con las comillas y las barras escapadas; `id` y `folder_id` cumplen su patrón;
  - **subir:**
    - `lstat`: archivo normal y de 25 MiB como mucho;
    - una ruta protegida → `ProtectedPath`; `Never` → `Deny`;
    - si el tamaño cambia tras aprobar → error;
    - una `Location` ajena → se rechaza;
  - **bajar:**
    - `create_new`, así que un destino que ya existe → error;
    - más de 100 MiB → se borra **ese** archivo, comprobando `(dev, ino)`;
    - cancelar → se borra;
    - se aplica `on_path(Write)`;
  - **riesgo:** la tabla de MC.4, y nada se ejecuta sin `Granted`.
- **Hecho cuando:** G1 Rust.
- **G2 completa:** R, SEC, SF, PT y TD.
- **G3 (PC):** subir un PDF, listarlo y bajarlo a `~/Descargas`; RAM.
- **Se descarta:** la subida por trozos o `multipart`, el Picker y crear carpetas.
- **Exploración y decisiones (2026-11-16):** `docs/planes/exploraciones/MC-03.md` (decisiones del orquestador al final). Lo principal: subir y bajar **se aprueban por voz** (decisión del usuario, CC-11.13); `download` enseña el `id` y la ruta (el nombre por red llega en MC-04); `upload` sin `folder_id`; la oferta por permiso pasa a `GoogleAuth`; **desvío de ADR-52:** sin cliente aparte, plazo de 300 s por petición; `PROGRAM_APPS` con `rclone gdrive`; se fusiona tras M7c-2b de `aa`.

#### MC-04 · `drive` C1, parte II: renombrar, papelera y compartir («mover» pasa a MC-07) · M · riesgo alto · **RF-05: sí**
- **Archivos:** los de MC-03.
- **Depende de:** MC-03.
- **Pruebas primero:**
  - `share` solo con `type=user` y `role` ∈ {`reader`, `commenter`, `writer`}; no existe ningún parámetro para `anyone` ni `owner`;
  - `trash` → `Confirm(Delete)`;
  - `rename` y `move`: `Allow` con la conversación limpia y `Confirm(External)` contaminada;
  - la preparación enseña nombre y dueño;
  - se ejecuta lo que se mostró.
- **Hecho cuando:** G1 Rust.
- **G2 completa.**
- **G3 (PC):** compartir con otra cuenta del usuario; la papelera de Drive; RAM.
- **Se descarta:** enlaces públicos, cambiar el propietario y las unidades compartidas.
- **Exploración y decisiones (2026-11-16):** `docs/planes/exploraciones/MC-04.md`. Todas sus acciones se aprueban por voz (decisión del usuario, CC-11.14); **`move` sale de C1** (vuelve con MC-07); preparación con red en `gate`; el RED empieza tras fusionar MC-03.

- **G2 (2026-11-16), MEDIO aceptados con justificación** (quedan como `shortcut:` en el código):
  - *«Quizá aplicado» en el texto, no en el tipo* (TD): es el mismo patrón que Gmail y la subida, y hay una prueba que fija las constantes. Se pasa a un campo de `ToolOutput` cuando se toquen Gmail o la subida.
  - *Un fallo al renovar el token se informa como «no se sabe si se aplicó»* (SF): el fallo es seguro, porque solo hace comprobar de más. Separarlo exige una variante nueva de `GoogleError`, que afecta también a Gmail y a la subida.
  - *Si Dayana muere a mitad de compartir o de mandar a la papelera, no queda fila en el registro* (SF): el hueco ya existía en Gmail y en la subida, así que no es una regresión. Se arregla con un registro previo «en_curso» para las acciones externas irreversibles.
  - *Un renombrado limpio no guarda el nombre anterior* (SF): RF-05.12 hace que no se pregunte, así que tampoco se prepara. Con `drive.file` solo afecta a archivos creados por Dayana, y volver a renombrarlo es trivial.
  - *`email` y `name` sin tipo propio* (TD): hoy solo se construyen en `parse`. Se les dará un tipo propio si otro código empieza a construir `DriveAction`.
  - Los demás MEDIO (el ALTO de tipos, que el plan pertenezca al archivo, el 404 en la ejecución y las pruebas que faltaban) se arreglan en la ronda.
#### MC-05 · `gmail` C2: listar y leer · M · riesgo medio
- **Archivos:** `gmail.rs`, `gmail_tests.rs`, `tools/mod.rs`, `exec.rs`, `google.rs` (`gmail.readonly`), `accounts.rs`, `calendar_login.rs` y `policy/approval.rs` (decisión 9 de la exploración MC-05).
- **Depende de:** MC-02, **MC-P ✅** y la pregunta 7. V-8 dentro.
- **Pruebas primero:**
  - 10 correos, con «De (sin verificar)» y «(sin leer)»;
  - se prefiere `text/plain`; el HTML se pasa a texto;
  - 4 000 caracteres + «… (recortado)» + la nota de terceros;
  - se quitan los caracteres invisibles y bidi;
  - el resultado contamina la sesión: después, un `rename` de Drive pide aprobación;
  - topes de 256 KiB y 2 MiB;
  - sin sondeo.
- **Hecho cuando:** G1 Rust.
- **G2:** R, SEC, SF y PT.
- **G3 (PC):** «resume mis últimos correos» (R-74).

#### MC-06 · `gmail` C2: responder y borradores · M · riesgo alto · **RF-05: sí**
- **Archivos:** los de MC-02 y `google.rs` (`gmail.compose`).
- **Depende de:** MC-05.
- **Pruebas primero:**
  - el destinatario sale de `Reply-To` y, si no hay, de `From`; el modelo no lo elige;
  - si no coinciden, la aprobación lleva la línea de aviso;
  - `In-Reply-To` y `References` solo si son un `msg-id` simple; `threadId`;
  - se ejecuta lo que se mostró;
  - `draft` da `Allow` también contaminada y **nunca envía** (el servidor nunca recibe `/send`).
- **Hecho cuando:** G1 Rust.
- **G2 completa.**
- **G3 (PC):** responder a un correo propio y dejar un borrador.
- **Se descarta:** responder a todos y enviar un borrador guardado.

#### MC-07 · `drive` C2: Drive completo · M · riesgo medio
- **Archivos:** `google.rs` (`drive` en lugar de `drive.file`), `drive.rs` (exportar a PDF y el dueño en la lista) y `drive_tests.rs`.
- **Depende de:** MC-04 y **MC-P ✅**. V-9 dentro.
- **Pruebas primero:** un documento de Google → `files.export` a PDF con su tope; «de <dueño>»; `rename` y `move` contaminados siguen en `Confirm`.
- **Hecho cuando:** G1 Rust.
- **G2:** R, SEC, SF y PT.
- **G3 (PC):** bajar un Docs como PDF; RAM.

#### MC-cierre
- G1 ×3 y el banco.
- G2 de C con todos los revisores.
- La G3 de la lista §3.
- `agent-evaluator`, `/ponytail-debt` y las bitácoras.
- REQUERIMIENTOS y el `push`.

### Cierre de A y B (MAB-cierre)
- G1 ×3 con el banco y la isla.
- G2 de A y B: R, GS, SEC, SF, PT y TD.
- `refactor-cleaner`, `agent-evaluator` (con la rúbrica en el encargo), `/ponytail-debt` y la RAM (MB.5, filas 5 y 6).
- REQUERIMIENTOS y el `push`.

---

## 2. Resumen de unidades

| ID | Bloque | RF o error | Riesgo | RF-05 | Ventana y carril | Depende de |
|---|---|---|---|---|---|---|
| MA-01 | b | 17, 18 | medio | no | 1 · R1 | C-10 |
| MA-03 | b/c | RF-07.15, 19 | alto | sí | 1 · R1 | MA-01 |
| MA-02 | b | 19 | alto | sí | 1 · R1 | MA-03 · antes de M7 |
| MA-05 | b | 6 | alto | sí | 1 · R1 | M12 · antes de M7 |
| MA-09 | c | P-18 | bajo | no | 1 · R2 | — |
| MA-04 | c | RF-07.14 | alto | sí | 1 · R1 | MA-01, MA-03 |
| MA-06 | c | RF-08.14 | medio | no | 2b · R1 | c4, M8/M10/M11, M7, MA-04 |
| MA-07 | g | 9 | bajo | no | 2b · R1 | MA-06 |
| MB-01 | d | RF-06.7 | medio | no | 1 · R2 | MA-09 |
| MB-02 | d | RF-05, RF-06.7 | alto | sí | 1 · R1 | MA-02 · antes de M7 |
| MB-03 | d | RF-06.7 | alto | sí | 2b · R1 | MB-01, MB-02, MA-03, MA-04, c4, M7 |
| MB-04 | d | RF-08.11/13, CC-07.4 | bajo | no | 2a · R1 | MB-01, c4 |
| MB-05 | d | RF-06.7, 5 | medio | no | 1 · R2 | MB-01, C-1 |
| MB-06 | d | RF-06.7 | medio | no | 1 · R2 | MB-05 |
| MB-07 | d | RF-06.7, CC-01.3 | medio | no | 2b · R1 | MB-04, MB-06, C-2 |
| MB-08 | d | RF-06.7 | alto | no (se prueba) | 2b · R1 | MB-07, C-3 |
| MB-09 | d | RF-06.7 | medio | no | 2b · R2 | MB-06, MB-08 |
| MB-10a | d | RF-06.7, RF-08.10, base de RF-07.16/17 | alto | secretos | 2a · R1 | c4 |
| MB-10b | d | RF-06.7 | alto | secretos | 2b · R1 | MB-10a, MB-08 |
| MB-11 | d | RF-06.7 | medio | no | 2b · R2 | MB-05, MB-10b |
| MB-00 | e | RF-06.8 | — | — | Usuario | — |
| MB-12 | g | 16 | bajo | no | 1 · G | — |
| MB-13 | e | RF-06.8 | bajo | no | 1 · G | MB-00, C-7 |
| MB-14 | e/g | RF-06.8, 13, 14 | medio | no | 1 · G | MB-13 |
| MB-15 | e | RF-06.8, RF-05.4 | alto | sí | 1 · G | MB-14 |
| MB-16 | e | RF-06.8 | medio | no | 2b · R1 | MB-10b, MB-14 |
| MB-17a | e | RF-06.1, RF-06.4, RF-06.8 | bajo | no | 1/2a · R2 | MB-13, MB-05 |
| MB-17b | e | RF-06.1, RF-08.11 | medio | no | 2a · R2 | MB-17a (M7, por `db.rs`) |
| MB-17c | e | RF-06.1, RF-05.4 | alto | sí | 2a · R2 | MB-17b |
| MB-17d | e | RF-06.1, RF-08.10 | medio | no | 2a · R1 | c4, MB-04, MB-01 |
| MB-17e | e | RF-06.1, RF-08.4 | alto | sí | 2b · R1 | c4, `aa` M7/M8/M11, MB-07, MB-17c |
| MC-P | f | R-70 | — | — | Usuario | App en Producción |
| MC-02 | f | RF-07.16, RF-05.11 | alto | sí | 3 · R1 | MB-10a, MB-03 |
| MC-03 | f | RF-07.17, RF-05.12 | alto | sí | 3 · R1 | MB-10a, MB-03, V-6, V-7 |
| MC-04 | f | RF-07.17, RF-05.8/12 | alto | sí | 3 · R1 | MC-03 |
| MC-05 | f | RF-07.16 (C2) | medio | no | 3 · R1 | MC-02, MC-P |
| MC-06 | f | RF-07.16 (C2), RF-05.11 | alto | sí | 3 · R1 | MC-05 |
| MC-07 | f | RF-07.17 (C2) | medio | no | 3 · R1 | MC-04, MC-P |

**Total: 32 unidades con código** (A 8, Ajustes 12, rediseño 6, Gmail y Drive 6), más MB-00 y MC-P (del usuario) y 2 cierres.

---

## 3. Lista para la guía de escritorio (G3 en el PC)

**Requisitos previos:**
- M11 arreglado, porque sin él la voz se queda sorda;
- Daniela instalada (ya está en el PC).

1. **Herramientas:**
   - R-59: contar los `ToolError` por clave sobrante con los 3 proveedores (MA-01);
   - junto con M13 (error 18): «pon música» → «orden Play enviada…», y el modelo no dice qué suena sin `media_status`.
2. **Abrir rutas:**
   - Descargas abre Nautilus;
   - `~/.ssh` pide aprobación;
   - un `.sh` con bit `x` se niega;
   - un PDF se abre;
   - en el registro, nada pasa por `run_command` (MA-03 y MA-02).
3. **Aprobación caducada:** esperar los 2 min y comprobar que no se vuelve a pedir en el turno (MA-05).
4. **YouTube:** «pon X en YouTube» abre un vídeo; contar los respaldos; ver si sale la página de consentimiento (MA-04, C-13).
5. **Daniela:** tiempo hasta la primera palabra y RSS de vuelta al reposo (MA-09).
6. **Música:**
   - Spotify o Edge sonando → «Dayana» pausa y luego reanuda;
   - una pausa manual no se pisa;
   - con Meet abierto, Edge no se pausa; título real de la pestaña (MA-06, C-12).
7. **Detector:** «Dayana» ×10 → una activación por vez y las puntuaciones en el registro (MA-07).
8. **Ajustes:**
   - las 4 pestañas con teclado y con Orca;
   - un solo Guardar;
   - reordenar proveedores (error 5) (MB-05);
   - elegir la voz y el umbral (MB-06);
   - ▶ con Daniela a distintas velocidades, y `pgrep piper` vacío después (MB-07);
   - descargar `es_ES-davefx-medium` y borrarla (MB-08, MB-09).
9. **Apps:**
   - apagar Música → «pon música» se rechaza;
   - apagar Meet → sin botón (MB-03);
   - `speak = false` → el aviso solo se ve (MB-04).
10. **Cuentas:**
    - volver a conectar Calendar por la CLI (MB-10a);
    - conectar, reconectar y desconectar desde Ajustes;
    - comprobar «Apps con acceso» en Google;
    - la ruta de `FileDialog` (MB-11, C-5).
11. **Ventana:** taparla y pulsar la isla; abrirla desde Aplicaciones (MB-12, error 16).
12. **Isla, protocolo MB.5:**
    - RSS de gnome-shell ≤ +5 MB;
    - CPU en reposo C − A ≤ +0,1;
    - oculta o con las animaciones apagadas = A;
    - en actividad, de forma informativa;
    - `enable`/`disable` ×10 → 0 avisos de Clutter (errores 13 y 14; MB-14, C-7 y C-8).
13. **Tarjeta:** aprobar y rechazar; `sudo` sin botones; la cuenta atrás; Orca (MB-15).
14. **Emociones:** «¿estás ahí?» → guiño; una acción que sale bien → contenta (MB-16).
15. **Ventana:** el tema, el personaje, las animaciones apagadas y Silenciar (MB-17).
16. **Google:**
    - MC-P: el aviso o el bloqueo, y Calendar que sigue renovando a los 3 días;
    - MC-02: un correo real aprobado por la isla y por la ventana; **por voz no se aprueba** (CC-11.10): la voz dice «Te abrí una ventana para revisarlo»;
    - MC-03 y MC-04: subir, listar, bajar, renombrar, compartir y papelera (todas se pueden aprobar también por voz, CC-11.13 y CC-11.14; «mover» pasa a MC-07);
    - MC-05: «resume mis últimos correos»;
    - MC-06: responder y dejar un borrador;
    - MC-07: un Docs bajado como PDF;
    - RAM ± 3 MB.

---

## 4. Lo que hace el orquestador (documentos, sin agentes)

- **En el G0, en REQUERIMIENTOS:**
  - RF-06.7, RF-06.8 y RF-06.4 reescrito;
  - RF-07.14 (y la excepción en RF-07.4), RF-07.15, RF-07.16 y RF-07.17;
  - RF-08.14, RF-05.11 y RF-05.12;
  - CC-07.4 (`speak = true` por defecto);
  - P-18 resuelta;
  - corregir R-46 → R-45 en la caducidad de «Testing»;
  - versión e historial, después de un `pull`.
- **En `arquitectura.md`:**
  - MC.2 sin «incremental» ni `include_granted_scopes`, como en la nota V-2;
  - ADR-44 → «Desconectar conserva el cliente» (§0.2.2);
  - el índice §13 con ADR-38 a ADR-52.
- **Tablero:** las filas de §2, con ⬜.
- **`plan-general.md`:** que apunte a este archivo.
- **Coordinar con `aa`** la regla de M7 de §0.4, **y con `c4`** el aviso de que la limpieza está en `main`.

---

## 5. Para F6 (lo que el instalador tendrá que recoger)

- **Voz:**
  - **Daniela** (`es_AR-daniela-high.onnx` y `.onnx.json`) con su **sha256** fijo, en `models_dir` con permisos 600;
    - sha256 (comprobados el 2026-11-15 al instalarla en la VPS, frente al LFS de Hugging Face y a los md5 de `voices.json`): `.onnx` = `7ceb1fc0dab349418c5b54a639ae9ee595212d7c9ea422220d8419163d5cc985` (114 199 011 bytes); `.onnx.json` = `aedbf69647e1d754c62ecf8e0366ca5f16af3e768e3c6b5329af6eb6bde3852b` (7 248 bytes). Origen: `https://huggingface.co/rhasspy/piper-voices/resolve/main/es/es_AR/daniela/high/`;
  - la carpeta `models_dir` en 700, porque ahí también escribe `DownloadVoice`;
  - un `piper` que acepte las opciones de C-2.
- **Sistema:**
  - **libadwaita ≥ 1.7** en tiempo de ejecución y `libadwaita-1-dev` para compilar (ADR-42);
  - el cargador **librsvg de gdk-pixbuf**, para los SVG en GTK (ADR-47);
  - `gio` (`libglib2.0-bin`), para `open_path`.
- **Instalación de archivos:**
  - el **`.desktop`** con `StartupNotify=true` y `StartupWMClass` (error 16);
  - la **extensión con la carpeta `character/`** entera.
- **Configuración:** `config.toml` nuevo sin las claves nuevas (todas tienen un valor por defecto seguro), y los permisos de F6.
- **Google:**
  - una guía para publicar la app en **Producción** (pregunta 6);
  - `dayana --google-login` (y ya no `--calendar-login`);
  - el mensaje sin `systemctl` (error 11, de F6).
- **Opcionales:** `gh` y `glab`. Si faltan, Ajustes muestra `missing_tool`.
- **Desinstalar:** ofrecer **Desconectar Google** (revocar) y borrar las voces descargadas.
- **Ya eran de F6:** binarios en 755 (error 12), `KillMode=control-group` y el micrófono limpio (M10, de `aa`).

---

## 6. Descartado (una línea cada uno)

- **MA-08:** la lleva c4.
- **MC-01 como unidad aparte:** se funde en MB-10a/b.
- **`include_granted_scopes`:** V-2.
- **`Gmail` y `Drive` en `GoogleApp` antes de sus herramientas.**
- **Daniela en MB-01.**
- **Un binario para MC-P:** basta con la URL a mano.
- **De A:** `additionalProperties`, la tabla de claves, `FileManager1`, redirigir `xdg-open`, darle pantalla a `run_command`, aprobar ejecutables, YouTube Data API, `yt-dlp`, un crate de HTML, `wpctl`, una tarea residente con MPRIS y cambiar el refractario sin datos.
- **De B:** editar `whisper_model`, umbrales editables, arrastrar para ordenar, la caché del catálogo, otros idiomas, la barra de progreso, varias descargas a la vez, login de `gh`/`glab`, recargar en caliente, `AdwPreferencesDialog`, la boca con el volumen real, `DrawingArea`, GIF, vídeo, Lottie, emociones en la ventana, tarjetas de resumen, «Hablar» y «Con voz», y el acento elegible.
- **De C:** `gmail.modify`, adjuntos, reenviar, responder a todos, enviar un borrador guardado, `bcc`, People API, aviso de correo nuevo, enlaces públicos, cambiar el propietario, crear carpetas, Picker, subida `multipart` o por trozos, `lettre`, `mail-parser`, `html2text`, `encoding_rs`, un token por app, la caché de tokens, revocar un solo permiso, SPF y DKIM, y el cliente «Interno».

---

## Anexo A · Comprobaciones de Google del `architect` C (lista original)

> Las «V» de §0.5 son la numeración del `planner`. Esta es la lista original de MC (C, 2026-11-15). **Para no confundirlas, aquí V-4 a V-9 se llaman VA-4 a VA-9** (no son las V-4 a V-9 de §0.5; por ejemplo, VA-8 es `permissions.create` y `files.export`, y la V-8 de §0.5 es `messages.get`). **V-1 ✅, V-2 ❌ y V-3 ✅** ya los comprobó el orquestador (nota de `arquitectura.md`). Antes de cada encargo de MC se comprueban los que le tocan.

| # | Qué | URL |
|---|---|---|
| V-1 | Que revocar el *refresh token* revoca **todo** el permiso cliente-cuenta, con todos los permisos | developers.google.com/identity/protocols/oauth2/native-app#tokenrevoke |
| V-2 | `include_granted_scopes` en apps de escritorio: que el token nuevo cubre los permisos anteriores | developers.google.com/identity/protocols/oauth2/native-app#incrementalAuth |
| V-3 | Que la respuesta de **renovar** trae `scope`, y que el usuario puede quitar permisos sueltos | developers.google.com/identity/protocols/oauth2/native-app#offline · developers.google.com/identity/protocols/oauth2/resources/granular-permissions |
| VA-4 | `raw` en base64url, `threadId` y lo que exige un hilo (asunto y `References` / `In-Reply-To`) | developers.google.com/workspace/gmail/api/guides/sending · developers.google.com/workspace/gmail/api/guides/threads |
| VA-5 | Borradores con `threadId`; `format=metadata` y `metadataHeaders`; `snippet` | developers.google.com/workspace/gmail/api/guides/drafts · developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/get |
| VA-6 | Subida reanudable con un solo PUT; servidor de la `Location` | developers.google.com/workspace/drive/api/guides/manage-uploads |
| VA-7 | Cómo se escapan `'` y `\` en `q` de Drive | developers.google.com/workspace/drive/api/guides/search-files |
| VA-8 | `permissions.create`: roles, `sendNotificationEmail` y que `owner` exige transferencia; tope de `files.export` (unos 10 MB) | developers.google.com/workspace/drive/api/reference/rest/v3/permissions/create · developers.google.com/workspace/drive/api/reference/rest/v3/files/export |
| VA-9 | Si la consola obliga a verificar al **añadir** permisos restringidos a una app que ya está en Producción, y si sale «Esta app está bloqueada» | support.google.com/cloud/answer/7454865 y la FAQ de verificación de OAuth de support.google.com/cloud (no sé su URL exacta, así que no la invento). En la práctica lo resuelve MC-P |

---

## Anexo B · Resumen para la G0 y preguntas (del `planner`)

## Resumen para la G0 (aparte)

**Qué se hace, en orden:**

| Bloque | Unidades | Qué |
|---|---|---|
| a | 0 | El error 1 (M11) lo lleva `aa`. Es una dependencia: sin él no se puede probar la voz en el PC |
| b · MEDIO | 4 (MA-01, MA-03, MA-02, MA-05) | Argumentos estrictos y respuestas veraces; `open_path`; `run_command` sin GUI; la aprobación caducada. Los errores 3 y 4 los lleva `aa` (M12 y M13). El 5 va en MB-05 |
| c · Funciones | 4 (MA-09, MA-04, MA-06, MA-07) | Daniela, YouTube y pausar la música, más el error 9 (BAJO, en su zona) |
| d · Ajustes | 12 (MB-01 a MB-11, con MB-10 partida en dos y que absorbe MC-01) | 4 pestañas, permiso por app, voces y cuentas de Google |
| e · Rediseño | 6 (MB-12 a MB-17) + MB-00 | Personaje, tarjeta y ventana. Los errores 13, 14 y 16 van en MB-12 y MB-14 |
| f · Gmail y Drive | 6 (MC-02 a MC-07) + MC-P | C1 (enviar y Drive propio), y C2 solo si MC-P sale bien |

**En paralelo:**
- Un carril de Rust siempre, y un segundo cuando `aa` o `c4` no compilan (tope de 3 entre todos).
- La isla va aparte.

**Ya, porque sus archivos están libres:** MA-01, MA-03, MA-02, MB-02, MA-04, MA-05, MA-09, MB-01, MB-05, MB-06, MB-12 y, tras el boceto, MB-13, MB-14 y MB-15.

**Esperan a otra sesión:**
- a la limpieza de F5 de **c4**: MB-04, MB-10a y MB-17 (que espera a MB-13);
- además a **M7, M8, M10 y M11 de `aa`**: MA-06, MA-07, MB-03, MB-07, MB-08, MB-10b, MB-16, MB-09 y MB-11;
- MA-05 espera a M12.

**Desvíos del orden propuesto:**
- MA-06 y MA-07 se retrasan por los archivos de voz ocupados;
- MB-02 se adelanta para que entre antes de M7;
- MA-09 va primero;
- MC-P se hace ya, porque no tiene código.

**Esperan al usuario:**
- las 8 preguntas;
- el visto bueno del boceto MB-00 (el P-B4 de B, según mi lectura);
- pasar la app de Google a Producción y hacer MC-P;
- aprobar Daniela (o la voz anterior) en la VPS;
- la G3 en el PC (§3).

**Antes de F6:** todo lo anterior. El §5 lista lo que recoge el instalador.

## Preguntas para el usuario (G0)

1. **Música (ADR-41, D-33):** al oír «Dayana», ¿se **pausan** los reproductores que suenan (en lugar de bajar el volumen), se reanuda solo lo que pausó Dayana y **no se toca Edge si hay una reunión de Meet**? Recomendación: **sí a todo.**
2. **YouTube:** si la conversación ya leyó contenido de fuera (está contaminada), ¿pide aprobación antes de buscar, como `web_search`? Con la conversación limpia, no pregunta. Recomendación: **sí.**
3. **Ejecutables e instaladores** (`.sh` con bit `x`, `.deb`, `.AppImage`, `.desktop`…): ¿se niega siempre a abrirlos y ofrece abrir su carpeta, sin la opción de aprobarlo? Recomendación: **sí, negarse.**
4. **Permiso por app (P-B2):** ¿valen los grupos de ADR-43, con el «núcleo» sin interruptor? Es decir: Música y YouTube · Abrir y cerrar apps · Wi-Fi y Bluetooth · Claude Code · Mirar la pantalla · Meet · Terminal · Calendar · GitHub · GitLab. El núcleo son archivos, abrir carpetas, notas, fondo, webs, portapapeles, volumen, bloquear y apagar, procesos y batería. Recomendación: **sí.**
5. **Voces (P-B3):** borrar una voz descargada es **definitivo** (no va a la papelera), con confirmación, y la voz en uso no se puede borrar. Recomendación: **sí.**
6. **Cuenta de Google (P-B1, P-31, P-33):**
   - (a) ¿Pasas la app «Dayana» a **Producción sin verificar**? Verás una vez el aviso de Google y el permiso no caduca a los 7 días; además arregla R-46 de Calendar.
   - (b) «Caduca en N días» solo se muestra si la app sigue en «Testing».
   - (c) Si MC-P muestra «bloqueada» con los permisos de leer correo y todo Drive, **nos quedamos en C1** (enviar y el Drive de Dayana).
   - (d) Desconectar revoca y borra el token, pero guarda el cliente OAuth para volver a conectar sin el JSON.

   Recomendación: **sí a las cuatro.**
7. **Gmail (P-32, P-34):**
   - (a) Al leer correos, su texto (4 000 caracteres como mucho, solo cuando lo pides) va al proveedor de IA activo (Vertex, NVIDIA o AI Studio, algunos gratuitos). ¿Lo aceptas?
   - (b) ¿Se puede aprobar un envío **por voz** solo si Dayana te lo leyó entero (un destinatario, una línea, nunca en Meet ni con la pantalla bloqueada)?

   Recomendación: **sí a las dos.**
8. **Presupuesto de tokens (R-9, R-74):** el *prompt* con las herramientas ya roza el tope de 1 600 (M13), y Gmail y Drive suman unos 300. ¿Subimos el tope a **2 000** cuando entre C1? Groq ya no está entre los activos. MA-03 y MA-04 caben en 1 600 recortando la descripción de `desktop`. Recomendación: **sí.**

> **Lo que no comprobé:**
> - **V-4 a V-9 y los textos de P-B1 a P-B4 y de P-31 a P-34 no están en `arquitectura.md`.** Los reconstruí a partir de MB.7, MC.1–MC.13 y la nota del encargo, y hay que cotejarlos con los informes originales de los `architect`.
> - No sé si M12 ya tocó `turn.rs`, ni si el análisis de `calendar` está en `tools/mod.rs` (C-10).
>
> **Riesgo que conviene saber:** la regla de M7 hay que acordarla con `aa`. Si M7 empieza antes de que se fusionen MA-02, MB-02 y MA-05, esas tres se rebasan sobre los archivos partidos.
