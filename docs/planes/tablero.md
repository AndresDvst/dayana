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
| **FASE 1** | **Núcleo: 3 proveedores con respaldo + modo texto** | | | Aprobar el `push` · prueba real tras el cierre (opcional) | ✅ cerrada (nota 4,3/5 · 535 pruebas · 9,0 MB) · `push` pendiente |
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
| **FASE 2** | **Herramientas del PC con aprobaciones** | | | Antes: bloque B (`gh`, `glab`) | ⬜ |
| F2-U01 | Reglas de riesgo: lo crítico sin aprobar no compila | RF-05.1–05.4 | alto | — | ⬜ |
| F2-U02 | Ejecutor de comandos (tiempo límite, salida, cancelar) | RF-07.1 | alto | — | ⬜ |
| F2-U03 | Máquina de aprobaciones (caducan a los 2 min y a los 5 en `sudo`) | RF-05.1, RF-05.3, RF-05.4 | alto | — | ⬜ |
| F2-U04 | Aprobaciones por D-Bus y s/N en la terminal | RF-05.4 | alto | — | ⬜ |
| F2-U05 | Comandos con la lista negra (D-1) | RF-07.1, RF-07.6, RF-07.7, RF-07.11 | alto | — | ⬜ |
| F2-U06 | Bucle con herramientas + registro de acciones | RF-05, RF-08.3 | alto | Prueba real con AI Studio | ⬜ |
| F2-U07 | Rutas protegidas + leer, buscar y listar archivos | RF-07.2 | alto | — | ⬜ |
| F2-U08 | Crear, mover y copiar; escribir con diff; papelera | RF-05.6, RF-05.8, RF-07.10 | alto | — | ⬜ |
| F2-U09 | `sudo` en el demonio (con `pkexec`) | RF-05.5, RF-05.7 | alto | — | ⬜ |
| F2-U10 | Ventana de aprobación de `sudo` | RF-05.5 | alto | Contraseña en el diálogo del sistema | ⬜ |
| F2-U11 | Fondo de pantalla, abrir webs y apps, portapapeles | RF-07.3, RF-07.4, RF-07.9, RF-08.8 | medio | — | ⬜ |
| F2-U12 | Música (play, pausa, siguiente) por MPRIS | RF-07.5 | bajo | — | ⬜ |
| F2-U13 | Volumen, bloquear, suspender, apagar, procesos, batería | RF-08.5, RF-08.7, RF-05.10 | medio | — | ⬜ |
| F2-U14 | Wi-Fi y Bluetooth | RF-08.6 | medio | — | ⬜ |
| F2-U15 | Sesiones de Claude Code (nueva, la última o una anterior) | RF-07.8 | medio | — | ⬜ |
| F2-U16 | Notas y notas "sobre ti" | RF-07.12, RF-04.4 | bajo | `gh` y `glab auth login` | ⬜ |
| **FASE 3** | **Voz** | | | | ⬜ |
| F3-U01 | Whisper local bajo demanda (cargar y liberar) + selector de Whisper | RF-02.1, CC-01.3 | alto | Aprobar la descarga de modelos | ⬜ |
| F3-U01b | Whisper remoto: Groq y OpenRouter (respaldo local) | RF-02.1 | medio | — | ⬜ |
| F3-U01c | Whisper de NVIDIA por gRPC (respaldo local) | RF-02.1 | alto | Clave de NVIDIA | ⬜ |
| F3-U02 | Captura del micrófono + búfer circular | RF-03.1 | medio | — | ⬜ |
| F3-U03 | Detector de voz (VAD) | CC-01.2 | medio | — | ⬜ |
| F3-U04 | Detector de "Dayana" (el ganador del banco) | CC-01.6, RF-03.2 | alto | — | ⬜ |
| F3-U05 | Piper: Dayana habla | RF-02.3, RF-08.1 | medio | Elegir la voz (P-18) | ⬜ |
| F3-U06 | Bucle de voz: "¿estás ahí?", "para", "sí / no" | RF-03.2, RF-03.3, RF-03.5, RF-05.4 | alto | — | ⬜ |
| F3-U07 | Integración de la voz + RAM ≤ 100 MB medida | RF-03, CC-01 | alto | Pruebas de voz reales | ⬜ |
| F3-U08 | Pausa con la pantalla bloqueada (D-6) | RF-05.4 | medio | Probar a bloquear | ⬜ |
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
