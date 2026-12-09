# ADR-78: Detector de «Dayana» con un modelo propio estilo openWakeWord (#146)

**Estado:** aprobado por Andrés el 2026-12-09, con los cambios de §0 · **Requisitos:** RF-03.1, RF-03.2, CC-01, CC-01.6, CC-04, CC-05
**[NV]** = no verificado: se comprueba antes de la unidad que depende de ello.

## 0. Decidido por Andrés (2026-12-09)
- **D2:** modelo propio de «Dayana» detrás de `WakeDetector`, con `ort`. Las referencias de serie con Piper (T0) se descartan.
- Se publican los modelos en un release de GitHub de Dayana. Las grabaciones del usuario tienen prioridad sobre el modelo.
- **El entrenamiento se hace en la VPS** (venv dentro del proyecto, ignorado por git), no en Colab. Antes de instalar nada, Andrés aprueba la lista exacta de paquetes y datos (§3).
- **Licencia de los rasgos: plan B directo.** No se usan ni se distribuyen `melspectrogram.onnx` ni `embedding_model.onnx` de openWakeWord (su README pone CC BY-NC-SA a sus modelos preentrenados y 5 issues de licencia siguen sin respuesta: #313, #338, #346, #348, #357). No se abre otro issue.
  - **mel en Rust**, con los parámetros de §2 y una prueba contra valores de referencia.
  - **embedding convertido por nosotros** desde `speech_embedding` de Google.

## 1. Contexto y diseño
La calibración T0 (referencias de Piper con DTW) no llegó: con voces no vistas ningún umbral da ≥ 80 % de aciertos con ≤ 1 falsa cada 10 min, y las palabras parecidas puntúan más que esas voces. `ort` ya es dependencia (Silero): no entra ningún crate nuevo.
Cadena: audio int16 a 16 kHz → mel propio en Rust (ventana de 1760 muestras = 8 tramas × 32 bandas) → embedding ONNX (`[1,76,32,1]` → 96 valores, paso de 8 tramas = 80 ms) → clasificador `dayana.onnx` (últimas 16 embeddings) → puntuación 0-1.

## 2. mel en Rust
Parámetros (de `openwakeword/utils.py` y su cuaderno; son los de `torchlibrosa`, no de torchaudio): sr 16000, `n_fft` 512, `win_length` 400, `hop` 160, 32 bandas, 60-3800 Hz, `center=False`, ventana Hann periódica rellenada a 512, potencia 2, banco mel de librosa (Slaney, norma Slaney), `10·log10(clamp(x,1e-10))`, `top_db` 80 sobre el máximo de TODA la llamada (**[NV]** que no se pase `top_db=None`), entrada int16 sin normalizar, salida `x/10 + 2`; 1760 muestras dan 8 tramas.
- **Sin FFT externa:** DFT directa con tablas precalculadas (matriz 257×400 + banco 32×257, ~1 MFLOP por 80 ms). Se anota `// shortcut: DFT directa O(N·K), mejorar solo si el perfil lo pide`. Evita una dependencia (CLAUDE.md §4).
- **Prueba:** fixtures generados con `torchlibrosa`+`librosa` en un venv (NO con el `.onnx` de openWakeWord): barrido senoidal, ruido con semilla fija, silencio con clic (comprueba el clamp) y 16000 muestras. Tolerancia: ≤ 0,05 dB antes de `x/10+2`, ≤ 5e-3 después.

## 3. Embedding y entrenamiento
- **Embedding:** `speech_embedding` de Google (Kaggle, antes TFHub; arXiv 2002.01322). El `embedding_model.onnx` de openWakeWord son los mismos pesos reimplementados en Keras: es un derivado de Google. Vía elegida: reconstruir en Keras como su cuaderno `converting_google_speech_embedding_model.ipynb` (Apache-2.0, con atribución), copiar los pesos y convertir con `tf2onnx` 1.17.0 (Apache-2.0). Necesita `tensorflow` y `tensorflow_hub` en un venv de conversión de un solo uso; no se distribuyen. Se descartan `tflite2onnx` (abandonada) y convertir el SavedModel completo (10× más CPU).
- **Licencia del embedding [NV]:** solo el README de openWakeWord afirma Apache-2.0. **Antes de distribuir el ONNX hay que abrir la ficha de Kaggle a mano** y guardar el texto de la licencia (`docs/licencias/`).
- **Dónde se entrena:** en la VPS (16 vCPU, sin GPU, Python 3.13), venv en el proyecto. Estimación [EST]: 1,5-4 h de CPU, 4-12 GB de RAM, 10-60 GB de disco. Sin TensorFlow para entrenar (`--train_model` exporta `.onnx`); el cuaderno de upstream pinea versiones que no instalan en 3.13.
- **Rasgos de entrenamiento:** el entrenamiento calcula los rasgos con **nuestro** mel y **nuestro** embedding (no los `.onnx` de upstream); por eso el orden es: mel + prueba → embedding ONNX → entrenar.
- **Clips de «Dayana»:** con el binario `piper` y voces onnx en español (no `piper-sample-generator`, que es VITS `.pt` en inglés), variando `length_scale`, `noise_scale` y `noise_w`, más negativos adversariales propios (Diana, Dayanara, Daniela, Mariana…). Se escriben a mano en las carpetas de `train.py` [NV rutas exactas].
- **Datos (solo CC0 y CC-BY):** negativos de voz: Common Voice es (CC0) y MLS es (CC-BY 4.0, atribución); ruido y música: MUSAN (CC-BY 4.0) y FSD50K **filtrado por clip a CC0 y CC-BY**; RIR: BUT ReverbDB (CC-BY 4.0) o RIRS_NOISES (Apache-2.0). DEMAND se descarta mientras su licencia sea contradictoria (CC BY-SA 3.0 / CC BY 4.0).
- **Voces de Piper (licencias de su dataset):** aceptables: es_ES carlfm (dominio público), davefx (CC0), mls_10246 y mls_9972 (CC BY, con atribución), sharvard (CC BY 3.0), es_MX ald (Unlicense). **Evitar** es_AR daniela (CC BY-SA 4.0: riesgo de ShareAlike sobre el modelo) y tratar con cautela es_MX claude (origen poco claro). Piper no da licencia sobre los pesos de voz y deja abierta si un modelo entrenado con su audio sintético es obra derivada: se usan solo voces CC0/dominio público/Unlicense/CC BY, y se anota la atribución en el NOTICE. **[NV]** el campo `Training` (base afinada) de cada voz. Esto no es asesoría legal.
- **Límite:** solo hay pocas voces con un hablante cada una → poca diversidad. Mitigación: variaciones de Piper, tono, reverb y ruido; las 5 grabaciones reales de Andrés solo para validar (si él lo permite).
- **Se entrega:** `dayana.onnx` y `dayana.json` (voces y datasets, negativos, versión de las herramientas, umbral, sha256).

## 4. Fijado e instalación
- `melspectrogram` ya no es un archivo: es código. Entran en `verified::PINNED` con tamaño y sha256: `embedding.onnx` (nuestro), `dayana.onnx` y `dayana.json`.
- **Origen fijado único:** el release de GitHub de Dayana (tag inmutable, nombres versionados `dayana-v1.onnx`). Sin URL configurable.
- El instalador descarga solo por HTTPS (redirecciones limitadas al host de assets de GitHub), con tope de bytes, a un temporal en la misma carpeta con permisos `600`/DACL, verifica el sha256 y renombra de forma atómica. No acepta un `PINNED` distinto del compilado.
- **Permisos al cargar:** `check_user_dir` también en `models/wake-oww/`, archivo del usuario sin escritura de grupo ni de otros (Linux); DACL que pase D-95 en Windows (ADR-68).

## 5. Seguridad (revisión de `security-reviewer`: sin CRÍTICOS)
**Raíz de confianza:** el hash compilado en el binario y el instalador; sustituir el release solo causa una denegación de servicio con fallo cerrado. Que otro proceso del mismo usuario escriba en `models/` es un riesgo aceptado (como ADR-67).
- **ALTO · sin TOCTOU:** `ort` carga con `commit_from_memory` desde bytes leídos UNA vez del descriptor verificado (hash sobre ese mismo búfer), nunca por ruta.
- **Regla única:** no se carga ningún `.onnx` que no esté en `PINNED`; no se registra ninguna biblioteca de operadores personalizados.
- **Validación tras cargar:** nombres, `f32` y formas de entrada y salida; salida finita y en [0,1] (un NaN es error, no «sin detección»); 1 hilo, proveedor CPU, tope de tamaño al leer.
- **`dayana.json`** en `PINNED` (o el umbral compilado). Su sha256 interno no es confianza.
- **Entrenamiento:** `pip --require-hashes` con versiones fijas; sin secretos ni credenciales en el entorno del venv; datos solo CC0/CC-BY; el modelo registra el hash de las entradas y de las herramientas.
- **Grabaciones de Andrés como negativos:** solo con su consentimiento explícito; `dayana.json` sin datos personales.
- **Sin comprobar aún:** cómo enlaza `ort` ONNX Runtime en Windows (riesgo de planta de DLL no cubierto por `check_bin_dir`), versión de ORT y CVE.

## 6. RAM y CPU (CC-01)
- **Medido en la VPS** (Xeon, Linux, ORT 1.21, 1 hilo, con los `.onnx` de upstream, solo para medir): +3,5-4 MB de RSS sobre Silero (40 → 43,6 MB), sin crecer en 10 min; 3,3 ms por trama de 80 ms; Silero + oww 5,6 % de un núcleo. El mel propio en Rust (~1 MFLOP por 80 ms) es despreciable.
- Las sesiones de `ort` se cargan siempre, como Silero (escuchan todo el tiempo); la carga bajo demanda es solo para Whisper y Piper.
- **[NV] sin medir:** i5-7300U y Windows (working set con `onnxruntime.dll`). Criterio de aceptación en el PC: ≤ 100 MB en reposo y CPU media ≤ 10 % de un núcleo durante 10 min.

## 7. Convivencia
- `detector()` usa `OwwDetector` por defecto; si `models/wake/` tiene grabaciones del usuario, usa `DtwDetector` (prioridad del usuario). Nunca los dos a la vez.
- `VoiceGated` (#147) envuelve a cualquiera de los dos: voz de Silero en la misma trama y 2 aciertos seguidos.
- Para oww manda el umbral de `dayana.json` (validado en 0-1); no se añade otra clave. `wake_threshold` sigue siendo el de DTW.
- `--record-wake` y el botón «Grabar "Dayana"» (#110) quedan como opción para afinar. Las referencias de serie (`wake-default/`) se descartan.

## 8. Criterio de aceptación (CC-01.6) y plan B
- **En el PC de Andrés, con él delante:** 3 voces reales, 20 «Dayana» cada una a 1 y 3 m: **≥ 80 % de aciertos**; 30 min con música y TV más 20 palabras parecidas: **≤ 1 falsa cada 10 min**, con `VoiceGated`.
- Antes, sin micrófono: banco con grabaciones guardadas (`wake_bench` adaptado) para elegir el umbral.
- **Plan B:** reentrenar con más negativos y voces; si no llega, Dayana pide grabar «Dayana» al primer uso sin bloquear el modo texto. Decide Andrés.

## 9. Se descarta
- Referencias de serie con Piper y DTW (T0 no llegó).
- `melspectrogram.onnx`, `embedding_model.onnx` y modelos de palabras de upstream (licencia NC o sin declarar).
- Colab como lugar de entrenamiento (decisión de Andrés).
- Negativos y ruido de upstream (ACAV100M, AudioSet, FMA, MIT IR): NC o dudosos.
- Crates `oww-rs`, `livekit-wakeword` y de FFT (`rustfft`/`realfft`): dependencias para pocas líneas.
- Cargar oww bajo demanda, fusionar DTW y oww, umbral configurable aparte.
- `tflite2onnx` y convertir el SavedModel completo de Google.

## 10. Unidades
| Unidad | Qué | Riesgo | Revisores G2 |
|---|---|---|---|
| T0' | Licencias en `docs/licencias/` (esta ADR; falta la ficha de Kaggle y el campo `Training` de las voces) | bajo | — |
| T1a | mel en Rust + fixtures de referencia | medio | rust-reviewer, silent-failure-hunter, pr-test-analyzer |
| T1b | embedding: reconstruir en Keras y convertir a ONNX (venv de conversión; necesita aprobación de instalación) | medio | security-reviewer |
| E | Entrenar en la VPS (necesita la aprobación de la lista de §3) | — | G3 |
| T1c | `OwwDetector` con `ort`, `commit_from_memory` y validaciones | medio | los de T1a + security-reviewer |
| T2 | `PINNED`, `detector()` (orden oww / DTW), medición de RAM y CPU en el PC | medio | los de T1c |
| T3 | Instalador: descarga, sha256 y permisos (`install.ps1`) | alto | los de T2 + shell-reviewer si toca `.sh` |
