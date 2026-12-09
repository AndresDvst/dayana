# ADR-78: Detector de «Dayana» con un modelo propio estilo openWakeWord (#146)

**Estado:** aprobado por Andrés el 2026-12-09, con los cambios de §0; implementación en curso (ver §11) · **Requisitos:** RF-03.1, RF-03.2, CC-01, CC-01.6, CC-04, CC-05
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
- **Licencia del embedding:** comprobada (2026-12-09): Apache-2.0 en la API de Kaggle (ver §11.2). El paquete descargado no trae archivo de licencia y el texto no se pudo guardar; queda por guardarlo en `docs/licencias/`.
- **Dónde se entrena:** en la VPS (16 vCPU, sin GPU, Python 3.13), venv en el proyecto. Estimación [EST]: 1,5-4 h de CPU, 4-12 GB de RAM, 10-60 GB de disco. Sin TensorFlow para entrenar (`--train_model` exporta `.onnx`); el cuaderno de upstream pinea versiones que no instalan en 3.13.
- **Rasgos de entrenamiento:** el entrenamiento calcula los rasgos con **nuestro** mel y **nuestro** embedding (no los `.onnx` de upstream); por eso el orden es: mel + prueba → embedding ONNX → entrenar.
- **Clips de «Dayana»:** con el binario `piper` y voces onnx en español (no `piper-sample-generator`, que es VITS `.pt` en inglés), variando `length_scale`, `noise_scale` y `noise_w`, más negativos adversariales propios (Diana, Dayanara, Daniela, Mariana…). Se escriben a mano en las carpetas de `train.py` [NV rutas exactas].
- **Datos (solo CC0 y CC-BY):** negativos de voz: Common Voice es (CC0) y MLS es (CC-BY 4.0, atribución); ruido y música: MUSAN (CC-BY 4.0) y FSD50K **filtrado por clip a CC0 y CC-BY**; RIR: BUT ReverbDB (CC-BY 4.0) o RIRS_NOISES (Apache-2.0). DEMAND se descarta mientras su licencia sea contradictoria (CC BY-SA 3.0 / CC BY 4.0).
- **Voces de Piper (licencias de su dataset):** aceptables: es_ES carlfm (dominio público), davefx (CC0), sharvard (CC BY 3.0), es_MX ald (Unlicense). **Corrección (2026-12-09): las `mls_*` NO se usan** (base NC; `mls_10246` y `mls_9972` NO USAR). **No se usan:** es_AR daniela (CC BY-SA 4.0: riesgo de ShareAlike sobre el modelo) y es_MX claude (origen poco claro). Piper no da licencia sobre los pesos de voz y deja abierta si un modelo entrenado con su audio sintético es obra derivada: se usan solo voces CC0/dominio público/Unlicense/CC BY, y se anota la atribución en el NOTICE. **[NV]** el campo `Training` (base afinada) de cada voz. Esto no es asesoría legal.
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

## 11. Estado de la implementación (2026-12-09)
Fuentes: `models/entreno-oww/` (`informe.md`, `datos/LICENCIAS.md`, `embedding/ORIGEN.md`, `modelo/dayana.json`; fuera de git) y las bitácoras `docs/construccion/PV-T1a.md` y `PV-T1c.md`. Las bitácoras de T2 y T3 no estaban en esta rama: lo de T2 y T3 viene del encargo, no de ellas. Dependencias del entrenamiento: `docs/adr/ADR-78-requirements.txt`.

### 11.1 Voces de Piper usadas
carlfm (dominio público), davefx (CC0), sharvard (CC BY 3.0, 2 hablantes) y ald (Unlicense). Las `mls_*` no se usan; daniela y claude tampoco. En total, 4 voces y 5 hablantes.

