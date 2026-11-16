# Plan de implementación · FASE 3 — Voz

> **Estado:** **G0 aprobado por el usuario el 2026-11-13 (REQUERIMIENTOS CC-10.5).** En construcción.

> **Destino:** `docs/planes/fase-3.md`. **Base:**
> - `docs/arquitectura.md`: «Fase 3: diseño (2026-11-13)», F3.1–F3.12, ADR-21 a ADR-26 y R-23 a R-35;
> - `REQUERIMIENTOS.md` v0.18: RF-02, RF-03, RF-05.4, RF-08.1, RF-08.2, CC-01, CC-03, **CC-10**, P-18 y P-20;
> - `plan-general.md` §4 (FASE 3);
> - las lecciones de `docs/construccion/F2-cierre.md`.
>
> **Este plan manda sobre la arquitectura en dos puntos:**
> - el valor por defecto de `[voice].stt` es `groq` (CC-10.1), no `local` como en F3.4 d;
> - el corte de las unidades de F3.8 (§0.1).
>
> **Modo ponytail:** el diseño más pequeño que cumple cada RF. Lo descartado va en una línea por unidad.

---

## 0. Antes de empezar

### 0.1 De dónde sale el corte de 15

F3.8 fija 11 unidades y su orden. Tres quedaban grandes (L) y se parten; las demás no cambian.

| F3.8 | Este plan | Motivo |
|---|---|---|
| U00 | **U00** | — |
| U01 | **U01a** (ayudante `dayana-stt` y protocolo) + **U01d** (lado del demonio, `[voice]` y respaldo) | Son dos crates, una FFI nueva y dos G3 distintas. Se llama «d» porque U01b y U01c ya existen |
| U02, U03 | **U02**, **U03** | — |
| U05 | **U05**, con el pitido (CC-10.3) | El pitido usa el mismo `pw-play` |
| U06 | **U06a** (textos y `parse_answer`) + **U06b** (bucle de la conversación) + **U06c** (aprobar por voz) | Juntas pasaban de 400 líneas. Así la seguridad por voz queda en una unidad propia |
| U01b | **U01b**, con la rama de chat de audio (CC-10.4) | — |
| U01c | **U01c** | — |
| U04 | **U04** | — |
| U07 | **U07a** (núcleo con dos canales) + **U07b** (controlador, arranque y medida) | U07a toca código que ya existe y no necesita el detector |
| U08 | **U08** | — |

**Orden:** U00 → U01a → U01d → U02 → U03 → U05 → U06a → U06b → U06c → U01b → U01c → **U07a → U04** → U07b → U08.
- Es el orden de F3.8, con U07a delante de U04. U07a no usa el detector, así que **solo U04 y U07b esperan a P-20**, y U04 sigue justo antes de la integración.
- Si se llega a U04 sin P-20, la fase pasa a ⏸ (F3.4 e).
- **Lo hace el orquestador:**
- añadir al tablero las filas nuevas: U00, U01a, U01d, U06a–c y U07a–b;
- hacer que `plan-general.md` §4 (FASE 3) apunte a este archivo.

### 0.2 Decisiones de este plan

1. **El respaldo va en U01d, no en U01b.**
 - Con Groq por defecto (CC-10.1), el `Fallback` es el camino normal. Así se prueba con un remoto falso antes de que exista el de verdad.
 - Hasta U01b y U01c, `groq`, `openrouter` y `nvidia` no tienen remoto y responde el local. Queda marcado con un `shortcut:` cuyo disparador es U01b o U01c.
2. **`[voice]` crece por unidades:**
 - `stt` y `whisper_model` en U01d;
 - `piper_voice` en U05;
 - `wake_threshold` en U04.

 `ReloadConfig` todavía no existe (llega en F4-U08), así que `[voice]` se lee al arrancar.
3. **Un byte de «listo» en el protocolo del ayudante**, un cambio pequeño sobre F3.2.
 - Tras cargar el modelo, `dayana-stt` escribe `0x01`.
 - Sin ese byte no se puede medir el plazo de 10 s «para arrancar» ni saber si la precarga ha terminado.
4. **El pitido es un WAV generado en memoria**, escrito en la misma carpeta tmpfs que las frases.
 - Lo reproduce `pw-play` como una frase más, sin pasar por piper.
 - Así solo hay una forma de reproducir sonido.
5. **La pregunta de una aprobación se dice si la voz está en una conversación** (`Thinking` o `FollowUp`). No se sigue de qué canal es el turno, por dos motivos:
 - la cola atiende un turno a la vez: si la voz está esperando, el turno es casi siempre el suyo;
 - RF-05.4 ya permite contestar por voz a una aprobación nacida de un turno de texto.
6. **Si hay una aprobación pendiente al empezar la frase** (`normal` o `sudo`):
 - la frase se transcribe en local;
 - **nunca se encola como orden**;
 - con `sudo`, solo «para» hace algo.
7. **La parte del demonio del texto de la aprobación se expone aparte** (U07a).
 - Lo encontré al leer `policy/approval.rs:414-425`: si la acción no tiene detalle, `detail` empieza por «Dayana dice: …».
 - Entonces «la primera línea del detalle» sería el texto del modelo, que F3.5 regla 3 prohíbe leer.
8. **Dónde se buscan los programas:**
 - `pw-record` y `pw-play`: en `SYSTEM_PATH` (`policy/blacklist/mod.rs:45`), como el resto de programas del sistema;
 - `dayana-stt`: junto a `current_exe()`;
 - piper: en `data_dir/piper/`.
9. **Los ayudantes falsos de las pruebas son guiones `sh`** escritos en un `TempDir`, con `od`, `head`, `printf` y `sleep`. Los binarios y modelos reales solo se usan en pruebas `#[ignore]`, a mano.
10. **Audio de prueba:**
  - El usuario graba 3 frases de unos 5 s (16 kHz, mono, en español) en la misma sesión que P-20.
  - Viven fuera del repositorio; `*.wav` ya está en `.gitignore`.
  - Las pruebas `#[ignore]` reciben su ruta por `DAYANA_TEST_WAV`.
  - Sirven para R-6, para el VAD y para los remotos.
11. **R-6 en la VPS es solo orientativo**, porque la VPS no es el i5.
  - El dato que decide entre `small` y `base`, y el número de hilos, se mide en el PC (sesión 1 o U07b).
  - Pasar a `base` es solo cambiar la configuración y hacer una descarga.
12. **Los turnos de voz no emiten `Message`.** En D-Bus, F3.6 solo añade `SetMuted` y `Transcript`. Si la ventana necesita esos turnos, lo decide F4.
13. **La voz arranca solo si están todas sus piezas fijas:** el ayudante, el modelo de Whisper, ONNX Runtime, Silero, el detector, piper y la voz. Si falta una, la voz no arranca, el registro lo dice y el modo texto sigue.
14. **Mejoras de F2-cierre:**
  - **Se aplican:**
    - la 2: los atajos siempre con disparador (§0.4);
    - la 3, en lo que toca a F3: archivos nuevos pequeños y pruebas en archivos propios;
    - la 4: medir la RAM desde U01a.
  - **No se aplica:** partir `tools/fs.rs`, `tools/mod.rs` y `db.rs`. F3 no los toca; queda para una limpieza aparte si el usuario la quiere.

### 0.3 Lo que cambia CC-10

| Decisión | Dónde entra | Efecto |
|---|---|---|
| CC-10.1: Groq por defecto | U01d (valor por defecto y respaldo), U01b (adaptador), U06b (sin precarga del local) y U07b (G3 con `groq` y con `local`) | En `listening` no se carga el Whisper local; solo se carga para el «sí / no» y para el respaldo. Por defecto, el audio de después de «Dayana» sale a Groq (RF-02.1c lo permite), así que la prueba de privacidad de U07b es obligatoria. Groq ya no es proveedor de chat (v0.17): su cupo no compite con el del modelo, y R-29 deja de aplicar con la configuración por defecto |
| CC-10.1: el «sí / no» siempre en local | U06c (la orden `local_only`) y U07b (el controlador la respeta) | Dos capas con prueba: la máquina lo pide y el controlador no lo manda al `Fallback` |
| CC-10.2: sin `tainted` | U07a | No hay código. Una prueba fija que una conversación de voz limpia abre una web sin preguntar |
| CC-10.3: pitido | U05 (tono y reproducción) y U06b (la orden al aceptar «Dayana») | `shortcut:` con disparador F4-U02, cuando la isla muestre «escuchando» |
| CC-10.4: OpenRouter con un modelo de chat de audio | U01b, solo si se confirma R-26 | Antes del encargo hay que elegir el modelo, con su precio (§6). Si se usa, el orquestador corrige la fila de OpenRouter de RF-02.1 |

### 0.4 Reglas comunes de los encargos

- **G1** (CLAUDE.md §7):
```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
cargo deny check
```
Las unidades que tocan `dayana-voice` (U01a, U02, U03, U04 y U05) añaden `cargo test -p dayana-voice --features bench`.
- **`cargo tree`, en cada unidad con dependencias nuevas:**
- `whisper-rs` solo en `dayana-stt`: `cargo tree -p dayana -e normal -i whisper-rs` no lo encuentra;
- `dayana-ui` sin `whisper-rs`, `ort`, `reqwest`, `tonic`, `prost` ni `dayana-voice` (§3 y F3.2).
- **Pruebas:**
- sin red, sin micrófono, sin altavoces, sin D-Bus real y sin `sudo`;
- se permiten procesos inocuos (`sh`, `sleep`, `head`, `od`, `printf`, `cat`) para hacer de ayudante, piper, `pw-record` y `pw-play` falsos, y un `TempDir` como `XDG_RUNTIME_DIR` y como `data_dir`;
- las pruebas `#[ignore]` reales (modelos, PipeWire o red con clave) solo las ejecuta el orquestador, a mano. Leen la clave con `Secrets::load`, nunca la imprimen y no guardan audio;
- las pruebas de integración de la voz van en archivos nuevos (`tests/voice_*.rs`), no en `tests/turn.rs` ni en `tests/security.rs`, que ya pasan de 3 000 líneas.
- **Dobles de prueba:**
- los que ya existen: `FakeProvider`, `FakeRunner`, `tests/common/approve.rs` y el par de sockets de `dbus.rs`;
- los nuevos, en `tests/common/fake_voice.rs`: `FakeWakeDetector`, `FakeTranscriber`, `FakeSpeaker` y una fuente de tramas.
- Si una prueba de unidad necesita otro doble, lo define en su propio módulo.
- **Registro:** ningún `tracing` lleva texto transcrito, frases habladas ni audio. Solo duraciones, tamaños y la clase del error. SF y SEC lo comprueban con `grep` sobre el diff.
- **Lecciones de F2:**
- **Tamaño:** un archivo de producción nuevo de más de ~600 líneas es un MEDIO de R, que se parte o se justifica en el plan. `daemon.rs`, `dbus.rs` y `agent/turn.rs` solo crecen lo imprescindible.
- **Atajos:**
  - toda marca `shortcut:` nueva lleva un **disparador observable**: una unidad o fase, una medida o un evento del registro;
  - `sin-disparador` no se acepta: eso es un riesgo aceptado y va a la bitácora;
  - una marca cuyo disparador es una unidad de F3 se cierra o se reescribe en esa unidad;
  - PT lo comprueba con `grep -n 'shortcut:'` sobre el diff.
- **Revisores de la G2:**
- SF y PT, siempre;
- según la unidad: R = `rust-reviewer`, SEC = `security-reviewer` y TD = `type-design-analyzer`;
- DB no hace falta: no cambia el esquema SQLite, porque el `CHECK` de `sessions.channel` ya admite `voice`.
- **La RAM, desde el principio:**
- cada unidad que añade memoria anota su medida en la VPS: U01a, U01d, U03, U04, U05 y U07b;
- **alarma:** si ONNX Runtime más Silero pasan de 50 MB en U03, se escala antes de seguir.

### 0.5 Datos que hay que confirmar antes de cada encargo

Ni el `architect` (F3.12) ni el `planner` pudieron comprobarlos. El orquestador los confirma con la documentación, con `code-explorer` o con una orden de solo lectura, y los pasa en el encargo.

| # | Unidad | Dato | Si no se cumple |
|---|---|---|---|
| C1 | U00 | **Puede que rustix 1 no permita marcar `FD_CLOEXEC` en un descriptor ajeno sin `unsafe`:** `fcntl_setfd` pide un `AsFd`, y fabricarlo desde un número de `/proc/self/fd` (`BorrowedFd::borrow_raw`) es `unsafe`. ADR-22 dice «con `fcntl_setfd` de rustix y sin `unsafe`». Mirar si rustix ofrece algo seguro, por ejemplo `close_range` con `CLOSE_RANGE_CLOEXEC`, que no cierra nada | **U00 no se encarga tal cual.** El orquestador lo lleva al `architect` con dos salidas: (1) una excepción en ADR-22, con un solo `unsafe` en `reaper.rs`, su `SAFETY:` y la revisión de R y SEC; o (2) cambiar el barrido por una comprobación en las pruebas con `/proc/self/fdinfo/<n>`, que no arregla nada en producción y deja R-35 como riesgo aceptado |
| C2 | U00 | Ningún hijo actual hereda a propósito un descriptor ≥ 3. Lo mira `code-explorer` en `exec.rs`, `policy/caller.rs` y `tools/desktop.rs` | Ese hijo se excluye del barrido, con su prueba |
| C3 | U01a | `whisper-rs`: la versión; que `whisper-rs-sys` compila el whisper.cpp incluido sin descargar nada; si usa `bindgen` al compilar (necesita `libclang`); la API del `no_speech` por segmento; cómo silenciar el registro de whisper.cpp; las `default-features` | Sin `no_speech`, se apoya en el VAD, el mínimo de 0,4 s y la lista de alucinaciones. Si descarga algo al compilar, decide SEC |
| C4 | U01a | `cmake`, `clang` y `libclang-dev` en la VPS (`dpkg -l`) | Se piden al usuario con la lista exacta |
| C5 | U01a | Las 3 frases de prueba de §0.2, punto 10 | Plan B: una frase generada con piper y remuestreada dentro de la prueba |
| C6 | U01d | `setpriority` de rustix está en la feature `process`, que ya está activada | Se añade la feature que haga falta (SEC) |
| C7 | U02 | El argv de `pw-record` en PipeWire 1.4 (`--rate 16000 --channels 1 --format f32 --raw -`) y que escriba a stdout con `-`. Se mira en `man pw-cat` de trixie o con `pw-record --help` en el PC | Se ajusta el argv |
| C8 | U02 | Si hay PipeWire en la VPS (`command -v pw-record`) | La prueba real de captura solo se hace en el PC |
| C9 | U02 | `rustix::event::poll` y la feature que lo trae | Un hilo lector aparte (más código) |
| C10 | U03 | `ort`: la versión; que `init_from` no es `unsafe`; qué versión de ONNX Runtime pide; las features mínimas con `load-dynamic` | Si `init_from` es `unsafe`, va al `architect` (ADR-22) |
| C11 | U03 | Si Debian 13 tiene un paquete de ONNX Runtime con esa versión | La *release* oficial de Microsoft, con sha256 |
| C12 | U03 | Silero v5: los nombres y formas de las entradas y salidas (`input`, `state` [2, 1, 128], `sr`) y si hace falta el contexto de 64 muestras delante de cada trama | — |
| C13 | U05 | piper 2023.11.14-2 en trixie: que arranca con `env_clear()` (sus bibliotecas van por `$ORIGIN`); que con `--output_dir` escribe la ruta de cada WAV, una línea por frase y al momento; y qué escribe en stderr (¿el texto?). Se prueba a mano en la VPS tras la descarga | Plan B de R-8: `piper-rs` en un ayudante propio, como `dayana-stt`, en una unidad nueva. Si stderr lleva el texto, se manda a nulo |
| C14 | U05 | P-18 elegida | U05 se puede construir, pero no se cierra sin la voz por defecto |
| C15 | U01b | **R-26:** si OpenRouter tiene `audio/transcriptions`, y si es con multipart o con JSON en base64. Si no lo tiene: un modelo de chat que acepte `input_audio`, su formato y su precio | CC-10.4: la rama de chat |
| C16 | U01b | Groq: la URL, los campos y los límites del plan gratuito de `audio/transcriptions` con `whisper-large-v3` | — |
| C17 | U01c | El `function-id` de whisper-large-v3 en NVCF, el `language_code` y los números de campo de `riva_asr.proto` y `riva_audio.proto` | R-28 |
| C18 | U01c | Si reqwest 0.13 da los *trailers* de HTTP/2 (`grpc-status`) | `tonic`, solo cliente |
| C19 | U01c | Las features de cliente de `tonic` y su TLS, con el mismo proveedor criptográfico que reqwest (lo mira SEC) | — |
| C20 | U07a | Lo mira `code-explorer`: cómo construye `Approvals` la `ApprovalView`; quién llama a `enqueue` y quién lee `State` (también en `dayana-ui`); cómo pasa el canal por `resume` al compactar (`turn.rs:266` y `:441`) | — |
| C21 | U04 | P-20 decidido, con su ganador y sus criterios | La fase pasa a ⏸ |
| C22 | U08 | Que gnome-shell 48 emite `ActiveChanged` al bloquear. Solo se puede ver en el PC, en la G3 | Va al `architect`: `LockedHint` de logind estaba descartado en ADR-25 |
| C23 | todas | El tamaño real y el sha256 de cada modelo al descargarlo | — |

---

## 1. Unidades

#### F3-U00 · `unsafe_code` prohibido y descriptores con `CLOEXEC` antes de cada hijo (ADR-22) — S · riesgo alto
- **Objetivo:**
- **Lints**, en el `Cargo.toml` de la raíz:
  - `[workspace.lints.rust]`: `unsafe_code = "deny"`;
  - `[workspace.lints.clippy]`: `undocumented_unsafe_blocks = "warn"`, que con `-D warnings` es un error.
- **Pruebas:** los dos `unsafe { std::env::set_var(…) }` de `crates/dayana/tests/command.rs` (líneas ~88 y ~361) llevan `#[allow(unsafe_code)]` con su porqué. En producción no hay ninguna excepción.
- **`reaper::spawn_own`:**
  - justo antes de `spawn()`, y con el candado del registro tomado, marca `FD_CLOEXEC` en todo descriptor ≥ 3 de `/proc/self/fd`, con la forma que salga de C1;
  - si no puede leer `/proc/self/fd`, no lanza el proceso y devuelve `Err` (falla cerrado).
- **`exec.rs:143`:** el `shortcut:` se cierra. Queda una línea con lo que no cubre: un descriptor que otro hilo abra entre el barrido y el `fork` (ADR-22).
- **Requisitos:** ADR-22, R-35 y RF-05: un comando aprobado no hereda nada del demonio.
- **Archivos:** `Cargo.toml`, `crates/dayana/src/{reaper.rs, exec.rs}` y `crates/dayana/tests/{command.rs, reaper.rs}`. `crates/dayana/Cargo.toml` solo si C1 pide una feature.
- **Depende de:** F2 cerrada. **Antes del encargo:** C1 y C2.
- **Dependencias nuevas:** ninguna, salvo una feature de rustix (SEC).
- **Pruebas primero** (`tests/reaper.rs`):
- la prueba abre un archivo y le quita `CLOEXEC` (es suyo, así que no hace falta `unsafe`). Un hijo lanzado con `spawn_own` (`sh -c 'ls /proc/$$/fd'`) no lo ve. **Hoy lo ve**;
- en el padre, ese descriptor sigue abierto y se puede leer;
- stdin, stdout y stderr del hijo siguen siendo sus tuberías: la salida capturada es la esperada;
- las pruebas de `exec` y `reaper` de F2 siguen en verde.
- **Aceptación:**
- `cargo test -p dayana --test reaper`, `--test exec` y `--test command`;
- clippy pasa con los dos lints nuevos;
- `grep -rnE '\bunsafe\s*(\{|fn|impl|extern)' crates/*/src` da solo `reaper.rs` (decisión C1).
- **G2:** R, SEC, SF y PT.
- **G3:**
- **VPS:** con el demonio real, pedir por `dayana-ui --send` un `ls -l /proc/self/fd`. Pide confirmación por ser `/proc`; se aprueba. Solo deben salir 0, 1, 2 y el descriptor del propio `ls`.
- **PC:** nada.
- **Se descarta:** `pre_exec`, `close_range` dentro del hijo y `setsid` (ADR-22); cerrar los descriptores en vez de marcarlos.
- **Decisión C1 del G0 (2026-11-13, CC-10.6):**
  - rustix 1.1.6 no tiene `close_range`, y `fcntl_setfd` pide un `AsFd`. El orquestador lo comprobó en el código de rustix.
  - Se permite **una única excepción `unsafe`**: `BorrowedFd::borrow_raw` dentro del barrido de `spawn_own`, con un `#[allow(unsafe_code)]` local y su `// SAFETY:`, y la fila de excepción en ADR-22.
  - R y SEC la revisan en la G2.
  - El criterio «`grep -rn 'unsafe *{' crates/*/src` sale vacío» pasa a ser: **un solo `unsafe`, en `reaper.rs`, con su `// SAFETY:`**.
- **C2, comprobado (2026-11-13, `code-explorer`): ningún hijo hereda a propósito un descriptor ≥ 3, así que no hay nada que excluir del barrido.**
  - Los únicos lanzamientos de producción son dos: `RealRunner::run` (`exec.rs`) y `SudoSlot::launch`, y los dos pasan por `spawn_own`.
  - `CmdSpec` no tiene campo para pasar un descriptor.
  - Los `Stdio::from(OwnedFd)` de las tuberías ya nacen con `CLOEXEC`, y std los duplica a 0 o 1.
  - Los hijos previstos en F3 (`dayana-stt`, `pw-record`, `piper` y `pw-play`) solo usan 0, 1 y 2.
- **RED, GREEN, G1 y G3 (2026-11-13):**
  - **RED:** las pruebas 12–15 de `tests/reaper.rs`. Antes de U00, el hijo heredaba el descriptor 50.
  - **GREEN:**
    - `mark_cloexec_in` en `reaper.rs`, llamado por `spawn_own` con el candado tomado y antes de `spawn()`;
    - los lints `unsafe_code = "deny"` y `undocumented_unsafe_blocks`;
    - los `#[allow]` locales de `tests/command.rs`.
  - **G1:** 1 569 pruebas ×3 y 39 del banco. Hay un solo `unsafe`, en `reaper.rs:120`.
  - **G3 en la VPS:** se le pidió a Dayana `ls -l /proc/self/fd` y se aprobó. El comando solo ve 0 (`/dev/null`), 1 y 2 (sus tuberías) y 3 (su propio `/proc`). No le llega ni la base de datos ni el socket de D-Bus.
- **G2, ronda 1: aprueban los 4 (R, SEC, SF y PT), sin CRÍTICO ni ALTO.**
  - **SEC** da R-35 por cerrado, salvo el hueco aceptado entre el barrido y el `fork`.
  - **PT, mutaciones:** mueren 8 de 10. Sobreviven dos, con su motivo:
    - **M7: tratar cualquier error de `fcntl` como `EBADF`.** Es inalcanzable: con `F_SETFD`, `fcntl(2)` solo devuelve `EBADF`.
    - **M9: tragar `entry?`.** Una entrada ilegible de `read_dir` no se puede provocar en `/proc`.
  - **Ronda corta, hecha:**
    - `SAFETY:` reescrito (R M1);
    - «descriptor {n}: {errno}» en el error (SF B);
    - la prueba 13 comprueba `CLOEXEC` en el padre, y por sí sola mata «marcar con `empty()`» (SF B, PT M-2);
    - la prueba unitaria coloca el descriptor en ≥ 50 y deja de depender del 3 (PT M-1).
  - **Desvío aceptado:** el borde del 3 va en un binario de pruebas propio, `tests/cloexec_edge.rs`, porque en el binario compartido el 3 puede estar ocupado (3 de 10 fallos). Mata el mutante `n <= 3`.
  - `exec.rs` vuelve a llevar `// shortcut:` con el límite, cuándo mejorarlo y la línea de `setsid` (R B2, SF).
  - **G1 del orquestador:** 1 570 pruebas ×3, 39 del banco, `deny` limpio. Un solo `unsafe` (`reaper.rs:120`) y los `allow(unsafe_code)` esperados (`reaper.rs:119` y `tests/command.rs:87/369`).
  - **MEDIO justificados:** SF M1 y PT B1 (la rama de error que no es `EBADF`) y PT B2 (`entry?`), por lo que se explica en M7 y M9.
  - **BAJO aceptados:**
    - `deny` y no `forbid`; lo compensa una búsqueda de `allow(unsafe_code)` en cada G1 (R B3, SEC B1);
    - si `/proc` no está montado, no se lanza nada (SEC B2);
    - el coste del barrido (SEC B3).

#### F3-U01 · Whisper local — partida en U01a y U01d

#### F3-U01a · Ayudante `dayana-stt` y su protocolo (ADR-21) — M · riesgo alto
- **C3 y C4, comprobados por el orquestador el 2026-11-13.** Se descargaron los `.crate` de crates.io y se leyeron sin ejecutarlos.
  - **Versión:** `whisper-rs` 0.16.0 (2026-03-12), que depende de `whisper-rs-sys` 0.15.0. Las dos tienen licencia Unlicense, y whisper.cpp, que va incluido (14 MB), es MIT.
  - **`build.rs`:** compila con el crate `cmake` y genera los *bindings* con `bindgen`, que necesita `libclang`. Si se define `WHISPER_DONT_GENERATE_BINDINGS`, usa los que trae ya generados en `bindings/`.
  - **No descarga nada al compilar:** las URL del `build.rs` solo aparecen en comentarios y en un `panic!` de ROCm para Windows.
  - **API:**
    - `no_speech_probability()` por segmento: existe, así que el umbral `no_speech` es posible;
    - `set_language`, `set_n_threads`, `set_no_context` y `set_single_segment`;
    - `install_logging_hooks()` para mandar el registro de whisper.cpp a `log` o `tracing`.
  - **Hallazgo para U03 (C10):** `whisper-rs` 0.16 trae el VAD de Silero integrado en whisper.cpp (`whisper_vad.rs`). Antes de U03, el `architect` debe valorarlo frente a `ort` y ONNX Runtime (ADR-26). Con él no haría falta ONNX Runtime, pero el demonio enlazaría whisper.cpp, que ADR-21 saca a un proceso aparte.
  - **C4:** `cmake` y `g++` ya están en la VPS. **Faltan `clang` y `libclang-dev`**, que instala el usuario (CC-10.7).
