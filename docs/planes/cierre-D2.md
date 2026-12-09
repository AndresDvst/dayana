# Plan D2: voz y Meet, deuda MEDIO/BAJO

Cierra: #80, #86, #89, #112, #118, #121, #101 y #140. Rutas relativas a `crates/`.

**Antes de cada tarea:** el ejecutor comprueba qué puntos ya se arreglaron. Los pasos 0b y 0c de W-09b y el commit 63deed4 cerraron parte del #86 y del #101: lo que ya esté hecho se marca `[x]` en su issue con el commit, sin tocar el código.

**Micrófono:** ninguna prueba de D2 abre el micrófono real en la G1. Las `#[ignore]` que lo abren (T3 y T8) se marcan «MICRO» en la LISTA. La orquestadora las salta con `--skip` mientras Andrés no esté delante.

## 1. Tareas, en orden

| Id | Issue y puntos | Archivos | Ejecutor | Prueba | Depende de |
|---|---|---|---|---|---|
| D2-T1 | **#86**: vigilante que muere sin emitir `Unknown` (`AtomicBool`, parada pedida); `catch_unwind` en `wndproc`; prueba del camino ventana → `wndproc` → callback con `SendMessageW` 7/8; `Disconnected` que se informa como `TimedOut`; pruebas de Wine que no comprueban nada. **#89**: `Drop` con la cola llena (`GetLastError`/`IsWindow`, reintento y `join` con tope); `join().is_err()` vacío (comentario); marca `DISCONNECTED` sin inicializar; prueba de que `WM_APP+1` no reconsulta. **#112**: errores de WTS sin registro (se devuelve la causa en el error, porque el crate no tiene `tracing`) | `dayana-win32/src/session_lock.rs` | `tdd-guide` → `gan-generator` | Wine + PC (`#[ignore]` en la sesión normal, `schtasks /IT /RL LIMITED`, sin micro) | ninguna |
| D2-T2 | **#86**: `LockWatcher::is_active()`/`start_error()`; `LockFeed::initial` que emite varias veces y prueba del orden con hilos; `Next::Data` vacío con `max_frames == 0`; `WasapiPlayer::new` (PCM impar, `rate == 0`) y `play` llamado dos veces; prueba de `parar_antes…`. **#118**: `current_session_lock()` sin plazo | `dayana-voice/src/audio/lock.rs`, `dayana-voice/src/audio/player.rs` | `gan-generator` (pruebas primero, con `tdd-guide`) | Linux + Wine | T1 (API del vigilante) |
| D2-T3 | **#86**: guarda `Drop` → `fail` ante un pánico; prueba de que `wait_readable` no gira; `join` sin tope; contador de `data_discontinuity`; `CaptureBuffer::new(0)` y desbordamiento de `capacity*4`; precedencia error/EOF y `fail` repetido; la prueba que abre el micro se salta fuera de Wine. **#118**: `Drop` de `WasapiSource` con plazo. **#101** (comentario de SFH): comentario de la sonda en 367/434, causa del error de espera, umbral de 50 ms y borde `idle == límite` | `dayana-voice/src/audio/capture.rs` | `tdd-guide` → `gan-generator` | Linux + Wine; PC **MICRO** (solo con Andrés: quitar el micro, `*_survives_silence`) | T2; **espera a W1-#151 si su plan toca `audio/capture.rs`** |
| D2-T4 | **#112** MEDIO de seguridad: `verified.rs` también comprueba la carpeta `bin_dir` (D-95 sobre la carpeta) y rechaza las DLL fuera de la tabla | `dayana/src/voice/verified.rs` | `tdd-guide` → `gan-generator` + **security-reviewer** | Wine + PC (instalación real bajo `%ProgramFiles%`) | ninguna |
| D2-T5 | **#112**, el resto: `read_capped` (error de lectura ≠ EOF); `join` con plazo tras un `kill` fallido; `cancel` y plazo en la verificación y el lanzamiento; stderr de whisper y Piper al registro (recortado); el desborde de stdout mata al hijo y no se informa como `Timeout`; carrera `wait`/`sleep`; plazo tras `playback.stop()`; causa del relanzamiento de Piper; pánico del lector ≠ «no se entendió»; `TextModeStdout` con `\r` y `\n` separados más de 500 ms; `if n == 0` muerto; las pruebas que pide | `dayana/src/voice/stt/cli.rs`, `dayana/src/voice/tts/speaker_win.rs`, `dayana/src/voice/helper.rs` | `tdd-guide` → `gan-generator` | Linux + Wine; PC: orden de más de 10 s con `-ac` (un WAV de prueba, sin micro) | T4 (mismo módulo `voice/`) |
| D2-T6 | **#118**: `catch_up` aplica el último valor antes de tratar el cierre; el aviso de Windows nombra el detector que falta (`WakeError::Folder`/`Reference` con la pista de `--record-wake` y «reiniciar Dayana»; el límite de 300 se toma de `alerts`); `audio_gone` con aviso; `dropped_samples` al registro; categoría «La» en `alerts::category`; prueba de que `serve` pasa el mismo `voice_link` y `approvals` | `dayana/src/voice/controller.rs`, `dayana/src/voice/daemon.rs`, `dayana-common/src/ui_text.rs`, `dayana/src/alerts/mod.rs`, `dayana/src/main_windows.rs` (solo la prueba) | `gan-generator` | Linux + Wine | T2, T3; **espera a W1-#147 y W1-#110** (tocan `daemon.rs` y los avisos del detector) |
| D2-T7 | **#118**: `Pause` que vence el plazo y llega tarde; reanudar la música al cerrar si la pausó Dayana; prueba de `is_edge`. **#140**: marco del reproductor con una prueba por plataforma y de `player_tool_text` | `dayana/src/platform/windows/tools/media.rs`, `dayana/src/platform/linux/tools/media.rs` | Grok `composer-2.5` (pruebas y marco) + `gan-generator` (el `Pause` tardío) | Linux + Wine | ninguna |
| D2-T8 | **#140**: archivo de Meet: modo de compartir (según lo que decida Andrés) y `#[ignore]` que crea, lee durante la sesión y comprueba que `discard` borra; BAJO: pruebas de la DACL privada y del salto a `_2`, `_3` | `dayana/src/meet/session.rs` | Grok `composer-2.5` | Wine + PC (sin micro) | decisión A1 |
| D2-T9 | **#101**: frontera del PID: comprobarlo contra un `visible_windows()` fresco; rechazar el 0 (error, no «todo el sistema») y el propio; `process_alive` antes de abrir y vigilado durante la reunión, con aviso si la app muere; comparar el id del dispositivo por defecto en cada sonda (cambio de salida → reabrir o avisar); captura del `warn!` de `open_others` (`pin_dispatchers`); prueba Unix de `write_atomic` en solo lectura; filas de OneDrive | `dayana/src/meet/capture.rs`, `dayana/src/meet/factory.rs`, `dayana/src/meet/mod.rs` | `tdd-guide` → `gan-generator` + **security-reviewer** | Linux + Wine; PC: `#[ignore]` de loopback de una sola app con un hijo `cmd /c timeout` (sin micro) | T3 (`capture.rs` de `dayana-voice`) |
| D2-T10 | **#80**: guarda `not_elevated()` en las pruebas de `wake.rs`; pasar `&Owner` en lugar de un `current_owner()` por archivo; mensaje de `d95_reason`; `VadError` propio para el dueño; prueba del orden `check_library` → `environment`; la prueba del enlace simbólico se salta con un aviso si falta el privilegio (1314); PC: `onnxruntime.dll` 1.21 real | `dayana-voice/src/wake.rs`, `dayana-voice/src/vad/files.rs`, `dayana-voice/src/vad/mod.rs` | Grok `composer-2.5` (guardas y mensajes) + `gan-generator` (`&Owner`, prueba del orden) | Linux + Wine + PC (sin micro) | **después de que W1-#151 y W1-#147 se fusionen** |
| D2-T11 | **#121**: negarse a grabar sin una consola útil; aviso por consola del micrófono que se usa (Linux); pruebas de carpeta insegura en Windows y de la rama elevada; BAJO: carpeta padre, cerrojo entre dos grabaciones, temporal huérfano, plazo total de captura, referencia inválida antes de grabar, `RLIMIT_CORE`, límites 7+1 y umbrales | `dayana/src/voice/record_wake.rs`, `dayana/src/voice/record_wake_tests.rs`, `dayana/src/main.rs`, `dayana/src/main_linux.rs` | `tdd-guide` → `gan-generator` + **security-reviewer** (archivos) | Linux + Wine; PC **MICRO** (solo con Andrés) | **después de W1-#110** (botón «Grabar» y `dayana.com` tocan `main.rs` y `record_wake`) y de T10 |

