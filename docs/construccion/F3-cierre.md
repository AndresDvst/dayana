# Bitácora · Cierre de la fase 3

**Fecha:** 2026-11-15 · **Fase:** 3 · **Commits:** `50a7a80`..`470403a` (F3-U00 a la limpieza de cierre; `385e513` es el G0) · **Plan:** `docs/planes/fase-3.md`, §4 «Cierre de la fase 3» (§4.1 la G2). La otra sesión, que lleva F4, intercala sus commits en `main`.

**Estado:** cierre técnico hecho: las 15 unidades, la G2 de toda la fase en una ronda con re-revisión, y la limpieza. **La G3 real sigue pendiente en el PC del usuario** (sección «Pendiente en el PC»). Sin ella, la voz no está verificada con micrófono, ni la RAM tras conversaciones, ni R-6, ni P-20, ni P-18. **El G1 ×3 final en `main` tras la limpieza: ✅ (2 603 ×3).**

## Qué se construyó en la fase 3 y por qué

La fase 3 pone la voz en local: «Dayana» activa el bucle, Whisper transcribe, Piper responde y las aprobaciones se contestan por voz solo cuando la pregunta sonó entera (RF-05.4). Cubre RF-02, RF-03, RF-05.4, RF-05.5, RF-08.1, RF-08.2, CC-01 (RAM), CC-10 y D-6. No hay isla ni ventana (fase 4) ni Meet ni avisos (fase 5) ni instalador (fase 6).

Son las 15 unidades de la tabla de §2 del plan, en 16 bitácoras, porque U04 se partió en U04a (detector propio MFCC + DTW) y U04b (conexión). U07b y U08 se adelantaron a U04, porque no dependían de P-20 y dejaban la pausa y el controlador listos.