- **C4 y C23 (2026-11-13).** El usuario instaló `clang` y `libclang-dev`. El modelo se descargó con su aprobación, desde `https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin`, a `~/.local/share/dayana/models/ggml-small-q5_1.bin`.
  - **Tamaño:** 190 085 487 bytes.
  - **sha256:** `ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb`. Coincide con el `lfs.oid` que publica la API de Hugging Face.
  - **Permisos:** `600`, y la carpeta, `700`.
  - **C5 sigue abierto:** las 3 frases no existen. La prueba real se ejecuta cuando estén las frases o la de piper (U05).
- **Revisión SEC previa de la dependencia (2026-11-13): APTA CON CONDICIONES**, sin CRÍTICO ni ALTO.
  - `cargo deny check` en un proyecto de prueba con el `deny.toml` del repo: todo `ok`, sin avisos de RustSec y sin licencias nuevas. Entran unos 20 crates, casi todos de compilación (`bindgen`, `clang-sys`, `cmake`, `fs_extra`…). En el binario solo van `whisper-rs` y `whisper-rs-sys`. Hay un duplicado de `shlex` (1.3 y 2.0), que solo da un aviso.
  - whisper.cpp 1.8.3 va incluido. Tiene un solo mantenedor (`tazz4843`), con el repositorio en Codeberg activo en marzo de 2026.
  - **Condiciones que entran en el encargo:**
    1. `whisper-rs = { version = "=0.16.0", default-features = false }` **solo en `dayana-stt`**, sin ninguna feature: ni GPU, ni `openmp`, ni `raw-api`, ni `log_backend`/`tracing_backend`. `deny.toml` no cambia.
    2. Ninguna función `unsafe` de su API: los *callbacks* sin `_safe`, los `*_unchecked`, `set_log_callback`. Ya lo impide `unsafe_code = "deny"`.
    3. `install_logging_hooks()` antes de cargar el modelo. Sin feature de registro, descarta los mensajes de whisper.cpp.
    4. **stdout solo para el protocolo:** `set_print_realtime`, `set_print_progress`, `set_print_special`, `set_print_timestamps` y `set_debug_mode`, todos a `false` **explícitamente**. La prueba real `#[ignore]` comprueba que stdout lleva solo mensajes válidos del protocolo.
    5. **El modelo:** se abre una vez con `O_NOFOLLOW | O_CLOEXEC`, con rustix (`fs` y `process`, que ya están en el lock). Con `fstat` sobre ese descriptor se exige: archivo regular, del uid propio, sin escritura para grupo ni otros y como máximo 1 GiB. Después se carga por `/proc/self/fd/<n>`, para que no haya TOCTOU. Si falla algo: código distinto de 0 y un mensaje en stderr sin la ruta completa.
  - **MEDIO que se justifican aquí** (no se arreglan en U01a):
    - **Otro canal para el protocolo** (descriptor aparte, o `dup2` de stdout): con los parámetros por defecto, whisper.cpp no escribe en stdout, y su `abort` escribe en stderr. Las dos salidas chocan con algo. Pasar un descriptor extra va contra el barrido de CLOEXEC de ADR-22, y `dup2_stdout` exige la feature `stdio` de rustix. La condición 4 y su prueba bastan. Si la prueba real ve algo ajeno en stdout, se reabre.
    - **sha256 en cada arranque del ayudante:** son unos 0,5 s por conversación con 190 MB en el i5. El sha256 se comprueba al descargar (ahora el orquestador; en F6, el instalador, con el valor fijado). En cada arranque se aplica la condición 5.
    - **Límite de memoria y respaldo ante un `SIGSEGV`:** son del demonio y van en U01d. Ahí se trata la muerte del ayudante como un error de transcripción que pasa al respaldo. No se usa `RLIMIT_AS`, que con whisper.cpp da falsos fallos por la memoria virtual. R-24 mide el `VmHWM`.
    - **`GGML_NATIVE=ON`** (compila con `-march=native`): un binario hecho en la VPS puede morir con `SIGILL` en el i5. Regla: **se compila en la máquina que lo ejecuta**. En la sesión de PC se compila allí; no se copia el `target/` de la VPS. Para F6: el instalador compila en el PC y hace `unset` de `WHISPER_*`, `GGML_*` y `CMAKE_*`, porque `build.rs` pasa a CMake todas esas variables del entorno.
- **Objetivo:**
- **`crates/dayana-voice/src/stt_wire.rs`**, puro y sin dependencias:
  - `write_request`, `read_request`, `write_response` y `read_response`, con el formato de F3.2 más el byte de «listo» (§0.2, punto 3);
  - límites: `MAX_SAMPLES = 480_000` (30 s) y `MAX_TEXT_BYTES = 4096`;
  - `WireError` distingue el EOF limpio (el ayudante termina) de un mensaje cortado o fuera de límites.
- **`crates/dayana-stt/`**, binario nuevo. Es miembro del workspace por `crates/*`.
  - Argumentos: `--model <ruta> --threads <n>`, con `n` de 1 a 4.
  - Carga el modelo una vez y escribe «listo». Después, en bucle: petición → `full` → respuesta.
  - Sale con 0 al cerrarse stdin, y con un código distinto de 0 si la petición está cortada o fuera de límites, porque no puede volver a sincronizarse.
  - En stdout solo escribe el protocolo. Nunca escribe el texto en stderr.
- **Parámetros fijos** (F3.4 b):
  - `language = "es"`, sin traducción;
  - `no_context` y `single_segment`;
  - el umbral `no_speech`;
  - whisper.cpp sin mensajes de progreso.

  El `no_speech` de la respuesta es el máximo entre los segmentos.
- **El motor va detrás de un trait privado del binario** (`Engine`), para probar el bucle sin el modelo.
- **Requisitos:** RF-02.1 (local), RF-02.1a (el local se instala siempre), RF-02.2, CC-01.3, ADR-21, R-5, R-6 y R-24.
- **Archivos:**
- `crates/dayana-stt/{Cargo.toml, src/main.rs}`, y también `src/engine.rs` si `main.rs` pasa de ~250 líneas;
- `crates/dayana-voice/src/{lib.rs, stt_wire.rs}`;
- `Cargo.lock` y `deny.toml`, con las licencias que apruebe SEC.
- **Depende de:** U00. **Antes del encargo:** C3, C4, C5 y la descarga de `ggml-small-q5_1.bin` aprobada.
- **Dependencias nuevas (SEC):** `whisper-rs`, con `whisper-rs-sys`, `bindgen`, `cmake`…, solo en `dayana-stt`, sin GPU y con las features mínimas.
- **Pruebas primero:**
- **`stt_wire`:**
  - ida y vuelta, también con 0 muestras;
  - 480 000 muestras se aceptan y 480 001 dan error;
  - un texto de 4 096 bytes se acepta y uno de 4 097 no;
  - UTF-8 inválido → error;
  - un mensaje cortado da un error distinto del EOF limpio;
  - EOF antes de la cabecera → EOF limpio.
- **`dayana-stt`**, con un `Engine` falso y flujos en memoria:
  - argumentos que faltan, `--threads 0` o `5`, o un modelo que no existe → código distinto de 0, con mensaje y sin pánico;
  - el byte de «listo» llega antes de la primera respuesta;
  - dos peticiones seguidas;
  - un fallo del motor → estado 1, y el bucle sigue;
  - EOF → sale con 0;
  - una petición fuera de límites → sale con error.
- **`#[ignore]` real** (`DAYANA_TEST_WAV` y el modelo en `data_dir`): el texto no sale vacío. Se mide el tiempo con 2, 3 y 4 hilos y el `VmHWM` del ayudante.
- **Aceptación:**
- `cargo test -p dayana-voice stt_wire`, `cargo test -p dayana-stt` y `cargo test -p dayana-voice --features bench`;
- `cargo tree -p dayana -e normal -i whisper-rs` no lo encuentra;
- `cargo deny check`.
- **G2:** R, SEC, SF, PT y TD (tipos del protocolo).
- **G3:**
- **VPS:** la prueba real: tiempos con 2, 3 y 4 hilos, que son orientativos, y el `VmHWM`, que se anota para R-24.
- **PC:** R-6 definitivo en la sesión de PC 1 o, si no la hay, en U07b.
- **Límite aceptado:** `dayana-stt` enlaza `dayana-voice` por `stt_wire`. Desde U03 eso trae el código de `ort`, que no se carga (`load-dynamic`).
- **Se descarta:** Whisper dentro del demonio (ADR-04); elegir el modelo en el ayudante (lo pasa el demonio); enviar el audio en streaming.

#### F3-U01d · Whisper local en el demonio, `[voice]` y el respaldo — M · riesgo alto
- **C6 ✅ (2026-11-13):** `rustix::process::setpriority_process(Option<Pid>, i32)` y `getpriority_process` están en rustix 1.1.6, dentro de la feature `process`, que el demonio ya activa. No hace falta ninguna feature nueva.
- **Decisiones tras el análisis de `code-explorer` (2026-11-13):**
  1. **El protocolo es síncrono y el hijo de tokio es asíncrono.** `stt_wire` gana `pub const RESPONSE_HEADER: usize` y una función pura, `response_text_len(&[u8; RESPONSE_HEADER]) -> Result<usize, WireError>`, que valida el estado y el tope de texto antes de reservar memoria.
     - El demonio lee la cabecera con `read_exact().await` y luego el texto.
     - Con todo leído, decodifica con `read_response(&mut &bytes[..])`, que valida todo lo demás.
     - Para escribir: `write_request` a un `Vec` y `write_all().await`.
  2. **`EXIT_SETUP` (2) y `EXIT_PROTOCOL` (1) pasan a `stt_wire` como `pub const`.** `dayana-stt` los usa desde ahí y el demonio los traduce.
  3. **Ruta del modelo:** `Paths.models_dir.join(whisper_model)`, sin subcarpeta. Se corrigió `docs/arquitectura.md`, que decía `models/whisper/`.
  4. **Ruta del ayudante:** `dayana-stt` va junto a `current_exe()`, con una función análoga a `sudo_window_launch`: el padre tiene que ser absoluto y nunca se busca en el `PATH`. `LocalTranscriber` recibe la ruta ya resuelta, para que las pruebas usen un `sh` falso.
  5. **Constantes del router:** `RATE_LIMIT_MIN` y `MAX_COOLDOWN` también pasan a `pub(crate)`. El `Fallback` aplica el mismo `clamp` a `retry_after`. Tiene su propio estado de enfriamiento, mínimo; `Entry`/`Health` no se reutilizan porque están atados a `Provider`.
  6. **`trait Transcriber`:** devuelve `Pin<Box<dyn Future + Send + '_>>`, como `Provider::complete`, para poder usar `Box<dyn Transcriber>`.
  7. **Orden de los campos:** el `Child` tiene que soltarse antes que el `Own`. En una estructura, los campos se sueltan en el orden en que se declaran, al revés que las variables locales de `exec.rs`. Por eso, en la estructura del ayudante vivo, el `Child` se declara **primero**. *(Corregido en la G2: el texto original decía «`Own` antes».)*
  8. **stderr del ayudante:** una tarea lo lee con un tope de 4 KiB. Lo que pase del tope se descarta, para que el hijo nunca se bloquee. Solo se registra con `warn!` cuando hay un fallo, saneado con `is_unsafe_char` y recortado.
  9. **`nice` 10:** `setpriority_process` va justo después del `spawn`; `pre_exec` exigiría `unsafe`. Un fallo es `warn!` y no impide transcribir. Lleva un `shortcut:` por la ventana entre `spawn` y `setpriority`.
  10. **`dayana-stt` entra en la lista `DAYANA` de `policy/blacklist`**, junto a `dayana` y `dayana-ui`, con su prueba: el modelo no puede lanzarlo con `run_command`.
  11. **Arreglar la prueba `seccion_de_nivel_superior_desconocida_es_error` de `config.rs`:** usaba `[voice]` como sección desconocida. Pasa a usar otra sección.
- **Condiciones de la G2 de U01a (2026-11-13), que entran en el encargo:**
  - **Primero el `status`:** se mira antes que `no_speech`. Con `Status::Error`, el `no_speech` y el texto no se leen.
  - **Fallos de `read_response`:** `Eof`, `Truncated`, `Io`, `InvalidStatus` e `InvalidResponse` son siempre `SttError::Helper`. Se mata el ayudante, se vuelve a lanzar en la siguiente y se pasa al respaldo. Un `Eof` aquí significa que el ayudante murió; no es un cierre limpio. Cada caso lleva su prueba.
  - **Plazo de pared** (10 s hasta «listo» y 20 s por petición), con muerte del ayudante. Hay prueba con un ayudante colgado.
  - **El stderr del ayudante se registra** con `warn!`: tiene el motivo de los fallos. Se recorta y nunca lleva texto transcrito. El plan decía stderr a nulo; se cambia por esto.
  - **Texto vacío, o con U+FFFD:** cuenta como «no se entendió», nunca como una orden.
  - **El demonio comprueba `audio.len() <= MAX_SAMPLES`** antes de enviar, con su propio error de entrada.
  - **Los códigos de salida del ayudante**, `EXIT_SETUP = 2` y `EXIT_PROTOCOL = 1`, se traducen a `SttError::Helper` con su motivo.
  - **`no_speech` no basta para descartar el silencio:** con 1 s de ceros, Whisper devolvió «[Música]» con `no_speech` ≈ 0. El filtro real es el VAD (U03) más la lista de alucinaciones (U06a).
- **Objetivo:**
- **`[voice]`** en `crates/dayana-common/src/config.rs`: opcional y con `deny_unknown_fields`.
  - `stt = "groq" | "local" | "nvidia" | "openrouter"`, **por defecto `groq`** (CC-10.1);
  - `whisper_model`, por defecto `ggml-small-q5_1.bin`. Solo admite `[A-Za-z0-9._-]`, no puede ser `.` ni `..` y tiene un tope de longitud.
  - El mensaje de `ConfigError::Parse` lista también los campos de `[voice]`.
- **`crates/dayana/src/voice/stt/mod.rs`:**
  - `trait Transcriber`, asíncrono: `transcribe(&mut self, audio: &[f32], cancel) -> Result<Heard, SttError>`;
  - `Heard { text, no_speech: Option<f32> }`;
  - `SttError`, con las clases de F1-U04 (reutiliza `ProviderError` o lo envuelve) más `Helper`, `Timeout` y `Empty`.
- **`voice/stt/local.rs`, `LocalTranscriber { helper, model, threads }`:**
  - **Lanzamiento:** `dayana-stt` con `spawn_own`, `env_clear()` y `kill_on_drop`; stdin y stdout por tubería, stderr a nulo; `nice` 10 con `setpriority` de rustix (R-31).
  - **Plazos:** 10 s hasta «listo» y 20 s por petición. Si vence uno o se cancela, mata el ayudante y lo vuelve a lanzar en la siguiente.
  - **`start()`:** la precarga.
  - **`release()`:** cierra stdin y espera 1 s; si no sale, SIGKILL. No deja zombis.
- **`voice/stt/fallback.rs`, `Fallback { remote, local }`:**
  - si hay remoto y no se está enfriando, lo usa con un plazo de 8 s;
  - cualquier error o un texto vacío → responde el local, y el remoto se enfría según la clase, con los mismos tiempos que `providers/router.rs` (`TRANSIENT_COOLDOWN`, `RATE_LIMIT_DEFAULT`, `QUOTA_COOLDOWN` y `DISABLED_RETRY`, que pasan a `pub(crate)`);
  - `Cancelled` no enfría ni pasa al local;
  - `local_only()` es la vía del «sí / no».
- **Factoría `from_config`:**
  - `local` → sin remoto;
  - un remoto sin clave en `secrets.toml` → sin remoto y un `warn!`;
  - `groq`, `openrouter` y `nvidia` → sin remoto, con un `shortcut:` cuyo disparador es U01b o U01c.
- El demonio todavía no usa nada de esto; llega en U07b.
- **Requisitos:** RF-02.1, RF-02.1a, RF-02.1b (una sola elección), CC-01.3, CC-10.1, ADR-21, ADR-23, R-5 y R-31.
- **Archivos:**
- `crates/dayana-common/src/config.rs`;
- `crates/dayana/src/lib.rs`;
- `crates/dayana/src/voice/{mod.rs, stt/mod.rs, stt/local.rs, stt/fallback.rs}`;
- `crates/dayana/src/providers/router.rs`, solo la visibilidad de las constantes;
- `crates/dayana/tests/voice_stt.rs` y `crates/dayana/tests/common/fake_voice.rs` (`FakeTranscriber`), nuevos.
- **Depende de:** U01a. **Antes del encargo:** C6.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero:**
- **`[voice]`, en tabla:**
  - sin `[voice]` → `groq` y `small-q5_1`;
  - cada valor de `stt` se acepta;
  - un valor o un campo desconocido, o un `whisper_model` con `/`, `..`, vacío o con caracteres raros → error con la línea y sin citar el valor.
- **Respaldo**, con `FakeTranscriber` y `tokio::time::pause`:
  - cada clase de error remoto (límite por minuto, cuota, autenticación, pago, fallo transitorio, plazo de 8 s y texto vacío) → responde el local;
  - el remoto enfriado no se llama hasta que vence su enfriamiento, corto o largo;
  - `local_only` nunca llama al remoto;
  - sin remoto, siempre responde el local;
  - `Cancelled` no enfría.
- **Ciclo de vida**, con un ayudante falso en `sh`:
  - el argv es exacto y el entorno está vacío;
  - una respuesta correcta se lee bien;
  - sin «listo» en 10 s, o sin respuesta en 20 s → el ayudante muere y el siguiente `transcribe` lo vuelve a lanzar;
  - cancelar a mitad → muere;
  - tras `release()`, `/proc/<pid>` desaparece y no queda zombi;
  - si el ayudante muere solo → `Helper`, y se vuelve a lanzar;
  - su prioridad es 10, leída en `/proc/<pid>/stat`.
- **`#[ignore]` real**, con el `dayana-stt` real (`DAYANA_STT_BIN`) y el modelo: tras 10 ciclos, el `VmRSS` de la prueba vuelve a su valor ± 2 MB y no queda ningún `dayana-stt` vivo.
- **Aceptación:** `cargo test -p dayana-common config`, `cargo test -p dayana --test voice_stt` y la G1.
- **G2:** R, SEC (procesos, configuración y claves), SF, PT y TD (`Transcriber`, `SttError` y la configuración de la voz).
- **G3:**
- **VPS:** los 10 ciclos reales; al final, `pgrep -f dayana-stt` sale vacío.
- **PC:** nada.
- **Se descarta:** `malloc_trim` y `libc`; reintentar el remoto con la misma frase; `ReloadConfig` (F4-U08).

- **Lo que deja la G2 de U01d para otras unidades (2026-11-13):**
  - **U01b/U01c:** `Fallback::release()` libera también el remoto, pero hoy no hay remoto y ninguna prueba lo cubre (PT MEDIO, justificado: no hay qué probar hasta que exista el adaptador). Con el primer remoto entra una prueba con contador de `release` en `FakeTranscriber`, más el límite exacto de `MAX_SAMPLES` en `Fallback` (PT BAJO).
  - **U06a/U06c:** el «sí / no» llama **solo** a `Fallback::local_only`, y una prueba de U01d lo fija. No se impone por tipos (TD MEDIO 4): se acepta como convención, pero U06 debe tener su propia prueba de que una aprobación por voz nunca toca el remoto.
  - **U07b:**
    - el texto transcrito no pasa por `is_unsafe_char` (CC-10: no cuenta como `tainted`), pero Whisper puede devolver caracteres bidi o de control. Revisarlo al meter la voz en el bucle (SEC BAJO 4);
    - liberar el ayudante con `Fallback::release()` al acabar cada conversación (CC-01.3).
  - **R-6 en la G3:** la prueba real de 10 ciclos falló una vez en la VPS: se agotó el plazo de 20 s cuando 5 revisores compilaban a la vez. Con ~13 s por petición sin `audio_ctx`, el margen es muy pequeño. Decidir `audio_ctx` con las frases de C5 es ahora prioritario.

#### F3-U02 · Captura e hilo de audio — M · riesgo medio
- **C7, C8 y C9, comprobados por el orquestador el 2026-11-13:**
  - **C7 ✅:** según el manual oficial de `pw-cat`/`pw-record` (docs.pipewire.org), el argv es `pw-record --raw --rate 16000 --channels 1 --format f32 -`.
    - `--raw` (`-a`) saca muestras sin contenedor y `-` escribe en stdout.
    - `f32` es un formato válido.
    - Hay `--latency` (100 ms por defecto) y `--media-role` (Music por defecto). No se tocan.
    - Que la versión 1.4 de trixie se comporte igual se confirma con `pw-record --help` en la G3 del PC.
  - **C8:** la VPS no tiene `pw-record`, así que la prueba real (`#[ignore]`, 5 s y 156 ± 2 tramas) espera a la sesión de PC 1.
  - **C9 ✅:** `rustix::event::poll(&mut [PollFd], Option<&Timespec>)` es seguro y está en la feature `event` de rustix 1.1.6. Esa feature no está activada en `dayana`: activarla es el único cambio de dependencias, y lo revisa SEC en la G2. No entra ningún crate nuevo.
- **Objetivo:**
- **`crates/dayana-voice/src/segment.rs`**, nuevo y puro: `Ring` de 10 tramas (0,32 s, F3.1).
- **`crates/dayana/src/voice/capture.rs`**, nuevo:
  - **`pw-record`**, con el argv de C7:
    - se resuelve en `SYSTEM_PATH` y se lanza dentro de `spawn_own`;
    - `env_clear()` y solo `XDG_RUNTIME_DIR` y `HOME`; stdin y stderr a nulo;
    - es un `std::process::Child`, que no tiene `kill_on_drop`, así que lleva una guarda que lo mata y lo recoge al soltarse.
  - **El hilo de audio** (`std::thread`) es dueño del hijo y de las piezas (`Box<dyn WakeDetector>`, `Refractory` y `Ring`):
    - lee tramas de 512 muestras con `poll` de 100 ms (C9), para ver el modo y el vigilante aunque `pw-record` no mande nada;
    - pasa cada trama por `feed` y luego por `Refractory`; una activación aceptada es el evento `Wake`;
    - mira el modo (`DetectorOnly | Listen | Stop`) por `std::sync::mpsc` con `try_recv` en cada vuelta;
    - con `Stop`, mata el hijo y devuelve las piezas por el `JoinHandle`;
    - al relanzar `pw-record`, llama a `detector.reset()` porque el flujo es nuevo; el contador de muestras sigue.
  - **Eventos:** por un `tokio::sync::mpsc` de 8, con `try_send`. Si está lleno, el evento se descarta con un solo `warn!`.
  - **Vigilante (R-30)**, una función pura:
    - con 3 s sin tramas, se relanza;
    - si vuelve a fallar, a los 3 s y después cada 30 s;
    - deja un `error!` sin inundar el registro.
  - En `Listen` todavía no hay VAD (llega en U03): el modo existe y el hilo lo respeta.
- **Requisitos:** RF-03.1, RF-02.1c (el audio no sale del hilo), ADR-03, ADR-24, R-30 y R-34.
- **Archivos:**
- `crates/dayana-voice/src/{lib.rs, segment.rs}`;
- `crates/dayana/src/voice/{mod.rs, capture.rs}`;
- `crates/dayana/Cargo.toml`, si hace falta la feature de rustix;
- `crates/dayana/tests/common/fake_voice.rs` (`FakeWakeDetector`).
- **Depende de:** U00. **Antes del encargo:** C7, C8 y C9.
- **Dependencias nuevas:** solo la feature de `poll` de rustix (SEC).
- **Pruebas primero:**
- **`Ring`:** guarda las 10 últimas tramas, en orden; con menos de 10, las que haya.
- **Lector de tramas** sobre un `Cursor`: los bytes f32 LE dan tramas de 512; un resto incompleto no da trama.
- **Hilo**, con `FakeWakeDetector` (detecta en tramas fijadas) y una fuente falsa:
  - sale un solo `Wake` por ráfaga, con la marca de muestras correcta;
  - el detector ve todas las tramas, también en `Listen`;
  - `Stop` devuelve las piezas y el hilo termina;
  - con el canal lleno, el evento se descarta y se avisa una sola vez.
- **Vigilante**, en tabla de instantes:
  - con 2,9 s sin tramas no pasa nada; con 3 s se relanza;
  - el segundo fallo espera 3 s y los siguientes 30 s;
  - cuando vuelven las tramas, se reinicia.
- El argv y el entorno exactos de `pw-record`, con una función pura que construye la orden.
- **Un hijo inocuo hace de `pw-record`:**
  - `sh -c 'head -c 20480 /dev/zero'` da 10 tramas;
  - `sleep 100` dispara el vigilante (con plazos cortos inyectados);
  - al pararse no queda ni el hijo ni su zombi.
- **`#[ignore]` real:** 5 s de `pw-record` dan 156 ± 2 tramas.
- **Aceptación:** `cargo test -p dayana-voice segment`, `cargo test -p dayana voice::capture` y `cargo test -p dayana-voice --features bench`.
- **G2:** R, SEC (procesos y entorno), SF, PT y TD (`AudioEvent` y el modo).
- **G3:**
- **VPS:** solo las pruebas. Sin PipeWire (C8), la prueba real espera al PC.
- **PC (sesión 1):** `pw-record` durante 5 s, y se ve el indicador de micrófono de GNOME (R-34).
- **Se descarta:** `cpal`, `pipewire-rs`, el anillo de 10 s y abrir el micrófono por cada frase.