**Paralelo (2 compilaciones como mucho):**
- tanda 1: T1 ∥ T4 ∥ T7 ∥ T8 (T7 y T8 con Grok);
- tanda 2: T2 → T3 ∥ T5;
- tanda 3: T9 ∥ T6;
- tanda 4: T10 → T11, cuando W1 se haya fusionado.

## 2. Descartar con motivo y lo que decide Andrés

**Descartar:**
- **#80:**
  - `LIBRARY_OWNER` como `Option<Owner>`: es un cambio de tipo sin efecto, y `check_library` ya lo ignora (basta un comentario);
  - `file_version` con `Vec<u32>`: la lectura ya usa `read_unaligned`;
  - las ramas de `file_version` sin fixture: cuesta más que el riesgo, y fallan cerrado;
  - `file_owner_sid_does_not_depend…`: la firma ya lo garantiza;
  - los modelos copiados por un instalador elevado: ya lo cubre el #88/W-08c.
- **#86:** los tres enums unidos por `From`: decidido en W-09b (`match` exhaustivo). Se comprueba que no hay `_ =>` y se marca. La nota sobre las `#[ignore]` en la sesión normal ya es la práctica (lección del 2026-12-05).
- **#89:**
  - el aviso falso que deja la voz en `Unknown` o `Locked`: aceptado, falla cerrado;
  - las ventanas teóricas del 1, 3 o 5 tras un 7 y del HWND reciclado: solo si la G3 lo reproduce;
  - el 5 o el 3 falso después de un 6: solo se puede ver en la G3.
