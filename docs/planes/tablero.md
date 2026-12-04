# Tablero de Dayana

> Se muestra **al final de cada mensaje** al usuario. **Solo tiene lo que está abierto**, una fila por issue de GitHub (`#n`). Si no coinciden, manda el issue (CLAUDE.md §13).
> - Cuando un issue se cierra, su fila sale del tablero.
> - Lo anterior al 2026-12-04 está en [`tablero-historico.md`](tablero-historico.md).
> - Estados: ⬜ pendiente · 🔄 en curso · ⏸ esperando a Andrés · ❌ bloqueado. E1 a E4 son las sesiones empleadas que lo llevan; la orquestadora fusiona en `main`.

| Issue | Qué | Prioridad | Tú | Estado |
|---|---|---|---|---|
| **WINDOWS** | **Va primero.** Fase W aprobada en el G0 (#4): `docs/planes/fase-W.md` | | | |
| #32 W-05 | Tubería con nombre: DACL, nonce y digest (RNF-04) | alta | — | 🔄 E1 (los 2 ALTO arreglados; 8 instancias 18/18 en el PC; G1 y re-revisión) |
| #34 W-06b | Ventana Slint mínima con aprobación protegida | alta | — | 🔄 A+B en main (dcf8fe9); C tras W-05 (E4) |
| #35 M-RAM | Medir la RAM de Slint en el PC | alta | — | ⬜ orquestadora (SSH al PC; cuando la ventana arranque, tras la tanda C) |
| #37 W-07b | run_command: barrera completa y fallo cerrado | — | — | 🔄 E2 (T1: A1 cerrado en el PC con la ronda 5, denegando WinSta0 al marcador; arregla 2 pruebas y LISTA de T1) |
| #38 W-08a | --shell-op (papelera y open) y sudo con UAC | alta | — | ⬜ E2 (con `winget install` por UAC) |
| #39 W-08b | Bandeja, toast e icono .ico | media | — | ⬜ E1 |
| #40 W-08c | install.ps1 básico: ACL, clave Run y binarios | alta | — | 🔄 E4 (RED con el #78 primero; decisiones del #40 aceptadas) |
| #41 W-09a | Audio WASAPI, bloqueo y onnxruntime por ruta | alta | — | 🔄 partes 1 y 2a en main (probadas en el PC); 2b con E3 |
| #42 W-09b | Whisper y Piper con barrera | alta | — | ⬜ E3 |
| #43 W-10a | Isla de Windows siempre visible y su posición (PN-8) | alta | — | ⬜ E3 |
| #45 W-10c | Fondo, captura, cerrar procesos y wt | media | — | ⬜ E2 |
| #46 W-11a | Ventana: historial y notas | media | — | ⬜ E1 |
| #47 W-11b | Ventana: acciones, ajustes, acento, adjuntos y posición de la isla | media | — | ⬜ E1 |
| #48 W-12a | Meet con loopback por proceso | media | — | ⬜ E4 |
| #49 W-12b | Wi-Fi y Bluetooth | baja | — | 🔄 E3 (desbloqueada: W-10b en main) |
| #50 W-12c | pdftotext en Windows con barrera | baja | — | ⬜ E2 |
| #52 W-13b | install.ps1 completo: descargas, modelos y preguntas | media | — | ⬜ E4 (tras W-08c; análisis ya) |
| #70 | W-07a: hallazgos BAJO aplazados de la G2 (política de Windows) | baja | — | ⬜ E2 |
| #77 | Dictado de la ventana: decir «No hay memoria para entenderte ahora» cuando falta RAM para Whisper local | baja | — | ⬜ |
| #78 | Las carpetas de datos de Windows no llevan la ACE de OWNER RIGHTS: un hijo con la barrera podría cambiar su DACL | alta | — | 🔄 E4 (dentro de W-08c; confirmado en el PC) |
| #79 | D-95 en Windows: carpetas por encima de la carpeta comprobada y unidades de red mapeadas | media | — | ⬜ |
| #80 | W-09a: hallazgos MEDIO y BAJO de la G2 (parte 2a) | media | — | ⬜ |
| #81 | W-08c: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #82 | W-07b: hallazgos MEDIO y BAJO de la G2 | baja | — | ⬜ |
| #83 | W-10b: hallazgos MEDIO y BAJO de la G2 (parte 2) | baja | — | ⬜ |
| #84 | W-05: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| **ARREGLOS DE LA G3** | **Del 2026-11-27** (`docs/guias/resultados-PC-2026-11-27.md`) | | | |
| #10 AR-04 | DeepSeek pone los datos en el campo equivocado (reabierto) | alta | Lanzar la sonda (orden en el #10) | ⏸ fusionado (34ff86b); falta la sonda real |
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