- **Lo que deja la G2 de U02 para otras unidades (2026-11-13):**
  - **MEDIO de la re-revisión de PT, justificados (no se arreglan en U02):**
    - **El enlace de `pw_record_system`** (`SYSTEM_PATH` más las variables del demonio) solo lo cubre la prueba real `#[ignore]`. Sus dos mitades sí tienen pruebas. Se cierra en la G3 del PC (C8).
    - **El `sleep(poll)` del bucle cuando no hay fuente** no tiene prueba propia; sin él, el hilo gastaría el 100 % de la CPU. En **U07b** se mide la CPU en reposo con `pw-record` ausente o caído, junto a la RAM de CC-01.
  - **G3 del PC (sesión 1):** probar `pw-record` **sin `HOME`** en el entorno. Si funciona, se quita: con `HOME`, `pw-record` lee `~/.config/pipewire/client.conf`, que puede lanzar programas (SEC MEDIO). Si no funciona, se valora añadir `~/.config/pipewire` a las rutas protegidas de RF-05.
  - **U03:** dar a `Listen` su diferencia real con `DetectorOnly`, el VAD; hoy los dos modos se comportan igual (PT ALTO 2). El evento de frase llevará audio, así que `AudioEvent` dejará de ser `Copy` (TD BAJO 1).
  - **U07b:** que el canal de eventos cerrado o `is_finished()` se traten como «hilo de audio caído» y no como una parada normal (SF MEDIO 2: un pánico en el detector mata el hilo).
  - **F4 (la isla):** mostrar «micrófono sin audio» con `AudioEvent::Deaf` y `Recovered` (R-30).

#### F3-U03 · Silero VAD (`ort` con carga dinámica) y segmentador — M · riesgo medio
- **C10, C11 y C12, comprobados por el orquestador el 2026-11-13:**
  - **C10:** `ort` **2.0.0-rc.15** es la última versión, todavía *release candidate*.
    - Licencia MIT o Apache-2.0; pide Rust 1.92 o posterior.
    - `ort::init_from(path)` **no es `unsafe`** (`src/environment.rs:655`, feature `load-dynamic`).
    - Por defecto apunta a ONNX Runtime 1.31, pero tiene features `api-17` … `api-31` para pedir una API más antigua.
    - Features para el encargo: `default-features = false`, `load-dynamic`, `api-21` y las mínimas que haga falta (`std`). Lo revisa SEC, porque es una versión previa.
  - **C11:** **Debian trixie trae `libonnxruntime1.21` (1.21.0+dfsg-1).** Se usa el paquete de Debian, que va firmado, en vez de la *release* de Microsoft: no hay que fijar ningún sha256 propio, y el instalador de F6 lo instala con `apt`. Para que casen (R-27), `ort` va con `api-21`.
  - **C12:** sale del `OnnxWrapper` oficial (`utils_vad.py`) y la interfaz es la misma en v5 y v6:
    - **entradas:**
      - `input` es f32 `[1, 576]`: los 64 últimos valores de la entrada anterior (el contexto) más las 512 muestras nuevas;
      - `state` es f32 `[2, 1, 128]`, a ceros al empezar;
      - `sr` es int64 escalar con el valor 16000;
    - **salidas:** van por posición: primero la probabilidad de voz, después el estado nuevo.
    - **Modelo:** `silero_vad.onnx` de la etiqueta **v6.2.3** (2026-09-23), 2 327 524 bytes. La descarga se aprueba con su URL exacta.
  - **Descarga (C23), aprobada por el usuario el 2026-11-13:**
    - **Origen:** `https://github.com/snakers4/silero-vad/raw/v6.2.3/src/silero_vad/data/silero_vad.onnx`.
    - **Destino:** `~/.local/share/dayana/models/silero_vad.onnx`, con permisos 600.
    - **Tamaño:** 2 327 524 bytes.
    - **sha256:** `1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3`. Coincide con la descarga independiente que hizo SEC.
    - **ONNX Runtime:** lo instala el usuario con `sudo apt-get install -y libonnxruntime1.21`.
  - **Revisión SEC previa de `ort` (2026-11-13): APTA CON CONDICIONES**, sin CRÍTICO ni ALTO.
    - `cargo deny check` pasa. Solo entran `ort` y `ort-sys` (MIT o Apache-2.0), `libloading` 0.9.1 (ISC) y `smallvec`/`cfg-if`, que ya estaban.
    - Con `load-dynamic`, el `build.rs` de `ort-sys` no descarga, no enlaza y no lee variables `ORT_*`.
    - Un solo dueño en crates.io y no hay ninguna 2.x estable: se fija con `=` y el `Cargo.lock`.
    - **Condiciones que entran en el encargo:**
      1. `ort = { version = "=2.0.0-rc.15", default-features = false, features = ["load-dynamic", "api-21"] }`, **solo en `dayana-voice`**.
         - Comprobaciones: `cargo tree -p dayana-ui -e normal -i ort` no lo muestra, y `cargo tree -e features -i ort-sys` no muestra `download-binaries`.
         - Tras compilar, `readelf -d` del demonio no lista `libonnxruntime` en `NEEDED`.
      2. **La biblioteca se carga con `init_from`** desde la ruta absoluta fija `/usr/lib/x86_64-linux-gnu/libonnxruntime.so.1.21`.
         - Antes se comprueba que es un archivo regular, de root y sin escritura de grupo ni de otros.
         - **`init_from` es la primera llamada a `ort`, y solo en `vad.rs`.** Si se toca `ort` antes, carga por `ORT_DYLIB_PATH` o `LD_LIBRARY_PATH` y hace `panic!` si falla.
         - Cualquier error se convierte en `VadError` (R-27).
      3. **El modelo** pasa las mismas comprobaciones que en U01a (archivo regular, propio, sin escritura de grupo ni de otros, tope de ~2,4 MB) y el sha256 fijado en el código. Se carga con **`commit_from_memory`**, con los bytes ya verificados, nunca con `commit_from_file`: así no hay TOCTOU ni `external_data`.
      4. **Sesión:**
         - `with_telemetry(false)`;
         - 1 hilo intra y 1 inter;
         - sin *spinning*;
         - `with_memory_pattern(false)`.
         - **Prohibido:** `with_operator_library`, `with_extensions`, `with_operators`, `preload_dylib`, `set_api`, `commit_from_url` y las funciones `unsafe` (`Tensor::from_raw`, `Value::from_ptr`…).
         - Los tensores se crean con la API propia (`Tensor::from_array`), sin `ndarray`.
      5. **RSS (MEDIO):** `ort` no puede descargar la biblioteca, porque queda en un `OnceLock`. Cuando la carga una vez, se queda en el demonio. Se mide `RssAnon` y `RssFile` antes de cargar, después de cargar y después de soltar la sesión. Si pasa de 50 MB o no vuelve a un nivel aceptable, **se escala antes del commit**. Una posible salida es mover el VAD al proceso del ayudante, y la decide el `architect`.
    - **BAJO aceptados:**
      - `libloading` duplicado (0.8.9 por `clang-sys`, 0.9.1 por `ort`); `deny` solo avisa;
      - `ort` acepta una biblioteca de versión menor más nueva (la ruta fija por SONAME lo acota);
      - `ORT_LOG` cambia el nivel de registro.
  - **Decisiones tras el RED (2026-11-13):**
    - **SHA-256 escrito a mano en `vad.rs`**, siguiendo FIPS 180-4 y probado con 4 vectores estándar (uno es el millón de «a»). No se añade `sha2` ni `aws-lc-rs` a `dayana-voice` para un control de integridad de 40 líneas. Lo revisa SEC en la G2.
    - **`dayana-stt` también compila `ort`**, porque enlaza `dayana-voice` por `stt_wire`. Con `load-dynamic` no enlaza nada, así que es el «límite aceptado» de U01a.
  - **El VAD de whisper.cpp (hallazgo de U01a) se descarta:** el demonio tendría que enlazar whisper.cpp, y ADR-21 lo saca a un proceso aparte. ADR-26 sigue como está.
- **Objetivo:**
- **`crates/dayana-voice/src/vad.rs`:**
  - `Vad::load(ort_lib, model) -> Result<Vad, VadError>`, con `ort` sin `download-binaries` y con `load-dynamic`, una sesión y 1 hilo;
  - `is_speech(&mut self, frame) -> Result<bool, VadError>`, que guarda el estado de Silero v5 entre tramas y usa un umbral fijo;
  - `reset()`;
  - al cargar, comprueba la versión de la biblioteca (R-27): si no casa, da un error claro.
- **`segment.rs`, `Segmenter`**, puro. Recibe `(trama, es_voz: bool)`:
  - al empezar (tras `Wake`), parte del contenido del `Ring`;
  - emite `SpeechStart` en la primera trama con voz;
  - cierra la frase tras 0,8 s (25 tramas) de silencio;
  - descarta las de menos de 0,4 s y las de más de 30 s;
  - nunca incluye más de 10 tramas anteriores a la detección.
- **`capture.rs`:**
  - en `Listen`, cada trama pasa por el VAD y por el segmentador, y salen `SpeechStart` y `Phrase(Vec<f32>)`;
  - el VAD llega al hilo como `FnMut(&[f32]) -> bool` (en producción, `Vad::is_speech`), así que las pruebas del hilo no necesitan ONNX Runtime;
  - si el VAD falla en una trama, la trama cuenta como silencio y se avisa una vez: así falla cerrado y no sale audio;
  - en `DetectorOnly` no corren ni el VAD ni el segmentador.
- **Requisitos:** CC-01.2, RF-02.1c, RF-02.2, ADR-24, ADR-26, R-25 y R-27.
- **Archivos:** `crates/dayana-voice/{Cargo.toml, src/lib.rs, src/vad.rs, src/segment.rs}`, `crates/dayana/src/voice/capture.rs`, `Cargo.lock` y `deny.toml`.
- **Depende de:** U02. **Antes del encargo:** C10, C11, C12, y aprobadas las descargas de ONNX Runtime y de `silero_vad.onnx`.
- **Dependencias nuevas (SEC):** `ort`, con `default-features = false` y `load-dynamic` (trae `libloading`).
- **Pruebas primero:**
- **Privacidad (RF-02.1c):**
  - con voz desde la primera trama tras `Wake`, la frase empieza justo 10 tramas antes;
  - con el anillo a medio llenar, no se inventa audio;
  - ninguna frase empieza antes de «detección − 10 tramas», en varias secuencias generadas.
- **Segmentador**, con una tabla de `bool`:
  - 24 tramas de silencio no cierran la frase y 25 sí;
  - 12 tramas de voz se descartan y 13 no (0,4 s son 12,5 tramas);
  - 938 tramas se descartan;
  - dos frases seguidas;
  - `reset`.
- **Hilo:** en `DetectorOnly`, con un VAD falso que siempre dice «voz», no sale ninguna frase ni `SpeechStart`. En `Listen`, sí.
- **`#[ignore]` real**, con la biblioteca y el modelo en `data_dir`:
  - el silencio no da voz y las frases de prueba sí;
  - se anota el RSS de la prueba antes y después de cargar ONNX Runtime y Silero.
- **Aceptación:**
- `cargo test -p dayana-voice`, `cargo test -p dayana voice::capture` y `--features bench`;
- `cargo deny check`;
- `cargo tree -p dayana-ui -e normal -i ort` no lo muestra.
- **G2:** R, SEC (`ort` y la biblioteca descargada), SF y PT.
- **G3:**
- **VPS:** el VAD real y su RSS. Si ONNX Runtime más Silero pasan de 50 MB, salta la alarma de §0.4.
- **PC:** nada.
- **Se descarta:** `download-binaries`, `tract`, el VAD en reposo y un trait para el VAD.

- **G3 de U03 en la VPS (2026-11-14), tras instalar el usuario `libonnxruntime1.21`:**
  - **La biblioteca:** el archivo real es `libonnxruntime.so.1.21.0`, de root y con modo 644. Cumple la regla de versión.
  - **La prueba real** `real_silencio_no_es_voz_voz_si_y_rss_de_cargar` pasa: Silero carga, acepta las entradas (`input` [1,576], `state`, `sr` escalar) y el silencio no da voz.
    - Sin WAV no se probó que la voz dé voz (C5).
  - **RSS en kB, como (RssAnon, RssFile):**

    | Momento | RssAnon | RssFile |
    |---|---|---|
    | Antes de cargar | 268 | 3 212 |
    | Tras cargar | 25 488 | 21 500 |
    | Tras inferir | 25 552 | 21 932 |
    | Tras soltar la sesión | 18 624 | 21 932 |

    - **Crecimiento:** 42 MB, por debajo de la alarma de 50 MB (condición 5 de SEC).
    - **Tras soltar la sesión quedan ~40 MB,** porque la biblioteca no se descarga. El demonio quedaría en unos 50 MB en reposo tras la primera conversación, dentro de CC-01. La medida que cuenta se hace en el PC, en U07b.
  - **Ruido en stderr:** el paquete de Debian escribe al cargar varias líneas «Schema error: Trying to register schema … already registered». Son inocuas: es un aviso conocido de ese paquete. Llegarán al registro del demonio. Si molestan, en U07b se valora.
  - **Comprobaciones:** `readelf -d` del demonio no lista onnxruntime y `cargo tree -p dayana-ui -i ort` no lo encuentra.
- **Lo que deja la G2 de U03 para otras unidades (2026-11-13):**
  - **Cambios respecto al plan:**
    - **`MAX_PHRASE_FRAMES` pasa a 902** (~28,9 s de voz), para que una frase con su pre-roll y el silencio final quepa en `MAX_SAMPLES` (TD ALTO). Lo comprueba una aserción en compilación.
    - **El VAD llega al hilo por un *trait* pequeño** (`is_speech` y `reset`), no por un cierre: hace falta reiniciar el estado de Silero al pasar a `Listen` y al relanzar. El plan descartaba el *trait*.
    - **Nuevos eventos:** `SpeechDiscarded` y `VadFailed`.
  - **U07b:**
    - **Cargar el `Vad` de forma perezosa**, en la primera trama de `Listen`, nunca al arrancar el demonio. ONNX Runtime no se descarga una vez cargado (R M4, SEC MEDIO 5): el RSS «tras la primera conversación» es el que cuenta para CC-01.
    - **Tratar `VadFailed`** como «la voz no oye» y avisar al usuario.
  - **U06b:**
    - un `SpeechStart` se cierra con `Phrase`, `SpeechDiscarded` o `VadFailed`;
    - un `Phrase` perdido por canal lleno deja un `error!`, y el bucle debe tener su propio plazo.
    - **Ese cierre no es absoluto** (SF MEDIO 2 y TD BAJO de la re-revisión, justificados): con el canal lleno se pueden perder `SpeechDiscarded` y `VadFailed`. Un relanzamiento de `pw-record` en mitad de una frase la tira sin avisar.
    - Por eso U06b toma como **cierre implícito** de un `SpeechStart` cualquiera de estos: `Deaf`, `Recovered`, un `SpeechStart` nuevo o su propio plazo.
  - **G3 de U03, antes del commit:** la prueba real con `libonnxruntime1.21` y las cifras de RSS (condición 5 de SEC). También hay que mirar el nombre real del archivo con `readlink -f /usr/lib/x86_64-linux-gnu/libonnxruntime.so.1.21`.

#### F3-U05 · Piper en modo carpeta, `pw-play` por frase y pitido — M · riesgo medio
- **Objetivo:**
- **`crates/dayana-voice/src/wav.rs`**, puro:
  - `wav_bytes(&[f32], rate) -> Vec<u8>`: PCM de 16 bits con cabecera de 44 bytes; lo reutiliza U01b;
  - `beep()`: un tono de ~150 ms, con subida y bajada para que no chasquee (CC-10.3).
- **`crates/dayana/src/voice/tts.rs`:**
  - **`trait Speaker`:** `speak(sentences)`, `beep()`, `stop()` y `release()`, con los eventos `SentenceStarted(i)` y `Done`.
  - **`sentences(text) -> Vec<String>`**, puro:
    - parte por `.`, `?`, `!`, `…` y los saltos de línea;
    - quita `*`, `#`, `` ` `` y lo que marque `is_unsafe_char`;
    - no deja frases vacías;
    - parte una frase muy larga (con un tope fijo).
  - **`PiperSpeaker`:**
    - **La carpeta** es `$XDG_RUNTIME_DIR/dayana/tts`, con modo 0700. Se crea, se comprueban el dueño y el modo, y se vacía al empezar y al soltar.
    - **Piper:** `piper --model <voz>.onnx --output_dir <carpeta>`, desde la ruta fija `data_dir/piper/piper`, nunca por `PATH`. Se lanza en la primera frase de la conversación, con `env_clear()`, y recibe una frase por línea en stdin.
    - **Por cada línea de stdout:** comprueba que la ruta está dentro de la carpeta, que es un archivo normal y que no es un enlace. La reproduce con `pw-play <wav>` (un hijo por frase, en serie, resuelto en `SYSTEM_PATH`) y borra el WAV al terminar.
    - **`stop()`:** SIGKILL a `pw-play` y a piper. **`release()`:** mata piper y vacía la carpeta.
    - **`beep()`:**
      - la primera vez escribe `beep.wav` en la carpeta;
      - lo reproduce con `pw-play`, sin piper;
      - lleva `// shortcut: pitido mientras no hay isla; quitarlo en F4-U02, cuando la isla muestre «escuchando»`.
- **`[voice].piper_voice`:** por defecto, la voz de P-18, con la misma validación de nombre.
- **Requisitos:** RF-02.3, RF-08.1 (el corte), CC-01.3, CC-10.3, ADR-04 (Piper), R-8 y R-24.
- **Archivos:**
- `crates/dayana-voice/src/{lib.rs, wav.rs}` y `crates/dayana/src/voice/{mod.rs, tts.rs}`;
- `crates/dayana-common/src/config.rs`;
- `crates/dayana/tests/voice_tts.rs` (nuevo) y `crates/dayana/tests/common/fake_voice.rs` (`FakeSpeaker`).
- **Depende de:** U01d (`[voice]`). **Antes del encargo:** C13, y aprobadas las descargas de piper y de la voz. **Antes de cerrarla:** C14.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero:**
- **`wav_bytes`:** cabecera RIFF/WAVE con los tamaños correctos, 16 kHz, mono y 16 bits; los valores fuera de [−1, 1] se recortan.
- **`beep()`:** dura lo fijado y empieza y acaba en 0.
- **`sentences`**, en tabla:
  - «¿Qué hora es? Son las 3.» da 2 frases;
  - el markdown desaparece;
  - un texto vacío no da ninguna frase;
  - una frase de 2 000 caracteres se parte.
- **Rutas que llegan de piper:** fuera de la carpeta, con `..`, un enlace o un archivo que no existe → ni se reproduce ni se borra; un `warn!` y se pasa a la siguiente.
- **Con un piper falso en `sh`** (lee líneas y escribe rutas de WAV ya creados) y un `pw-play` falso (`sleep`):
  - las frases van en serie;
  - sale un `SentenceStarted` por frase y un `Done` al final;
  - cada WAV se borra.
- **`stop()` a mitad de una frase:** `pw-play` y piper mueren en menos de 300 ms (con margen), sin zombis.
- **`release()`** vacía la carpeta.
- **Una carpeta con otro modo o de otro dueño** → error, y no se usa.
- El argv y el entorno exactos de piper y de `pw-play`.
- **`piper_voice`:** valores válidos e inválidos.
- **`#[ignore]` reales:** piper real con 3 frases da 3 WAV, y se mide su `VmHWM` (VPS); `pw-play` real del pitido y de una frase (PC).
- **Aceptación:** `cargo test -p dayana --test voice_tts`, `cargo test -p dayana-voice` y `--features bench`.
- **G2:** R, SEC (binario descargado, rutas que llegan de un hijo y archivos en tmpfs), SF, PT y TD (`Speaker`).
- **G3:**
- **VPS:**
  - piper real escribe la ruta con `--output_dir` (R-8);
  - el `VmHWM` con 3 frases (R-24);
  - la carpeta queda vacía al final.
- **PC (sesión 1):** se oyen la voz de P-18 y el pitido. El corte con «para» se mide en U07b.
- **Se descarta:** `piper-rs` dentro del demonio, un piper por frase, el audio crudo por stdout y leer el WAV en memoria.
- **C13 y descargas, hecho por el orquestador (2026-11-14):**
  - **Piper:** el usuario aprobó `piper_linux_x86_64.tar.gz` de la versión 2023.11.14-2.
    - sha256 `a50cb45f355b7af1f6d758c1b360717877ba0a398cc8cbe6d2a7a3a26e225992`, 26 460 462 bytes. GitHub no publica *digest* de esa versión, así que el tamaño coincide y el hash queda anotado aquí.
    - Ninguna ruta absoluta ni con `..` en el tar.
    - Está en `~/.local/share/dayana/piper/` (`data_dir/piper/piper`). Trae su propio `libonnxruntime.so.1.14.1` por `$ORIGIN`, separado del ONNX Runtime de Debian que usa el VAD. SEC lo mira en la G2.
  - **Voz provisional (P-18 sigue abierta):** `es_MX-claude-high`, apache-2.0, 22 050 Hz.
    - `.onnx`: sha256 `3ef40a71ea63852cd8ab7e6fa7d2ecdcfa67a0b47c9c48e3f10e02ee02083ea0`, que coincide con el LFS de Hugging Face, 63 122 309 bytes.
    - `.onnx.json`: sha256 `1afc81f703c0e4cb3b4d7c0dca096b8b54a98806807f0170cf5eb5557723c12d`.
    - Las dos en `~/.local/share/dayana/models/`, con modo 600.
  - **C13, probado a mano en la VPS:**
    - arranca con `env -i`;
    - con `--output_dir` escribe **un WAV por cada línea de stdin** e imprime su ruta absoluta en stdout en cuanto lo tiene;
    - stderr no lleva el texto: solo carga, carpeta de salida, *real-time factor* y fin.
  - **Cifras:** carga la voz en ~3,2 s; RTF ~0,4; pico de RSS ~141 MB en su propio proceso, bajo demanda (R-24).
  - **Decisiones:**
    - `piper_voice` por defecto es `es_MX-claude-high`, hasta P-18;
    - stderr de piper con tope de 4 KiB, como `LocalTranscriber`;
    - **una frase por línea**, por eso `sentences()` nunca deja un salto de línea dentro de una frase.
- **Decisiones del RED de U05 (orquestador, 2026-11-14):**
  - **API:**
    - `Speaker` con `speak(Vec<String>)`, `beep()`, `stop()` y `release()`;
    - `SpeakEvent { SentenceStarted(usize), Done }` por un `Receiver`;
    - `TtsError { Folder, Helper }`;
    - `MAX_SENTENCE_CHARS = 200`;
    - pitido de 150 ms a 16 kHz.
  - **Si piper muere o se cuelga a mitad:** `error!` y `Done`. No hay evento `Failed`: el bucle pasa a seguimiento y, si nada llega, tiene su plazo de 60 s.
  - **`stop()` no emite más eventos**, ni siquiera `Done`. Es el contrato de U06b: `StopSpeaking` descarta lo pendiente. Hace falta una prueba que lo fije.
  - **Se aceptan:**
    - las frases con una ruta mala no emiten `SentenceStarted`;
    - un fallo al lanzar es un `Err` síncrono de `speak`;
    - la carpeta como enlace es un error;
    - `release` vacía la carpeta sin borrarla;
    - `pw-play` recibe `XDG_RUNTIME_DIR` y `HOME`, como `pw-record`.
- **Lo que deja la G2 de U05, ronda 1 (2026-11-14):**
  - **Resultados:**
    - SEC es apta y R aprueba;
    - SF bloquea con 1 ALTO;
    - PT bloquea con 3 ALTO de pruebas, con 43 de 70 mutaciones detectadas.
  - **Se arregla:**
    - **SF A1 · plazo por frase en `pw-play`:** 60 s. Al vencer, `error!` y se sigue con la siguiente frase.
    - **SF M1:** un fallo de `pw-play` va a `error!`, con hasta 1 KiB de su stderr saneado.
    - **SF M2 y R 1:** el `JoinError` va a `error!`, sin `.ok()`. Si una tanda encadenada empieza con piper ya muerto, también `error!`.
    - **SF M4 y R 6:** `Drop` vacía la carpeta, en síncrono.
    - **SF M5:** `empty` devuelve cuántos archivos no pudo borrar, y `release` deja un `error!` si queda algo.
    - **SF M6 y R 3 · contrato:**
      - tras `stop().await`, el que llama vacía el canal con `try_recv`;
      - se documenta en el trait y se prueba: con eventos en cola, `stop` y un vaciado dejan el canal vacío durante 500 ms;
      - es un requisito de U07b.
    - **R 2 · `stop`/`speak` seguros ante cancelación:** el token se renueva justo después de `cancel()`.
    - **R 4 y SEC B2:** `stop` vacía la carpeta, para que ningún WAV de la respuesta cortada se quede en la RAM.
    - **R 5:** `wav_bytes` devuelve `Option`, con `u32::try_from` y operaciones `checked_*`, para que U01b no desborde.
    - **R 7:** la constante de longitud común pasa a llamarse `MAX_FILE_NAME_LEN`.
    - **SEC M1:**
      - un constructor de producción `PiperConfig` deriva la carpeta de `XDG_RUNTIME_DIR` y falla si falta, está vacía o es relativa, como `pw_record_env`. Nunca hay alternativa en `/tmp`;
      - `open_folder` exige una ruta absoluta.
    - **SEC M2:** antes de lanzar, `fstat` de `piper` y de su carpeta: tienen que ser del usuario y no escribibles por el grupo ni por otros. La integridad real sigue siendo cosa del instalador, con el sha256 `a50cb45f…`.
    - **SEC B3:** `speak_inner` también filtra con `is_unsafe_char` y aplica el tope de 200 caracteres.
    - **Pruebas que faltan (PT):**
      - ALTO 1: `speak` después de `stop`;
      - ALTO 2: una función pura `check_owner(uid, mode)` probada con un uid ajeno;
      - ALTO 3: dos `speak` seguidos, que suenan en serie y cada uno con sus índices y su `Done`;
      - MEDIO 4–10: piper muerto entre respuestas, un fallo de escritura en stdin, un `beep` que falla, `beep` tras `release`, una ruta de fuera con el mismo nombre, piper que devuelve `beep.wav` y un salto de línea dentro de una frase;
      - BAJO 11–13: la tabla exacta de `sentences`, que «3.5» no parta, y los valores 200 y 150 fijados.
  - **Se justifican:**
    - **SF M3:** `Done` no dice cuántas frases sonaron. El bucle no lo necesita, y la isla de F4 lo verá en el registro.
    - **SEC B1 · TOCTOU entre la comprobación y `pw-play`:** la carpeta es 0700 y la escribe solo piper. Como mucho suena otro audio; no hay ni escritura ni fuga.
    - **R 4 · tope de frases por `speak`:** con 200 caracteres por frase, una respuesta larga ocupa pocos MB en tmpfs, y `stop` ya la vacía. Escalonar la escritura de stdin queda para cuando se mida en U07b.
    - **PT 14 y 15:** el pitido sin piper y el 0600 de `beep.wav` ya quedan cubiertos por el 0700 de la carpeta.
    - **El plazo de 300 ms de `stop`:** se mantiene, y se revisa si falla con la VPS cargada.