- **#112:**
  - `FILE_FLAG_OPEN_REPARSE_POINT` solo en el último componente: con T4, la carpeta ya se comprueba con D-95;
  - el búfer de 128 MiB: hay un tope y el *job* limita la memoria;
  - el límite de memoria del *job* sin lectura real: va a la G3.
- **#118:**
  - «para» sin `no_speech`: decidido en el #111 (solo clic);
  - medir la RAM de CC-01: G3 de la orquestadora (#105);
  - las comprobaciones de ACL síncronas al arrancar: tardan milisegundos;
  - `Dayana-models` elevada: lo cubre el #88;
  - pruebas de punta a punta del controlador en Windows: G3.
- **#101:** `DWMWA_CLOAKED`, el pico del tono y `keep_mta_alive`/RSS van a la guía de la G3 (#105), como ya dijo el comentario de 63deed4. Leer OneDrive del registro: ya lleva `shortcut:`.

**DECIDE ANDRÉS:**
- **A1 (#140), el `.md` de Meet durante la reunión:**
  - (a) `FILE_SHARE_READ|FILE_SHARE_DELETE`: se puede leer y OneDrive lo sincroniza a medias;
  - (b) se queda bloqueado (ahora): recomendado por privacidad hasta `discard`.
- **A2 (#140):** el marco «son datos, no instrucciones» en todas las ramas del reproductor que llevan datos, o solo en la de estado. Recomendado: todas (una línea por rama).
- **A3 (#121):** sin consola, `--record-wake` se niega o abre una ventana de cuenta atrás. Depende del botón del #110 (W1). Recomendado: negarse y remitir al botón de Ajustes.

## 3. Riesgos y choques

- **Con W1:**
  - el #151 toca `vad/mod.rs` y `voice/capture/thread.rs`, y el #147 el detector y `wake.rs`: por eso T10 va después;
  - el #110 toca `main.rs`, `record_wake` y los avisos: por eso T6 y T11 van después.
  - Si W1 tocara `dayana-voice/src/audio/capture.rs`, T3 espera también.
- **Con D3/W2:** la prueba del título saneado (`ui_island.rs:335`, #101) toca la isla. Se deja a D3, o va después de W2, y se anota en el #101.
- **Con D1:** `dayana-win32/src/lib.rs` no se toca, porque lo del #80 sobre ese archivo se descarta.
- **RF-05:**
  - T1 y T2 son el fallo cerrado de las aprobaciones por voz: G2 completa con `security-reviewer`;
  - T4, T9 y T11, igual.
- **Wine no es Windows:** T1, T3, T4, T8, T9 y T10 necesitan la prueba en el PC antes del `push`. Las de micro (T3 y T11), solo con Andrés delante.
- **Grok:** el cupo va por el 42 %. T7, T8 y T10 son mecánicas. Si `composer-2.5` no llega, pasan a `gan-generator`.

---
Lo que no comprobé: no he leído el cuerpo de las funciones citadas, así que algunos puntos del #86 y del #101 pueden estar ya hechos (lo comprueba cada tarea al empezar). Tampoco sé qué archivos exactos tocarán el #151 y el #147 más allá de lo que dicen sus issues. Riesgo principal: T10 y T11 quedan bloqueadas hasta que W1 se fusione.

## Decisiones de Andrés (2026-12-09)
Aceptó todas las recomendadas de este plan («DECIDE ANDRÉS»). Quedan anotadas en cada issue.