| Unidad | Commit | RF / ADR | Qué construye |
|---|---|---|---|
| U00 | `50a7a80` | RF-05, ADR-22, R-35 | `spawn_own` marca `CLOEXEC` en cada descriptor antes de lanzar un hijo (falla cerrado). `unsafe_code` prohibido salvo una excepción documentada. |
| U01a | `351a03b` | RF-02.1, RF-02.1a, CC-01.3, ADR-21, R-6 | Ayudante `dayana-stt` con Whisper local en su propio proceso y protocolo `stt_wire`, con límites de 30 s y 4 096 bytes. |
| U01d | `de0addc` | RF-02.1, RF-02.1a, CC-10.1, ADR-23 | Whisper local en el demonio: `[voice]`, `nice` 10, plazos de 10 s y 20 s, respaldo remoto → local y `local_only` para el sí/no. |
| U02 | `4114339` | RF-03.1, RF-02.1c, ADR-03, ADR-24, R-30 | Captura del micrófono con `pw-record`, hilo de audio con vigilante (3 s, 3 s y 30 s) y falla cerrado. |
| U03 | `e74820c` | CC-01.2, RF-02.1c, RF-02.2, ADR-24, ADR-26, R-25, R-27 | Silero VAD con `ort` por carga dinámica desde `libonnxruntime1.21` (modelo con sha256 propio) y segmentador de frases. |
| U05 | `a685d29` (fusión `88c7094`) | RF-02.3, RF-08.1, CC-01.3, CC-10.3, ADR-04, R-8 | Piper en modo carpeta, `pw-play` por frase con plazo de 60 s, `stop` y `release`, y pitido de 150 ms. Voz provisional `es_MX-claude-high` (P-18 abierta). |
| U06a | `032bb02` | RF-03.2, RF-03.5, RF-05.4, D-4, D-7, ADR-25, R-9 | Textos de la voz: filtros, «¿estás ahí?», «para», `parse_answer` (sí / no, ≤ 3 palabras). `system_voice.md` dentro de R-9. |
| U06b | `743fa44` | RF-03.2, RF-03.3, RF-03.5, RF-08.1, RF-08.2, D-7, CC-10.3 | Bucle de voz como máquina de estados pura (`voice_loop::step`), con número de turno y plazos de 8 s, 35 s, 45 s y 60 s. |
| U06c | `df4380b` | RF-05.4, RF-05.5, D-4, D-6, ADR-25, R-33, CC-10.1 | Aprobar por voz: solo contesta una `normal` cuya pregunta sonó entera, con el bloqueo en `Unlocked` y el «sí / no» siempre en local. `sudo` nunca por voz. |
| U07a | `6650ad2` (fusión `9de7896`) | RF-03.4, RF-08.1, RF-08.2, CC-10.2 | Dos canales en el núcleo: estado combinado (`TurnState` y `VoiceState`), `Transcript`, `SetMuted` y `ApprovalView` con la parte del demonio. |
| U01b | `00bcb64` | RF-02.1, RF-02.1a, CC-10.1, CC-10.4, ADR-23, R-26 | Whisper remoto de Groq y de OpenRouter (`OpenAiTranscriber`, multipart compatible con OpenAI), con respaldo local. La rama de chat de OpenRouter se descarta (C15). |
| U01c | `e88be6d` | RF-02.1, RF-02.1a, ADR-23, R-28, R-29 | Whisper de NVIDIA por gRPC (Riva) con protobuf mínimo escrito a mano y `reqwest` con `http2`, sin `tonic` ni `prost`. Idioma `es-US`, `max_alternatives = 1` (v0.20). |
| U04a | `cbbc4e0` (fusión `dcd45d6`) | RF-03.2, CC-01.6, ADR-15, R-32 | Detector propio «Dayana» con MFCC + DTW (`mfcc.rs`, `DtwDetector`). Sustituye a rustpotter; se retiran `candle`, `zip` y `paste`. Umbral provisional 0,84 hasta P-20. |
| U04b | `d5cb14f` (bitácora de la fusión `b26a9f5`) | RF-03.2, CC-01.2, CC-01.6, ADR-15, R-55 | Conexión al demonio: `[voice] wake_threshold`, `start::detector` con `check_owner` sobre `models/wake` y `VoiceError::Detector`. |
| U07b | `bb9719e` (fusión `54da335`) | RF-02, RF-03, RF-05.4, RF-08.1, CC-01 | Controlador de voz del demonio (`select!` con `voice_loop::step`, «para» siempre activo) y arranque con comprobación de piezas. Falla cerrado si el bloqueo se pierde o el micrófono no se reabre. Tres capas contra el `sudo` por voz. |
| U08 | `3a05817` (fusión `54da335`) | D-6, CC-07.3, RF-05.4, ADR-25 | Pausa con la pantalla bloqueada: `org.gnome.ScreenSaver` por zbus, estado `PausedLocked` con el micrófono cerrado. Solo `Unlocked` lo reabre. |

**Cierre (fuera de las unidades):**
- `87daac9` (fusión `9e7be9a`): arreglo del ALTO de la G2 (sección «La G2»).
- `4caaead`: divide `voice/controller.rs` en el bucle, `controller/exec.rs` (447 líneas) y `controller/tests.rs` (280). El mensaje lo llama «cierre de F3». No estaba en el encargo: el orquestador lo confirma.
- `3e8f616` (fusión `470403a`): limpieza sin cambios de comportamiento (sección «La limpieza»).
- `f717aea`: documentos de la G2 de cierre y REQUERIMIENTOS v0.20. `ec36514`: tablero.

## Desvíos del plan