#### F3-U06a · Textos de la voz: filtros, «¿estás ahí?», «para», `parse_answer` y `system_voice.md` — S · riesgo alto
- **Objetivo** (`crates/dayana/src/voice/text.rs`, puro):
- **`normalize`:** pasa a minúsculas, quita las tildes con una tabla propia (la `ñ` se queda), quita los signos y deja espacios simples.
- **`clean(text) -> Option<String>`:**
  - un texto vacío → `None`;
  - una alucinación típica de una lista fija («gracias», «gracias por ver el video», «subtítulos realizados por la comunidad de Amara.org», «suscríbete»…), comparada ya normalizada → `None`;
  - quita «Dayana» al principio.
- **`kind(text) -> Phrase { AreYouThere, Stop, Order(String) }`:**
  - «¿estás ahí?» → `AreYouThere`;
  - «para», «detente», «cancela» o «basta» solos, como mucho con palabras neutras → `Stop`;
  - lo demás → `Order`, con el texto limpio original.
- **`parse_answer(text) -> Option<Answer { Yes, No, Stop }>`**, exactamente como F3.5, punto 5.
- **`approval_prompt(title, action_line) -> String`:** el título, la primera línea de la parte del demonio (como mucho 120 caracteres) y «¿Sí o no?». Recibe solo la parte del demonio, que expone U07a.
- **Textos fijos:** «Aquí estoy», «Di sí o no», «Te abrí una ventana para revisarlo», «Estoy ocupada, prueba en un momento» y «Ahora no puedo aceptar aprobaciones por voz».
- **`crates/dayana/prompts/system_voice.md`:**
  - respuestas de 1 a 3 frases, sin markdown;
  - no dice su nombre ni lee rutas largas;
  - lleva `{fecha_hora}`, como `system_text.md`;
  - `pub const SYSTEM_VOICE` va junto a `SYSTEM_TEXT` (`agent/turn.rs:33`).
- **R-9:** la prueba de `tools/mod.rs` (~línea 1050) también mide con `system_voice.md`, y debe quedar por debajo de 1 500 con el factor 1,3.
- **Requisitos:** RF-03.2, RF-03.5, RF-05.4, RF-08.1, D-4, D-7, ADR-25, R-9, R-25 y CC-03.3.
- **Archivos:**
- `crates/dayana/src/voice/{mod.rs, text.rs}`;
- `crates/dayana/prompts/system_voice.md`, nuevo;
- `crates/dayana/src/agent/turn.rs`, solo la constante;
- `crates/dayana/src/tools/mod.rs`, solo la prueba de R-9;
- `crates/dayana/tests/voice_approval.rs`, nuevo.
- **Depende de:** U00.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero:**
- **`parse_answer`, CC-03.3** (en `tests/voice_approval.rs`):

  | Entrada | Resultado |
  |---|---|
  | «sí», «si», «Sí.», «SÍ», «sí, por favor», «apruébalo» | `Yes` |
  | «vale», «dale», «claro», «ok» *(quitados por M4, 2026-11-15: son muletillas que dicen la tele u otra persona)* | `None` |
  | «no», «no, recházalo» | `No` |
  | «para», «Dayana, para», «cancela ya» | `Stop` |
  | «sí, claro que no», «sí, bórralo», «sí no», «no sé», «sí sí sí sí» (4 palabras), vacío | `None` |

- **`clean`:**
  - cada alucinación da `None`, también con signos y mayúsculas;
  - «Dayana, abre…» → «abre…»;
  - una orden con «gracias» en medio sigue.
- **`kind`:**
  - «¿Estás ahí?» y «Dayana, ¿estás ahí?» → `AreYouThere`;
  - «para» y «basta ya» → `Stop`;
  - «para mañana apunta pan» → `Order`.
- **`approval_prompt`:**
  - de un detalle de 3 líneas solo sale la primera;
  - 200 caracteres se recortan a 120;
  - nunca aparece «Dayana dice».
- **R-9**, con `system_voice.md`.
- **Aceptación:** `cargo test -p dayana voice::text`, `cargo test -p dayana --test voice_approval` y `cargo test -p dayana tools::`.
- **G2:** R, SEC (`parse_answer` decide una aprobación), SF y PT.
- **G3:** solo las pruebas, en la VPS.
- **Se descarta:** entender respuestas largas («sí, pero solo el primero»), sinónimos fuera de la lista y cualquier análisis del lenguaje.

- **Lo que deja la G2 de U06a (2026-11-14):**
  - **Cambio de ADR-25, decidido por el orquestador** a raíz de dos ALTO (SEC y SF): **nunca se aprueba por voz lo que no se ha oído entero.**
    - `approval_prompt(título, detalle)` devuelve `Option`. Dayana lee el título y todas las líneas del detalle del demonio, como mucho 3 líneas de 120 caracteres y 240 en total, sin caracteres de control ni bidi.
    - Si no cabe entero, devuelve `None`: no hay aprobación por voz y Dayana dice «Te abrí una ventana para revisarlo».
    - Antes solo se leía la primera línea recortada. Así se perdía, por ejemplo, el «Hasta:» de un «mover» o el final de un comando largo.
    - Se actualiza ADR-25 en `arquitectura.md` al cerrar U06a.
  - **«ya» como palabra neutra** solo vale con «no» o «para»: «ya vale» no es un «sí». `kind` devuelve `Option` y detecta «para» con una regla más amplia que `parse_answer`.
  - **Qué significa cada `None` (re-revisión de SF y SEC):** el bucle de voz de U06b y U06c lo respeta tal cual.
    - **`kind`:** se descarta en silencio, sin responder ni pitar.
    - **`approval_prompt`:** Dayana dice `WINDOW_OPENED` y no acepta el «sí» por voz.
    - **`parse_answer`:** Dayana dice `SAY_YES_NO`.
    - **`approval_prompt` solo se usa con `ApprovalKind::Normal`;** `Sudo` va siempre a la ventana. Se escribe una prueba de integración con el `describe` real de Mover, Comando y Escribir; la de Escribir da `None`.
    - **Escribir archivos y añadir notas casi nunca caben** en lo que se lee por voz, así que van a la ventana. Es la opción segura.
  - **G3 de U05/U07b (SEC BAJO):** comprobar cómo lee Piper los símbolos (`/`, `~`, `-`) en una aprobación. Si «rm -rf ~» se oye como «rm rf», se valora dejar la aprobación por voz solo para acciones sin rutas ni comandos.
  - **Para U06c (SEC MEDIO 1 y 2), sin código hasta entonces:**
    - **Whisper inventa respuestas:** con ruido, Whisper puede devolver «Sí.» o «Sí, sí, sí». Una respuesta de aprobación exige, además de `parse_answer`, el umbral `no_speech` y una duración mínima de voz según el VAD (~250–300 ms).
    - **Eco de la propia Dayana:** no se escucha la respuesta mientras suena la pregunta. La escucha se abre al acabar el TTS, con un margen de guarda.

#### F3-U06b · Bucle de voz: `voice_loop::step` para la conversación — M · riesgo medio
- **Objetivo** (`crates/dayana/src/voice/voice_loop.rs`): una función pura, sin tokio ni procesos. `now: Instant` llega con los eventos.
- **Estados:** `Idle`, `Listening`, `Transcribing`, `Thinking`, `Speaking`, `FollowUp` y `Muted`.
- **Eventos:**
  - `Wake`, `SpeechStart`, `Phrase` y `Heard(Result)`;
  - `Enqueued(Result)` y `Reply(Result<String, ReplyError { Cancelled, Other(String) }>)`;
  - `SentenceStarted(i)` y `SpeechDone`;
  - `Tick(now)`, `Muted(bool)` y `Cancel` (de D-Bus).
- **Órdenes:**
  - `SetMode`, `Beep`, `StartHelper` y `ReleaseHelpers` (el ayudante y piper);
  - `Transcribe { audio, local_only }` y `Enqueue { text, new_session }`;
  - `CancelOwn` y `CancelTurnSlot`;
  - `Speak(text)` y `StopSpeaking`;
  - `PublishState` y `PublishTranscript`.
- **Recorrido** (F3.1, pasos 1 a 6):
  1. **«Dayana» aceptada:** `Beep` (CC-10.3), `SetMode(Listen)` y un plazo de 8 s. Con `stt = local`, también `StartHelper`.
  2. **8 s sin voz:** vuelve al reposo sin decir nada.
  3. **Frase:** `Transcribe`, en modo `DetectorOnly` mientras transcribe.
  4. **El texto** pasa por `text::clean` y `text::kind`:
     - `AreYouThere` → `Speak("Aquí estoy")`, sin encolar (D-7);
     - `Stop` → reposo y `ReleaseHelpers`;
     - `Order` → `Enqueue`, con `new_session` solo en la primera orden después del reposo.
  5. **Respuesta:** `Speak`, en modo `DetectorOnly`. Un turno cancelado no se dice.
  6. **`SpeechDone`:** pasa a `FollowUp` durante 8 s.
     - Si oye voz, vuelve a `Listening` con `new_session = false`.
     - Si hay silencio, `ReleaseHelpers` y reposo.
- **Interrumpir** (F3.5, «Para»):
  - **`Wake` en `Thinking`:** `CancelOwn`, `Beep` y `Listening`.
  - **`Wake` en `Speaking`:** `StopSpeaking`, `Beep` y `Listening`. Se ignora si la frase que suena contiene «dayana» (autoactivación).
  - **«para» sin turno de voz:** `CancelTurnSlot`.
  - **`Cancel` por D-Bus:** `StopSpeaking` y `CancelOwn`.
- **Silenciar:**
  - `Muted(true)` → `SetMode(Stop)`, `StopSpeaking` y `ReleaseHelpers`, sin cancelar un turno de texto;
  - `Muted(false)` → reposo.
- **Errores:**
  - `Heard(Err)` → reposo, con un `warn!` sin texto;
  - `Enqueued(Busy)` → «Estoy ocupada…»;
  - `Reply(Err(Other(t)))` → `Speak(t)`.
- **Requisitos:** RF-03.2, RF-03.3, RF-03.5, RF-08.1, RF-08.2, D-7, CC-10.3 y ADR-24.
- **Archivos:** `crates/dayana/src/voice/{mod.rs, voice_loop.rs}` y `crates/dayana/tests/voice_loop.rs`, nuevo.
- **Depende de:** U06a.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero** (una tabla estado × evento → órdenes, en `tests/voice_loop.rs`):
- el recorrido completo de una orden, con `Beep` al aceptar «Dayana»;
- los plazos: a 7,999 s sigue y a 8 s vuelve, tanto en la escucha como en el seguimiento;
- voz durante el seguimiento → `Enqueue { new_session: false }`;
- «¿estás ahí?» → `Speak("Aquí estoy")` y ningún `Enqueue`;
- autoactivación: un `Wake` mientras suena una frase con «Dayana» no hace nada;
- interrumpir en `Thinking` y en `Speaking`; «para» con turno de voz y sin él;
- `StartHelper` solo con `stt = local`, y `ReleaseHelpers` al terminar el seguimiento;
- silenciar y quitar el silencio desde cada estado;
- solo se pide transcribir una frase en `Listening`, nunca en `Idle`, `Speaking` ni `Muted`;
- `Reply(Err(Cancelled))` → ningún `Speak`.
- **Aceptación:** `cargo test -p dayana --test voice_loop`.
- **G2:** R, SF, PT y TD (estados, eventos y órdenes).
- **G3:** solo las pruebas, en la VPS.
- **Se descarta:** escuchar frases sin «Dayana» en `Thinking`, pulsar para hablar y un `Listen()` por D-Bus.

- **Decisiones del RED y GREEN de U06b (2026-11-14):**
  - **Plazo de 8 s, corregido por el orquestador:** son «8 s sin voz». Tras un `SpeechStart`, la escucha espera al cierre (`Phrase`, `SpeechDiscarded`, `VadFailed`, `Deaf`, `Recovered` o un nuevo `SpeechStart`). Hay un plazo de seguridad de 35 s, mayor que la frase máxima de ~28,9 s.
  - **Lo descartado vuelve al reposo sin hablar ni pitar:** `kind` = `None`, `Heard(Err)` con `Empty` incluido, y `Enqueued(Err)` distinto de `Busy`.
  - **Silenciar:** `CloseMic` y `OpenMic`, porque `Mode` ya no tiene `Stop`.
  - **`SentenceStarted(String)`:** sustituye a `SentenceStarted(i)`, para detectar la autoactivación sin partir el texto.
  - **Para U07b:** un `Wake` justo antes de `Enqueued` emite `CancelOwn`, así que el ejecutor tiene que saber cancelar una petición que aún no se ha confirmado.
- **Lo que deja la G2 de U06b, ronda 1 (2026-11-14).** R aprueba; SF y TD bloquean; PT aprueba con 6 huecos (111 de 136 mutaciones detectadas). Decisiones del orquestador:
  - **ALTO · resultados rezagados (SF A2, TD H1, R 2):** cada petición lleva un número de turno.
    - `VoiceLoop` tiene un contador `turn: u64`. `Transcribe` y `Enqueue` llevan el número; `Heard`, `Enqueued` y `Reply` lo devuelven.
    - Lo que no trae el número actual se ignora, con un `debug!` sin texto.
    - `own_turn` pasa a `Option<u64>` y `CancelOwn` lleva su número. Así un `Reply` viejo no corta el turno nuevo y «para» cancela lo correcto.
    - Para U06c es de seguridad: un «sí» de una frase vieja nunca se junta con otra aprobación.
  - **ALTO · estados sin salida (SF A1, R 1):**
    - `Transcribing` tiene un plazo de seguridad de 45 s, por encima de los 38 s del peor caso (8 s del remoto + 10 s de arranque del ayudante + 20 s del local).
    - `Speaking` tiene un plazo de 60 s desde el último `Speak` o `SentenceStarted`. Al vencer: `StopSpeaking` y reposo, con un `warn!`.
    - `Wake` en `Transcribing` pita y vuelve a escuchar; la transcripción en vuelo se ignora por su número.
    - `Thinking` **no** tiene plazo: una aprobación puede esperar 5 min y ya salen `Wake` y `Cancel`.
  - **MEDIO, se arreglan:**
    - un `Enqueued(Ok)` en cualquier estado gasta `fresh`, porque la sesión ya existe (R 3, PT D);
    - el ruido descartado ya no alarga la escucha sin fin: tope de 60 s desde que se entra a escuchar (SF M5);
    - `OpenMic` va siempre seguido de `SetMode(DetectorOnly)` (TD H3);
    - el comodín registra un `debug!` con solo el nombre del evento (SF M1);
    - una respuesta vacía deja un `warn!` (SF M3);
    - `SttError::Empty` baja a `debug!` (R 6);
    - un `deaf` en el bucle: con la voz sorda, el reposo publica `Deaf` y al terminar de hablar no hay seguimiento (SF M4);
    - `names_dayana` se calcula ya con el texto completo de `Speak`, por si el eco llega antes del primer `SentenceStarted` (SF B2, R 5);
    - las pruebas de PT A–F, y «¿estás ahí?» no toca `fresh`.
  - **MEDIO, se justifican:**
    - **SF M2:** los fallos de STT siguen en silencio. Así lo decidió el plan, el remoto ya cae al local y la isla de F4 mostrará el error.
    - **TD H4:** la forma de `Listening` y `Transcribing` para la aprobación se decide en U06c.
  - **Para U07b:**
    - nunca registrar un `Event` o un `Command` entero con `{:?}`, porque llevan el texto dictado (SF B3, TD H5);
    - el `Audio` se mueve, no se clona;
    - con un `Transcribe` nuevo, se puede cancelar la transcripción en vuelo.
  - **BAJO, se queda así:** silenciar en `Thinking` no cancela el turno propio (R 4). Silenciar cierra el micrófono, no es «para».
- **Cierre de la G2 de U06b (2026-11-14):** la ronda de arreglos y el ajuste final ya están hechos.
  - **Ajuste final:** `rest()` y `Muted(false)` suben `turn`, y `Enqueued(Ok)` solo gasta `fresh` si trae el número actual.
  - **G1:** pasan las 1 958 pruebas.
  - **Re-revisión de los ALTO:** SF y TD aprueban.
  - **Para U06c:**
    - el número de turno no basta para atar la respuesta a la aprobación. Con dos aprobaciones seguidas en la misma transcripción, el turno no cambia. Por eso, el `(id, kind)` apuntado en `SpeechStart` va dentro de `Listening` y de `Transcribing`, y se compara al llegar `Heard`;
    - si se añaden más contadores, `turn` pasa a ser un tipo propio, `TurnId`.
  - **Contrato del ejecutor (U07b):**
    - un `Reply` por cada `Enqueue` aceptado, también con `Cancelled`;
    - `SpeechDone` y `SentenceStarted` no llevan número, así que `StopSpeaking` descarta los eventos pendientes del habla cortada;
    - `OpenMic` reabre siempre en `DetectorOnly`.
  - **BAJO aceptado:** si la confirmación de una orden tarda más que una escucha completa, la orden siguiente puede abrir una sesión nueva. No afecta a la seguridad.

#### F3-U06c · Aprobar por voz en el bucle (RF-05.4, ADR-25) — M · riesgo alto
- **Objetivo** (en `voice_loop.rs`):
- **Eventos nuevos:**
  - `Approval(Option<VoiceApproval { id, kind, title, action_line }>)`;
  - `Lock(LockState { Unknown, Locked, Unlocked })`, que empieza en `Unknown` y alimenta U08.
- **Al aparecer una aprobación:**
  - `StartHelper`, siempre el local;
  - si la voz está en una conversación (`Thinking` o `FollowUp`), la dice: con `normal`, `approval_prompt`; con `sudo`, «Te abrí una ventana para revisarlo».
- **`SpeechStart`** apunta el `(id, kind)` pendiente en ese momento. Si había aprobación, la frase se transcribe con `local_only = true`.
- **Con una `normal` apuntada** y el bloqueo en `Unlocked`, se aplica `parse_answer`:
  - `Yes` o `No` → `Answer(id, sí | no)`;
  - `Stop` → `CancelTurnSlot`, y la aprobación queda `Cancelled`;
  - nada claro → «Di sí o no», y sigue escuchando.
- **Un `no_speech` por encima del umbral fijo** cuenta como si no se hubiera oído nada.
- **Con un `sudo` apuntado:** solo «para» actúa; lo demás → «Te abrí una ventana para revisarlo». **Nunca `Answer`.**
- **Con el bloqueo en `Unknown` o `Locked`:** nunca `Answer`. Dice «Ahora no puedo aceptar aprobaciones por voz».
- **Con una aprobación pendiente, ninguna frase se encola como orden.** Una frase que empezó sin aprobación pero acaba con una pendiente no responde ni se encola: «Di sí o no».
- **«Dayana» durante una aprobación no cancela:** abre la escucha (§8.2).
- Si la aprobación se resuelve con la voz en reposo → `ReleaseHelpers`.
- **Requisitos:** RF-05.4, RF-05.5 (`sudo` nunca por voz), D-4, D-6 (la puerta), ADR-25, R-25, R-33 y CC-03.3.
- **Archivos:** `crates/dayana/src/voice/voice_loop.rs` y `crates/dayana/tests/voice_approval.rs`.
- **Depende de:** U06b.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero** (`tests/voice_approval.rs`, CC-03.3):
- un `sudo` pendiente y un «sí» → ninguna orden `Answer`, y se dice lo de la ventana;
- con una aprobación al empezar la frase, siempre `Transcribe { local_only: true }`, también con `stt` remoto; sin ella, `local_only: false`;
- **atada al id:** la frase empieza con A; antes de `Heard`, A se resuelve y aparece B → el `Answer`, si lo hay, es para A, y nunca para B;
- con el bloqueo en `Unknown` o `Locked` → ningún `Answer`;
- «para» con la aprobación → `CancelTurnSlot` y ningún `Answer`;
- «Dayana» durante la aprobación no emite `CancelOwn`;
- con `stt = groq`, `StartHelper` llega al aparecer la aprobación;
- con una aprobación pendiente, ningún `Enqueue`;
- un `no_speech` alto con el texto «sí» → ningún `Answer`.
- **Aceptación:** `cargo test -p dayana --test voice_approval`.
- **G2:** R, SEC, SF, PT y TD.
- **G3:** en la VPS, solo las pruebas. La prueba real en el PC se hace en U07b y U08.
- **Se descarta:** saber de qué canal es la aprobación (§0.2, punto 5), leer el diff y aprobar `sudo` por voz.
- **Decisiones antes del RED de U06c (orquestador, 2026-11-14):**
  - **Umbral de `no_speech` para una respuesta de aprobación:** `NO_SPEECH_MAX = 0.5`, fijo. Si es mayor, o es `None` (el local siempre lo da), cuenta como no oído y se dice «Di sí o no». Falla cerrado.
  - **Duración mínima de voz (SEC MEDIO 1 de U06a):** ya la garantiza el segmentador. `MIN_PHRASE_FRAMES` = 13 tramas, unos 416 ms, por encima de los 250–300 ms pedidos. El bucle no la repite, pero una prueba fija que la constante no baje de 300 ms.
  - **Eco de Dayana (SEC MEDIO 2):** mientras habla, el micrófono va en `DetectorOnly`. Al acabar (`SpeechDone`) hay una guarda de **400 ms** (`ECHO_GUARD`) en la que se ignora `SpeechStart`. Vale para todo el seguimiento, no solo para las aprobaciones.
  - **Atada al id (TD H4 de U06b):**
    - el `(id, kind)` apuntado en `SpeechStart` viaja dentro de `Listening` y de `Transcribing`;
    - al llegar `Heard`, se responde a **ese** id;
    - si ya no está pendiente, no hay `Answer`.
  - **`action_line`:** el texto que lee la voz sale de la parte del demonio (`ApprovalView.action`, de U07a), nunca del `detail` con «Dayana dice». `approval_prompt` se llama con `(title, action_line)`. Con `None` se dice `WINDOW_OPENED` y no se acepta un «sí» por voz.
  - **El «sí / no» siempre en local:** la prueba propia de que una aprobación nunca pide `local_only: false` es obligatoria (CC-10.1).
- **Decisiones tras el RED de U06c (orquestador, 2026-11-14):**
  - **Agujero de ADR-25 cerrado:** solo se contesta por voz una aprobación cuya pregunta se dijo **entera en voz alta**, es decir, `Speak(approval_prompt)` seguido de su `SpeechDone`.
    - Si llega «Dayana» en reposo con una aprobación pendiente que no se ha dicho, primero se dice la pregunta (o `WINDOW_OPENED`) y luego se escucha la respuesta.
    - Un «Dayana, sí» que no oyó la pregunta no aprueba nada.
    - El bucle guarda el id cuya pregunta acaba de sonar entera, y lo pierde si la pregunta se cortó.
  - **Después de `Answer`:** si hay turno propio, vuelve a `Thinking` a esperar su `Reply`; si no, va al reposo. Lo mismo si la aprobación se resuelve fuera, en la isla o la ventana.
  - **«para» con el bloqueo en `Locked` o `Unknown`:** sí actúa (`CancelTurnSlot`). Cancelar nunca es aprobar, y va hacia el lado seguro.
  - **`Heard(Err)` con una aprobación pendiente:** se dice `SAY_YES_NO` y se sigue escuchando, dentro del tope de 60 s.
  - **Se aceptan los cuatro extras del RED:**
    - el bloqueo se mira al empezar la frase y también al llegar `Heard`;
    - `local_only` se pide si hay aprobación en cualquier momento entre `SpeechStart` y `Phrase`;
    - `Approval` y `Lock` se anotan aunque la voz esté silenciada;
    - «Dayana» con una aprobación pendiente emite `StartHelper` con cualquier `stt`.
  - **Antes del GREEN de U06c:**
    - `Reply` y `Enqueued` se aceptan si traen el número de `own_turn`, la petición en vuelo, aunque `turn` haya subido con una transcripción posterior. `Heard` sigue atado a `turn`.
    - Con el bloqueo en `Locked` o `Unknown`, un «Dayana» con una aprobación pendiente dice `NO_VOICE_APPROVALS`, no la pregunta.
    - Si un `Wake` corta la pregunta, se vuelve a decir entera antes de escuchar.
