# Tablero de Dayana

> Se muestra **al final de cada mensaje** al usuario. **Solo tiene lo que está abierto**, una fila por issue de GitHub (`#n`). Si no coinciden, manda el issue (CLAUDE.md §13).
> - Cuando un issue se cierra, su fila sale del tablero.
> - Lo anterior al 2026-12-04 está en [`tablero-historico.md`](tablero-historico.md).
> - Estados: ⬜ pendiente · 🔄 en curso · ⏸ esperando a Andrés · ❌ bloqueado. E1 a E4 son las sesiones empleadas que lo llevan; la orquestadora fusiona en `main`.

| Issue | Qué | Prioridad | Tú | Estado |
|---|---|---|---|---|
| **WINDOWS** | **Va primero.** Fase W aprobada en el G0 (#4): `docs/planes/fase-W.md` | | | |
| #24 W-00 | Cadena de compilación de Windows en la VPS | alta | — | ⬜ lista para empezar E1 |
| #25 W-01a | Mover lo de Linux a platform/linux (dayana) | alta | — | ⬜ E1 |
| #26 W-01b | Mover lo de Linux a platform/linux (voz, ui, stt) | alta | — | ⬜ E1 |
| #27 W-02a | Costuras: write_atomic, Paths y rutas protegidas | alta | — | ⬜ E1 |
| #28 W-02b | Source sin AsFd | media | — | ⬜ E3 |
| #29 W-03 | Crate dayana-win32: DPAPI, DACL al crear y MARKER_SID | alta | — | ⬜ E2 |
| #30 W-07s | Pico de la barrera (token de 7 SID) en el PC | crítica | Probarlo en el PC | ⬜ E2 |
| #31 W-04 | Demonio en Windows en modo texto | alta | — | ⬜ E1 |
| #32 W-05 | Tubería con nombre: DACL, nonce y digest (RNF-04) | alta | — | ⬜ E1 |
| #33 W-06a | Textos de la interfaz en dayana-common | media | — | ⬜ E3 |
| #34 W-06b | Ventana Slint mínima con aprobación protegida | alta | — | ⬜ E1 |
| #35 M-RAM | Medir la RAM de Slint en el PC | alta | Probarlo en el PC | ⬜ |
| #36 W-07a | Lista negra, rutas protegidas y normalización de Windows | alta | — | ⬜ E2 |
| #37 W-07b | run_command: barrera completa y fallo cerrado | alta | — | ⬜ |
| #38 W-08a | --shell-op (papelera y open) y sudo con UAC | alta | — | ⬜ |
| #39 W-08b | Bandeja, toast e icono .ico | media | — | ⬜ E1 |
| #40 W-08c | install.ps1 básico: ACL, clave Run y binarios | alta | — | ⬜ E1 |
| #41 W-09a | Audio WASAPI, bloqueo y onnxruntime por ruta | alta | — | ⬜ |
| #42 W-09b | Whisper y Piper con barrera | alta | — | ⬜ |
| #43 W-10a | Isla de Windows siempre visible y su posición (PN-8) | alta | — | ⬜ |
| #44 W-10b | Música, volumen, energía y apagado | media | — | ⬜ E4 |
| #45 W-10c | Fondo, captura, cerrar procesos y wt | media | — | ⬜ |
| #46 W-11a | Ventana: historial y notas | media | — | ⬜ |
| #47 W-11b | Ventana: acciones, ajustes, acento, adjuntos y posición de la isla | media | — | ⬜ |
| #48 W-12a | Meet con loopback por proceso | media | — | ⬜ |
| #49 W-12b | Wi-Fi y Bluetooth | baja | — | ⬜ E4 |
| #50 W-12c | pdftotext en Windows con barrera | baja | — | ⬜ |
| #51 W-13a | Detección común y tope de RAM | media | — | ⬜ |
| #52 W-13b | install.ps1 completo: descargas, modelos y preguntas | media | — | ⬜ |
| #5 PN-5 | Elegir el color de acento de la ventana y la isla | baja | — | ⬜ E4 |
| #6 PN-6 | La carita de Dayana como icono de la app | baja | — | ⬜ E3 |
| #7 PN-7 | Icono del tipo de archivo en la burbuja del adjunto | baja | — | ⬜ E3 |
| #23 PN-8 | Elegir en Ajustes la posición de la isla (arriba, derecha, abajo o izquierda) | media | — | ⬜ E4 |
| **ARREGLOS DE LA G3** | **Del 2026-11-27** (`docs/guias/resultados-PC-2026-11-27.md`) | | | |
| #8 AR-24 | No se puede adjuntar un PDF desde la ventana | alta | — | ⬜ E2 |
| #9 AR-25 | Los puntos de «escribiendo» no se mueven: error en el CSS | media | — | ⬜ E2 |
| #10 AR-04 | DeepSeek pone los datos en el campo equivocado (reabierto) | alta | — | ⬜ E2 |
| #11 AR-16 | La isla deja avisos al desactivarla y activarla (resto) | media | Comprobarlo cuando haya Linux | ⬜ |
| #12 AR-18 | Medir si la RAM vuelve a reposo tras hablar | media | Medirlo cuando haya Linux | ⬜ |
| #13 AR-01 | Meet sin micrófono: aplicar el `.conf` y una llamada real | alta | Cuando haya Linux | ⏸ |
| #15 | G3 de Linux en el PC (en pausa) | media | Cuando haya Linux | ⏸ |
| **CÓDIGO ABIERTO** | **Reglas para contribuir** (`docs/planes/codigo-abierto.md`) | | | |
| #16 | Licencia, NOTICE, CONTRIBUTING, README en inglés, SECURITY y plantillas | media | — | ⬜ E3 |
| #21 | Quitar los datos personales de los archivos del repositorio | media | — | ⬜ E3 |
| **MULTI-SO** | **Windows → Linux → macOS** | | | |
| #17 | Documentos `PROGRESO-*.md` | media | — | ⬜ E3 |
| #18 | Rehacer el plan del instalador para multi-SO | media | — | ⬜ E4 |
| **OTROS** | | | | |
| #19 | Limpieza a medias del carril 1 (worktree `carril1-limpieza`) | baja | Terminar o descartar | ⏸ |