- **U04 partida en U04a y U04b**, y U07b y U08 adelantadas a U04, como se dice arriba.
- **Detector propio (CC-01.6, ADR-15).** rustpotter no pasó la seguridad (NO APTO). Se hizo un detector propio MFCC + DTW en lugar de entrenar openWakeWord. Se retiran `candle`, `zip` y `paste` (R-32 cerrado). Ver REQUERIMIENTOS v0.20.
- **Umbral `wake_threshold` = 0,84, provisional** hasta P-20 (R-55). **Sustituido después del cierre por F3-U04c:** pasa a 0,70, con las grabaciones reales del usuario (ver `F3-U04c.md`).
- **NVIDIA con `es-US`** y `max_alternatives = 1` (RF-02.1, v0.20).
- **Voz provisional** `es_MX-claude-high` (P-18 abierta).
- **El pitido** de 150 ms sale en F4-U11 (`6c5048d`), como se decidió en CC-10.3: el «pitido al oír Dayana» valía hasta F4.
- **Por defecto, Whisper es Groq** con respaldo local (CC-10.1): el audio sale a Groq. Lo decidió el usuario, y la prueba de privacidad lo cubre (RF-02.1c).

## La G1 de toda la fase

- `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings` y `cargo deny check`: limpios.
- `cargo test --workspace`, tras el arreglo de la G2 (`87daac9`), en `main`, ×3: **2 603 pruebas por pasada**, 0 fallos.
- `cargo test -p dayana-voice --features bench`: **204 del banco**, en verde.
- `unsafe` = 3 (las excepciones de ADR-22 y las pruebas con `set_var`, según el plan).
- Tras la limpieza (`3e8f616`), G1 de la rama: 2 603 pruebas y 204 del banco.
- **G1 ×3 final en `main` tras la limpieza: ✅ (2 603 ×3).**

## La G2 de toda la fase

Revisores: R (corrección), SEC (seguridad), SF (fallos silenciosos), PT (pruebas) y TD (diseño de tipos), sobre `385e513..main`. Sin CRÍTICO ni ALTO abiertos al cerrar.

### Ronda 1 (2026-11-15)

- **Resultado:** R, SEC y SF dan NO APTO por **1 ALTO**. PT y TD aprueban.
- **ALTO (R, SF y SEC): una pregunta de aprobación que no sonó entera contaba como oída.** `tts.rs::play_all` enviaba `SpeakEvent::Done` aunque fallara Piper o `pw-play` a mitad de la tanda. `voice_loop` daba entonces la pregunta por oída (`asked`), y un «sí» ambiente podía aprobar algo que el usuario no oyó entero (RF-05.4, ADR-25). Causa: U05 no distinguía entre tanda completa y parcial, y U06c y U07b lo usaban como prueba de que la pregunta se oyó.
- **Arreglo `87daac9`** (fusión `9e7be9a`): `SpeakEvent::Failed` y `Event::SpeechFailed`, que vuelven a reposo sin fijar `asked`. `Done` solo sale si sonaron todas las frases y había alguna.
- **Re-revisión:** R y SEC dan APTO, y el ALTO queda cerrado.
- **MEDIO arreglados en la ronda 1:**
  - `speak()` que falla dejaba la voz 60 s en `Speaking` (SF M1 y R M2). Se arregla con el mismo evento de fallo.
  - `check_pieces` no comprobaba `<voz>.onnx.json` (R M3).
  - `LazyVad` no tenía pruebas (PT M2).
- **MEDIO justificados (no se arreglan en F3):**
  - **SF M2, el pánico de la voz tumba también el texto.** La rama de voz se encuesta dentro del `select!`, sin `spawn`. Lanzarla con `tokio::spawn` obligaría a que `Controller` fuera `Send + 'static`, y choca con la re-exec de F4 (`wait_stopped`). Hoy el pánico queda en el registro (`set_hook`) y systemd reinicia el demonio. Se revisa en F6, con `Restart=` y `KillMode=control-group`.
  - **SF M3, el fallo al cargar Silero queda memorizado hasta reiniciar.** La isla publica `Deaf` tras el primer intento, así que no es silencioso. La validación del sha256 en `check_pieces` queda para F6, donde el instalador ya lo comprueba.
  - **PT M1, PT M3 y R M4: la cadena real no se prueba junta.** Detector → Silero → segmentador nunca corre en una misma prueba. El plazo de 8 s solo se prueba con reloj falso. La RAM tras una conversación real con Silero se estima en 50-55 MB. Son criterios de la G3 en el PC (§4, puntos 6 y 7).
  - **TD M2, M3 y M4: deuda de diseño sin fallo actual.** Tramas como `&[f32; 512]`, `Reply` como enum en `stt_wire`, y `Controller::new` que empareja `speaker` y `speak_events`. Hoy `Controller` solo se construye en `main.rs`.
  - **TD M5, el *newtype* `WakeThreshold`:** ya aplazado en U04b.
  - **SEC M1, sin pitido no hay señal sonora de una falsa activación (R-57).** Es una decisión del usuario (CC-10.3). La G3 en el PC mide las falsas activaciones por hora (P-20: ≤ 1 por hora).