- **Lo que deja la G2 de U06c, ronda 1 (2026-11-14):**
  - **Resultados:**
    - SEC es apta, pero con un MEDIO de seguridad que hay que cerrar;
    - SF bloquea con 1 ALTO;
    - R y TD aprueban;
    - PT está pendiente.
    - Nadie encontró una secuencia que dé un `Answer` sin cumplir todas las condiciones.
  - **Se arregla:**
    - **SEC M1 · pregunta con la pantalla bloqueada:**
      - con `lock != Unlocked` nunca se dice la pregunta ni `action_line`; se dice `NO_VOICE_APPROVALS`, también en `on_approval`;
      - cuando el bloqueo sale de `Unlocked`, se borran `asked` y `asking`. Así, al desbloquear, la pregunta se vuelve a decir entera antes de aceptar un «sí»;
      - hace falta una prueba: pregunta con `Locked` → `Unlocked` → «Dayana, sí» no da `Answer` sin repetirla;
      - con esto se rechaza el desvío «la pregunta se dice con cualquier bloqueo».
    - **SF A1, R 1 y SEC B5 · el `Reply` propio que llega fuera de `Thinking` no se pierde:** se guarda y se dice al volver al reposo o a `Thinking` (`leave`). `own_turn` no se borra hasta que ese `Reply` se entrega. Hace falta una prueba de la carrera `Reply` antes de `Approval(None)`.
    - **SF M1 y R 5 · «para» con turno propio:** emite `CancelOwn { turn }`, como `on_heard`. `leave` nunca pasa del reposo a `Thinking` sin turno vivo.
    - **SF M4, R 2 y SEC B4 · «Dayana» fuera del reposo con `sudo` o sin desbloquear:** dice `WINDOW_OPENED` o `NO_VOICE_APPROVALS`, igual que en reposo. Una sola función para los dos brazos.
    - **SF M2 · al agotarse los reintentos:** primero `Speak(WINDOW_OPENED)` y un `warn!`, después se sale.
    - **SF M3:** `Heard(Err)` distinto de `Empty` pasa a `warn!`.
    - **R 3, SEC B2 y SF B2:** `changed` compara el `VoiceApproval` entero, no solo el id.
    - **SEC B3 y R 8:** limpiar también `asking` al cambiar de aprobación.
    - **R 7:** la condición de `StopSpeaking` en `Approval(None)` pasa a ser `asking.is_some()`.
    - **TD M1, R 9 y SEC B1:** `Debug` manual de `VoiceApproval` sin `title` ni `action_line`.
    - **PT-3, lo trata como ALTO el orquestador:** una aprobación que aparece en `Transcribing`, después del `Phrase`, también marca `start.approval`. Así una respuesta nunca llega al modelo como orden. Hace falta una prueba: `Phrase`, `Approval(Some)`, `Approval(None)` y `Heard("sí, bórralo todo")` dan ningún `Enqueue`.
    - **PT-1, ALTO de calidad de prueba:** el recorrido aleatorio se inclina hacia el camino feliz: empieza en `Unlocked`, con un paso guion y textos «sí»/«no». Al final afirma `answers > 0`.
    - **PT-4:** prueba de `Unknown` al empezar la frase.
    - **BAJO de PT:**
      - **M20:** un segundo «sí» tras `Answer` repite la pregunta;
      - **M17/M34:** un `Approval` idéntico no repite nada, y un id reutilizado vuelve a exigir la pregunta;
      - **M27:** un `Heard` con el número de `own_turn` pero no el actual no contesta;
      - **M28/M33:** sus pruebas, duplicadas en `tests/voice_approval.rs`, que es el criterio de aceptación.
  - **Se justifican:**
    - **SF M5:** una frase que se queda sin aprobación antes del `Heard` no se encola. Lo decide el plan («ninguna frase se encola con una aprobación pendiente»); se deja un `debug!`.
    - **TD M2/M3, `asking`/`asked` y `Start.approval`:** se dejan así, con un comentario de la invariante. Las cubren el recorrido aleatorio y las mutaciones.
    - **R 10:** partir `step` en funciones queda para la limpieza de la fase (`refactor-cleaner`).
  - **Contrato de U07b, que SEC M2 y R 4 marcan como obligatorio:**
    - `StopSpeaking` nunca deja un `SpeechDone` pendiente;
    - un fallo de Piper no da `SpeechDone`, porque la pregunta muda no puede contar como oída;
    - hace falta una prueba del ejecutor. Si no se puede garantizar, `SpeechDone` pasa a llevar número.
    - U07b emite `Lock` al arrancar (TD B3).
- **Decisiones tras el RED de U07a (orquestador, 2026-11-14):**
  - `run_worker` mantiene su firma y crea dentro la conversación de voz, con `Conversation::new_for(Channel::Voice)`. Las llamadas de las pruebas no cambian.
  - **`Transcript` emite `PropertiesChanged`** al cambiar. Sin eso, la isla de F4 no puede mostrarla, y el `watch` ya existe.
  - **`close_cut_turn`** repara la última sesión de cada canal, texto y voz, por separado. Si las dos quedaron cortadas, se reparan las dos.
  - Se aceptan el `impl Default` manual y el `too_many_arguments` de `Service::new` con su `shortcut:`.
- **Lo que deja la G2 de U07a, ronda 1 (2026-11-14):** R, SEC (apta), SF y TD aprueban sin CRÍTICO ni ALTO; PT queda pendiente. Los MEDIO se arreglan **antes de U07b**, porque U07b es el primer escritor de `VoiceLink` y después cuesta más.
  - **Se arreglan:**
    - **TD M1:** `TurnState { Idle, Thinking, Approval }` y `VoiceState { Idle, Listening, Speaking, Muted, PausedLocked }`. `combined(TurnState, VoiceState) -> State`, y `State` queda solo como lo publicado. Así ninguno de los dos puede escribir el estado del otro.
    - **TD M2:**
      - los campos de `VoiceLink` pasan a ser privados, con el patrón de `transcript`: `set_state(VoiceState)`, `muted() -> Receiver<bool>` y `cancelled() -> Receiver<()>`;
      - `pub(crate) set_muted` y `cancel` para el demonio;
      - la voz deriva `Muted` del `bool`, no lo escribe dos veces.
    - **TD M3, R 3 y SEC B2:** `cancelled()` da un receptor nuevo, que no ve los `Cancel()` de antes. Se pide uno por orden de voz, y una prueba lo fija.
    - **TD M4, R 1, SF B1/B2 y SEC B3:** `enum TurnChannel { Text, Voice }`, con `fn channel(self) -> Channel`, en `Request`, `enqueue` y `new_for`. Desaparece la rama imposible y su valor por defecto silencioso.
    - **SF M1:** `close_cut_turn` intenta los dos canales siempre. Registra el fallo de cada uno con su canal, y da error solo si fallan los dos.
    - **Bajos baratos:**
      - `set_transcript` cambia `\n` y `\t` por un espacio antes de filtrar (R 5, SF B5, SEC B1);
      - `error!` si se cierra el emisor de la voz (SF B3);
      - `info!` sin datos al cambiar el silencio (SF B6, RF-08.3).
    - **Pruebas de PT** (59 de 72 mutaciones detectadas, 4 equivalentes, sin ALTO):
      - **N10:** con `TurnChannel` desaparece la rama imposible, así que no hace falta su prueba;
      - **N16:** prueba de dos turnos de voz en la misma sesión, con un resultado de herramienta en el primero y `open_url` en el segundo, que pide aprobación. Un tercer turno con `new_session = true` ya no la pide;
      - **T6:** la «…» final, y un borde de 500 caracteres limpios que no se corta;
      - **S5:** documentar que `SetMuted` usa su propio `Method`;
      - un hijo del demonio que llama a `SetMuted` recibe `AccessDenied`;
      - la tabla completa de `combined(TurnState, VoiceState)`, de 3×5;
      - **P8:** con el emisor de la voz soltado, el publicador sigue con el del turno.
  - **Se justifican:**
    - **SEC M2, R 2 y TD B6 · `Transcript` legible por cualquier proceso del usuario en el bus de sesión:** es un riesgo aceptado. Es el mismo uid, que ya puede leer mucho más, y `State` y `Approval` se exponen igual. Para acortar la ventana, **U07b deja `Transcript` en `""` al volver al reposo**.
    - **SEC M1 y TD B5 · `action` lleva los parámetros que eligió el modelo** (el comando, las rutas, el texto), ya escapados y acotados:
      - es justo lo que se va a ejecutar, y oírlo entero es la garantía de ADR-25;
      - `approval_prompt` ya da `None` si no cabe en 3 líneas o 240 caracteres, y entonces Dayana dice `WINDOW_OPENED`;
      - lo que nunca entra en `action` es el `why` («Dayana dice»);
      - se documenta así en el campo, y hace falta una prueba con un `why` y un `command` maliciosos.
    - **R 4:** el umbral de RAM del `shortcut:` se mide en el G3 de U07b.

#### F3-U01b · Whisper de Groq y de OpenRouter — M · riesgo medio
- **Objetivo:**
- **`crates/dayana/src/voice/stt/openai.rs`, `OpenAiTranscriber`** (compatible con OpenAI):
  - **Petición:** `POST …/audio/transcriptions`, multipart, con `file` (`audio.wav`, hecho con `wav_bytes`), `model`, `language = es`, `response_format = json` y `temperature = 0`.
  - **Respuesta:** `{"text": …}`.
  - **Constantes:**
    - Groq: `https://api.groq.com/openai/v1` con `whisper-large-v3`;
    - OpenRouter: `openai/whisper-1`, si R-26 lo confirma.
- **Si R-26 dice que OpenRouter no tiene transcripción (CC-10.4):** `voice/stt/chat_audio.rs`.
  - Usa el chat de OpenRouter con el modelo elegido antes del encargo (una constante).
  - El mensaje del usuario lleva una instrucción fija («Transcribe literalmente en español; responde solo con el texto») y la parte `input_audio` (el `wav` en base64), con `temperature = 0`.
  - El texto de la respuesta es la transcripción.
- **Errores:**
  - se clasifican con `classify_error(kind, status, retry_after, body)` (F1-U04);
  - el plazo de 8 s vencido es un fallo transitorio;
  - un texto vacío es un error, nunca «no dijiste nada»;
  - en el registro solo van la duración, los bytes y la clase.
- **La clave** va con `key_header`, y el cliente es el de `providers/http.rs` (`https_only`).
- La factoría de U01d quita el `shortcut:` de `groq` y `openrouter`.
- **Requisitos:** RF-02.1, RF-02.1a, RF-02.1c, CC-10.1, CC-10.4, ADR-23 y R-26.
- **Archivos:**
- `crates/dayana/src/voice/stt/{mod.rs, openai.rs}`, más `chat_audio.rs` si R-26 lo pide;
- `crates/dayana/Cargo.toml` (feature `multipart` de reqwest), `Cargo.lock` y `deny.toml`.
- Las pruebas HTTP van en el módulo, porque `providers/test_server.rs` es `#[cfg(test)] pub(crate)`. Las del respaldo, en `crates/dayana/tests/voice_stt.rs`.
- **Depende de:** U01d y U05 (`wav.rs`). **Antes del encargo:** C15 y C16 y, con la rama de chat, el modelo y el precio aprobados (§6).
- **Dependencias nuevas (SEC):** la feature `multipart` de reqwest, que trae `mime_guess`.
- **Pruebas primero** (con el servidor local de `test_server.rs`, sin red real):
- la petición lleva el modelo, `es`, el WAV con su cabecera correcta, `Authorization: Bearer` y la URL fija;
- un 200 con texto → el texto; un 200 con el texto vacío o solo espacios → error;
- **cada error lleva al local por el `Fallback`:**
  - un 429 por minuto con `retry-after` → `RateLimited`;
  - un 429 diario → `QuotaExhausted`;
  - un 401 o 403 → `Auth`, y un 402 → `Payment`;
  - un 5xx → fallo transitorio;
  - sin respuesta en 8 s → fallo transitorio;
- la clave no aparece en ningún registro ni error;
- **rama de chat, si se usa:** el cuerpo lleva `input_audio` con `format: wav` y la instrucción; `choices[0].message.content` da el texto; sin `choices` → error;
- **`#[ignore]` real:** Groq con una frase de prueba y la clave de `secrets.toml`, que nunca se imprime → el texto no sale vacío. OpenRouter real solo si el usuario acepta el coste.
- **Aceptación:** `cargo test -p dayana voice::stt` y `--test voice_stt`, y `cargo deny check`.
- **G2:** R, SEC (red, claves y la dependencia), SF y PT.
- **G3:**
- **VPS:** la prueba real de Groq, y la de OpenRouter si se aprueba. Con la rama de chat, una frase que sea una pregunta («¿qué hora es?») tiene que volver transcrita, no contestada.
- **PC:** nada.
- **Se descarta:** modelos remotos configurables, `verbose_json` y reintentar el remoto.
- **C15 y C16, investigados por el orquestador (2026-11-14):**
  - **C15 / R-26 · OpenRouter sí transcribe:**
    - `POST https://openrouter.ai/api/v1/audio/transcriptions`;
    - acepta el *multipart* compatible con OpenAI (`file`, `model`, `language`, `temperature`, `response_format=json`) y también JSON con `input_audio` en base64;
    - responde `{"text": …, "usage": {…}}`;
    - tiene un tope de 25 MB y un plazo de 60 s en el proveedor;
    - **no hace falta la rama de chat (`chat_audio.rs` se descarta)**, porque sirve el mismo `OpenAiTranscriber` con `model = "openai/whisper-1"`.
    - Es de pago: la prueba real de OpenRouter solo se hace si el usuario la aprueba.
  - **C16 · Groq:**
    - `POST https://api.groq.com/openai/v1/audio/transcriptions`, *multipart* (`file`, `model = whisper-large-v3`, `language = es`, `response_format = json`, `temperature = 0`);
    - plan gratuito: 20 peticiones por minuto, 2 000 al día, 7 200 s de audio por hora y 28 800 por día, con archivos de hasta 25 MB;
    - Groq factura un mínimo de 10 s por petición, así que una orden corta cuenta como 10 s;
    - un 429 lleva `retry-after`.
  - **Fuentes:**
    - openrouter.ai/docs/guides/overview/multimodal/stt;
    - console.groq.com/docs/model/whisper-large-v3;
    - console.groq.com/docs/rate-limits.
  - **Dependencia:** la feature `multipart` de reqwest, que trae `mime_guess`, como estaba en el plan. Pasa por SEC en la G2, y `cargo deny` la comprueba.
- **Decisiones del RED de U01b (orquestador, 2026-11-14):**
  - **RED:** 15 pruebas, todas en `todo!()`.
  - **Dependencias nuevas:** `mime`, `mime_guess` y `unicase`, todas MIT o Apache. `deny` está limpio.
  - **Registro:** `ms=`, `bytes=` y `class=` (la clase del error). Nunca el texto ni la clave.
  - **Un 200 vacío del remoto** pasa al local pero **no enfría** el remoto: puede ser silencio y no es culpa del proveedor. Así funciona hoy `fallback.rs`, y se queda así.
  - **Los dos plazos de 8 s** (el del `Fallback` y el del transcriptor) se mantienen: el del transcriptor da la clase `Transient`.
  - **La factoría (`from_config`)** usa `OpenAiTranscriber` para `groq` y `openrouter`, y se quita su `shortcut:`. NVIDIA sigue en local con su `shortcut:` hasta U01c. Hace falta una prueba.
  - **Las pruebas de tiempo pausado con sockets** esperan a la tarea del servidor y comprueban que no cayó con un pánico.
- **Lo que deja la G2 de U01b, ronda 1 (2026-11-14):**
  - **Resultado:** SEC es apta; R, SF y PT aprueban, sin CRÍTICO ni ALTO. PT detectó 16 de 20 mutaciones.
  - **La dependencia, revisada por SEC:** `mime 0.3.18`, `mime_guess 2.0.5` y `unicase 2.10.0`. El `build.rs` de `mime_guess` solo genera una tabla, sin red. SEC recomienda no hacer el multipart a mano.
  - **Se arregla (ronda corta):**
    - **SEC M · sanear y acotar el texto transcrito, en el borde (`understood`), para el local y el remoto:**
      - los controles, bidi y separadores de línea pasan a espacio;
      - tope de 2 000 caracteres;
      - prueba con `"\u{202E}x\u{1b}[31m"` y con 1 MB.
    - **SF M1/M3 · contador de fallos seguidos del remoto, incluidos los 200 vacíos:** al llegar a 3 sale un único `warn!` («el Whisper remoto falla seguido; transcribe el local»), y un éxito pone el contador a cero. Prueba.
    - **SF M2:** el `Fallback` sabe el nombre del proveedor remoto y lo pone en sus `warn!`.
    - **SF B4:** `nvidia` con clave pasa de `info!` a `warn!`, hasta U01c.
    - **PT M1:** prueba de que el cliente de producción es `https_only`: una base `http://` falla sin conectar, con una función interna que `for_provider` también use.
    - **PT M3:** el servidor de `openai_remote` cuenta las peticiones; tras el primer error, la segunda llamada no llega al remoto porque está enfriado.
    - **PT BAJO:**
      - comprobar `class=` y el valor de `bytes=`;
      - una prueba de `TooLong`;
      - comprobar el `Content-Type: audio/wav` de `file`.
  - **Se justifica:**
    - **R M1 · los dos plazos de 8 s:** detrás del `Fallback` llega `Timeout`, y solo, `Transient`. El enfriamiento es el mismo (30 s). Se deja así; el interior sirve cuando el transcriptor se usa solo.
    - **R M2 · el cliente HTTP vive mientras vive el `Fallback`:** el RSS se mide en U07b, que es cuando el demonio lo crea.
    - **PT M2 · `from_config` con la clave equivocada:** las URL son fijas y no se puede apuntar a un servidor local. El riesgo es bajo y la clave sale de `Secrets` por tipo.
    - **SEC B · `OpenAiTranscriber::new` es `pub`:** lo necesitan las pruebas de `tests/`, y en producción solo se usa `for_provider` (`https_only`). La copia de `ApiKey` tiene el mismo límite que los demás proveedores.
  - **Para U07b (SEC):** una prueba de integración del ejecutor de `Command::Transcribe`. Con `local_only = true`, un remoto simulado que cuenta llamadas debe quedarse en 0 (CC-10.1). Además, Ajustes y el instalador avisan de que, con Groq u OpenRouter, el audio de la frase sale del PC.

#### F3-U01c · Whisper de NVIDIA por gRPC (Riva) — M · riesgo alto
- **C17, C18 y C19, investigados por el orquestador (2026-11-14). Mandan sobre el texto de abajo:**
  - **C17 · el `.proto` oficial** (github.com/nvidia-riva/common, `riva/proto/riva_asr.proto` y `riva_audio.proto`):
    - **Ruta gRPC:** `/nvidia.riva.asr.RivaSpeechRecognition/Recognize`.
    - **Campos:**
      - `RecognizeRequest`: `config` = 1 (`RecognitionConfig`) y `audio` = 2 (`bytes`);
      - `RecognitionConfig`: `encoding` = 1 (enum), `sample_rate_hertz` = 2 (int32), `language_code` = 3 (string), `max_alternatives` = 4, `audio_channel_count` = 7 y `enable_automatic_punctuation` = 11 (bool);
      - `RecognizeResponse`: `results` = 1 (repeated);
      - `SpeechRecognitionResult`: `alternatives` = 1 (repeated);
      - `SpeechRecognitionAlternative`: `transcript` = 1 (string).
    - **Codificación:** `AudioEncoding` está en el paquete `nvidia.riva`, con `LINEAR_PCM = 1`.
    - **Modo:** Whisper solo admite el modo *offline*, o sea, el `Recognize` unario.
    - **`language_code`:** `es`. Si NVIDIA lo rechaza con un 3, `multi`, que es el autodetectado.
    - **Probado contra NVCF el 2026-11-14 (4 llamadas de diagnóstico; se autorizaron 3 y un script duplicó la prueba):**
      - con `es` o `multi` y sin `max_alternatives`, la respuesta llega con `grpc-status 0` y un resultado sin alternativas, es decir, texto vacío;
      - **con `es-US` y `max_alternatives = 1` transcribe**, en unos 250 ms. Esa es la variante que se queda;
      - el texto llegó sin puntuación (`hola dayanaqué hora es`). Con `enable_automatic_punctuation` (campo 11) sale «Hola Dayana,¿qué hora es?», y **se queda**;
      - en total fueron 6 llamadas reales: 1 inicial, 4 de diagnóstico y 1 de confirmación;
      - **la configuración final** es `es-US`, `max_alternatives = 1`, `audio_channel_count = 1`, `enable_automatic_punctuation = true` y el PCM sin cabecera;
      - el `function-id` y la clave funcionan.
    - **`function-id` en NVCF:** `b702f636-f60c-4a3d-a6f4-f3568c13bd7d`, con el servidor `grpc.nvcf.nvidia.com:443`. Sale del ejemplo de build.nvidia.com y no se ha podido verificar en la página, porque es dinámica. **Lo confirma la prueba real**; si cambia, es una constante.
  - **C18 · reqwest 0.13.5 sí da los *trailers*.** Comprobado en su código:
    - `impl From<Response> for http::Response<Body>`, y `Body: http_body::Body` con `poll_frame`, que pasa también el frame de *trailers*;
    - basta con la feature `http2` de reqwest (trae `h2`) y con `http-body`, que ya está en `Cargo.lock`, como dependencia directa para `poll_frame`;
    - **sin `tonic`**.
  - **C19:** como no se usa `tonic`, no aplica. El TLS es el mismo rustls de reqwest, con ALPN `h2`.
  - **Decisión del orquestador (ponytail, cadena de suministro):**
    - el protobuf se escribe **a mano y mínimo**, sin `prost`: se codifica una petición fija y se decodifica la respuesta saltando los campos desconocidos (tipos de cable 0, 1, 2 y 5), con topes de longitud;
    - son unas 100 líneas frente a `prost`, `prost-derive`, `syn` y compañía;
    - SEC revisa en la G2 el decodificador como código de frontera de confianza, junto a `h2`.
  - **Mantener:** `dayana-ui` no puede enlazar `h2`. Se comprueba con `cargo tree -p dayana-ui -e normal -i h2`.
- **Objetivo:**
- **`crates/dayana/src/voice/stt/riva.rs`:**
  - **Mensajes `prost` escritos a mano:** `RecognizeRequest`, `RecognitionConfig`, `RecognizeResponse`, `SpeechRecognitionResult` y `SpeechRecognitionAlternative`, con los números de campo citados del `.proto` oficial en un comentario.
  - **Audio:** `LINEAR_PCM`, 16 kHz y mono; el `language_code` y el `function-id` son constantes.
  - **Marco gRPC:** 1 byte de compresión y 4 de longitud en *big endian*.
  - **Cabeceras:** `content-type: application/grpc`, `te: trailers`, `authorization: Bearer` y `function-id`.
- **Transporte**, según C18:
  - si reqwest 0.13 da los *trailers*, la feature `http2` de reqwest;
  - si no, `tonic` solo como cliente, con rustls y el mismo proveedor que reqwest.

  Va detrás de una función mínima, `unary(path, metadata, body) -> (cuerpo, grpc-status, mensaje)`, para probar el resto sin red.
- **De `grpc-status` a clase:**

  | `grpc-status` | Clase |
  |---|---|
  | 16, 7 | `Auth` |
  | 8 | `RateLimited` |
  | 4, 14 | Fallo transitorio |
  | 3 | Inválido (configuración rota) |
  | Otro | Fallo transitorio |

  Un texto vacío es un error (R-28). El plazo es de 8 s.
- La factoría de U01d quita el último `shortcut:` (`nvidia`).
- **Requisitos:** RF-02.1, RF-02.1a, ADR-23, R-28 y R-29.
- **Archivos:** `crates/dayana/src/voice/stt/{mod.rs, riva.rs}`, `crates/dayana/Cargo.toml`, `Cargo.lock`, `deny.toml` y `crates/dayana/tests/voice_stt.rs`.
- **Depende de:** U01b. **Antes del encargo:** C17, C18 y C19.
- **Dependencias nuevas (SEC):** `prost` (con `derive`) y, según C18, `tonic` solo cliente o la feature `http2` de reqwest. `dayana-ui` no las puede enlazar.
- **Pruebas primero:**
- **Mensajes:**
  - una petición conocida se codifica en los bytes esperados, calculados a mano desde el `.proto`;
  - una respuesta conocida se decodifica en el texto;
  - con varios resultados, los textos se unen.
- **Marco:** la longitud es correcta; un marco comprimido o cortado → error.
- **`grpc-status`:** la tabla completa, y cada clase lleva al local por el `Fallback`.
- Un texto vacío → error; la clave no aparece en ningún registro.
- **`#[ignore]` real:** con la clave de NVIDIA y una frase de prueba.
- **Aceptación:**
- `cargo test -p dayana voice::stt` y `--test voice_stt`;
- `cargo deny check`;
- `cargo tree -p dayana-ui -e normal` sin `tonic`, `prost` ni `h2`.
- **G2:** R, SEC (red, claves y dependencias), SF y PT.
- **G3:**
- **VPS:** la prueba real con la clave (F3.10, punto 5).
- **PC:** nada.
- **Se descarta:** `protoc` y `build.rs`, el streaming de Riva y gRPC a mano sobre `h2`.
- **Lo que deja la G2 de U01c, ronda 1 (2026-11-14).** SEC apta; R y TD aprueban; PT apto con reservas (23 de 29 mutaciones); **SF bloquea con 2 ALTO**.
  - **Se arregla:**
    - **SF A1 + SEC MEDIO-2 + R MEDIO-2 · el código HTTP.** Si no llega `grpc-status`, la clase sale del HTTP: 401/403 → `Auth`, 404 → `ModelNotFound`, 429 → `RateLimited` (con `retry-after` si viene), 5xx y el resto → transitorio. El código HTTP va en el texto del error.
    - **SF A2 · `function-id` caducado.** `grpc-status` 5 y 12 → `ModelNotFound`. `Invalid` pasa al grupo duradero de `fallback.rs` (con aviso `warn!` y enfriamiento largo), y el aviso lleva el `grpc-message`.
    - **SF M1:** un resultado con 0 alternativas → `Invalid` («Riva devolvió un resultado sin alternativas»); una respuesta sin resultados sigue siendo silencio (`Empty`). Se registra en `debug!` cuántos resultados y alternativas llegaron.
    - **SF M2:** si la respuesta no es HTTP/2 → `Invalid`.
    - **SF M3 + SEC MEDIO-1:** el `grpc-message` se recorta a ~1 KiB **antes** de `from_utf8_lossy`, se limpia, se tapa la clave y va en todas las clases. El cliente de Riva lleva `http2_max_header_list_size(16 KiB)`.
    - **R MEDIO-1 + PT MEDIO-1 · `ReqwestUnary` sin prueba.** Se prueba contra un servidor h2c local: `h2` como *dev-dependency* (ya está en `Cargo.lock`, no entra ningún crate nuevo) y un constructor `#[cfg(test)]` con la base. Casos: *trailers* con `grpc-status 0`, *trailers-only* con 8, sin `grpc-status` con 401 y con 500, y un cuerpo mayor que el tope.
    - **PT MEDIO-2:** `from_config` comprueba que el remoto de `nvidia` es Riva, y los de `groq` y `openrouter`, el suyo.
    - **PT MEDIO-3:** prueba de la cancelación con un transporte que cuelga: `Cancelled` sin esperar los 8 s.
    - **BAJO baratos:** los topes exactos (`MAX_MESSAGE` en marco y mensaje, `MAX_SAMPLES`), que gane la primera alternativa, filtrar los textos vacíos al unir (R), `pub` → `pub(crate)` donde baste (TD), el 10.º byte del varint (SEC) y reutilizar `production_client` de `openai.rs` si no complica (TD).
  - **Se justifica:**
    - **R MEDIO-3 · la feature `http2` vale para todos los proveedores.** reqwest solo usa HTTP/2 si el servidor lo ofrece por ALPN; es el comportamiento normal de un cliente HTTP. Se comprueba en la G3 con una conversación real por la cadena de proveedores actual.
    - **SEC BAJO · `grpc-message` en porcentaje:** solo va a los registros, recortado y limpio; no se decodifica.
    - **TD BAJO · la cabecera `Bearer` como `String`:** ya va marcada como sensible y nunca se registra.
    - **PT BAJO 7 y 8:** no hay otra clase transitoria; las pruebas antipánico solo tienen que comprobar que no hay pánico.
  - **Ronda 1 hecha (2026-11-14):** G1 ✅ (2 200 pruebas, 0 fallos · `deny` ✅ · `Cargo.lock` sin paquetes nuevos: `h2` y `http` solo como *dev-dependencies*, ya estaban). Desvío aceptado: los proveedores de chat comparten `client_builder` con Riva y se configuran igual que antes.
  - **Re-revisión de SF: APRUEBA**, con A1, A2 y M1–M3 cerrados. Deja un MEDIO nuevo: `Invalid` con 30 min de enfriamiento deja fuera el remoto por un solo audio malo (un 400 de Groq u OpenRouter, o un `grpc-status` 3). **Se arregla:** `Invalid` sigue avisando con `warn!`, pero enfría 30 s (`TRANSIENT_COOLDOWN`).
  - **Cierre (2026-11-14):** ronda corta hecha, y el `warn!` de Riva con el detalle de `Auth`/`ModelNotFound` se mantiene (pedido por A2). G1 ✅ (2 200 · `deny` ✅). G3 en la VPS: 1 llamada real a NVCF («Hola Dayana,¿qué hora es?», 2,4 s; 7 en total en la unidad) y un turno de chat real por la cadena actual con la feature `http2` (contesta NVIDIA, sin errores).

