# CLAUDE.md — Dayana

Reglas del proyecto para quien trabaje en Dayana con Claude Code u otro agente. Se cargan en cada sesión.
**Fuente de verdad de los requisitos: [`REQUERIMIENTOS.md`](REQUERIMIENTOS.md)**, con los identificadores
RF / RNF / CC / P. Si este archivo y REQUERIMIENTOS se contradicen, manda REQUERIMIENTOS y se corrige este archivo.

**Idioma:** nombres del código en inglés; comentarios, documentación y textos para el usuario en español.
Issues y PR, en español o en inglés.

**Forma de trabajar del mantenedor:** si existe `CLAUDE.local.md` (privado y fuera de git), también se aplica.
Los números de sección se conservan de la versión anterior de este archivo, porque los documentos citan
«CLAUDE.md §N»: por eso saltan números. Las secciones que faltan están en el archivo privado.

---

## 1. Qué es Dayana (resumen)

Agente de IA personal por voz para el escritorio. **Multi-SO:**
- **Windows:** en diseño, va primero.
- **Linux:** con GNOME; más adelante KDE Plasma, Hyprland, XFCE y Cinnamon.
- **macOS:** después.

Equipo de referencia para medir el consumo: i5-7300U sin GPU, con 16 GB de RAM.

- **Voz:** se activa diciendo "Dayana" o "Dayana, ¿estás ahí?". El detector, el VAD y Piper funcionan **en local**; Whisper puede ser local o remoto (RF-02.1).
- **Acciones:** gestiona el PC y pide **aprobación en las acciones críticas** (RF-05).
- **Interfaz:** una ventana y una **isla flotante** al estilo de Agent Island. En Linux, la isla es una extensión de GNOME Shell.
- **Proveedores de IA:** 7 soportados y 3 activos con respaldo automático. Cada usuario elige cuáles y en qué orden.

**Stack decidido:**