- **Para F4** (de la G2, se acordó con la otra sesión):
  - TD M1: `VoiceLoop::phase()` devuelve `Idle` aunque `deaf` esté activo.
  - TD BAJO: `VoiceLink::set_state` es `pub`.
  - R B5: el pitido quedó muerto en `wav.rs`. Se borra en el cierre de F4.

## La limpieza (`refactor-cleaner`)

- **`3e8f616`** (fusión `470403a`): `open_owned` unifica la apertura confiable de `vad.rs` y de `dayana-stt`, y varios `pub` pasan a privados. Son −15 líneas netas. Solo cambian los textos de error de `dayana-stt`. Revisado por R y SEC: APTO.
- **`4caaead`:** divide `voice/controller.rs` en bucle, ejecutor y pruebas (sección «Qué se construyó»).
- **No se partieron**, por decisión de no tocar a la vez lo que F4 toca en paralelo:
  - `voice/voice_loop.rs` (1 089 líneas, con pruebas) y `voice/tts.rs` (841 líneas, sin pruebas). Quedan para la limpieza de F6.
  - **Nota del 2026-11-15 (corrección M6), cifras de los dos archivos.** Las rutas son `crates/dayana/src/voice/…`. Medidas en `470403a` (el cierre) y hoy:
    - `voice_loop.rs`: en el cierre, 1 089 líneas, todas de producción (no tiene `#[cfg(test)]`). **No tiene pruebas internas**: las pruebas están en `crates/dayana/tests/voice_loop.rs`. Hoy tiene 1 161 líneas (3 commits posteriores, de F4 y F5: `671a65b`, `bcbc84b`, `7ecbfdd`).
    - `tts.rs`: 954 líneas en total. Producción, hasta el `#[cfg(test)]` de la línea 842: **841 líneas**, igual que en el cierre y hoy (sin commits desde `470403a`). **Sí tiene pruebas internas**: un `mod tests` con 5 `#[test]` desde la línea 842, a lo que se suma `crates/dayana/tests/voice_tts.rs` (51 `#[test]`). Lo de «sin pruebas» era falso.
  - Por el total de líneas, `capture.rs` (1 451), `vad.rs` (1 345) y `wake.rs` (1 226) también pasan de 600. El encargo no los cuenta, porque incluyen pruebas. Hay que confirmarlo con `wc -l` sin ellas.

## Cifras

- **RAM en reposo (CC-01):** 12,6 MB en la VPS, con el detector cargado (U04b). Frente a 11,4 MB sin detector en U07b.
- **RAM tras la primera conversación:** la carga de Silero añade **42 MB** y, tras soltarla, quedan ~40 MB, porque la biblioteca no se descarga (U03). Estimación: **50-55 MB** en reposo tras una conversación real. Queda por debajo de los 100 MB de CC-01, pero **no está medida en el PC**.
- **Pruebas:** 2 603 por pasada (×3), 204 del banco.

## Atajos (`shortcut:`)

`git grep -nE '(//|#) ?shortcut:' -- crates/dayana/src/voice crates/dayana-voice crates/dayana-stt` da **14 marcas**. Se clasifican por el disparador que escribieron:

| Marca | Qué se simplificó | Cuándo mejorarlo |
|---|---|---|
| `dayana-stt/src/engine.rs:36` | Sin `audio_ctx`: el codificador procesa siempre 30 s | G3 en el PC, con las frases de C5 |
| `dayana-stt/src/engine.rs:50` | U+FFFD si Whisper parte un carácter entre tokens | Si las frases reales de C5 lo muestran |
| `dayana/src/voice/capture.rs:295` | `HOME` permite a `pw-record` leer `~/.config/pipewire/client.conf` | G3 en el PC: probar sin `HOME` y quitarlo si funciona |
| `dayana/src/voice/stt/fallback.rs:221` | Hilos de Whisper según los núcleos (tope 4) | Fijar la constante con la medida de R-6 en el PC (cita U07b) |
| `dayana/src/voice/stt/local.rs:110` | Entre `spawn` y `setpriority`, el ayudante corre con `nice` 0 unos microsegundos | Si R-31 se ve en el PC |
| `dayana/src/voice/text.rs:114` | «no cancela» / «no basta» dan Stop (se ignora «no») | Revisar con frases reales en el PC |
| `dayana/src/voice/lock.rs:33` | Sin reintento: queda `Unknown` hasta reiniciar el demonio | Si se ve en el uso real |
| `dayana/src/voice/start.rs:172` | El fallo de carga de Silero dura hasta reiniciar | Si se ve en el uso real |
| `dayana/src/voice/stt/local.rs:180` y `:282` | Sin plazo tras SIGKILL; un ayudante en estado D retiene la petición | Si se ve |
| `dayana/src/voice/tts.rs:333` y `:661` | Sin plazo tras SIGKILL; un Piper en estado D retiene la llamada | Si se ve |
| `dayana/src/voice/tts.rs:591` | Una subcarpeta solo se quita si está vacía | Si aparecen subcarpetas |
| `dayana-voice/src/vad.rs:403` | `ort` no expone `GetVersionString` sin `unsafe` | Si una versión de `ort` lo ofrece |

- **Ninguno tiene un disparador de unidad de F3 que ya haya pasado.** Seis dependen de la G3 en el PC (`engine.rs:36`, `engine.rs:50`, `capture.rs:295`, `fallback.rs:221`, `local.rs:110`, `text.rs:114`). Dos, del uso real (`lock.rs:33`, `start.rs:172`). Seis son condicionales («si se ve», «si aparecen», «si una versión lo ofrece»).
- **Punto abierto para el orquestador:** `fallback.rs:221` cita U07b. U07b está hecha, pero su medida (R-6) queda en el PC. El plan (§4, punto 4) pide que estén cerrados, así que se decide si se aplaza a la G3.
- El encargo daba 5 marcas. Esta lista tiene 14: las de `engine.rs:50`, `capture.rs:295`, `local.rs:110`, `local.rs:180` y `:282`, `tts.rs:333`, `:591` y `:661`, y `vad.rs:403` no estaban.
- **Nota del 2026-11-15 (corrección M6), recuento de marcas.** En `470403a` había **14** marcas, como dice esta sección. Hoy hay **16** con el mismo comando. Las dos nuevas son posteriores al cierre: `crates/dayana-voice/src/wake.rs:306` (F3-U04c, `0e15301`) y `crates/dayana/src/voice/voice_loop.rs:452` (F5-U03b, `7ecbfdd`). `vad.rs:403` está hoy en `crates/dayana-voice/src/vad.rs:413`. Las demás de la tabla siguen en su línea. La tabla no se ha puesto al día: las dos nuevas no tienen fila.

## Evaluación

`agent-evaluator`, 2026-11-15. Rúbrica de 1 a 5 del plan, §4 punto 5.

| Eje | Nota |
|---|---|
| Corrección | 4 |
| RF de F3 | 4 |
| Seguridad (RF-05) | 4 |
| Privacidad (RF-02.1c) | 4 |
| RAM (CC-01) | 3 |
| Pruebas | 5 |
| Código | 3 |
| Proceso | 4 |
| **Media** | **3,9** (31/8, redondeado) |