#### F3-U07a · Dos canales en el núcleo: estado, `Transcript`, `SetMuted` y la parte del demonio de la aprobación — M · riesgo alto
- **Antes del encargo:** `code-explorer` sobre `daemon.rs`, `dbus.rs`, `agent/turn.rs`, `policy/approval.rs` y `main.rs` (C20).
- **Objetivo:**
- **`daemon::State`:**
  - gana `Listening`, `Speaking`, `Muted` y `PausedLocked`;
  - `combined(turno, voz)` es una función pura con esta prioridad: Approval > Speaking > Thinking > Listening > PausedLocked > Muted > Idle;
  - la propiedad `State` publica el estado combinado y emite `PropertiesChanged` cuando cambia cualquiera de los dos;
  - `state_str` (`dbus.rs:690`) gana las cadenas de §4.
- **Canal de la petición:** `Request.channel`, con el `Channel` que ya existe (`dayana_common::db::Channel`), solo `Text` o `Voice`; si TD lo prefiere, un enum de dos valores. `enqueue(…, channel)`, y `SendText` pasa `Text`.
- **Dos conversaciones:**
  - el trabajador lleva dos `Conversation`, creadas con `Conversation::new(channel)`, así que `send` no gana parámetros;
  - `text_session` pasa a ser `session(db, now, channel, from)`, también en `resume` (`turn.rs:266` y `:441`);
  - la de voz usa `system_voice.md`, con las notas «sobre ti» igual que el texto, y abre una sesión por conversación (`new_session` lo decide la voz).
- **Lo transcrito no marca `tainted` (CC-10.2):** sin código; con prueba.
- **D-Bus:**
  - `SetMuted(b)`, solo para la Isla y la Ventana; el resto recibe `AccessDenied`. Cambia un `watch<bool>`;
  - la propiedad `Transcript` (`s`), saneada con `is_unsafe_char` y con un máximo de 500 caracteres;
  - `Cancel()` además avisa a la voz, con un `watch` o un `Notify` que consume U07b.
- **`ApprovalView` expone por separado la parte del demonio del detalle** (§0.2, punto 7).
- **`daemon.rs:181`:** se reescribe el disparador del `shortcut:`. Con la voz, el reposo incluye ONNX Runtime, y «50 MB» ya no mide la conversación.
- **Requisitos:** RF-03.4 (el estado publicado), RF-08.1, RF-08.2, CC-10.2, ADR-08, ADR-18, ADR-24 y ADR-25 (regla 3).
- **Archivos:**
- `crates/dayana/src/{daemon.rs, dbus.rs, main.rs}`, `crates/dayana/src/agent/turn.rs` y `crates/dayana/src/policy/approval.rs`;
- `crates/dayana-common/src/dbus_api.rs`;
- `crates/dayana/tests/voice_channel.rs` (nuevo) y las pruebas del par de sockets en `dbus.rs`.
- **Depende de:** U06a (`system_voice.md`).
- **Dependencias nuevas:** ninguna.
- **Pruebas primero:**
- la tabla completa de `combined`, y `state_str` de los 4 estados nuevos;
- **`SetMuted`:** desde la Isla o la Ventana, cambia; desde `SudoWindow`, un emisor desconocido o un hijo del demonio → `AccessDenied`, y no cambia;
- **`Transcript`:** con bidi, ANSI y 600 caracteres, queda saneado y en 500;
- **Sesiones:**
  - una petición `Voice` crea una sesión con `channel = 'voice'` y el prompt de voz;
  - el texto sigue en su sesión diaria;
  - dos peticiones de voz con `new_session = false` comparten sesión;
  - tras compactar, la de voz sigue siendo de voz;
- **CC-10.2:** en una conversación de voz limpia, `open_url` → `Allow`; tras un resultado de herramienta, `Confirm(External)`;
- `Cancel()` despierta el aviso de la voz;
- **`ApprovalView` de una acción sin detalle:** la parte del demonio está vacía y no contiene «Dayana dice».
- **Aceptación:** `cargo test -p dayana --test voice_channel`, `cargo test -p dayana dbus::` y la G1.
- **G2:** R, SEC (permisos de `SetMuted` y la vista de la aprobación), SF, PT y TD (`State`, `Channel` y `ApprovalView`).
- **G3:**
- **VPS:**
  - `busctl --user call … SetMuted b true` → `AccessDenied`;
  - `State` y `Transcript` se leen con el demonio real;
  - el modo texto funciona igual que antes, y el RSS en reposo queda a ±3 MB del de F2 (10,7 MB).
- **PC:** nada.
- **Se descarta:** emitir `Message` con los turnos de voz (F4), guardar el silencio entre reinicios y un `Listen()`.
- **Decisiones tras `code-explorer` (C20, 2026-11-14):**
  - **Dos fuentes de estado:**
    - el `watch<State>` actual pasa a ser **solo el del turno** (`Idle`, `Thinking` o `Approval`), y lo siguen escribiendo `Thinking` y `Asking`;
    - un `watch<State>` nuevo para la voz;
    - `publish_changes` recibe los dos y publica `combined`, y la propiedad `State` lee `combined` de los dos;
    - `Providers` se emite cuando el **turno** vuelve a `Idle`, no el combinado.
    - Así un turno que acaba no pisa `Muted` ni `Speaking`.
  - **`Conversation::new()` sigue siendo de texto** y se añade `Conversation::new_for(channel)`, para no tocar unas 140 llamadas en las pruebas. Se quita el `Default` derivado si estorba.
  - **La sesión de voz no rota a medianoche:** `same_day` solo vale para el texto.
  - **`close_cut_turn` también repara las sesiones de voz** cortadas por SIGTERM. El plan no lo preveía.
  - **El aviso de `Cancel()` a la voz** es un `watch<()>`, no un `Notify`. Así no se pierde si la voz no está esperando y no guarda un permiso viejo.
  - **`Transcript`** es un `watch<String>`. El saneado (`is_unsafe_char` y 500 caracteres) se hace al escribir, con una función que usará U07b.
  - **`SetMuted`:**
    - `Method::SetMuted` en la tabla `allowed`: `Island` y `Window` sí, `SudoWindow` no;
    - empieza en `false` y no se guarda entre reinicios.
  - **`ApprovalView`** gana `action: String`, la parte del demonio. No va por el cable: `ApprovalWire` no cambia.
  - **Para U06c:** `approval_prompt` debe recibir `action` y no el `detail` entero, que lleva «Dayana dice».
  - **El `shortcut:` de `daemon.rs:181`** pasa a medir la RAM de las dos conversaciones tras una conversación, no el reposo total.

#### F3-U04 · Detector de «Dayana» (P-20) — S/M · riesgo alto
- **Decisión del usuario (2026-11-14): U04 sin las grabaciones de P-20, y se ajusta después.**
  - Candidato: **rustpotter** (el primero de CC-01.6).
  - Referencias **provisionales** de «Dayana» sintetizadas con Piper (la voz `es_MX-claude-high`, variando la velocidad y el ruido) más palabras parecidas para medir el rechazo. Cuando lleguen las grabaciones del usuario, se rehacen las referencias y se ajusta `wake_threshold`; el código no cambia.
  - Antes del RED, en paralelo: (a) **SEC** decide si rustpotter 3.0.2 + `candle` 0.2.2 (167 crates más en el árbol) pueden ir a producción, o si hay una forma más ligera; (b) **el banco** con datos sintéticos mide detección, rechazo, VmHWM y CPU.
  - P-20 sigue abierto: los criterios aprobados (≥ 90 % de detección, ≤ 1 falsa por hora, ≤ 10 % en parecidas, ≤ 30 MB, ≤ 180 s de CPU por hora) se comprueban con la voz real.
  - **SEC: rustpotter NO APTO** para producción. Arrastra `candle` 0.2.2 (2023) y `zip` 0.6.6 con 4 avisos de RustSec sin arreglo posible (RUSTSEC-2026-0367/0368/0369/0429) más `paste` sin mantenimiento. `cargo deny` falla, y `candle` no se puede quitar aunque solo se use el modo de referencias.
  - **Decisión del usuario (2026-11-14): detector propio.** Es el modo de referencias de rustpotter (MFCC + DTW contra grabaciones de «Dayana»), escrito en `dayana-voice/src/wake.rs`, sin `candle`. Dependencia nueva solo si hace falta para la FFT (`rustfft`, con SEC). Referencias provisionales sintéticas con Piper; las reales se graban después (P-20). Se descarta openWakeWord (exige instalar torch y entrenar).
- **Bloqueo:** P-20 (C21). Si no está decidido al llegar a esta unidad, la fase pasa a ⏸ (F3.4 e).
- **Objetivo:**
- **La implementación ganadora de `WakeDetector`** (ADR-15), en `crates/dayana-voice/src/wake.rs`, cargada desde `data_dir/models/wake/`:
  - **Si gana rustpotter:**
    - pasa de la feature `bench` a `[dependencies]`, con `half` fijado (R-32);
    - SEC decide sobre los avisos de `zip` y `paste` en `deny.toml`, que hasta ahora quedaban fuera (G2 de F2-U00, SEC M1);
    - si SEC no los acepta, se pasa al plan B.
  - **Si no gana: openWakeWord** sobre el mismo `ort`, con 3 modelos (melspectrogram, embedding y el de «Dayana»). Entrenar el modelo es trabajo aparte, fuera del repositorio, y U04 se parte en dos: la tubería y la carga.
- **`[voice].wake_threshold`**, con el significado y el rango del ganador.
- **Si el detector no carga**, es un error de arranque de la voz (lo usa U07b).
- **El banco** se queda solo con el ganador.
- **Requisitos:** RF-03.2, CC-01.2, CC-01.6, ADR-15, R-1, R-23 y R-32.
- **Archivos:** `crates/dayana-voice/{Cargo.toml, src/wake.rs, examples/wake_bench.rs}`, `crates/dayana-common/src/config.rs`, `Cargo.lock` y `deny.toml`.
- **Depende de:** P-20 y U03.
- **Dependencias nuevas (SEC):** rustpotter en producción, o nada nuevo con openWakeWord.
- **Pruebas primero:**
- una trama que no mide 512 no detecta y avisa (el contrato de `feed`);
- `reset` tras una detección parcial;
- un modelo o unas referencias que no existen o están corruptas → error tipado;
- un `wake_threshold` fuera de rango → error de configuración;
- **`#[ignore]` real:** el WAV de un «Dayana» de P-20 se detecta y el de una palabra parecida no.
- **Aceptación:** `cargo test -p dayana-voice`, `--features bench` y `cargo deny check`.
- **G2:** R, SEC (dependencias en producción), SF y PT.
- **G3:**
- **Donde estén las grabaciones:** el banco con la voz del usuario cumple lo acordado en P-20: falsas activaciones por hora, RAM ≤ 30 MB y CPU ≤ 180 s por hora.
- **VPS:** el RSS del demonio con el detector cargado.
- **Se descarta:** varios detectores en el binario y un detector provisional.

- **Decisiones del detector propio (2026-11-14, `architect`):** se aplica ADR-15 en su revisión del 2026-11-14 (`docs/arquitectura.md`). **Se parte en dos:**
  - U04a fija el umbral por defecto con el banco;
  - U04b lo usa, y además aísla lo que choca con F4 (`config.rs`, `main.rs`).

#### F3-U04a · Detector MFCC + DTW y banco — M · riesgo alto
- **Banco sintético con rustpotter, modo de referencias (2026-11-14), como línea base para el detector propio:**
  - Corpus en el scratchpad de la sesión (`wake-sint/`): 8 de entrenamiento, 20 positivos, 20 parecidas y 10 min de ambiente, todo con la misma voz de Piper.
  - Umbral 0,6: 95 % de detección y 0 falsas en los 10 min, **pero un 90 % de activaciones en las parecidas**. Ningún umbral separa los dos grupos.
  - VmHWM unos 4 MB. CPU entre 346 y 476 s por hora (por encima del tope de 180 s), con la VPS muy cargada y sin VAD delante.
  - **Lectura:** con una sola voz sintética, la plantilla confunde «Diana», «Daniela» y «Tatiana» con «Dayana». Es probable que el hablante idéntico infle el resultado. **R-55 es real** y lo decide la voz del usuario.
  - El detector propio difiere en CMN, sin c0, coseno y banda de Sakoe-Chiba. Su banco medirá lo mismo sobre el mismo corpus para compararlo.
- **Archivos:**
  - `crates/dayana-voice/src/mfcc.rs` (nuevo): FFT de 512 y MFCC con arrastre de muestras entre tramas.
  - `crates/dayana-voice/src/wake.rs`:
    - `DtwDetector`, con `new(refs, threshold)` puro y `load(dir, threshold)`;
    - `WakeError` con `thiserror`, que da el nombre del archivo y no la ruta;
    - `check_spec`, que viene del banco;
    - `last_score() -> Option<f32>`, para calibrar.
  - `crates/dayana-voice/src/vad.rs`: la apertura y las comprobaciones de dueño, permisos y tamaño de `read_model` salen a `read_owned(path, owner, max_bytes)`. El sha256 se queda en `read_model`.
  - `lib.rs`.
  - `examples/wake_bench.rs`: fuera `RustpotterDetector`; se usa `DtwDetector::load(entrenamiento/)`. Fuera también `MFCC_SIZE` y `TRAINING_RANGE`.
  - `Cargo.toml`: fuera `rustpotter`; `hound` deja de ser opcional; `bench = []`.
  - `Cargo.lock` y `deny.toml`: fuera las excepciones de `zip`, `paste` y `half`, si las hay.
- **Constantes:** `MAX_REFS = 8`, `MAX_REF_BYTES = 128 KiB`, de 30 a 150 ventanas por referencia, `TRIM_DB = 35`.
- **Dependencias:** ninguna nueva. `hound` 3.5.1 pasa a producción (con SEC). Se van rustpotter, candle, `zip` y `paste`.
- **Pruebas primero** (señales sintéticas):
  - **FFT:** igual que una DFT ingenua (≤ 1e-3); un seno en el bin k da el máximo en k.
  - **MFCC:**
    - el número de ventanas es 1 + (N − 400) / 160;
    - el silencio da valores finitos;
    - procesar en tramas de 512 da lo mismo que la señal entera.
  - **DTW:**
    - una secuencia contra sí misma da 1;
    - una secuencia estirada puntúa más que una distinta;
    - es simétrica.
  - **Detector** (la «palabra» es un barrido de tonos que sube):
    - silencio + la palabra al 30 % de volumen y un 10 % más lenta + silencio → algún `true`;
    - un barrido que baja → nunca `true`;
    - si la palabra no aparece en una parte del flujo, esa parte no detecta.
  - **`reset`:** media palabra, `reset` y la otra media → no detecta; tras `reset`, la palabra entera sí.
  - **Trama que no mide 512:** `debug_assert` en debug y `false` en release (con `cfg_attr`, como `Refractory`).
  - **`load` da `WakeError`, sin la ruta, si:**
    - la carpeta no existe;
    - no hay ningún `.wav`;
    - hay 9 `.wav`;
    - hay un archivo de más de 128 KiB;
    - el audio es de 44,1 kHz, estéreo o de 8 bits;
    - hay bytes corruptos;
    - hay un enlace simbólico;
    - hay un archivo con modo 0664;
    - una referencia es solo silencio, o pasa de 150 ventanas tras el recorte.
  - Lo que no es `.wav` y las subcarpetas se ignoran.
  - **`#[ignore]` real:** con `DAYANA_WAKE_DATA=<carpeta>`, un «Dayana» de P-20 detecta y una palabra parecida no.
- **Referencias provisionales:**
  - Se hacen con Piper (`es_MX-claude-high`), variando `--length_scale` 0,8/1,0/1,2 y `--noise_scale` 0,33/0,667/1,0, y se remuestrean a 16 kHz.
  - El corpus va fuera del repositorio:
    - 5 referencias en `entrenamiento/`;
    - 10 «Dayana» o «Dayana, ¿estás ahí?» en `positivos/`;
    - «Diana», «Daniela», «mañana», «ya está», «dame una»… en `parecidas/`;
    - unos 30 min de texto leído en `ambiente/`.
  - Copiarlas a `~/.local/share/dayana/models/wake/` necesita la aprobación del usuario (§3.7).
  - Con las grabaciones reales (P-20) solo se cambian los WAV y se ajusta `wake_threshold`.
- **El banco añade:**
  - la peor `last_score` máxima por archivo en `positivos/`;
  - la mayor en `parecidas/` y en `ambiente/`.
  - **El `wake_threshold` por defecto es el punto medio entre las dos, redondeado a 0,05**, y se anota en la bitácora.
- **Aceptación:**
  - `cargo test -p dayana-voice`;
  - `--features bench`;
  - `cargo deny check` sin rustpotter;
  - `cargo tree -p dayana-voice` sin `candle`.
- **G2 completa:**
  - R;
  - SEC: frontera de los archivos del usuario y `hound` en producción;
  - SF;
  - PT;
  - TD: `DtwDetector` y `WakeError`.
- **G3 en la VPS:** banco con el corpus de Piper, VmHWM ≤ 30 MB y CPU ≤ 180 s/h. Detección y rechazo, **provisionales**.

- **GREEN (2026-11-14):** las 35 pruebas del RED pasan; 2 491 pruebas en el workspace; `deny` limpio; `cargo tree` ya sin candle, zip ni paste.
  - **Banco sintético** (mismo corpus que rustpotter, umbral 0,85): detección 95 % (100 % a 0,84) · **parecidas 0 %** (rustpotter: 90 %) · 0 falsas en 10 min · VmHWM 3,0 MB · **CPU ~30 s/h** (rustpotter: 346–476).
  - **Puntuaciones:** peor positivo 0,848 · mejor parecida 0,832 · mejor ambiente 0,821. **El margen es de solo 0,016**, con una sola voz.
  - **`DEFAULT_WAKE_THRESHOLD = 0.85`, provisional:** es el punto medio redondeado a 0,05 (la regla del plan). Se recalibra con P-20.
  - Las referencias van con modo 0600: `load` rechaza 0664, como debe.

- **Lo que deja la G2 de U04a, ronda 1 (2026-11-14).** R, SEC, SF y TD aprueban, sin ALTO. **PT: NO APTO**: 81 mutaciones, 38 detectadas, con 5 huecos ALTO.
  - **Se arregla (código):**
    - **Umbral validado** (SEC, TD, SF M1):
      - `WAKE_THRESHOLD_RANGE = 0.30..=0.95` y `DEFAULT_WAKE_THRESHOLD`, en `wake.rs` y en un solo sitio;
      - `load` y `new` dan `WakeError::Threshold` si el umbral está fuera del rango o es NaN;
      - `new` pasa a `pub(crate)` y devuelve `Result`, también sin referencias;
      - una prueba fija que el valor por defecto está dentro del rango.
    - **Referencia sin contenido espectral** (SF M3): un tono o un valor constante se rechaza tras normalizar.
    - **Sin asignaciones por trama** (R M1): se reutilizan los búferes de DTW, de normalización y de `Mfcc::push`.
    - **El banco** (R M3): un positivo que nunca puntúa cuenta como −∞ en la «peor puntuación» y se avisa.
    - **CPU en el peor caso** (R M2): el banco se mide con 8 referencias de ~1,5 s. Si pasa de 180 s/h, se evalúa una trama de cada dos.
    - **BAJO baratos:**
      - «demasiado corto» en vez de «solo silencio» por debajo de 400 muestras (SF B1);
      - lo mínimo en `pub(crate)`: `read_owned`, `fft`, `Mfcc` y constantes internas, salvo lo que use el banco;
      - la prueba `real_*` usa `DEFAULT_WAKE_THRESHOLD` y falla si `DAYANA_WAKE_THRESHOLD` no es un número.
  - **Se arregla (pruebas, PT):**
    - **ALTO:**
      - valores de MFCC contra una implementación ingenua en f64, que fija 12 coeficientes y la ausencia de c0;
      - CMN: un desplazamiento constante sigue dando 1;
      - una puntuación DTW con valor exacto y un caso donde la banda y el peso de la diagonal cambian el resultado;
      - dos referencias de longitud distinta, una de ellas baja, para que gane el máximo;
      - un anillo acotado tras un flujo largo.
    - **MEDIO:**
      - MAX_REFS con literales 8 y 9;
      - `.WAV` en mayúsculas y una subcarpeta que se llama `x.wav`;
      - estéreo y float por separado, y datos truncados con cabecera válida;
      - recorte con ruido de fondo bajo y número exacto de ventanas;
      - frontera de 29 y 30 ventanas;
      - `reset` que limpia `prev` y `Mfcc`;
      - `read_owned` con un archivo no regular.
  - **Se acepta:**
    - **Una trama que no mide 512 en release da `false` sin aviso** (SF M4, R B4): `FrameReader` produce siempre 512 y `dayana-voice` no tiene `tracing`. Se queda el `debug_assert`.
    - **Archivos que no son `.wav` ignorados sin aviso** (SF M2): U04b registra cuántas referencias se cargaron.
    - **Un NaN del micrófono se enmascara como silencio durante una ventana** (SF B3), de forma transitoria y sin falsos positivos.
    - **La carpeta `wake/` sin validar** (SEC B): cada archivo se valida y U04b aplica `check_owner` a la carpeta.
    - **El banco abre el corpus sin `read_owned`**: solo es una herramienta de desarrollo.
  - **Para U04b:** el rango y el valor por defecto viven en `dayana-voice`. `dayana-common` no puede depender de `dayana-voice`, porque llevaría `ort` a `dayana-ui`. Así que `config.rs` guarda `wake_threshold: Option<f32>`, solo comprueba que sea finito, y el rango se valida al cargar el detector («la voz no arrancó: …»).

- **Ronda 1 hecha (2026-11-14):**
  - **Pruebas y puertas:** 2 512 pruebas; 28 de 28 mutaciones detectadas (los 5 ALTO de PT y 10 MEDIO); `deny` limpio.
  - **Peor caso de CPU:** con 8 referencias de 145 ventanas se pasaba de 180 s/h (136–216). Por eso **el DTW se evalúa 1 de cada 2 tramas** (`EVAL_EVERY = 2`, R-56) y queda en 61–76 s/h. El MFCC sigue en todas las tramas.
  - **Corpus sintético:** 19–29 s/h; VmHWM 3 MB.
  - **Umbral:** a 0,85, la detección baja al 90 %. **Decisión del orquestador: `DEFAULT_WAKE_THRESHOLD = 0.84`** (100 % de detección, 0 parecidas, 0 falsas en 10 min). Es provisional hasta P-20.
  - **Regla «sin contenido espectral»:** rechaza un tono alineado y una señal constante. Un tono no alineado (440 Hz) pasa, sin NaN. Se acepta: no imita «Dayana» y la planitud espectral queda como mejora si hace falta.
  - **Re-revisión de PT: APTO.** Los 5 ALTO quedan cerrados y lo comprobó mutando el código. **Se acepta un MEDIO:** si la banda DTW pasa de 1/4 a 1/3, ninguna prueba falla. Es un detalle de anchura, no de quitar la banda: la banda 0, la banda sin límite y la banda /16 sí fallan. Se recalibra con la voz real si hace falta.

#### F3-U04b · Conexión: configuración, arranque y RSS — S · riesgo medio
- **Archivos:**
  - `crates/dayana-common/src/config.rs`:
    - `wake_threshold: f32` privado, con su accessor;
    - `DEFAULT_WAKE_THRESHOLD` (el que salga de U04a);
    - rango `0.30..=0.95`, validado al deserializar (finito, con el error en su línea y sin repetir el valor);
    - también en el mensaje de campos válidos y en `render()`;
    - **se cambia la prueba que hoy espera que `wake_threshold` sea un error**;
    - `Eq`: se quita si no se usa; si se usa, `impl Eq` manual justificado, porque NaN se rechaza al validar.
  - `crates/dayana-common/tests/settings_write.rs`: la ida y vuelta.
  - `crates/dayana/src/voice/start.rs`:
    - `detector(paths, voice) -> Result<Box<dyn WakeDetector>, VoiceError>`, con `DtwDetector::load(models_dir/wake, threshold)`;
    - `check_owner` sobre la carpeta.
  - `crates/dayana/src/voice/mod.rs`: `VoiceError::Detector(WakeError)`, con la causa real.
  - `crates/dayana/src/main.rs`: el `shortcut:` del detector pasa a `start::detector`.
- **Pruebas primero:**
  - `wake_threshold`: el valor por defecto; 0,5 vale; 0,2, 0,96, `nan` y `"0.5"` (texto) dan error en su línea.
  - `render` → `parse` da el mismo valor.
  - `start::detector`:
    - con referencias válidas en un `TempDir` → `Ok`;
    - con una inválida → `VoiceError::Detector`: la voz no arranca y `SendText` sigue.
- **CC-03.3:** RF-05 no cambia. La prueba de privacidad de RF-02.1c (`tests/voice.rs`) sigue pasando.
- **Aceptación:** la G1 completa, con el banco.
- **G2:** R, SF, PT y SEC (configuración).
- **G3:**
  - **VPS:** el RSS del demonio de *release* con el detector cargado (≤ 100 MB).
  - **PC:** P-20 con la voz real y la medida de U07b repetida.
