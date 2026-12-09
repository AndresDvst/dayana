# Plan: voz en Windows, #111 y #146

> Lo escribió `planner` el 2026-12-09, solo leyendo el código y sin probarlo. **Falta el G0 de Andrés:** no se implementa nada antes. Todo lo marcado «sonda» se comprueba antes de la fase RED.

## Resumen

- **#146:** el diseño mínimo es **reutilizar el `DtwDetector` actual con referencias de serie**.
  - Las referencias son WAV de varias voces sintéticas de Piper, fijados en `verified::PINNED` y guardados en una carpeta propia.
  - Si el usuario grabó las suyas, sustituyen a las de serie.
  - No hace falta un detector nuevo ni ninguna dependencia.
  - Si la sonda T0 no da la precisión necesaria, el plan B es openWakeWord con un modelo propio.
- **#111:** se queda **«solo clic»**, como decidió Andrés el 2026-12-06.
  - Lo único que falta es que, en Windows, Dayana **no pida «Di sí o no»** cuando ninguna respuesta por voz puede aprobar.
  - La señal de Silero que sustituiría a `no_speech` queda para cuando se cierre el #151.

## 1. #146: Dayana sin grabar «Dayana»

### Qué hay hoy

- `crates/dayana/src/voice/start.rs:249-266` (`detector`): sin `models_dir/wake`, devuelve `VoiceError::Missing(DETECTOR)` y la voz no arranca.
- `crates/dayana-voice/src/wake.rs:135-151` (`DtwDetector::load`): exige de 1 a 8 WAV (`MAX_REFS`).
- `wake.rs:72`: `DEFAULT_WAKE_THRESHOLD = 0.55`, calibrado con la voz de Andrés.
- `crates/dayana/src/voice/record_wake.rs`: `--record-wake` graba en `models/wake/`.
- **CC-01.6:** el DTW ya se calibró con voz sintética de Piper.
  - Resultado: 100 % de detección, 0 % con palabras parecidas y 0 falsas en 10 min.
  - Falta medirlo con voces humanas distintas.
- **REQUERIMIENTOS, línea 643:** el instalador «pide una carpeta y copia de 1 a 8 WAV». Choca con el #146.

**Qué falta de verdad:**

1. Unas referencias de serie.
2. Que `detector()` las use cuando el usuario no tiene las suyas.
3. Quitar del instalador el paso que pide los WAV.
4. Medir aciertos y falsas activaciones con otras voces.

### Opciones