**Puntos fuertes:** el ALTO de la G2 lo cazaron tres revisores independientes (R, SF y SEC) y se arregló con pruebas. El «sí / no» va siempre al Whisper local. La fase está muy probada y documentada.

**Mejoras, y su estado:**
1. Esta bitácora. Hecha con este documento.
2. Prueba de la cadena real detector → Silero → segmentador (PT M1). **Pendiente.**
3. Medir la RAM tras una conversación real en el PC (estimada en 50-55 MB). **Pendiente, G3.**
4. Partir `capture.rs`, `voice_loop.rs` y `tts.rs`. `controller.rs` ya se partió (`4caaead`). Los demás quedan para F6, por el trabajo en paralelo de F4.
5. Aislar el pánico de la voz del texto. **Para F6** (SF M2).

## Pasa a fases siguientes

- **F4:** TD M1 (`phase()` con `deaf`), TD BAJO (`VoiceLink::set_state` es `pub`), R B5 (el código muerto del pitido en `wav.rs`).
- **F6:**
  - `KillMode=control-group` y `Restart=` para el pánico de la voz (SF M2);
  - validar el sha256 de Silero en `check_pieces` (SF M3);
  - partir `voice_loop.rs`, `tts.rs` y los archivos de voz que superen 600 líneas (sin pruebas).
- **Sin fecha:** `WakeThreshold` (TD M5), cuando Ajustes o D-Bus construyan `VoiceConfig` (dice el propio TD M5, para F4).

## Pendiente en el PC del usuario: sesión de voz

Es la G3 real del plan (§4, puntos 6 y 7). Son pasos, no resultados.

- [x] **P-20:** calibrado en F3-U04c con las grabaciones del 4/11 (umbral 0,70; referencias instaladas en el PC). - [ ] Queda medir las falsas activaciones por hora en el uso real (≤ 1 por hora).
- [ ] **P-18:** elegir la voz definitiva (provisional `es_MX-claude-high`).
- [ ] **Referencias:** copiarlas a `~/.local/share/dayana/models/wake/`, con aprobación del usuario.
- [ ] **RAM:** en reposo, y tras 10 conversaciones (`measure-ram.sh`, criterios de plan-general §8.2). Sin que la RAM crezca de forma sostenida, y volver a reposo ± 5 MB.
- [ ] **R-6:** latencia de Whisper local en el i5. Decide entre `small` y `base`.
- [ ] **Prueba de punta a punta:**
  - «Dayana, ¿qué hora es?»;
  - «Dayana, borra ~/prueba-dayana.txt» → «sí» → a la papelera;
  - «Dayana, para» a mitad de una respuesta, y que corte al instante;
  - «Dayana, instala glab» → ventana de `sudo` y la voz dice «Te abrí una ventana para revisarlo».
- [ ] **Pantalla bloqueada:** que la voz se pausa y no aprueba nada.
- [ ] **Eco con altavoces (R-7)** y **pitido** (se mide si entra por el micrófono).

## Cómo comprobarlo a mano

1. Pruebas automáticas: `cargo test --workspace` (2 603 en verde, ×3) y `cargo test -p dayana-voice --features bench` (204). Además `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings` y `cargo deny check`.
2. Marcas abiertas: `git grep -nE '(//|#) ?shortcut:' -- crates/dayana/src/voice crates/dayana-voice crates/dayana-stt` (14 en el cierre; 16 hoy, ver la nota de «Atajos»).
3. Memoria en reposo: con el demonio arrancado, `grep VmRSS /proc/$(pidof dayana)/status`. Con el detector cargado, unos 12-13 MB.
4. Aprobación por voz: pedir una acción crítica y contestar «sí». Solo se aprueba si la pregunta se oyó entera.
5. `sudo` por voz: pedir `sudo` y decir «sí». La voz no lo aprueba; la aprobación va a la ventana de `sudo`.