- **Decisión del orquestador (2026-11-15): el rango del umbral no se valida en la configuración.** `dayana-common` no puede depender de `dayana-voice`, porque metería ort en dayana-ui.
  - `wake_threshold: Option<f32>` solo exige que sea finito: `nan`, `inf` y texto dan error en su línea sin citar el valor.
  - El rango 0,30..=0,95 lo valida `DtwDetector::load`. Un valor fuera de rango parsea, pero la voz no arranca y el registro lo dice (`Detector(Threshold)`).
  - `None` significa usar `DEFAULT_WAKE_THRESHOLD`.
- **Lo que deja la G2 de U04b, ronda 1 (2026-11-15).** R, SEC, SF y PT dan APTO, sin CRÍTICO ni ALTO.
  - **Se arregla en la ronda 1:**
    - SF: una carpeta `wake/` insegura decía «falta el detector». Pasa a `Missing(WAKE_DIR)`, con el motivo en el `warn!`.
    - R y PT: la ida y vuelta de `render` se prueba también con 0,84, 0,3, 0,95 y 0,1.
    - R, SEC y PT: las pruebas fijan la variante exacta del error, y se añade el modo 0757.
    - PT: el registro confirma el umbral efectivo (0,84 con `None`).
    - PT: CC-03.3 se prueba también con un `VoiceError::Detector` real.
  - **MEDIO justificados:**
    - PT M1: la línea de `main.rs` que llama a `start::detector` no tiene prueba propia, porque `serve` solo se prueba en real. La cubre la G3 en la VPS: el registro «detector: N referencias, umbral …» del demonio de *release*.
    - R M1: el `impl Eq` manual de `VoiceConfig` con un f32 dentro. El campo es privado y solo lo llenan serde (finito) y `Default` (`None`). Un *newtype* `WakeThreshold` solo hará falta cuando Ajustes o D-Bus construyan `VoiceConfig` (F4).
    - SF M2: TOCTOU entre `safe(wake/)` y `load`. SEC lo ve insignificante: cada WAV pasa por `read_owned` (O_NOFOLLOW, fstat, dueño y modo), y solo el propio usuario puede escribir en `models/`.
- **Ronda 1 hecha y G3 (2026-11-15).**
  - **Desvío en el arreglo del mensaje:** si la carpeta `wake/` no existe, el error sigue siendo `Missing(DETECTOR)`; si no es segura, `Missing(WAKE_DIR)`.
  - **G1 tras los arreglos:** 2 593 pruebas, 0 fallos; banco 204; `deny` ✅; `unsafe` = 3.
  - **G3 en la VPS:** demonio de *release* con una carpeta de datos temporal, 5 referencias de Piper y el umbral por defecto.
    - Registro: «detector de "Dayana" con 5 referencias y umbral 0.84».
    - **RSS en reposo: 12,6 MB** (11,4 MB sin detector en U07b).
    - Sin `pw-record` en la VPS, el micrófono reintenta, como se esperaba.
  - **Pendiente en el PC:** la voz real con P-20 y la medida de U07b repetida.
- **Requisitos (U04a + U04b):** RF-03.2, CC-01.2, CC-01.6, ADR-15 (revisión), R-1, R-23 y R-55 a R-57. **R-32 queda cerrado.**

#### F3-U04c · Calibración de P-20 con las grabaciones del usuario — S · riesgo medio
- **Decisión del usuario (2026-11-15):** cerrar P-20 con las grabaciones del 4/11, aunque estén saturadas («mi micrófono es así»), y ajustar en el PC si hace falta.
- **Datos:** estaban en la papelera del PC (`~/.local/share/Trash/files/dayana-grabaciones/`).
  - 6 en `entrenamiento/`, 30 en `positivos/` y 1 h en `ambiente/`; `parecidas/` estaba vacía.
  - Recorte: el 9-16 % de las muestras de voz y el 64 % del ambiente.
  - Por la subida lenta del PC (~16 KB/s) se copiaron a la VPS la voz y los primeros 10 min de ambiente.
- **Lo que se vio:**
  - el ruido de fondo está a solo 9-20 dB del pico, así que el recorte de 35 dB bajo el pico no quita nada: cada referencia dura ~243 ventanas y `load` falla (máximo 150);
  - recortando a mano por encima del suelo de ruido + 12 dB, 4 de las 6 referencias valen. `dayana_1` y `dayana_2` no tienen un tramo de voz claro.
- **Banco con esas 4 referencias:**

  | Umbral | Detección | Parecidas | Ambiente (10 min) |
  |---|---|---|---|
  | 0,84 | 0 % | 0 % | 0 |
  | 0,68 | 96,7 % | 60 % | 0 |
  | 0,70 | 96,7 % | 5 % | 0 |
  | **0,72** | **93,3 %** | **5 %** | **0** |
  | 0,74 | 70 % | 0 % | 0 |

  Las parecidas son las 20 sintéticas de Piper, a falta de las del usuario. RAM: 2,8 MB. CPU: ~17 s/h. El peor positivo saca 0,659, la mayor parecida 0,723 y el ambiente 0,647. Las clases se solapan, así que la regla del punto medio no da un valor limpio.
- **Primera decisión, ya sustituida por 0,70 (ver abajo):** umbral 0,72. Cumple los criterios (≥ 90 %, ≤ 10 %, 0 falsas) y deja margen frente al salto de las parecidas entre 0,68 y 0,70 (R-57).
- **Cambios:**
  - `voiced_windows` (`wake.rs`) recorta con el límite mayor entre «pico − `TRIM_DB`» y «suelo de ruido (percentil 10 de la energía) + 12 dB». Con audio limpio no cambia nada. Si la voz no supera el suelo + 12 dB, es «solo silencio».
  - `DEFAULT_WAKE_THRESHOLD` pasa a **0,70** (primero se eligió 0,72 con el recorte a mano; ver el banco con las referencias originales más abajo), y se actualizan las pruebas y textos que dicen 0,84.
- **GREEN y banco con las referencias ORIGINALES (2026-11-15).** Se pasaron por el banco recortadas por el `voiced_windows` nuevo, no a mano. Ese recorte es algo más ajustado que el manual (±5 ventanas) y baja las puntuaciones:

  | Umbral | Detección | Parecidas | Ambiente (10 min) |
  |---|---|---|---|
  | 0,68 | 96,7 % | 10 % | 0 |
  | 0,69 | 96,7 % | 5 % | 0 |
  | **0,70** | **93,3 %** | **5 %** | **0** |
  | 0,71 | 83,3 % | 0 % | 0 |
  | 0,72 | 80 % | 0 % | 0 |

  Peor positivo: 0,650. Mayor parecida: 0,706. Mayor en ambiente: 0,626. RAM: 3,1 MB. CPU: ~24 s/h.
  - **Decisión: umbral 0,70.** Cumple los criterios, y 0,72 ya no llega al 90 %.
  - Con las 6 originales, `dayana_1` (174 ventanas) impide cargar el detector, porque una referencia inválida bloquea la carga (ADR-15). Por eso solo se instalan de la 3 a la 6.
  - GREEN también cambió la prueba `load_rechaza_un_tono_o_un_valor_constante`: el tono va ahora rodeado de silencio, porque con la regla nueva una señal plana es «solo silencio» antes de llegar al control espectral.
- **G2 de U04c, ronda 1 (2026-11-15).** R y PT dan APTO; SF encuentra 1 ALTO.
  - **ALTO (SF), ya cerrado:** «solo hay silencio» también salía con ruido o con voz débil. El mensaje nuevo dice la causa (la voz no destaca 12 dB del ruido) y qué hacer. SF lo re-revisó y lo da por cerrado.
  - **MEDIO arreglados:**
    - el suelo de ruido ignora los ceros digitales, con respaldo al cálculo con ceros para las referencias limpias;
    - pruebas de frontera a 11 y 13 dB, y una de ruido con un bajón breve (percentil frente a mínimo);
    - un `shortcut:` para referencias recortadas a ras de la palabra;
    - el comentario del umbral dice que 0,70 depende de `TRIM_DB` y `NOISE_MARGIN_DB`.
  - **Banco tras los arreglos** (referencias originales 3-6, umbral 0,70): 93,3 % de detección, 5 % de parecidas, 0 falsas en 10 min, 3,0 MB y ~16 s/h. Sin cambios.
  - **MEDIO justificado (SF, re-revisión):** con más de un 10 % de ceros, ruido y voz débil a la vez, el respaldo con ceros usa «pico − 35 dB» y se salta el margen de 12 dB. Se acepta:
    - las grabaciones reales no tienen ceros (su suelo está a 69-77 dB);
    - si el archivo pasa de 150 ventanas, lo para la duración, con un mensaje que menciona el ruido;
    - en el peor caso carga con ruido y detecta peor, y eso lo ve el banco en el PC.
  - **MEDIO que siguen abiertos:** el umbral 0,70 está calibrado con un solo micro, 10 min de ambiente y parecidas sintéticas (R-55 y R-57). Falta la hora de ambiente y las `parecidas/` reales, en el PC.
- **Referencias instaladas en el PC del usuario (2026-11-15, con aprobación):** `dayana_3` a `dayana_6` en `~/.local/share/dayana/models/wake/` de `pci5d`, con `install -d -m 700` en cada nivel y `install -m 600`. Los sha256 coinciden con los del banco.
- **Pendiente:**
  - instalar las referencias 3-6 en `~/.local/share/dayana/models/wake/` del PC, con aprobación;
  - 1 h de ambiente real;
  - grabar `parecidas/` reales;
  - probar el micro de los audífonos.

#### F3-U07b · Controlador de voz, arranque y medida de la RAM (G3 en el PC) — M · riesgo alto
- **Cambio de orden (2026-11-14, a petición del usuario: no parar por P-20):** U07b y U08 se construyen **antes que U04**.
  - El controlador usa el `WakeDetector` de `dayana-voice` (el trait); las pruebas, `FakeWakeDetector`.
  - En `main.rs`, el detector es una pieza más del §0.2, punto 13: mientras no exista U04, falta, y la voz no arranca («la voz no arrancó: falta el detector de "Dayana"») y el modo texto sigue. Se marca con `shortcut:` cuyo disparador es U04.
  - La G3 en la VPS mide el RSS con ONNX Runtime y Silero, sin el detector; se repite tras U04. La G3 en el PC espera a U04 de todas formas.
  - **U08 va en paralelo**, en `.worktrees/F3-U08`: `lock.rs`, el estado `PausedLocked` de `voice_loop.rs` y sus pruebas. Su conexión al controlador y las pruebas de `voice_approval.rs` van después de fusionar U07b.
- **Decisiones tras code-explorer (2026-11-14):**
  - **Dos archivos en la misma unidad, sin U07c:** `voice/mod.rs` (el controlador: `select!` y ejecutor de órdenes) y `voice/start.rs` (comprobar las piezas del §0.2.13, el `Launcher` de producción con `pw_record_system` + `spawn_recorder`, `PiperConfig::system` y `stt::from_config`). `main.rs` añade el controlador como una rama más del `select!` de `serve`; si la voz falla, esa rama queda inerte (`pending()`) y el demonio sigue. `tx.clone()` antes de `Service::new`.
  - **`Phase` → `VoiceState`:** Idle → Idle · Listening, Transcribing y FollowUp → Listening · Thinking → Idle (el «pensando» lo pone el turno vía `combined`) · Speaking → Speaking · Muted → Muted · Deaf → Idle (el aviso «sin audio» ya va aparte). U08 añadirá PausedLocked → PausedLocked. El `match` sobre `Phase` es exhaustivo, sin `_`, para que la fusión con U08 lo señale.
  - **`StartHelper`:** `Fallback::start()` arranca el ayudante local (el remoto no tiene nada que arrancar).
  - **Silero:** una constante `SILERO_MODEL = "silero_vad.onnx"` en `dayana-voice/src/vad.rs`, usada por `start.rs`.
  - **`CloseMic` / `OpenMic`:** se para el `AudioThread` con `spawn_blocking` (puede tardar ~2 s), se guardan las `Pieces` y se relanza con una **fábrica** de `Launcher`. `OpenMic` reabre siempre en `DetectorOnly`.
  - **«para» llega siempre:** transcribir, hablar, el pitido y esperar la respuesta son futuros dentro del `select!`, con un `CancellationToken` por transcripción y por turno; antes de `ReleaseHelpers` se cancela y se espera lo que esté en curso (el `&mut Fallback` no se comparte).
  - **`SpeakEvent` → `Event`:** el controlador guarda el `Vec<String>` de `sentences()` y traduce `SentenceStarted(i)` → `SentenceStarted(texto)` y `Done` → `SpeechDone`. Un fallo de Piper no da `SpeechDone`. Tras `stop().await`, se vacía el canal con `try_recv`.
  - **`Tick`:** cada 200 ms solo fuera de Idle y Muted (CPU en reposo, CC-01). En el `Tick` se mira `AudioThread::is_finished()`: si el hilo murió sin pedirlo, `error!` una vez.
  - **Al arrancar:** `Event::Lock(Unknown)` hasta U08 (las aprobaciones por voz, desactivadas: falla cerrado).
  - **Dobles:** `launcher_of`, `failing_read`, `quiet()` y `fast()` suben de `tests/voice_capture.rs` a `tests/common/fake_voice.rs`.
  - **U08:** `SetMode(Stop)` no existe: usa `CloseMic`/`OpenMic`. Añade `Phase::PausedLocked` (y actualiza `ALL` en `tests/voice_loop.rs`). `Muted(false)` no debe reabrir si la pantalla sigue bloqueada. El `Pipe` de zbus de las pruebas de `dbus.rs` sale a un `#[cfg(test)] pub(crate) mod` común para reutilizarlo en `lock.rs`. Proxy con `#[zbus::proxy]` sobre la conexión de sesión que ya existe.
- **Lo que deja la G2 de U07b, ronda 1 (2026-11-14).** R, SEC y TD aprueban; **SF bloquea con 2 ALTO**; PT espera a G1.
  - **Se arregla:**
    - **SF ALTO 1 + SEC MEDIO 1 · la fuente de bloqueo falla cerrado:** si el emisor del `watch` se cierra, `Event::Lock(Unknown)` y `warn!` (nunca «se queda el último valor»). Con prueba: cerrar el emisor estando en `Unlocked` → ningún `Answer`.
    - **SF ALTO 2 + R MEDIO 3 · reabrir el micrófono que falla:** si `stop` o `spawn` fallan al reabrir (o se perdieron las `Pieces`), se trata como `AudioGone`: un `error!`, se sueltan ayudante y piper, `Idle`, `Transcript` vacío y `run` termina (queda inerte). Con prueba.
    - **R MEDIO 2 · cierre con SIGTERM:** el hilo de audio y `pw-record` no deben quedar sueltos al cerrar el demonio. El cambio mínimo que lo garantice (p. ej. cancelar `shutdown` antes de soltar la rama, o parar el hilo en un `Drop`). Con prueba si es posible.
    - **SF MEDIO 3:** un `JoinError` de las respuestas → `Event::Reply { Err(Cancelled) }` para ese turno (la máquina no se queda en `Thinking`).
    - **SF MEDIO 4 y 5:** `warn!` si se pierde la respuesta del trabajador sin estar cerrando, y si `Approvals::answer` devuelve `false` o el id ya no está pendiente.
    - **SEC MEDIO 2 · `check_pieces`:** reutilizar `check_owner` (U05) sobre el ayudante `dayana-stt` y `models_dir`; no seguir enlaces donde ya no se siguen en U05.
    - **TD MEDIO:** quitar `stt_local` de `Controller` y derivarlo de `!stt.has_remote()`; documentar que `speak_events` es el receptor del mismo hablante.
    - **BAJO baratos:** renombrar la variable `voice` → `voice_link` en `main.rs` (R); registrar la causa saneada del pánico del hilo de audio (SF 7); la rama `(None, None)` → `debug_assert` o `Heard{Err}` (SF 8); que `Missing` de piper no oculte la causa real (SF 9); distinguir `NotFound` de otros errores de E/S en `check_pieces` y registrar estos (SF 10); `// shortcut:` en Silero (el fallo de carga dura hasta reiniciar, SF 11).
  - **Se acepta y se justifica:**
    - **R MEDIO 1 · el pitido y `stop` se esperan en línea:** como mucho 150 ms el pitido y ~300 ms `stop` en el caso normal; el tope de 3 s solo si `pw-play` se cuelga. Ningún evento se pierde (los `watch` y el token guardan el cambio). Se revisa con la latencia real en la G3 del PC.
    - **SF MEDIO 6 · no hay estado «voz parada»:** `VoiceState` no lo tiene y la isla y la ventana son de F4 (otra sesión). Va como `shortcut:` en `voice_state` y se avisa a F4: tras `AudioGone` o sin piezas, el estado es `Idle` y solo el registro lo dice.
    - **R MEDIO 4 · Silero y ONNX Runtime se quedan tras la primera escucha:** se mide en la G3 del PC tras U04 (CC-01); si pasa de 100 MB, se suelta `Vad` al volver a `DetectorOnly`.
    - **SEC BAJO 3 · ayudantes `#[doc(hidden)]` `pub`:** es el patrón del proyecto (`reaper.rs`, `exec.rs`); no son alcanzables por D-Bus.
    - **TD BAJO · constantes de piezas:** las pruebas comparan textos; no se cambia a enum.
  - **Ronda 1 hecha (2026-11-14):** los 2 ALTO cerrados (fuente de bloqueo cerrada → `Unknown` con `warn!`; reabrir que falla → la voz se para con un `error!`), `Drop` que para el hilo de audio y `pw-record` al soltar el controlador (SIGTERM), `JoinError` → `Reply(Cancelled)` (sin prueba: no hay forma limpia de hacer caer la espera; aceptado), `warn!` donde pedía SF, `check_owner` sobre `models_dir`, `stt_local` derivado, `VoiceError::Speaker(TtsError)` con la causa real, `shortcut:` de `voice_state` → F4-U11 y el del pitido en `tts.rs` → F4-U11. 2 231 pruebas, 0 fallos; `voice` ×3 estable. `controller.rs` en 593 líneas: se divide en la limpieza de cierre de fase.
  - **Decisiones del orquestador:**
    - **El ayudante `dayana-stt`** pasa si su dueño es el usuario **o root** y ni el grupo ni otros pueden escribir (archivo y carpeta), para que valga con `~/.local/bin` y con una carpeta de root (P-21, F6).
    - **`models/` y `piper/` con un modo explícito en F6:** con `umask 0002` (normal en Debian), `create_dir_all` deja 0775 y la voz no arrancaría. El chequeo se queda estricto; las carpetas reales de la VPS ya están en 700/755.
  - **G1 (2026-11-14):** 2 232 pruebas, 0 fallos · banco 146 · `deny` ✅. **Re-revisión de SF: APRUEBA** (los 2 ALTO cerrados; MEDIO nuevo: limpiar `own` cuando cae la espera de una respuesta).
  - **PT: apto con reservas.** `voice` estable ×3, también con la CPU cargada. 17 de 24 mutaciones detectadas. **ALTO:** no hay prueba de que `spawn` falle al reabrir el micrófono, ni de las `Pieces` perdidas (M4). **MEDIO:** la tercera capa de `sudo` en `Exec::answer` (M2/M19); «para» con un turno de texto en curso (M11); un `Cancel()` anterior que no corta el turno siguiente (M13); `check_owner_or_root` sin prueba unitaria (M9); `Tick` en reposo (M8). **BAJO:** aprobación pendiente al arrancar (M16), cableado de `main.rs` (atajo hasta U04), `Deaf`. **Ronda 2:** se arreglan el ALTO, todos los MEDIO y M16.
- **Objetivo:**
- **`crates/dayana/src/voice/mod.rs`, el controlador:** un `select!` en el hilo de tokio.
  - **Lleva a `voice_loop::step` todos los eventos:** el hilo de audio, las aprobaciones (el `watch` de `Approvals`), el silencio, el aviso de `Cancel()`, el bloqueo, las respuestas, las transcripciones, las frases y los plazos.
  - **Ejecuta sus órdenes:**
    - **`Transcribe { local_only }`:** al local directamente, o al `Fallback`. Transcribir, hablar y esperar la respuesta del turno son futuros dentro del `select!`, así que un «para» llega aunque haya una transcripción en curso.
    - **`Enqueue`:** `enqueue(…, Voice)`, y guarda su token. `CancelOwn` cancela ese token y `CancelTurnSlot` llama a `TurnSlot::cancel()`.
    - **`Answer(id, sí)`:** `Approvals::answer(id, ApprovedBy::Voice, sí)`. Nunca con un `sudo`: es la tercera capa, además de `may_answer` y `authorize`.
    - `Speak`, `Beep`, `StopSpeaking`, `ReleaseHelpers`, `SetMode` y `Publish*`.
  - **`VoiceApproval`** se construye con la parte del demonio de la `ApprovalView` (U07a).
  - **Bloqueo:** hasta U08 la fuente es «desconocido», así que las aprobaciones por voz están desactivadas (falla cerrado). Las pruebas usan una fuente falsa.
  - **Latencia:** marcas de `tracing` sin texto en la detección, el fin de la frase, el texto, la respuesta, la primera frase hablada y en «para» → `pw-play` muerto.
- **`main.rs`:**
  - arranca la voz solo si están todas las piezas fijas (§0.2, punto 13);
  - si falta una o no carga: `error!` «la voz no arrancó: falta <pieza>», y el modo texto sigue (F3.6).
- Si el controlador pasa de ~400 líneas, el arranque y la comprobación de piezas salen a una U07c.
- **Requisitos:** RF-02.1 a RF-02.3, RF-03.1 a RF-03.3, RF-03.5, RF-05.4, RF-08.1, RF-08.2, CC-01.2 a CC-01.5, ADR-24 y ADR-25.
- **Archivos:** `crates/dayana/src/voice/mod.rs`, `crates/dayana/src/main.rs`, `crates/dayana/tests/voice.rs` (nuevo), `crates/dayana/tests/voice_approval.rs` y `crates/dayana/tests/common/fake_voice.rs`.
- **Depende de:** todas las anteriores: U01a–U01d, U02–U06c, U07a y U04.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero** (`tests/voice.rs`): con `FakeWakeDetector`, una fuente de tramas, un VAD falso, `FakeTranscriber`, `FakeSpeaker`, `FakeProvider`, `FakeRunner` y `tokio::time::pause`.
- **Una conversación completa:** «Dayana» → pitido → frase → texto → turno → respuesta hablada → seguimiento → se sueltan el ayudante y piper.
- **Privacidad (RF-02.1c):** con `stt` remoto, el transcriptor remoto falso solo recibe frases del modo `Listen`, y nunca audio anterior a la detección.
- **Cancelar:**
  - `Cancel()` por D-Bus mientras habla → `StopSpeaking` y el turno cancelado;
  - «Dayana» no toca un turno de texto en curso.
- Con la cola llena → «Estoy ocupada…».
- **De punta a punta, CC-03.3** (`tests/voice_approval.rs`):
  - un turno de voz pide `fs.trash` → la voz dice la pregunta → un «sí» del local → se ejecuta con `FakeRunner`, y en `actions` queda `approved_by = 'voice'`;
  - con `stt = groq`, un remoto falso que siempre dice «sí» **no aprueba nunca**;
  - con un `sudo` pendiente, un «sí» → sigue pendiente;
  - «para» durante la aprobación → `Cancelled`, y `FakeRunner` no recibe ningún argv;
  - con la fuente de bloqueo en «desconocido» → ningún `answer`.
- **Una pieza que falta** → la voz no arranca y `SendText` sigue funcionando.
- **Aceptación:** `cargo test -p dayana --test voice` y `--test voice_approval`, y la G1 completa con el banco.
- **G2:** R, SEC, SF y PT.
- **G3 en la VPS:** el demonio de *release* con la voz, sin PipeWire:
- el RSS en reposo con ONNX Runtime, Silero y el detector cargados;
- el registro dice que la captura no está y se relanza sin inundarlo;
- `--send` funciona.
- **G3 en el PC** (sesión 2, con micrófono y altavoces), con `scripts/measure-ram.sh dayana-dev.scope 100`:
- **RAM:**
  - reposo a los 5 min, con `pw-record` dentro del cgroup: **≤ 100 MB** (CC-01);
  - una conversación, con el script cada 0,5 s: el pico de cada estado, que debe quedar en ≤ ~0,75 GB;
  - 10 conversaciones seguidas: a los 60 s, reposo ± 5 MB (R-5);
  - todo lo anterior con `stt = groq` (por defecto) y con `stt = local`;
  - CPU en reposo durante 5 min (`utime + stime`), como dato: el detector debe quedar en ≤ 180 s por hora.
- **Latencia:**
  - R-6: una frase de 5 s se transcribe con el local en menos de 3 s en el i5. Si no, `ggml-base-q5_1.bin`, que es solo configuración. Aquí se fija `n_threads`;
  - «para» corta en menos de 0,3 s.
- **Comportamiento:** el eco con altavoces (R-7), que el pitido se oye, la autoactivación, suspender y volver (R-30) y el indicador de micrófono (R-34).
- **La aprobación por voz real** se prueba después de U08, porque hasta entonces está desactivada.
- **Se descarta:** Meet (F5), los avisos hablados (F5-U03) y el estado del Whisper remoto en `Providers` (F4).

#### F3-U08 · Pausa con la pantalla bloqueada (D-6) — S/M · riesgo medio
- **Fusión con `main` y conexión con U07b (2026-11-14).** Conflictos en `voice/mod.rs` y `tests/voice_approval.rs`, resueltos como la unión de ambos lados (no se pierde ninguna prueba: 253 aserciones). `lock::feed` hace de puente entre el `mpsc` de `watch` y el `watch::Receiver` del controlador, y `lock::run_branch` lo lanza en su propia tarea (con un `error!` si hay pánico). Solo se lanza si la voz arranca. `PausedLocked` → `VoiceState::PausedLocked`, sin `Tick`. Una defensa idempotente en `open_mic`. Revisión de lo nuevo: R y SF aprueban, sin ALTO.
  - **Se acepta (R MEDIO):** al arrancar, el bloqueo es `Unknown` y el micrófono se abre antes del primer `GetActive` (milisegundos, como mucho 5 s); sin `org.gnome.ScreenSaver`, se queda en `Unknown` con el micrófono abierto. Es la regla del plan: con `Unknown`, órdenes sí y aprobaciones no (falla cerrado en lo crítico). Se revisa en la G3 del PC.
  - **BAJO anotados:** el `OpenMic` redundante va en `debug!`; si el servicio se reinicia sin cortar la señal, el estado podría quedar viejo (ya es un `shortcut:` de `watch`); la tarea de `feed` no se aborta al cerrar (el proceso sale).