| Parte | Tecnología |
|---|---|
| Agente | **Rust**, workspace de Cargo |
| Isla | Linux: **JavaScript (GJS)**, extensión de GNOME Shell · Windows: se decide en el diseño (#2) |
| Ventana | Linux: GTK4 + libadwaita · Windows: se decide en el diseño (#2) |
| Memoria, notas, recordatorios, registro | SQLite |
| Instalador | Detecta el SO, el escritorio y si hay RAM suficiente (#18) |

---

## 3. Reglas no negociables

1. **No construir sin la señal del mantenedor.** Primero se investiga y se propone en un issue (§13). Lo ya decidido no se vuelve a preguntar; está en REQUERIMIENTOS, sección 7.
2. **Seguridad (RF-05):** lo de solo lectura se hace sin preguntar. Son críticas y requieren aprobación:
   - `sudo`, siempre con su **ventana**: comando exacto + qué hace;
   - escribir código en archivos;
   - instalar software, diciendo qué se instala;
   - borrar archivos;
   - cambios en GitLab / GitHub;
   - apagar, reiniciar y cerrar sesión.

   Cerrar apps, bloquear y suspender **no** requieren aprobación, salvo las excepciones de CC-12.4: más de 3 cierres en 60 s, bloquear o suspender repetido en menos de 10 min, y Wi-Fi/Bluetooth con contenido ajeno.
3. **CC-01: ≤ 100 MB de RAM en reposo** (solo escuchando). Whisper y Piper se cargan **bajo demanda** y se liberan al terminar.
4. **Secretos:**
   - **Nunca** pedir API keys por el chat, mostrarlas, escribirlas en los logs ni subirlas al repositorio.
   - Van en `~/.config/dayana/`, en un archivo aparte con permisos `600`.
   - La contraseña de `sudo` **nunca** pasa por el modelo de IA.
5. **Durante el desarrollo, ningún agente instala nada del sistema.**
   - Si hace falta algo, se pide al mantenedor con la lista exacta: él lo aprueba o lo instala.
   - Para el usuario final, todo lo instala el instalador (CC-05).
6. **Repositorio (CC-04):**
   - nunca `push --force` a `main`;
   - quien colabore desde fuera entra por PR, con su issue;
   - hacer público el repositorio o tocar otros repositorios lo decide el mantenedor.
7. **Fuera de la carpeta del proyecto no se toca nada** sin aprobación: `~/.config`, servicios de systemd, extensiones de GNOME, `~/.local`.

---

## 4. Normas de construcción (CC-02, CC-03)

**Orden de fases (CC-02):**

| Fase | Contenido |
|---|---|
| 1 | Núcleo: 3 proveedores con respaldo + modo texto |
| 2 | Herramientas del PC con aprobaciones |
| 3 | Voz |
| 4 | Isla y ventana |
| 5 | Meet, Calendar y avisos |

**Normas de código (CC-03):**
- **Idioma:** nombres en inglés; comentarios, documentación y textos para el usuario en español.
- **Pruebas automáticas obligatorias:**
  - seguridad: qué es crítico y qué no;
  - respaldo entre proveedores;
  - y cada RF nuevo.
- `cargo fmt` aplicado y `cargo clippy --all-targets --all-features -- -D warnings` **sin avisos**.
- README en español.

**Prohibido en código de producción**, salvo justificación escrita en el propio código:
- `unwrap()` / `expect()`;
- descartar `Result` con `let _ =` o `.ok()`;
- valores por defecto que oculten un fallo.

**En las pruebas:**
- **Sin red real:** los proveedores se simulan (*mocks*).
- **Sin efectos reales** en el sistema: nada de `sudo` real, borrados reales ni D-Bus real; se usan dobles de prueba.

**Dependencias (crates):**
- Solo si están **justificadas en el plan**, se usan mucho, se mantienen y tienen licencia compatible.
- `Cargo.lock` en el repositorio.
- Toda dependencia nueva pasa por `security-reviewer`. Motivo: hubo un ataque a la cadena de suministro de LiteLLM en marzo de 2026.

**`.gitignore` obligatorio:** `target/`, modelos (`*.onnx`, `*.bin`, `models/`), secretos, `.env*`.

---

## 5. El equipo de subagentes (`.claude/agents/`)

Los agentes vienen de proyectos **web / TypeScript**. **En cada encargo hay que indicarles el entorno real**,
Rust, con la tabla de equivalencias de §5.2, y decirles que ignoren lo que sea de npm, React, Playwright o servidores de desarrollo.

### 5.1 Qué hace cada uno aquí

| Grupo | Agente (modelo) | Uso en Dayana |
|---|---|---|
| **Diseño** | `architect` (opus) | Arquitectura de cada fase y decisiones importantes. Deja un ADR en `docs/adr/` |
| | `planner` (opus) | Plan de implementación por fase y tarea, en `docs/planes/` |
| | `code-explorer` (sonnet) | Analiza el código existente **antes** de tocar una zona que ya existe |
| **Construcción** | `tdd-guide` (sonnet) | **Escribe primero las pruebas** (RED) a partir de los criterios de aceptación |
| | `gan-generator` (sonnet) | **Implementa** hasta que las pruebas pasen (GREEN). Toma el plan como su "spec" |
| | `build-error-resolver` (sonnet) | Errores de compilación y de clippy, con cambios mínimos |
| | `refactor-cleaner` (sonnet) | Limpieza al cerrar cada fase, nunca a mitad de una |
| | `doc-updater` (sonnet) | README y `docs/` (codemaps) al cerrar cada unidad o fase |
| **Puertas (solo informan)** | `rust-reviewer` (sonnet) ⭐ | **Siempre que cambien `.rs`, `Cargo.toml` o `Cargo.lock`.** Corrección, errores, async, memoria en reposo (CC-01), FFI, procesos, rutas, secretos y dependencias |
| | `gnome-shell-reviewer` (sonnet) ⭐ | **Siempre que cambie la extensión de la isla:** JS, `metadata.json`, esquemas, CSS. Ciclo `enable`/`disable`, fugas, hilo principal, D-Bus y aprobaciones |
| | `shell-reviewer` (sonnet) ⭐ | **Siempre que cambie un `.sh`**, sobre todo el instalador (CC-05). Secretos, `sudo`, descargas verificadas, idempotencia |
| | `silent-failure-hunter` (sonnet) | **Siempre.** En Rust: `unwrap`, `let _ =`, `.ok()`, errores tragados, faltas de timeout |
| | `pr-test-analyzer` (sonnet) | **Siempre.** Si las pruebas cubren de verdad el comportamiento cambiado |
| | `security-reviewer` (sonnet) | Ver los disparadores en §7, G2. **En modo solo informe**: no edita |
| | `type-design-analyzer` (sonnet) | Tipos públicos nuevos o cambiados: mensajes, nivel de riesgo, configuración… |
| | `typescript-reviewer` (sonnet) | Solo si se añade TypeScript o herramientas de build de JS. Para la extensión GJS manda `gnome-shell-reviewer` |
| | `database-reviewer` (sonnet) | Opcional, para el esquema SQLite. Avisarle de que es **SQLite, no PostgreSQL** |
| | `agent-evaluator` (sonnet) | Nota de calidad al cerrar cada fase. Su rúbrica `skills/agent-self-evaluation` no existe: darle la rúbrica en el encargo |
| **No se usan** | `python-reviewer`, `react-reviewer`, `react-build-resolver`, `network-architect`, `e2e-runner`, `spec-miner`, `gan-planner` | No aplican (el stack no es Python, ni React, ni web). Los requisitos ya existen |
| | `docs-lookup` | No funciona: le falta el MCP Context7. Yo investigo la documentación y se la paso en el encargo |

**Modelo y razonamiento fijos (regla del usuario, 2026-11-26):** cada agente lleva `model:` y `effort:` en su archivo y no hereda los de la sesión. Los Opus 5.5 `architect`, `planner`, `gan-planner` y `spec-miner` usan `effort: low`. **Los ejecutores (`gan-generator`, `tdd-guide` y `build-error-resolver`) usan Sonnet 5.5 con `effort: high`** desde el 2026-12-04, por decisión del usuario, para no agotar la cuota. Todos los demás usan **Sonnet con `effort: medium`**, `doc-updater` incluido (antes era haiku). En los encargos no se pasa `effort` ni `model`.

### 5.2 Equivalencias para los encargos

| Lo que el agente espera (web) | En Dayana (Rust) |
|---|---|
| `npm test` | `cargo test --workspace` |
| `tsc --noEmit`, `eslint` | `cargo clippy --all-targets --all-features -- -D warnings` |
| `prettier` | `cargo fmt --all -- --check` |
| `npm run build` | `cargo build --workspace` |
| `npm audit` | **`cargo deny check`** (instalado desde 2026-11-09, con `deny.toml` en la raíz). Desde F3-U04a la feature `bench` ya no añade dependencias (rustpotter y candle se fueron) |
| `knip`, `depcheck` | `cargo machete` / `cargo udeps`, si están instalados |
| cobertura | `cargo llvm-cov`, si está instalado |
| dev server, Playwright | **No aplica.** Las pruebas son de unidad y de integración con dobles de prueba |

Para la extensión GJS se usa `eslint` si está disponible. Para el instalador `.sh`, `shellcheck`, que hoy no está instalado: pedirlo al usuario.

### 5.3 Huecos del equipo

**Resuelto el 2026-11-04:** a petición del usuario se crearon `rust-reviewer`, `gnome-shell-reviewer` y `shell-reviewer`
(marcados con ⭐). Están escritos para Dayana: conocen RF-05, CC-01 y los invariantes de §9.

**Siguen abiertos:**
- **No existe `gan-evaluator`.** Su papel lo cumplen las puertas de §7.
- **`docs-lookup` no tiene Context7.** Se puede añadir ese MCP si el usuario quiere (P-22).
- **Faltan herramientas de revisión:** `shellcheck`, `eslint`, `cargo-audit` y `cargo-deny`. Instalarlas requiere la aprobación del usuario.

**Agentes nuevos o modificados en `.claude/agents/`:** se cargan con `/reload-plugins`, sin reiniciar la sesión.

---

## 6. Cómo escribo un encargo (brief)

Cada agente solo sabe lo que va en su encargo. Plantilla:

```
OBJETIVO: <qué construir o revisar, en una frase>
REQUISITOS: <IDs: RF-xx, RNF-xx, CC-xx> (leer REQUERIMIENTOS.md, secciones …)
PLAN: docs/planes/<archivo>.md, paso N
ENTORNO: Rust (workspace en la raíz del repositorio). Usa los comandos
  cargo de CLAUDE.md §5.2 e ignora npm/React/Playwright/dev server.
ARCHIVOS: <los que crea o toca> / NO TOCAR: <límites>
RESTRICCIONES: sin sudo ni instalaciones del sistema; sin commits; sin crates nuevos fuera del
  plan; comentarios en español; sin unwrap/expect en producción; sin red real en las pruebas.
MODO PONYTAIL (§6.1): el cambio completo más pequeño; nada que no pida el requisito.
HECHO CUANDO: <criterios de aceptación verificables + comandos que deben pasar>
DEVOLVER: archivos cambiados, salida de los comandos de verificación y problemas abiertos.
```

- **A los revisores:** "modo **solo informe**, no edites. Clasifica cada hallazgo como CRÍTICO / ALTO / MEDIO / BAJO y da archivo:línea".
- **Al implementador:** "no hagas commits", aunque su prompt diga lo contrario. Los commits los hago yo (§8).
- **Las tareas independientes se lanzan en paralelo**, en el mismo mensaje.

### 6.1 Modo ponytail (plugin activado por el usuario el 2026-11-04)

Los subagentes no tienen la skill, así que estas reglas **se las paso en el encargo**:

**A `planner` y `architect`:** el diseño más pequeño que cumpla los RF del encargo.
- Nada de capas, opciones, configuración ni código "para más adelante" que nadie pidió.
- Las funciones que se descarten se nombran en una línea.

**A `gan-generator`, `tdd-guide` y `build-error-resolver`:**
- **El cambio completo más pequeño**, por este orden de preferencia: reutilizar el código del proyecto → la biblioteca estándar → una dependencia ya instalada → el mínimo código nuevo.
- **Ninguna dependencia nueva para unas pocas líneas.**
- **Terminar todo lo que el cambio rompe:** las llamadas, las pruebas y los *fixtures*.
- Comentarios solo para el *porqué*.
- **Un atajo con un límite conocido** se marca en el código como `// shortcut: <límite>, <cuándo mejorarlo>`.

**Ponytail nunca recorta:**
- la validación en las fronteras de confianza;
- el manejo de errores que evita perder datos;
- la seguridad (RF-05);
- la accesibilidad;
- lo que pidió el usuario;
- **las pruebas obligatorias de CC-03.3.**

**Al cerrar cada fase:** `/ponytail-debt` para listar los `shortcut:` pendientes e incluirlos en el informe al usuario.

---

## 7. Flujo de trabajo y puertas (gates)

### Al empezar cada fase
1. **`architect`**: arquitectura de la fase y ADR.
2. **`planner`**: plan en `docs/planes/fase-N.md`, dividido en **unidades** pequeñas y revisables. Cada unidad tiene sus IDs de RF y sus criterios de aceptación.
3. **G0 · Aprobación del usuario:** le presento un resumen de la arquitectura y del plan. **No se implementa nada hasta que lo apruebe.**

### Por cada unidad de trabajo

| Paso | Quién | Qué |
|---|---|---|
| 1 | `code-explorer` | Solo si se toca código existente |
| 2 | `tdd-guide` | Pruebas primero. Se comprueba que **fallan por la razón correcta** |
| 3 | `gan-generator` | Implementación hasta que las pruebas pasen |
| 4 | **G1 · Compilación** (la verifico yo) | Pasan `cargo fmt --all -- --check`, `cargo clippy … -D warnings`, `cargo test --workspace` y `cargo deny check`. Además, `grep -rn "allow(unsafe_code)" crates` solo da las excepciones de ADR-22, las pruebas con `set_var` (desde F3-U00) y `crates/dayana-win32/src/lib.rs`, donde vive todo el `unsafe` de Win32 (ADR-72, desde W-03). **Si la unidad toca `dayana-voice`, y siempre al cerrar una fase:** también `cargo test -p dayana-voice --features bench` (las pruebas del banco, 250 en `main` desde W-09a 2b, 2026-12-04: `sha256` pasó a `dayana-common`, no corren en `--workspace`). **Si la unidad toca `dayana-ui` o `extension/`:** también `( for t in tests/*.test.js; do gjs -m "$t" || exit 1; done )` desde `extension/dayana@andresdvst.github.io/`, comprobando que sale una línea «todo bien» por cada archivo `tests/*.test.js` (seis desde W-P5) (con `gjs -m tests/*.test.js` solo corre el primero) de la isla (la isla copia textos y tablas de la ventana; lección de AR-21, 2026-11-27). Si falla la compilación o clippy, va a `build-error-resolver`. Si falla la lógica, a `gan-generator` |
| 5 | **G2 · Revisión** (en paralelo, solo informe) | Ver la lista de revisores debajo |
| 6 | **Bucle de arreglos** | Ver las reglas debajo |
| 7 | **G3 · Requisitos** (yo) | Ver la lista de comprobaciones debajo |
| 8 | `doc-updater` | Documentación al día **y bitácora de construcción** `docs/construccion/<ID>.md` (§7.1) |
| 9 | **Commit** (yo) | §8 |

**G2 · Revisores:**
- **Siempre:** `silent-failure-hunter` y `pr-test-analyzer`.
- **Según el tipo de archivo:** `rust-reviewer` para `.rs` y `Cargo`, `gnome-shell-reviewer` para la extensión y `shell-reviewer` para `.sh`.
- **`security-reviewer`** si la unidad toca:
  - la ejecución de comandos;
  - archivos;
  - aprobaciones (RF-05);
  - secretos o configuración;
  - red o proveedores;
  - D-Bus o comunicación entre procesos;
  - el instalador;
  - dependencias nuevas.
- **`type-design-analyzer`** si hay tipos públicos nuevos o cambiados.

**Bucle de arreglos:**
- Un hallazgo **CRÍTICO o ALTO bloquea**. Lo arregla el implementador y se repiten G1 y el revisor que lo encontró.
- **MEDIO y BAJO no bloquean** (regla del mantenedor, 2026-12-04): no se arreglan dentro de la unidad. Desde el 2026-12-09 (tarde) **van a la lista de deuda de su área** («Deuda MEDIO/BAJO · <área>», un issue por área), con archivo:línea, y **se trabajan después de cerrar Windows**. En el issue de la unidad solo quedan los CRÍTICO y ALTO (§13).
- **Máximo 3 rondas.** Si sigue bloqueado, se lo escalo al usuario.

**G3 · Comprobaciones de requisitos:**
- Los criterios de aceptación y los RF de la unidad se cumplen.
- **RAM (CC-01)** en unidades del proceso residente o de voz: se mide el RSS en reposo, que debe ser **≤ 100 MB**, y que vuelve a reposo tras una conversación.
- **Seguridad (RF-05):** hay pruebas de que **ninguna acción crítica se ejecuta sin aprobación**.

### 7.1 Bitácora de construcción (regla del usuario, 2026-11-04)

Toda la documentación vive en **`docs/`**, para no perder el hilo. Cada unidad terminada deja su archivo en
**`docs/construccion/<ID>.md`**, por ejemplo `docs/construccion/F0-U01.md`.

- **Lo escribe `doc-updater`** en el paso 8. Yo le paso en el encargo:
  - el informe del implementador;
  - el resultado de G1, G2 y G3, con los hallazgos y cómo se arreglaron;
  - el `git diff`.
- **Contenido** (breve y en español):
  - **Qué se construyó y por qué:** los IDs de requisitos.
  - **Archivos creados o cambiados.**
  - **Decisiones tomadas** y desvíos respecto al plan.
  - **Pruebas y verificación:** comandos y resultados.
  - **Hallazgos de la revisión** y cómo se resolvieron.
  - **Atajos (`shortcut:`)** y pendientes.
  - **Cómo comprobarlo a mano.**
- **Índice:** `docs/construccion/README.md`, con una línea por unidad y la fecha. Al cerrar cada fase se añade un resumen de la fase.
- **Otros documentos de `docs/`:** `arquitectura.md`, `planes/` (plan general, `fase-N.md` y el tablero), `adr/` y `mockup/`.
- **Una unidad no está terminada sin su archivo en `docs/construccion/`.**

### Al cerrar cada fase
1. Puertas G1 y G2 sobre **toda la fase**, con `cargo deny check` y las pruebas del banco (`cargo test -p dayana-voice --features bench`).
2. Limpieza con `refactor-cleaner`.
3. Evaluación con `agent-evaluator`.
4. Informe al usuario: qué se hizo, qué falta y qué riesgos hay. Actualizar `REQUERIMIENTOS.md` (versión e historial).

---

## 8. Git

- **Rama:** `main`. Los agentes **no hacen commits**. Yo hago uno por unidad, cuando pasa G1, G2 y G3.
- **Formato del mensaje**, en español: `tipo(ámbito): descripción [RF-xx] (#n)`, donde `#n` es el issue (§13). El commit que lo termina en `main` lleva `Closes #n`. Tipos: `feat`, `fix`, `test`, `docs`, `refactor`, `chore`.
- **Todo mensaje de commit termina con:**
  ```
  Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
  ```
- **Descripción de cada PR:** termina con
  ```
  🤖 Generated with [Claude Code](https://claude.com/claude-code)
  ```
- **Antes del commit:** revisar `git diff --staged` para confirmar que no van secretos, modelos ni `target/`.
- **Antes del commit, también:** `git ls-files -o -i --exclude-standard crates/` tiene que salir vacío. Una *fixture* que case con una regla de `.gitignore` (por ejemplo `secrets*`) se queda fuera del repositorio y rompe el clon limpio. Se renombra; la regla no se toca. *(Lección del 2026-11-12, F2-U17.)*
- **Si hay un agente trabajando en el árbol principal, solo se añaden rutas concretas** (`git add docs/…`), **nunca `git add -A`**. Así no se mezcla su trabajo a medio hacer. *(Lección del 2026-11-04.)*
- **Unidades en paralelo:** la segunda va en un `git worktree` (`.worktrees/<ID>`, rama `<id>`). Se fusiona en `main` cuando pasa sus puertas, y después se vuelve a ejecutar G1 en `main`.

---

## 9. Invariantes técnicos (los agentes deben respetarlos)

Vienen de la investigación del 2026-11-04 (REQUERIMIENTOS, §5). Hay que pasarlos en los encargos que los afecten.

### Proveedores (RF-01)
- **Adaptadores:**
  - **Compatible con OpenAI:** NVIDIA, OpenRouter, Groq, OpenAI y AI Studio (por su endpoint OpenAI).
  - **Nativo:** Anthropic.
  - **Vertex:** autenticación de Google Cloud con ADC / `gcloud`, no con API key.
- **Historial de la conversación:**
  - Cada turno se guarda en **formato neutro + formato nativo** del proveedor que lo produjo.
  - Al **mismo proveedor** se le reenvía el nativo **sin cambios**: los bloques *thinking* de Claude y las *thought signatures* de Gemini 3. Si faltan, la API devuelve 400.
  - A otro proveedor se le envía la conversión del neutro.
  - El historial **solo se añade, nunca se edita**. El *system prompt* y la lista de herramientas se congelan por sesión. Para acortarlo se **resume todo**; nunca se recortan mensajes del medio.
- **Respaldo entre proveedores:** hay que distinguir un **límite por minuto** (enfriamiento corto) de una **cuota agotada** o de un error de autenticación o de pago (enfriamiento largo). Así no se reintenta en vano.
- **Ahorro de tokens:** pocas herramientas y con descripciones breves. El TPM gratuito de Groq es de unos 8K.
- **Anthropic (no tiene SDK oficial en Rust, se usa HTTP directo):**
  - **Antes de encargar ese adaptador, cargo la skill `claude-api`** (`curl/examples.md` y `shared/…`) y paso los formatos exactos al implementador.
  - Modelo por defecto si se configura Anthropic: `claude-opus-5-5`.
  - `thinking: {type: "adaptive"}` y `output_config.effort` explícito.
  - **No enviar:** `temperature`, `top_p` ni `tool_choice` forzado.
  - Gestionar `stop_reason: "refusal"`.
  - **Las betas pueden fallar con 400:** en ese caso, reintentar sin ellas.

### Voz (RF-02, RF-03, CC-01)
- **Siempre en local:** la captura, el VAD, el detector de activación y Piper. Ningún audio anterior a "Dayana" sale del PC.
- **Whisper es configurable** (RF-02.1): local, Groq, NVIDIA (gRPC Riva) u OpenRouter. Se elige en Ajustes y en el instalador, y vale para las órdenes y para Meet. **Si el remoto falla, se usa el local.**
- Whisper local y Piper se cargan **bajo demanda** y se liberan al terminar.
- El detector se elige **probándolo en el equipo** (CC-01.6).

### Seguridad (RF-05)
- **`sudo`:** ventana propia de Dayana con el comando exacto y la explicación. Después, la contraseña se pide en el diálogo del sistema (polkit / askpass).
- **Comandos:**
  - los de solo lectura se ejecutan sin preguntar;
  - stdin cerrado, tiempo límite y salida recortada.
- **Borrar:** a la papelera (`gio trash`), y con aprobación.
- **Rutas sensibles:** `~/.ssh`, `~/.gnupg`, llaveros, `.env` y la configuración de Dayana piden confirmación **incluso para leerse**.
- **Registro de acciones (RF-08.3):** se guarda todo lo que se ejecuta y si se aprobó.

### Plataforma
- **Wayland:** las ventanas normales no se pueden colocar ni dejar siempre encima. Por eso la isla es una extensión de GNOME Shell.
- **D-Bus** (`zbus`): MPRIS (música), UPower (batería y cargador), notificaciones.
- **Utilidades del sistema:**
  - `gsettings`: fondo de pantalla;
  - `wpctl`: volumen;
  - `nmcli`: Wi-Fi;
  - `bluetoothctl`: Bluetooth;
  - `gnome-terminal` + `claude` / `claude --continue` / `claude --resume`: sesiones de Claude Code.

---

## 13. Issues (regla del usuario, 2026-12-03, #1)

**Todo cambio se registra como issue de GitHub antes de trabajarlo.** Nada se trabaja sin issue: si no hay issue, ese error o cambio no existe. Vale para mí, para los subagentes, para opencode y para quien contribuya.

- **Antes de empezar:** busco el issue (`gh issue list`). Si no existe, lo creo con sus etiquetas y su hito. Cada encargo (§6) lleva su número: `ISSUE: #n`.
- **El estado se actualiza mientras se trabaja.** Lleva una sola etiqueta `status:` a la vez:
  - el camino normal: `todo` → `in progress` → `in review` (G1 y G2) → cerrado;
  - además, `waiting` (espera una decisión o una acción del usuario) y `blocked`;
  - `lane: opencode` si lo lleva opencode (§12.4).
- **Se cierra al fusionarlo en `main`**, con `Closes #n` (decisión del usuario).
  - Si hay que probarlo en el equipo real, lleva además `needs real test`.
  - Si la G3 falla, el fallo se anota como subtarea en el issue de la unidad.
- **Hallazgos de las puertas:** los que se arreglan dentro de la unidad van como comentario en su issue. Los CRÍTICO y ALTO que se aplazan van como subtareas en ese mismo issue; los MEDIO y BAJO, a la lista de deuda de su área (§7). Un issue se cierra cuando su trabajo está en `main` y probado.
- **Un error nuevo que sale de otro issue no abre issue (regla del mantenedor, 2026-12-09):** se anota como subtarea (`- [ ] …`, con archivo:línea) en el issue del que sale. El issue se cierra cuando todas sus subtareas están hechas o descartadas con su motivo.
- **Etiquetas** (en inglés, decisión del usuario):
  - `type:` bug, feature, design, docs, security, performance, chore, accessibility;
  - `status:` todo, in progress, in review, waiting, blocked;
  - `needs real test`;
  - `priority:` critical, high, medium, low;
  - `os:` common, windows, linux, macos;
  - `desktop:` gnome (los demás escritorios, cuando lleguen);
  - `area:` providers, voice, tools, approvals, window, island, google, data, installer;
  - `lane: opencode`;
  - y las dos que reconoce GitHub para quien quiere colaborar: `good first issue` y `help wanted`.
- **Hitos:** Windows, Open source, Multi-OS, G3 fixes y Phase 6 · Installer.
- **El tablero se mantiene** (§10). Cada fila pendiente lleva su `#n`, y si no coinciden, manda el issue.
- **Los issues serán públicos** cuando se abra el repositorio. En ellos no van datos personales, rutas de casa, IP ni secretos.