### 11.2 Embedding
- Origen: `speech_embedding` v1 de Google, bajado por la API de Kaggle (antes TFHub). **Licencia Apache-2.0**, comprobada por el mantenedor en esa API; el paquete no incluye texto de licencia.
- `embedding.onnx` es el **convertido por nosotros** con `tf2onnx` desde los pesos del SavedModel de Google, no el `embedding_model.onnx` NC de openWakeWord, que no se descargó ni se usó. Entrada `[batch,76,32,1]`, salida `[batch,1,1,96]`, opset 13.
- Tamaños y sha256 (de `dayana.json` y `ORIGEN.md`), los que van en `PINNED`:
  - `embedding.onnx`: 1 322 264 B, `efd24edf57f73a26e86d1b439c059fd9f3b511a91046b38b8d8e4f4d47fd6adb`.
  - `dayana.onnx`: 203 232 B, `26c6b45032014a1c192754e0871b50310f8000d7bae95ac8d39c1801ee43e4fa`.
  - `dayana.json`: 2 338 bytes, sha256 `a1859b76b1f2ae6cea7b9efcc9e43821e3cad077fc40b5805daf26fb0f590878` (el de `PINNED`).

### 11.3 Entrenamiento
- Venv en `models/entreno-oww/venv` (ignorado por git) con `requirements.txt` de versiones fijadas con `==`. **No lleva hashes**, así que §5 («`--require-hashes`») no se cumple tal cual.
- Desvíos:
  - pip instalado sin `ensurepip`, comprobando su sha256;
  - `pyarrow` para leer el audio Opus de MLS;
  - `piper-tts==1.9.0`;
  - `speexdsp-ns` (no existe en PyPI para Python 3.13) con `--no-deps`: el clon de openWakeWord (commit 368c037) se instala con `pip install --no-deps -e`;
  - un shim de `sph_harm` para `acoustics`.
- Se usó TensorFlow solo para convertir el embedding (el entrenamiento es con torch).
- Datos solo CC0/CC-BY/dominio público (`datos/LICENCIAS.md`): MLS español (CC BY 4.0), MUSAN filtrado por archivo (CC BY 4.0, sin SA/ND) y RIRS_NOISES (Apache-2.0).
- **Las 5 grabaciones del mantenedor se usan SOLO para validar**: no entrenan, no se publican y se borran al cerrar el #146.
- Modelo: `final_s0`, 50 401 parámetros, umbral 0,855.

### 11.4 Código
- **T1a:** `crates/dayana-voice/src/mel.rs`, mel en Rust con DFT directa (`// shortcut:` de §2) y fixtures generados con torchlibrosa.
- **T1c:** `OwwDetector` (`oww.rs`) con tramas de 512 muestras, bloques de 1280, ventana de 1760, primer score en la trama 64 y accesor `consecutive_failures()` (arreglo de un ALTO de la G2).
- **T2 (carga):**
  - lectura única y sha256 sobre el mismo búfer (sin TOCTOU);
  - el JSON se cruza con los pins;
  - del JSON solo se aplica el umbral; `aciertos_seguidos` y el refractario son fijos en `VoiceGated` (`// shortcut:`).
- **T3 (instalador):** assets `embedding-v1.onnx`, `dayana-v1.onnx` y `dayana-v1.json` del release `wake-oww-v1`, con el host final anclado.

### 11.5 Resultados medidos (honestos)
- **Grabaciones del mantenedor:** 5/5 pasan con 2 aciertos seguidos a 0,855 (umbral fijado antes de verlas; muestra pequeña, una sola persona).
- **Voces sintéticas no vistas** (modelo del informe, 2 seguidos, umbral 0,88): recall total ≈ 0,77 (ald 0,65; sharvard-1 0,89).
- **Falsas por hora** (audio reservado, 0,855, 2 seguidos): ≈ 2,5/h de media, 0 en música y ruido, pero ≈ 10,6/h con voz con reverb+ruido (peor caso).
- **Palabras parecidas:** ≈ 1/3 de los clips dan 2 seguidos.
- Solo 4 voces de Piper aceptables por licencia: poca diversidad.
- **Sin medir:** RAM y CPU en el i5-7300U y en Windows, y el criterio de §8 en el PC con el mantenedor. La comprobación en el PC está pendiente.
- **Plan B (§8):** más negativos adversariales; si no basta, pedir grabar «Dayana».

### 11.6 Pendientes
- Canal de salud: que `consecutive_failures()` llegue a `VoiceGated` y a la isla.
- Publicar el release inmutable `wake-oww-v1`. **T2 y T3 deben subir juntas**, porque los pins de uno son los assets del otro.
- Guardar el texto de la licencia del embedding en `docs/licencias/`.
- Deuda MEDIO/BAJO: voz en #154 e instalador en #159.
