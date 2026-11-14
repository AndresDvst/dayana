# Tablero de Dayana

> Se muestra **al final de cada mensaje** al usuario (CLAUDE.md §10). Lo actualiza el orquestador cada vez que cambia un estado.
> Estados: ⬜ pendiente · 🔄 en curso · ⏸ esperando al usuario · ✅ hecho · ❌ bloqueado

| ID | Qué hace | Requisitos | Riesgo | Tú | Estado |
|---|---|---|---|---|---|
| **FASE 0** | **Preparación** | | | | ✅ cerrada (nota 4,0/5) |
| Bloque A | Rust actualizado y herramientas de compilación | — | bajo | Ejecutar la instalación | ✅ |
| F0-U01 | Esqueleto del proyecto (4 crates vacíos) + script `measure-ram.sh` | CC-03, CC-01.5 | bajo | — | ✅ |
| F0-U02 | Banco de pruebas para elegir el detector de "Dayana" | CC-01.6, P-20 | alto | — | ✅ |
| V-R3 | Comprobar las "firmas" de Gemini (a mano, sin código) | R-3 | medio | — | ✅ R-3 superado |
| P-20 | Elegir el detector con tus grabaciones (criterios aprobados) | CC-01.6 | alto | **Todo saturado (micro al 80 %)**: bajar a 30 %, prueba de nivel y volver a grabar todo, incluida la hora de ambiente | ⏸ te toca |
| **FASE 1** | **Núcleo: 3 proveedores con respaldo + modo texto** | | | — | ✅ cerrada (nota 4,3/5 · 535 pruebas · 9,0 MB) · subida a GitHub |
| F1-U01 | Configuración, claves (archivo 600) y rutas | RF-01.2, RF-01.4, RF-01.5 | medio | — | ✅ |
| F1-U02 | Base de datos SQLite, con las notas "sobre ti" | RF-04.4, RF-08.3 | bajo | — | ✅ |
| F1-U03 | Conversación que solo se añade (no se edita) | RF-01.3 | medio | — | ✅ |
| F1-U04 | Interfaz de proveedores y clasificación de errores | RF-01.3 | medio | — | ✅ |
| F1-U05 | Adaptador compatible con OpenAI (AI Studio, Groq, OpenRouter, NVIDIA, OpenAI) | RF-01.1, RF-01.3 | alto | — | ✅ (U05a + U05b) |
| F1-U06 | Enrutador de 3 posiciones con enfriamiento | RF-01.2, RF-01.3 | medio | — | ✅ |
| F1-U07 | Turno de conversación y resumen automático | RF-01.3, RF-08.4 | medio | — | ✅ |
| F1-U08 | Verificación de quién llama por D-Bus | RNF-04 | alto | — | ✅ |
| F1-U09 | Servidor D-Bus y arranque del demonio | RF-08.4, RNF-07 | medio | — | ✅ (U09a + U09b · 7,75 MB en reposo) |
| F1-U10 | Modo terminal `dayana-ui --send "hola"` | RF-08.4 | bajo | — | ✅ (1.ª conversación real · 11,4 MB en reposo) |
| F1-U11 | Adaptador de Anthropic | RF-01.1 | medio | Clave de Anthropic (opcional) | ✅ (solo con pruebas, sin clave real · 8,9 MB en reposo) |
| F1-U12 | Vertex (Google Cloud) con clave API | RF-01.1 | medio | Prueba con el demonio (opcional) | ✅ (curl real 200 · 9,0 MB en reposo) |
| F1-U13 | Las 7 herramientas + presupuesto de tokens | R-9 | bajo | — | ✅ (1094 de 1500 tokens con margen · se usan en F2-U06) |
| **FASE 2** | **Herramientas del PC con aprobaciones** | | | `glab` al final de la fase | 🔄 retomada en la VPS `proyectos` (G1 ✅ allí: 1 010 pruebas ×3) · **subida a GitHub** (`e9d3fb2`, 2026-11-13) · U00–U11, U02b y U18 ✅ · U12–U17 y U19 a falta de su G3 en tu PC · código de la fase terminado · **cierre de la fase:** G1 ✅ (1 543 ×3 · banco 39 ✅ · `deny` ✅) · G2 de toda la fase ronda 1: aprueban SEC, R, SF y PT; TD bloquea con 1 ALTO (se podía fabricar una aprobación en el código) · ronda A (seguridad y tipos) ✅: ya no se puede fabricar una aprobación · carpetas reales de Dayana protegidas aunque cambie XDG · más rutas protegidas y lista negra · G1 ✅ (1 553 ×3) · ronda B (comportamiento) ✅: «para» corta también las esperas · respuestas veraces en notas, Wi-Fi y Bluetooth · prueba real de zona horaria · G1 ✅ (1 563 ×3 · banco 39) · ronda C (limpieza) ✅: unas 300 líneas menos, sin cambios de comportamiento · G1 ✅ (1 559 ×3 · banco 39) · re-revisión ✅: aprueban los 5, sin CRÍTICO ni ALTO · ronda D ✅ · **G2 de la fase cerrada** · G1 ✅ (1 563 ×3 · banco 39) · 10,7 MB en reposo · arreglos en `c84d6de` · REQUERIMIENTOS v0.16 ✅ · nota 4,2/5 · bitácora `F2-cierre.md` ✅ · prueba real de 10 turnos: 14,2 MB tras conversar, pero solo 4 turnos completos porque las cuentas gratuitas se agotan (R-9) · guía de la sesión de escritorio ✅ (`docs/guias/sesion-escritorio-F2.md`) · **falta: tu sesión de escritorio (G3) y `glab`** |
| F2-U00 | Preparación: `cargo-deny` y el banco fuera de las pruebas | CC-03 | bajo | — | ✅ (508 pruebas · `cargo deny` ✅ · banco con `--features bench`) |
| F2-U01 | Tipos de la política, `Action` y `authorize`: lo crítico sin aprobar no compila | RF-05.1–05.4, ADR-12 | alto | — | ✅ (531 pruebas · 53 acciones con su riesgo fijado · CC-09.8) |
| F2-U02 | Análisis de argumentos y rutas protegidas | RF-07.2, D-14 | alto | — | ✅ (605 pruebas · rutas protegidas con resolución propia · falla cerrado) |
| F2-U03 | Ejecutor: tiempo límite, salida recortada, cancelar, apps fuera del cgroup | RF-07.1, ADR-19 | alto | — | ✅ (632 pruebas · grupo entero muerto al agotar el plazo · `setsid` ya no cuelga) |
| F2-U04 | Máquina de aprobaciones (2 min; 5 min en `sudo`) | RF-05.1, RF-05.3, RF-05.4 | alto | — | ✅ (662 pruebas tras fusionar · la acción se ve entera o no se aprueba) |
| F2-U05a | Aprobaciones por D-Bus (Approve/Reject, quién aprueba qué) y s/N en `--send` | RF-05.4, RNF-04, ADR-16 | alto | — | ✅ (702 pruebas · `busctl` no puede aprobar · 8,1 MB en reposo) |
| F2-U05b | Cancelar ("para", Ctrl+C, cliente que se va) y cierre limpio con SIGTERM | RF-08.1, ADR-20 | alto | — | ✅ (739 pruebas · SIGTERM sale con 0 · la sesión cortada se repara al arrancar) |
| F2-U06a | Clasificar comandos: lista negra (D-1, F2.3, CC-09.2/5/6) | RF-07.1, RF-07.6, RF-07.7, CC-09.2 | alto | — | ✅ (766 pruebas · `sudo` falla cerrado · se mira la carpeta antes de buscar, CC-09.9 · MEDIO aceptados en el plan) |
| F2-U06b | Ejecutar `run_command`: sin shell lo libre, `bash -c` lo aprobado, salida para el modelo | RF-07.1, RF-07.11 | alto | — | ✅ (807 pruebas · sin shell lo libre, `bash -f +B` lo aprobado · entorno mínimo y agente SSH solo para `git` · `sudo` en F2-U11) |
| F2-U07a | Bucle con herramientas (8 pasos), resultados, cancelar y registro de acciones | RF-05.1–05.3, RF-08.3, ADR-20 | alto | — | ✅ (895 pruebas · solo lo aprobado se ejecuta · registro veraz y sin secretos de formas conocidas · G2 en 2 rondas · 8,4 MB en reposo · `8750278`) |
| F2-U07b | Contenido ajeno (`tainted`), resumen sin resultados y aviso al modelo | ADR-18, CC-09.1, R-3, R-9, R-16 | alto | — | ✅ (918 pruebas · el contenido ajeno pide aprobación · G3 real hecha por el orquestador: encontró y arregló un 400 de AI Studio al cambiar de proveedor a mitad del bucle · 12,5–12,8 MB tras conversar · R-9 de OpenRouter al cerrar la fase · `5e55b60`) |
| F2-U08 | Leer, buscar y listar archivos | RF-07.2 | medio | — | ✅ (857 pruebas · se abre lo que se comprobó: la ruta real tras abrir · la aprobación vale solo para la ruta mostrada · G2 en 2 rondas · en `main`, `b6efdab`) |
| F2-U09 | Crear carpetas, mover, copiar y papelera | RF-05.8, RF-07.2 | alto | — | ✅ (969 pruebas · destino por el padre con `*at` y ruta real comprobada · nunca sobrescribe · papelera con `gio` solo aprobada · G2 en 2 rondas (4 ALTO cerrados) · G3 real · 13,1 MB tras conversar · `9c66ca6`) |
| F2-U10 | Escribir archivos con diff | RF-05.6, RF-07.10 | alto | — | ✅ (1 010 pruebas · se ve el diff entero antes de aprobar · no pisa un archivo que cambió (R-19) · escritura atómica que conserva el modo · `similar` 3.2.1 revisada · G2 en 2 rondas · G3 real en la VPS · 13,1 MB tras conversar · `49df86b`) |
| F2-U11 | `sudo` en el demonio (con `pkexec`) | RF-05.5, RF-05.7, ADR-17 | alto | Prueba real de `pkexec` en tu PC (al final) | ✅ (1 073 pruebas · solo su propia ventana aprueba · se ejecuta lo que mostró la ventana, con `pkexec` y ruta absoluta · ventana cerrada en cualquier salida · G2 en 2 rondas + ronda corta · 8,5 MB · `86b43f9`; flujo real con `pkexec` en la G3 de U12, en tu PC) |
| F2-U12 | Ventana de aprobación de `sudo` (GTK) | RF-05.5 | alto | Contraseña en polkit (instalar `wl-clipboard`) | ⏸ código en `1b47887` (1 102 pruebas ×3 · G2 en 2 rondas: comando siempre entero, con los espacios visibles, y tope de 512 en el demonio · «Ejecutar» solo con la ventana activa 1,5 s) · bitácora ✅ · **G3 real en tu PC, en la sesión de escritorio junto con U13–U16** |
| F2-U13 | Fondo de pantalla, abrir webs y apps, portapapeles | RF-07.3, RF-07.4, RF-07.9, RF-08.8 | medio | Elegir una imagen de fondo | ⏸ G1 ✅ (1 523 ×3) · G2 ✅ en 1 ronda + ronda corta (2 ALTO cerrados: el portapapeles solo dice «vacío» si lo es · lectura incompleta avisada y probada · secretos ocultos al leer el portapapeles · fondo comprobado sobre la ruta real) · 10,4 MB · código en `9334edb` · bitácora ✅ · **G3 en tu PC** |
| F2-U02b | **Arreglo de seguridad:** rutas a través de `/proc/<pid>` (`root`, `cwd`, `fd`) | RF-05, RF-07.2, D-14 | alto | — | ✅ (1 530 pruebas ×3 · lo que sigue tras un enlace mágico de `/proc/<pid>` se niega siempre, y también lo que no se puede mirar allí · SEC probó más de 30 variantes · G2 en 1 ronda + ronda corta · 10,4 MB · `04aa91d` · bitácora ✅ · encontrado en la G2 de U13: `run_command` podía pedir aprobación para leer `secrets.toml` en vez de negarlo) |
| F2-U14 | Música (play, pausa, siguiente) por MPRIS | RF-07.5 | bajo | Poner música | ⏸ G1 ✅ (1 140 pruebas ×3) · G2 ✅ en 2 rondas (8 reproductores como máximo y 3 s en total · «pudo llegar» si una orden no se confirma · aviso de los que no contestaron) · 10,2 MB en reposo · código en `7483ef4` · bitácora ✅ · **G3 con Edge en tu PC** |
| F2-U15 | Volumen, bloquear, suspender, apagar, procesos, batería | RF-08.5, RF-08.7, RF-05.10 | medio | ¿Probar suspender? | partida en **U15a** (volumen, energía, batería) ⏸ G1 ✅ (1 177 ×3) · G2 ✅ en 2 rondas · 10,2 MB · código en `1e4b64a` · bitácora ✅ · **G3 en tu PC** · y **U15b** (procesos con `pidfd`) ⏸ G1 ✅ (1 212 ×3) · G2 ✅ en 2 rondas (los 4 uid deben ser tuyos · D-3 con 21 prefijos · « (protegido)» en la lista) · 10,2 MB · código en `4078c10` · bitácora ✅ · **G3 en tu PC** |
| F2-U16 | Wi-Fi y Bluetooth | RF-08.6 | medio | Auriculares emparejados | ⏸ G1 ✅ (1 266 ×3) · G2 ✅ en 2 rondas (Wi-Fi por `uuid` · Bluetooth con `info` y una sola línea `Paired: yes` · respuestas veraces) · 10,3 MB · código en `181b842` · bitácora ✅ · **G3 en tu PC** |
| F2-U17 | Sesiones de Claude Code (nueva, la última o una anterior) | RF-07.8 | medio | — | ⏸ G1 ✅ (1 358 ×3) · G2 ✅ en 2 rondas + ronda corta (búsqueda por nombre solo si es completa · se vuelve a mirar la carpeta antes de abrir · títulos sin caracteres invisibles · «no hay sesiones» solo si es verdad) · 10,3 MB · código en `f8248cf` + `e3eb38c` · bitácora ✅ · **G3 en tu PC** |
| F2-U18 | Notas y notas "sobre ti" | RF-07.12, RF-04.4 | medio | `glab`, `gh auth login` y `glab auth login` al cerrar | ✅ (1 428 pruebas ×3 · G2 en 3 rondas + ronda corta: el bloque «sobre ti» no puede imitar marcos · secretos ocultos también al listar · aviso «se leerá en todas tus sesiones futuras» · G3 real en la VPS: la nota llega a la sesión siguiente, aprobación con `tainted`, fecha pasada rechazada · 10,3 MB en reposo, 13,4 MB tras conversar · `f589e84` · bitácora ✅ · en tu PC solo falta mirar el cambio de hora) |
| F2-U19 | El demonio recoge a todos sus descendientes (*subreaper*, R-21) | CC-09.10, RF-05 | alto | Ver que Edge y la terminal no dejan zombis | ⏸ G1 ✅ (1 543 ×3 · `reaper` ×5) · G2 ✅ en 1 ronda + ronda corta (registro de hijos propios: nunca se le roba un hijo a tokio ni a la ventana `sudo` · barrido de `/proc` sin bloquear el demonio · clippy prohíbe lanzar procesos sin registro · R-21 cerrado; nuevo riesgo R-22 para F4) · G3 real en la VPS: un `setsid` aprobado cuelga del demonio y se recoge sin zombi · 10,5 MB · código en `811b714` · bitácora ✅ · **en tu PC: apps de escritorio** |
| **FASE 3** | **Voz** | | | P-20 y P-18 | 🔄 arquitectura ✅ (`docs/arquitectura.md` «Fase 3: diseño»: ADR-21 a ADR-26, R-23 a R-35) · decisiones CC-10 ✅ (Whisper Groq por defecto, sin contaminar, con pitido) · plan ✅ (`docs/planes/fase-3.md`, 15 unidades) · **G0 ✅ (2026-11-13)** · una sola excepción `unsafe` documentada (CC-10.6) · F3-U00 ✅ · F3-U01a ✅ · F3-U01d ✅ · F3-U02 ✅ · F3-U03 ✅ · F3-U06a ✅ · ahora F3-U06b |
| F3-U00 | Sin `unsafe` propio y descriptores cerrados al lanzar procesos | ADR-22, R-35 | alto | — | ✅ (1 570 pruebas ×3 · los comandos ya no heredan descriptores del demonio · un solo `unsafe`, documentado y revisado · G2 ✅ en 1 ronda + ronda corta · G3 real en la VPS: el comando solo ve 0, 1, 2 y su propio 3 · `50a7a80` · bitácora ✅) |
| F3-U01a | Ayudante `dayana-stt` (Whisper local en su propio proceso) y su protocolo | RF-02.1, CC-01.3, ADR-21, R-6 | alto | 3 frases de prueba (con P-20) | ✅ (1 631 pruebas ×3 · `whisper-rs` 0.16.0 revisada por SEC, solo en el ayudante · modelo verificado por sha256 · G2 en 1 ronda + re-revisión: 13 de 13 mutaciones detectadas · G3 en la VPS con el modelo real: stdout solo protocolo, ~496 MB en el ayudante, ~13 s por petición (~2 s con `audio_ctx`, se decide con voz real, R-6) · `351a03b` · bitácora ✅ · **falta la prueba con tu voz (C5)**) |
| F3-U01d | Whisper local en el demonio, sección `[voice]` y respaldo | RF-02.1, RF-02.1a, CC-10.1, ADR-23 | alto | — | ✅ (1 696 pruebas ×3 · el demonio lanza y gobierna el ayudante: plazos, cancelar, sin zombis, prioridad baja, sin entorno · respaldo remoto → local con los enfriamientos del router · el «sí / no» siempre en local · G2 en 1 ronda + re-revisión: 38 de 40 mutaciones detectadas, 200 ejecuciones sin fallos · G3 real en la VPS libre: 10 ciclos, memoria ±2 MB, ningún ayudante vivo; con la VPS cargada se pasa del plazo de 20 s (R-6) · `de0addc` · bitácora ✅) |
| F3-U02 | Captura del micrófono e hilo de audio | RF-03.1, ADR-03, R-30 | medio | Probar `pw-record` en tu PC (con y sin `HOME`) | ✅ (1 758 pruebas ×3 · `pw-record` solo desde carpetas del sistema, con entorno mínimo y sin zombis · el micrófono se cierra si algo falla · vigilante R-30: relanza y avisa cada ~5 min con el motivo · avisos «sin audio» y «recuperado» para la isla · G2 en 1 ronda + re-revisión: 82 de 98 mutaciones detectadas, 0 fallos en 120 ejecuciones · `4114339` · bitácora ✅ · **falta la prueba real en tu PC (C8)**) |
| F3-U03 | Detector de voz (Silero VAD) y segmentador | CC-01.2, RF-02.1c, ADR-26 | medio | — | ✅ (1 874 pruebas ×3 · ONNX Runtime de Debian solo desde su ruta fija · Silero verificado por sha256 · frase máxima de 28,9 s y nunca más de 0,32 s de audio previo · aviso «el detector no oye» · G2 en 1 ronda + 2 rondas cortas, aprueban los 5 · G3 real en la VPS: Silero funciona, +42 MB al cargar y ~40 MB que se quedan (la biblioteca no se descarga) · `e74820c` · bitácora ✅ · **falta la prueba con tu voz (C5)**) |
| F3-U05 | Piper: Dayana habla (un `pw-play` por frase) y pitido | RF-02.3, RF-08.1, CC-10.3 | medio | Elegir la voz (P-18) | ⬜ |
| F3-U06a | Filtros, «¿estás ahí?», `parse_answer` y prompt de voz | RF-03.2, RF-05.4, D-7 | alto | — | ✅ (1 787 pruebas ×3 · hecha en paralelo en un worktree y fusionada en `main` · el «sí / no» exige exactamente una clase y ≤ 3 palabras · **nunca se aprueba por voz lo que no se oyó entero** (refina ADR-25) · ninguna variante Unicode da un «sí» falso · G2 en 1 ronda + ronda mínima · `032bb02` (fusión `d5b3e42`) · bitácora ✅) |
| F3-U06b | Bucle de voz: la conversación | RF-03.2, RF-03.3, RF-03.5, RF-08.1, RF-08.2 | medio | — | 🔄 RED ✅ · GREEN ✅ (51 pruebas) · G1 ✅ (1 925 ×3) · G2 ronda 1: R aprueba; SF y TD bloquean (2 ALTO: respuestas rezagadas sin número de turno; `Transcribing` y `Speaking` sin plazo); PT aprueba con 6 huecos (111 de 136 mutaciones detectadas) · decisiones en el plan · **ronda de arreglos 1 en curso** |
| F3-U06c | Bucle de voz: aprobar por voz | RF-05.4, D-4, ADR-25 | alto | — | ⬜ |
| F3-U01b | Whisper remoto: Groq (por defecto) y OpenRouter | RF-02.1, CC-10.1, CC-10.4, R-26 | medio | — | ⬜ |
| F3-U01c | Whisper de NVIDIA por gRPC | RF-02.1, R-28 | alto | Probar una frase con NVIDIA | ⬜ |
| F3-U07a | Núcleo con dos canales (texto y voz), `SetMuted` y `Transcript` | RF-03.4, RF-08.2, CC-10.2 | alto | — | ⬜ |
| F3-U04 | Detector de «Dayana» (el ganador del banco) | RF-03.2, CC-01.6, ADR-15 | alto | **P-20** | ⬜ |
| F3-U07b | Integración de la voz y RAM ≤ 100 MB medida en el PC | RF-02, RF-03, RF-05.4, CC-01 | alto | Pruebas de voz reales en tu PC | ⬜ |
| F3-U08 | Pausa con la pantalla bloqueada (D-6) | D-6, CC-07.3, RF-05.4 | medio | Probar a bloquear | ⬜ |
| **FASE 4** | **Isla y ventana** | | | | ⬜ |
| F4-U01 | Isla mínima en GNOME 48 | RF-03.4, RF-06.2 | alto | Instalar la extensión y cerrar sesión | ⬜ |
| F4-U02 | Isla expandida con todos sus estados | RF-06.2, RF-06.4, RF-08.2 | medio | — | ⬜ |
| F4-U03 | Tarjeta de aprobación en la isla | RF-05.4, RF-05.5 | alto | — | ⬜ |
| F4-U04 | Cerrar apps de forma ordenada desde la isla | RF-07.9 | medio | — | ⬜ |
| F4-U05 | Ventana: Conversación y modo texto | RF-06.1, RF-06.3, RF-08.4 | medio | Aprobar el `.desktop` | ⬜ |
| F4-U06 | Ventana: Historial y Registro | RF-06.1, RF-08.3 | bajo | — | ⬜ |
| F4-U07 | Ventana: Notas | RF-06.1, RF-07.12 | medio | — | ⬜ |
| F4-U08 | Ventana: Ajustes, proveedores y selector de Whisper | RF-01.4, RF-02.1, RF-06.1 | alto | — | ⬜ |
| **FASE 5** | **Meet, Calendar y avisos** | | | | ⬜ |
| F5-U01 | Sistema de avisos (máx. 5) | RF-08.11 | medio | — | ⬜ |
| F5-U02 | Lista de avisos en la isla | RF-06.2, RF-08.11 | bajo | — | ⬜ |
| F5-U03 | Cargador, batería < 30 %, disco y recordatorios, hablados (D-12) | RF-08.11, RF-08.13 | medio | — | ⬜ |
| F5-U04 | Avisos de pipelines fallidas | RF-08.11 | medio | Indicar los repos vigilados | ⬜ |
| F5-U05 | Google Calendar | RF-08.10 | medio | Cliente OAuth + `gcloud` | ⬜ |
| F5-U06 | "¿Qué hay en mi pantalla?" | RF-08.12 | medio | Dar el permiso de captura | ⬜ |
| F5-U07 | Captura del audio de Meet (Tú / Otros) | RF-07.13 | alto | Llamada de prueba | ⬜ |
| F5-U08 | Transcripción de Meet en `~/Documentos/Reuniones` | RF-07.13, RF-06.5 | alto | Llamada real | ⬜ |
| F5-U09 | Resumen y tareas de la reunión a tus notas | RF-08.9 | medio | — | ⬜ |
| F5-U10 | Botón y estados de Meet en la isla | RF-06.5, RF-07.13 | medio | — | ⬜ |
| **FASE 6** | **Instalador** | | | | ⬜ |
| F6-U01 | `dayana --check` + servicio de arranque | CC-05, RF-06.6 | bajo | — | ⬜ |
| F6-U02 | `install.sh` (1): preguntas, lista, paquetes, compilación | CC-05 | alto | — | ⬜ |
| F6-U03 | `install.sh` (2): modelos, configuración, servicio, extensión | CC-05, RF-06.6 | alto | Ejecutar el instalador y cerrar sesión | ⬜ |
| F6-U04 | `install.sh --uninstall` (opcional) | — | medio | — | ⬜ |