- **Lo que deja la G2 de U08, ronda 1 (2026-11-14).** R, SF y SEC aprueban, sin CRÍTICO ni ALTO. PT espera a G1.
  - **Se arregla:**
    - **Locked → Unknown no reabre el micrófono** (MEDIO de R, SF y SEC). «No sé» no es «desbloqueada»: si el `watch` muere con la pantalla bloqueada (p. ej. gnome-shell se reinicia), sigue `PausedLocked` con el micrófono cerrado. Solo `Unlocked` reabre. Desde `Unlocked` o `Idle`, `Unknown` sigue como hasta ahora: órdenes sí, aprobaciones no.
    - **Plazo en todo el arranque de `watch`** (R MEDIO): `build()` y `receive_active_changed()` también, no solo `GetActive`.
    - **`shortcut:` en `watch`** (SF MEDIO, SEC BAJO): sin reintento (queda Unknown hasta reiniciar) y `GetActive` solo al arrancar (una señal perdida dejaría un estado viejo). Se mejora si se ve en el uso real.
    - **Prueba nueva** (R MEDIO): `Phrase("sí")` rezagada en `Thinking` o `Speaking` con `Locked` → ningún `Answer`.
    - **Prueba nueva** (SEC BAJO): una `ActiveChanged(false)` de un emisor que no es el dueño del nombre se ignora.
    - **Esperado fijo por caso** en `con_la_pantalla_sin_desbloquear_la_voz_no_lee_la_pregunta` (SF BAJO), no derivado de `h.phase()`.
    - **Comprobar** que `cancel_con_la_pantalla_bloqueada_cancela_y_acaba_en_pausa` afirma `CancelTurnSlot` y `PausedLocked` (SF/SEC).
  - **Se acepta y se justifica:**
    - **El turno en curso dice su respuesta con la pantalla bloqueada** (SEC MEDIO). Es lo que pide el plan («bloquea la pantalla» contesta). El detalle de una aprobación nunca se lee: solo el aviso genérico `NO_VOICE_APPROVALS`.
    - **Con la pantalla bloqueada «para» por voz no funciona** (R BAJO): el micrófono está cerrado (D-6). «Detener» por D-Bus sí.
    - **`Deaf`/`Recovered` ignorados en la pausa** (SF BAJO): el hilo de audio vuelve a avisar al reabrir. Se comprueba en U07b.
  - **Para la fusión:** el diff contra `main` se mira con `git diff main...f3-u08` (`main` avanzó con documentación de la fase 4; no revertir `docs/arquitectura.md`).
- **Objetivo:**
- **`crates/dayana/src/voice/lock.rs`:**
  - un proxy zbus de `org.gnome.ScreenSaver`, por la conexión de sesión que ya existe;
  - `GetActive()` al arrancar y la señal `ActiveChanged(b)` → los eventos `Lock(Locked | Unlocked)`;
  - sin el servicio, con un error o con la señal cortada → `Lock(Unknown)`, con un solo `error!`.
- **`voice_loop`, estado `PausedLocked`:**
  - **Al bloquearse:**
    - `SetMode(Stop)`: sin `pw-record` ni hilo de audio;
    - termina la conversación de voz y suelta los ayudantes cuando acaba el turno en curso, **sin cancelarlo**. Si el turno era «bloquea la pantalla», termina y dice su respuesta.
  - **Al desbloquearse:** vuelve a lanzar la captura y pasa al reposo.
  - **Con `Unknown`:** la voz sigue atendiendo órdenes, pero no aprobaciones (U06c).
- Una aprobación pendiente con la pantalla bloqueada solo se contesta con un clic, o caduca.
- **Requisitos:** D-6, CC-07.3, RF-05.4 y ADR-25.
- **Archivos:** `crates/dayana/src/voice/{lock.rs, voice_loop.rs, mod.rs}`, `crates/dayana/tests/voice_loop.rs` y `crates/dayana/tests/voice_approval.rs`.
- **Depende de:** U07b.
- **Dependencias nuevas:** ninguna.
- **Pruebas primero** (con un `org.gnome.ScreenSaver` falso servido en el par de sockets de zbus):
- `GetActive() = true` al arrancar → `PausedLocked`;
- `ActiveChanged(false)` → reposo;
- `ActiveChanged(true)` en `Thinking` → el turno sigue, se dice su respuesta y después pasa a `PausedLocked`;
- sin el servicio → `Unknown`, un solo `error!`; las órdenes por voz siguen y no hay ningún `Answer`;
- con la señal cortada → `Unknown`;
- en `PausedLocked` no llegan `Wake` ni frases;
- con `Muted` y `PausedLocked` a la vez, quitar uno no vuelve a abrir el micrófono.
- **Aceptación:** `cargo test -p dayana voice::lock`, `--test voice_loop` y `--test voice_approval`.
- **G2:** R, SEC (falla cerrado y D-Bus), SF y PT.
- **G3:**
- **VPS:** sin `org.gnome.ScreenSaver` → un `error!`; las órdenes funcionan y las aprobaciones por voz no.
- **PC (sesión 2):**
  - bloquear y hablar → no hace nada; desbloquear → vuelve a escuchar;
  - gnome-shell 48 emite `ActiveChanged` (C22);
  - «bloquea la pantalla» por voz termina y lo dice;
  - **la aprobación por voz real:** «borra ~/prueba-dayana.txt» → «sí» → a la papelera, con `approved_by = voice`.
- **Se descarta:** `LockedHint` de logind (ADR-25).

---

## 2. Tabla resumen

| ID | Objetivo corto | RF / ADR | Depende | Tamaño | Riesgo |
|---|---|---|---|---|---|
| U00 | `unsafe_code` y `CLOEXEC` en `spawn_own` | ADR-22, R-35 | F2 | S | alto |
| U01a | Ayudante `dayana-stt` y protocolo | RF-02.1, CC-01.3, ADR-21, R-6 | U00 | M | alto |
| U01d | Whisper local en el demonio, `[voice]` y respaldo | RF-02.1, 02.1a, CC-10.1, ADR-23 | U01a | M | alto |
| U02 | Captura e hilo de audio | RF-03.1, ADR-03, R-30 | U00 | M | medio |
| U03 | Silero VAD y segmentador | CC-01.2, RF-02.1c, ADR-26 | U02 | M | medio |
| U05 | Piper, `pw-play` por frase y pitido | RF-02.3, RF-08.1, CC-10.3 | U01d | M | medio |
| U06a | Filtros, «¿estás ahí?», `parse_answer` y `system_voice.md` | RF-03.2, RF-05.4, D-7, R-9 | U00 | S | alto |
| U06b | `voice_loop`: la conversación | RF-03.2, 03.3, 03.5, 08.1, 08.2 | U06a | M | medio |
| U06c | `voice_loop`: aprobar por voz | RF-05.4, D-4, ADR-25 | U06b | M | alto |
| U01b | Groq y OpenRouter | RF-02.1, CC-10.1, CC-10.4, R-26 | U01d, U05 | M | medio |
| U01c | NVIDIA por gRPC | RF-02.1, R-28 | U01b | M | alto |
| U07a | Núcleo con dos canales, `SetMuted` y `Transcript` | RF-03.4, RF-08.2, CC-10.2 | U06a | M | alto |
| U04 | Detector de «Dayana» | RF-03.2, CC-01.6, ADR-15 | P-20, U03 | S/M | alto |
| U07b | Controlador, arranque y RAM en el PC | RF-02, RF-03, RF-05.4, CC-01 | todas las anteriores | M | alto |
| U08 | Pausa con la pantalla bloqueada | D-6, CC-07.3, RF-05.4 | U07b | S/M | medio |

---

## 3. Paralelismo

**Por defecto, en serie:** una unidad Rust a la vez en el árbol principal (plan-general §7).

**Opcional:** la VPS tiene 4 vCPU, así que una segunda pista en un `git worktree` (`.worktrees/<id>`) compensa:
- **Pista B, la lógica pura:** U06a → U06b → U06c, en paralelo con U01a → U05.
- Solo comparten `crates/dayana/src/voice/mod.rs`, donde se declaran los módulos: es un conflicto de una línea al fusionar.
- U06a solo depende de U00.
- **U07a ∥ U01b y U01c:** tocan archivos distintos (`daemon.rs`, `dbus.rs`, `turn.rs` y `approval.rs` frente a `voice/stt/`). Solo U01b y U01c tocan `Cargo.toml`.
- Tras fusionar cada una, se repite la G1 en `main`.

**Siempre en serie:**
- U01a → U01d (el protocolo);
- U02 → U03 (`capture.rs` y `segment.rs`);
- U01b → U01c (`stt/mod.rs`, `Cargo.toml` y `tests/voice_stt.rs`);
- U04 → U07b → U08.

**Siempre en paralelo:**
- los revisores de la G2, en el mismo mensaje;
- el `doc-updater` de una unidad con el `tdd-guide` de la siguiente;
- las tareas del usuario: P-20 y las 3 frases, P-18, las descargas y las sesiones en el PC.

---

## 4. Cierre de la fase 3

1. **G1 en `main`:**
 - `cargo test -p dayana-voice --features bench` y `cargo deny check`;
 - las comprobaciones de `cargo tree` de §0.4.
2. **G2 de toda la fase** (`<primer commit de F3>..HEAD`):
 - revisores: R, SEC, SF, PT y TD;
 - CRÍTICO y ALTO bloquean; como mucho, 3 rondas.
3. **`refactor-cleaner`:**
 - duplicados de la voz: las guardas de los hijos y la validación de nombres de archivo;
 - que ningún archivo nuevo pase de ~600 líneas;
 - si `daemon.rs`, `dbus.rs` o `turn.rs` crecieron más de 150 líneas, valorar partirlos.
4. **`/ponytail-debt`:** los `shortcut:` cuyo disparador era una unidad de F3 tienen que estar cerrados. Solo pueden quedar abiertos los de F4 o posteriores, como el pitido en F4-U02.
5. **`agent-evaluator`**, con una rúbrica de 1 a 5:
 - corrección;
 - RF de F3;
 - seguridad de la voz frente a RF-05: ningún `sudo` por voz y ningún remoto decide una aprobación;
 - privacidad (RF-02.1c);
 - RAM (CC-01);
 - pruebas;
 - código: tamaño y atajos con disparador;
 - proceso.
6. **Criterios de plan-general §8.2 para la fase 3:**
 - `measure-ram.sh dayana-dev.scope 100` sale con código 0 tras 5 min en reposo, con `pw-record` en el cgroup;
 - una conversación queda por debajo de ~0,75 GB;
 - 10 conversaciones → 60 s después, reposo ± 5 MB;
 - R-6 y R-1 anotados;
 - «para» corta al instante;
 - ningún `sudo` se aprueba por voz.
7. **Prueba real de punta a punta en el PC:**
 - «Dayana, ¿qué hora es?»;
 - «Dayana, borra ~/prueba-dayana.txt» → «sí» → a la papelera;
 - «Dayana, para» a mitad de una respuesta;
 - «Dayana, instala glab» → ventana de `sudo`, y la voz dice «Te abrí una ventana para revisarlo».
8. **Documentos:**
 - `docs/construccion/F3-cierre.md` y el README;
 - `REQUERIMIENTOS.md`: versión, historial y RF-02.1 si se usó CC-10.4;
 - el tablero;
 - plan-general §4 apuntando a este archivo;
 - el valor por defecto de F3.4 d en `arquitectura.md`.
9. **`push`**, solo con la aprobación del usuario.

### 4.2 G3 de voz en el PC del usuario (2026-11-15, primera sesión)

Hecha por la sesión de F4/F5 en el PC, con el demonio *release* de `faabe7f` y `DAYANA_DEBUG=1`.
- **Funciona:**
  - el arranque registra «detector de "Dayana" con 4 referencias y umbral 0.7»;
  - Piper dice la respuesta de `--send "hola"`, y la isla pasa por Pensando → Hablando → Dayana;
  - **15,5 MB de RSS en reposo**;
  - un aviso hablado en reposo (cargador desenchufado, F5-U03b).
- **Bloqueado por el hardware, no por el código:**
  - **Micrófono interno** (ALC3246, `analog-input-internal-mic`; el Capture de ALSA va ligado al volumen de GNOME). Al 100 % (+30 dB) hay un zumbido de unos 290 Hz: rms 0,45 en silencio y una relación voz/ruido de unos 1,3 dB. Con el Capture al 40 % el suelo baja, pero la voz no sube. «Dayana» sí se detecta (dos veces), pero nunca llega «fin de frase»: el VAD ve voz continua y la frase se descarta.
  - **Audífonos de 3,5 mm** (`analog-input-headset-mic`, Boost +10 dB): una relación voz/ruido de unos 7,9 dB, buena. Pero las referencias de U04c, grabadas con el micro interno, no detectan.
- **Consecuencias:**
  - P-20 se recalibra con los audífonos (mejora M9);
  - el descarte silencioso y el ruido de onnxruntime van a M8.
- **Diagnóstico posterior (sesión F3, el mismo día).** No era el micrófono, sino la entrada y la ganancia.
  - **La entrada se quedaba en la de audífonos.** El puerto activo era `analog-input-headset-mic`, con +30 dB de refuerzo y sin nada enchufado. Los puertos dan «available: unknown», así que PipeWire no vuelve solo al micrófono interno.
  - **La ganancia del micrófono interno era excesiva.** Capture +30 dB más `Internal Mic Boost`, que PipeWire sube a +20 dB por encima de un ~45 % de volumen. Meet funciona porque el AGC de WebRTC del navegador baja el volumen del sistema.
  - **Solución:** el procesado WebRTC de PipeWire (`module-echo-cancel` con `aec/libspa-aec-webrtc`: ruido, graves, AGC, transitorios y VAD, en `monitor.mode`). Está en `~/.config/pipewire/pipewire.conf.d/60-dayana-microfono-limpio.conf` y crea la fuente `dayana_microfono_limpio`.
  - **Medido con la voz del usuario, volumen al 41 %:** en crudo, suelo −22,5 dB y voz/ruido 3,8 dB; en limpio, suelo −48 dB, voz/ruido 24,3 dB y 0 % de recorte.
  - **Para la prueba de hoy,** la entrada por defecto es la limpia (con aprobación).
  - **Para que sea definitivo:** M10 (Dayana graba de `dayana_microfono_limpio` por su nombre) y F6 (el instalador pone el archivo de PipeWire). Las referencias se recalibran por la entrada limpia (M9; guía `docs/guias/grabar-microfono-limpio-P20.md`).
- **P-20 recalibrado por el micrófono limpio (M9, el mismo día; el usuario decidió saltarse las «parecidas» y ajustar en el uso).**
  - **Grabaciones del usuario** (en su PC, `~/dayana-grabaciones-limpias/`, fuera del repositorio): 8 referencias, de las que valen 5 (`dayana_1` a `dayana_5`, de 0,55 a 0,95 s y 40-45 dB sobre el ruido; las otras 3 traían clics o más palabras), y 10 positivos (43-47 dB, sin recorte).
  - **Ambiente:** 10 min con música, grabado por la entrada limpia y borrado tras el banco.

  | Umbral | Detección | Falsas en 10 min |
  |---|---|---|
  | 0,55 | 100 % | 10 |
  | 0,57 | 100 % | 5 |
  | 0,58 | 90 % | 1 |
  | **0,60** | **90 %** | **0** |
  | 0,63 | 70 % | — |

  - Peor positivo: 0,574. Máximo del ambiente: 0,588. Las clases se solapan, así que el margen es estrecho.
  - **Instalado con aprobación:** `models/wake/` con `dayana_1` a `dayana_5`, con las anteriores en `models/wake-anterior/`, y `[voice] wake_threshold = 0.6` en `config.toml`. El valor por defecto del código sigue en 0,70; el instalador escribe 0,6, el calibrado (D-73, F6-U03).
  - **Pendiente:** confirmar en el uso real (≤ 1 falsa por hora y que te oye).
  - **Para mejorar el margen** (si hace falta): más referencias, sin clics, y que el recorte de referencias no se rompa con un clic suelto (el `shortcut:` de `voiced_windows`).
- **Para F6:** con `umask 002`, `target/release` y los binarios salen en 775, y `check_pieces` rechaza `dayana-stt` («no es seguro»). El instalador tiene que dejar los binarios y su carpeta en 755.
- **Ajuste del sistema durante la prueba**, con aprobación: `amixer -c 0 sset Capture 40%`. El usuario lo volvió después a su 100 % original.

### 4.1 Lo que deja la G2 de toda la fase, ronda 1 (2026-11-15)

**Revisión:** R, SEC, SF, PT y TD sobre `385e513..main`. R y SEC dan NO APTO por **1 ALTO**, el mismo que encuentra SF. PT y TD aprueban.

**ALTO (R, SF, SEC):**
- **Qué falla:** `tts.rs::play_all` envía `SpeakEvent::Done` aunque Piper o `pw-play` fallen a mitad de la tanda. `voice_loop` da entonces la pregunta de aprobación por oída (`asked`), y un «sí» ambiente aprueba algo que no sonó entero (RF-05.4, ADR-25).
- **Por qué no se vio antes:** U05 aceptó que `Done` no dijera cuántas frases sonaron, sin contar con que U06c y U07b lo usan como prueba de que la pregunta se oyó.
- **Arreglo:** `Done` solo si sonó todo; si no, un evento de fallo que vuelve a reposo sin fijar `asked`.

**MEDIO que se arreglan en la ronda 1:**
- SF M1 y R M2: un `speak()` que falla deja la voz 60 s en `Speaking`. Se arregla con el mismo evento de fallo.
- R M3: `check_pieces` no comprueba `<voz>.onnx.json`.
- PT M2: `LazyVad` no tiene pruebas.

**MEDIO justificados (no se arreglan en F3):**
- **SF M2, un pánico de la voz tumba también el texto.** La rama de voz se encuesta dentro del `select!`, sin `spawn`. Para lanzarla con `tokio::spawn`, `Controller` tendría que ser `Send + 'static`, y además choca con la secuencia de re-exec de F4 (`wait_stopped`). Hoy el pánico queda en el registro (`set_hook`) y systemd reinicia el demonio. Se revisa en F6, con `Restart=` y `KillMode=control-group`.
- **SF M3, el fallo al cargar Silero queda memorizado hasta reiniciar.** La isla sí publica `Deaf` tras el primer intento, así que no es un fallo silencioso. Validar el sha256 en `check_pieces` queda para F6, donde el instalador ya lo comprueba.
- **PT M1, la cadena real detector → Silero → segmentador nunca corre junta en una prueba.** PT M3: el plazo de 8 s solo se prueba en el bucle con reloj falso. R M4: la RAM tras una conversación real, con Silero cargado, se estima en 50-55 MB. Los tres son criterios de la G3 en el PC (§4, puntos 6 y 7).
- **TD M2, tramas como `&[f32; 512]`.** TD M3: `Reply` como enum en `stt_wire`. TD M4: `Controller::new`, que empareja `speaker` y `speak_events`. Los tres son deuda de diseño sin fallo actual. Hoy `Controller` solo se construye en `main.rs`. Quedan para la limpieza de F6 o para cuando se añada un segundo constructor.
- **TD M5, el *newtype* `WakeThreshold`:** ya aplazado en U04b.
- **SEC M1, sin pitido no hay señal sonora de una falsa activación (R-57).** Es una decisión del usuario en F4 (CC-10.3). La G3 en el PC mide las falsas activaciones por hora (P-20: ≤ 1 por hora).

**Para F4 (la otra sesión):**
- TD M1: `VoiceLoop::phase()` devuelve `Idle` aunque `deaf` esté activo.
- TD (BAJO): `VoiceLink::set_state` es `pub`.
- R B5: el pitido quedó muerto en `wav.rs`. Lo borra el cierre de F4, como se acordó con la otra sesión.

---

## 5. Riesgos del plan y dónde mirar con más cuidado

| Riesgo | Unidad | Mitigación |
|---|---|---|
| ADR-22 puede no cumplirse sin `unsafe` (C1) | U00 | Se confirma antes del encargo; si falla, va al `architect` con dos salidas |
| P-20 llega tarde (R-23) | U04, U07b | U07a va antes de U04. Si se llega sin P-20, la fase pasa a ⏸ |
| rustpotter no cumple, y el plan B exige entrenar openWakeWord | U04 | Se escala al usuario; U04 se parte |
| Los avisos de candle, `zip` y `paste` entran en producción (R-32) | U04 | SEC y `deny.toml`, o el plan B |
| La RAM en reposo con ONNX Runtime (CC-01) | U03, U07b | Se mide en la VPS en U03, con la alarma de 50 MB |
| R-6 en la VPS no representa al i5 | U01a, U07b | El dato definitivo, en el PC. Pasar a `base` es solo configuración |
| El pico de una conversación (R-24) | U01a, U05, U07b | Se mide cada pieza antes de integrar |
| La voz leería el texto del modelo (un `detail` sin parte del demonio) | U07a | La parte del demonio aparte, con prueba |
| Un remoto decide una aprobación | U06c, U07b | `local_only` en dos capas, cada una con prueba |
| Por defecto el audio sale a Groq (RF-02.1c) | U07b | Prueba de privacidad. Lo decidió el usuario (CC-10.1) |
| Los límites gratuitos de Groq | U01b, U01d | Respaldo local, con ~1 s de arranque en frío más la transcripción |
| El modelo de chat de audio responde en vez de transcribir (CC-10.4) | U01b | Instrucción fija, temperatura 0 y una prueba real con una pregunta |
| Los números de campo de Riva (R-28) | U01c | Citados del `.proto`; un texto vacío es un error |
| El binario de Piper en trixie (R-8) | U05 | C13 antes del encargo; plan B en una unidad nueva |
| La versión de ONNX Runtime (R-27) | U03 | C10 y C11; un error claro al cargar |
| El pitido entra por el micrófono | U06b, U07b | Dura 150 ms, menos que el mínimo de 0,4 s; se mide en la G3 |
| El eco con altavoces (R-7) | U07b | `echo-cancel` de PipeWire o auriculares |
| El código tiene que llegar al PC | U02, U05, U07b, U08 | Un `push` intermedio o una copia, en dos sesiones (§6) |
| Las aprobaciones por voz están desactivadas hasta U08, y siempre en la VPS | U07b, U08 | Falla cerrado por diseño; la G3 real va después de U08 |
| `turn.rs`, `dbus.rs` y `daemon.rs` crecen | U07a | Cambios mínimos y pruebas en archivos nuevos |
| Una espera síncrona en el controlador frena D-Bus (`current_thread`) | U07b | Todo va en futuros del `select!`, y R lo revisa |
| La compilación de whisper.cpp es lenta | U01a | `cargo test -p` durante la unidad; la G1 completa antes del commit |

**Las que conviene mirar con más cuidado:**
- **U00:** descriptores y `unsafe`;
- **U06a y U06c:** quién aprueba por voz;
- **U07a:** código existente, permisos de D-Bus y el texto de la aprobación;
- **U07b:** de punta a punta y la RAM.

---

## 6. Lo que tiene que hacer el usuario

**En el G0:**
- Aprobar este plan, con el orden U07a → U04 (§0.1).
- **Aprobar las descargas** a `~/.local/share/dayana/`, en la VPS y en el PC. Son unos 350 MB (F3.10, punto 3):
- el modelo de Whisper `small-q5_1`;
- Silero;
- ONNX Runtime;
- Piper;
- la voz de P-18;
- el modelo del detector.
- **Aprobar** `cmake`, `clang` y `libclang-dev`, en la VPS ahora y en el PC antes de la sesión 1. El orquestador da la lista exacta.

**Lo antes posible:**
- **P-20:** repetir las grabaciones (F3.10, punto 1). Bloquea U04. En la misma sesión, **3 frases de unos 5 s** en español (16 kHz, mono) para las pruebas.
- **P-18:** elegir la voz, antes de cerrar U05.

**Solo si R-26 se confirma (U01b):**
- Aprobar el modelo de chat de audio de OpenRouter que proponga el orquestador, con su precio.
- Opcional: aceptar el coste de una prueba real.

**En el PC:**
- **Cómo llega el código:** decidir entre un `push` intermedio, que necesita tu aprobación, o una copia por Tailscale.
- **Sesión 1, opcional y recomendada, tras U05 (~20 min):**
- `pw-record` durante 5 s y el indicador de micrófono;
- escuchar la voz y el pitido;
- R-6 con `dayana-stt` en el i5, que decide pronto entre `small` y `base`.

Puede ir junto con la sesión de escritorio que sigue pendiente de F2 (`docs/guias/sesion-escritorio-F2.md`). F2-cierre recomendaba hacer esa sesión antes de empezar con la voz.
- **Sesión 2, tras U08:**
- la RAM y la latencia;
- 10 conversaciones;
- el eco con altavoces;
- «para»;
- bloquear la pantalla;
- la aprobación por voz;
- la prueba de punta a punta del cierre.

**Al cerrar la fase:** aprobar el `push`.

---

## 7. Notas del planner (lo que no comprobó)

- No ejecuté nada: los datos C1 a C23 están sin comprobar. **C1 puede bloquear U00 tal como está escrito en ADR-22.**
- Dos cambios son míos y no del `architect`:
- el byte de «listo» del protocolo (F3.2);
- la parte del demonio separada en `ApprovalView`. Esta corrige F3.5, regla 3, después de leer `approval.rs:414-425`.
- `providers/test_server.rs` es `#[cfg(test)] pub(crate)`: las pruebas HTTP de U01b y U01c van dentro del módulo, no en `tests/`.
- `ReloadConfig` no existe en el código (F4-U08). Lo que dice F3.4 d sobre aplicarlo en la conversación siguiente queda para F4.
- Los tamaños S y M son estimaciones a ojo. No medí los archivos que se tocan. Según F2-cierre, `turn.rs` tiene 1 473 líneas.
- La alarma de 50 MB para ONNX Runtime más Silero es mía: deja sitio para el detector y para `pw-record` dentro de los 100 MB.
- Las 3 frases de prueba son una petición nueva al usuario. Sin ellas, R-6 y el VAD se prueban con una frase de piper remuestreada (plan B de C5).