| Opción | RAM en reposo | Precisión | Coste |
|---|---|---|---|
| **A. DTW con referencias de serie (Piper, varias voces y velocidades, ≤ 8)** | ~3 MB, como hoy | Buena con voces parecidas a las referencias; con otras, sin medir. Riesgo de falsas activaciones (#147) | Casi nada de código |
| B. openWakeWord con un modelo propio vía `ort` | Hay que medirla con una sonda | Normalmente mejor, sea quien sea el que habla | Entrenar fuera del proyecto, fijar el modelo y escribir un detector nuevo: es una unidad grande |
| C. Vosk o sherpa-onnx | — | — | Descartadas en CC-01.6 |

**Recomendación: A.** B solo si T0 demuestra que A no basta (decisión D2).

### Cómo encaja la grabación opcional

- **Prioridad:** si `models/wake/` (las grabaciones del usuario) existe, se usa esa; si no, `models/wake-default/`.
- **No se mezclan:** cada juego tiene su propio umbral, calibrado aparte.
- **Umbral de serie:** es una constante que se fija en T0. Si el usuario pone `wake_threshold` en `[voice]`, sigue mandando el suyo.
- **El botón «Grabar "Dayana"»** es del #110 y lo lleva otra sesión. Solo escribe en `models/wake/`.

## 2. #111: aprobar por voz sin `no_speech`

### Qué hay hoy

- `crates/dayana/src/voice/voice_loop/handlers.rs:331-334`: solo aprueba si `no_speech` es `Some(n)` con `n <= 0.5`. Con `None`, cuenta como «no oído» y falla cerrado.
- `whisper-cli` (`stt/cli.rs:243`, `:787`) y los STT remotos (`openai.rs:112`, `riva.rs:361`) dan `no_speech: None`.
  - Por eso, en Windows, ningún STT puede aprobar por voz. Es lo seguro (RF-05).
- `voice/text.rs:10`: `SAY_YES_NO = "Di sí o no"`.
  - Hay que comprobar con dobles si, con `None`, la voz sigue preguntando y luego descarta la respuesta.

### ¿Hay una señal sustituta fiable?

| Señal | Problema | ¿Sirve? |
|---|---|---|
| Probabilidad por token (`-ojf`) | Mide lo seguro que está el modelo del texto, no si hubo voz: Whisper inventa «sí» sobre el ruido | No |
| Umbral de no-voz en la orden de whisper-cli | Si b5907 lo tiene, se comprueba con una sonda; aun así, la probabilidad no sale en la salida | No como dato |
| VAD de Silero | Es la mejor candidata, pero hoy en Windows no marca la voz (#151) | Solo tras cerrar el #151 |
| `whisper-rs` con msvc | Cambia toda la cadena de compilación de Windows | Fuera de alcance |

**Propuesta:** dejar «solo clic» con T3. La señal de Silero se planifica cuando el #151 esté cerrado.

## 3. Unidades

### T0 · Sonda y calibración de las referencias de serie (#146)

Sin código de producción.

- **Qué:**
  - Generar con Piper de 6 a 8 WAV de «Dayana» (voces fijadas, varias velocidades) que pasen `check_reference`.
  - Pasarlos por el banco (`cargo test -p dayana-voice --features bench`) contra:
    - las grabaciones reales de Andrés, para medir aciertos;
    - las palabras parecidas sintéticas y el ambiente con música, para medir falsas activaciones.
- **Hecho cuando:** en el issue hay una tabla con:
  - los aciertos con la voz de Andrés;
  - las falsas activaciones en ≥ 10 min de ambiente con música;
  - el umbral elegido.
- **Si no se llega** a ≥ 80 % de aciertos con ≤ 1 falsa cada 10 min: se para y se escala (D2).
- **Riesgo:** medio.

### T1 · Respaldo a las referencias de serie (#146)

- **RF:** RF-03.1, RF-03.2, CC-01, CC-01.6.
- **Archivos:**
  - `voice/start.rs` (`detector`);
  - `dayana-voice/src/wake.rs` (umbral de serie);
  - `voice/verified.rs` (`PINNED`);
  - los WAV, que **no** van al repositorio: se instalan como los demás modelos;
  - `docs/` y REQUERIMIENTOS.
- **Comportamiento:**
  - Con `wake/` válida, se usa como hoy.
  - Sin `wake/` o con la carpeta vacía, se usa `wake-default/`, verificada por hash, con su umbral.
  - Si una referencia **del usuario** está mal, es un error: no se pasa en silencio a las de serie.
  - El registro dice qué juego se usa.
- **Pruebas con dobles:**
  - sin `wake/` → se cargan las de serie;
  - `wake/` válida → las del usuario;
  - `wake/` con un WAV malo → error;
  - una de serie con el hash cambiado → error;
  - `wake/` con permisos inseguros → `Missing`, como hoy.
- **`#[ignore]` en el PC, sin micrófono:** cargar `wake-default` real; el demonio arranca sin `wake/`.
- **`#[ignore]` con MICRÓFONO, solo con Andrés:** decir «Dayana» con las de serie; 10 min de ambiente con música.
- **Riesgo:** medio.
- **G2:** RR, SFH, PTA y SEC.

### T2 · El instalador no pide referencias (#146)

- **Archivos:** `install.ps1`, que pasa a instalar `wake-default/` con sus hashes.
- **Comprobar antes:** si hoy `install.ps1` pide WAV. Si no los pide, T2 se reduce a copiar `wake-default/`.
- **Pruebas:** los contratos de `install.ps1` y `-WhatIf` en el PC.
- **Riesgo:** bajo.
- **G2:** SEC y SFH.
- **Va después** de las unidades de D4 que tocan `install.ps1`.

### T3 · En Windows no se pregunta «Di sí o no» si nadie puede aprobar por voz (#111)

- **RF:** RF-05, RF-03.3.
- **Comprobar antes (sonda con dobles):** si con `None` se dice `SAY_YES_NO`. Si no se dice, T3 se descarta y solo se anota la decisión.
- **Archivos:**
  - `voice_loop/handlers.rs` y `mod.rs`: un dato «este STT da `no_speech`»;
  - `voice/text.rs`: el texto «Apruébalo en la isla».
  - Se reutiliza el camino de `MEET_APPROVALS` (`handlers.rs:357`).
- **Nunca** se aprueba con `None`. «Para» sigue valiendo por voz.
- **Pruebas con dobles:**
  - con un STT sin `no_speech`, se anuncia una vez sin `SAY_YES_NO`;
  - un «sí» con `None` no aprueba;
  - «para» cancela;
  - con `no_speech`, todo sigue como hoy.
- **`#[ignore]` con MICRÓFONO, solo con Andrés:** una aprobación real en Windows.
- **Riesgo:** alto (RF-05).
- **G2:** completa.

## 4. Orden, dependencias y choques

- **Orden:** T0 → T1 → T2. T3 es independiente y puede ir en paralelo con T0.
- **Dependencias:**
  - Las pruebas con micrófono de T1 dependen del #151.
  - El #147 comparte los datos de T0.
- **Choques de archivos:**
  - `start.rs` y `verified.rs` (W1): T1 va después de que se fusione el #151/#147.
  - `voice_loop/handlers.rs` (W1 y D2): T3 trae `origin/main` justo antes de la RED.
  - `install.ps1` (D4).

## 5. Decisiones de Andrés

| # | Pregunta | Recomendación |
|---|---|---|
| D1 | ¿Se aceptan referencias de serie sintéticas, hechas con Piper? | Sí |
| D2 | Si T0 no llega a la precisión pedida: ¿openWakeWord con un modelo propio, o aceptar menos precisión hasta que el usuario grabe? | Decidirlo con la tabla de T0 delante |
| D3 | ¿Las grabaciones del usuario **sustituyen** a las de serie o se suman? | Sustituyen |
| D4 | #111: ¿se confirma «solo clic» y que Dayana diga «apruébalo en la isla»? | Sí |
| D5 | REQUERIMIENTOS: ¿«funciona sin grabar; grabar es opcional», y se quita la línea 643? | Sí, con T1 |

## Descartado

- Vosk y sherpa-onnx.
- `whisper-rs` con msvc.
- Usar `-ojf` como señal de «hubo voz».
- Mezclar las referencias del usuario con las de serie, o ajustar el umbral en caliente.
- Grabar desde el instalador.

## Decidido por Andrés (2026-12-09)

- D1: **sí**, referencias de serie con Piper.
- D3: las grabaciones del usuario **sustituyen** a las de serie.
- D4: **sí**, «solo clic» y «Apruébalo en la isla».
- D2 se decide con la tabla de T0. D5 va con T1 (REQUERIMIENTOS v0.44 ya lo recoge).
- **G0 aprobado (2026-12-09).** Se implementa en sesiones nuevas que da Andrés.

**2026-12-09, tras T0: Andrés elige D2 = openWakeWord ya.** T0 no llegó (voces no vistas del 15 % al 70 %, con 3 a 5 falsas cada 10 min). La opción A queda descartada; T1 y T2 se rehacen con un ADR de openWakeWord (detalle en el #146).
