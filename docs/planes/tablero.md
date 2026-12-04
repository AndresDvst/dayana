# Tablero de Dayana

> Se muestra **al final de cada mensaje** al usuario. **Solo tiene lo que está abierto**, una fila por issue de GitHub (`#n`). Si no coinciden, manda el issue (CLAUDE.md §13).
> - Cuando un issue se cierra, su fila sale del tablero.
> - Lo anterior al 2026-12-04 está en [`tablero-historico.md`](tablero-historico.md).
> - Estados: ⬜ pendiente · 🔄 en curso · ⏸ esperando a Andrés · ❌ bloqueado. E1 a E4 son las sesiones empleadas que lo llevan; la orquestadora fusiona en `main`.

| Issue | Qué | Prioridad | Tú | Estado |
|---|---|---|---|---|
| **WINDOWS** | **Va primero.** Fase W aprobada en el G0 (#4): `docs/planes/fase-W.md` | | | |
| #76 | En Windows real dayana.exe no arranca: TokenElevation da ERROR_BAD_LENGTH (24) | alta | — | 🔄 fusionada en local (G1 en curso); falta probar con el UAC activo |
| #32 W-05 | Tubería con nombre: DACL, nonce y digest (RNF-04) | alta | — | ⬜ E1 |
| #34 W-06b | Ventana Slint mínima con aprobación protegida | alta | — | 🔄 A+B en main (dcf8fe9); C tras W-05 (E4) |
| #35 M-RAM | Medir la RAM de Slint en el PC | alta | — | ⬜ orquestadora (SSH al PC; cuando la ventana arranque, tras la tanda C) |
| #37 W-07b | run_command: barrera completa y fallo cerrado | alta | — | 🔄 E2 (desbloqueada: W-04c en main) |
| #38 W-08a | --shell-op (papelera y open) y sudo con UAC | alta | — | ⬜ E2 (con `winget install` por UAC) |
| #39 W-08b | Bandeja, toast e icono .ico | media | — | ⬜ E1 |
| #40 W-08c | install.ps1 básico: ACL, clave Run y binarios | alta | — | ⏸ E4 en pausa (análisis hecho, en el #40; sigue la RED con #78) |
| #41 W-09a | Audio WASAPI, bloqueo y onnxruntime por ruta | alta | — | ⏸ E3 en pausa (parte 1 hecha; sigue la RED de 2a) |
| #42 W-09b | Whisper y Piper con barrera | alta | — | ⬜ E3 |
| #43 W-10a | Isla de Windows siempre visible y su posición (PN-8) | alta | — | ⬜ E3 |
| #44 W-10b | Música, volumen, energía y apagado | media | — | ⏸ E3 en pausa (RED hecha, 35068c4; sigue la GREEN) |
| #45 W-10c | Fondo, captura, cerrar procesos y wt | media | — | ⬜ E2 |
| #46 W-11a | Ventana: historial y notas | media | — | ⬜ E1 |
| #47 W-11b | Ventana: acciones, ajustes, acento, adjuntos y posición de la isla | media | — | ⬜ E1 |
| #48 W-12a | Meet con loopback por proceso | media | — | ⬜ E4 |
| #49 W-12b | Wi-Fi y Bluetooth | baja | — | ⏸ E3 en pausa (main traído; sigue la RED) |
| #50 W-12c | pdftotext en Windows con barrera | baja | — | ⬜ E2 |
| #51 W-13a | Detección común y tope de RAM | media | — | 🔄 fusionada en local; G1 de `main` en curso |
| #52 W-13b | install.ps1 completo: descargas, modelos y preguntas | media | — | ⬜ E4 (tras W-08c; análisis ya) |
| #70 | W-07a: hallazgos BAJO aplazados de la G2 (política de Windows) | baja | — | ⬜ E2 |
| #77 | Dictado de la ventana: decir «No hay memoria para entenderte ahora» cuando falta RAM para Whisper local | baja | — | ⬜ |
| #78 | Las carpetas de datos de Windows no llevan la ACE de OWNER RIGHTS: un hijo con la barrera podría cambiar su DACL | alta | — | ⏸ E4 en pausa (dentro de W-08c) |
| **ARREGLOS DE LA G3** | **Del 2026-11-27** (`docs/guias/resultados-PC-2026-11-27.md`) | | | |
| #10 AR-04 | DeepSeek pone los datos en el campo equivocado (reabierto) | alta | Lanzar la sonda (orden en el #10) | ⏸ fusionado (34ff86b); falta la sonda real |
| #74 | Un comodín en la carpeta da Allow sobre secrets.toml en la política de Linux (hoy sin explotar: bash -f y Landlock) | media | — | ⬜ E2 (tras W-07a) |
| #11 AR-16 | La isla deja avisos al desactivarla y activarla (resto) | media | Comprobarlo cuando haya Linux | ⬜ |
| #12 AR-18 | Medir si la RAM vuelve a reposo tras hablar | media | Medirlo cuando haya Linux | ⬜ |
| #13 AR-01 | Meet sin micrófono: aplicar el `.conf` y una llamada real | alta | Cuando haya Linux | ⏸ |
| #15 | G3 de Linux en el PC (en pausa) | media | Cuando haya Linux | ⏸ |
| **CÓDIGO ABIERTO** | **Reglas para contribuir** (`docs/planes/codigo-abierto.md`) | | | |
| #16 | Licencia, NOTICE, CONTRIBUTING, README en inglés, SECURITY y plantillas | media | Correo corporativo para el código de conducta | ⏸ fusionado (4cac41b); falta el contacto |
| **LINUX · FASE 6** | **Instalador de Linux** (`docs/planes/fase-6.md`), rehecho en el #18 | | | |
| #54 F6-G0 | Aprobar el plan del instalador de Linux y la duda D-F6-1 | media | Aprobar el plan | ⏸ |
| #55 F6-U01 | `dayana --check`, unidad de systemd y Piper en `/opt` | alta | — | ⏸ espera el G0 (#54) |
| #56 F6-U02a | install.sh: estructura, apt, compilación y binarios | alta | — | ⏸ espera el G0 (#54) |
| #57 F6-U02b | install.sh: preguntas y secretos en 600 | alta | — | ⏸ espera el G0 (#54) |
| #58 F6-U03a | install.sh: descargas con sha256 y Piper en `/opt` | alta | — | ⏸ espera el G0 (#54) |
| #59 F6-U02c | install.sh: escritorio, GNOME 48 y RAM con `dayana --detect` | media | — | ⏸ espera el G0 (#54) |
| #60 F6-U03b | install.sh: PipeWire, servicio, extensión de la isla y README | alta | — | ⏸ espera el G0 (#54) |
| #61 F6-U04 | install.sh --uninstall | media | — | ⏸ espera el G0 (#54) |
| #62 F6-cierre | Cierre de la fase 6 y G3 en el PC con Linux | media | — | ⏸ espera el G0 (#54) |
