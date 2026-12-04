# Tablero de Dayana

> Se muestra **al final de cada mensaje** al usuario. **Solo tiene lo que está abierto**, una fila por issue de GitHub (`#n`). Si no coinciden, manda el issue (CLAUDE.md §13).
> - Cuando un issue se cierra, su fila sale del tablero.
> - Lo anterior al 2026-12-04 está en [`tablero-historico.md`](tablero-historico.md).
> - Estados: ⬜ pendiente · 🔄 en curso · ⏸ esperando a Andrés · ❌ bloqueado. E1 a E4 son las sesiones empleadas que lo llevan; la orquestadora fusiona en `main`.

| Issue | Qué | Prioridad | Tú | Estado |
|---|---|---|---|---|
| **WINDOWS** | **Va primero.** Fase W aprobada en el G0 (#4): `docs/planes/fase-W.md` | | | |
| #34 W-06b | Ventana Slint mínima con aprobación protegida | alta | — | 🔄 A+B en main; C en marcha (E4) |
| #35 M-RAM | Medir la RAM de Slint en el PC | alta | — | ⬜ orquestadora (SSH al PC; cuando la ventana arranque, tras la tanda C) |
| #37 W-07b | run_command: barrera completa y fallo cerrado | — | — | 🔄 T1 en main (241/241 en el PC); T2 aprobada, trae main; T3 en GREEN (E2) |
| #38 W-08a | --shell-op (papelera y open) y sudo con UAC | alta | — | ⬜ E2 (con `winget install` por UAC) |
| #39 W-08b | Bandeja, toast e icono .ico | media | — | 🔄 E1 (decisiones cerradas; .ico con rsvg-convert) |
| #40 W-08c | install.ps1 básico: ACL, clave Run y binarios | alta | — | 🔄 E4 (en el PC: sonda 32/0 y `-WhatIf` completo; trae main por un choque en lib.rs y re-LISTA) |
| #41 W-09a | Audio WASAPI, bloqueo y onnxruntime por ruta | alta | — | 🔄 partes 1 y 2a en main; 2b: E3 trae main (con T1) y re-LISTA |
| #42 W-09b | Whisper y Piper con barrera | alta | — | 🔄 E3 (pasos 0-0c hechos y 24/24 en el PC; el resto espera a W-07b) |
| #43 W-10a | Isla de Windows siempre visible y su posición (PN-8) | alta | — | ⬜ E3 |
| #45 W-10c | Fondo, captura, cerrar procesos y wt | media | — | ⬜ E2 |
| #46 W-11a | Ventana: historial y notas | media | — | ⬜ E1 |
| #47 W-11b | Ventana: acciones, ajustes, acento, adjuntos y posición de la isla | media | — | ⬜ E1 |
| #48 W-12a | Meet con loopback por proceso | media | — | ⬜ E4 |
| #49 W-12b | Wi-Fi y Bluetooth | baja | — | 🔄 E3 (causa hallada: el MTA muere entre llamadas (#90); arreglo y error 6 → «Bluetooth apagado» en marcha) |
| #90 | Windows: la 2.ª llamada a WinRT (radios, SMTC) puede caer con 0xC0000005 porque el MTA muere entre llamadas (afecta a W-10b en main) | alta | — | 🔄 E3 (se arregla en W-12b con CoIncrementMTAUsage) |
| #50 W-12c | pdftotext en Windows con barrera | baja | — | ⬜ E2 |
| #52 W-13b-1 | install.ps1: preguntas de CC-05, claves, aviso de RAM, AUMID y desinstalación completa | media | — | 🔄 E4 (se fusiona después de W-08b, por el `.ico`) |
| #88 W-13b-2 | install.ps1: descargas de terceros y modelos con sha256 fijado | media | Decidir el origen de Piper (R-146), la versión de ORT y qué hacer si falla una descarga | ⬜ tras W-09b y W-12c |
| #70 | W-07a: hallazgos BAJO aplazados de la G2 (política de Windows) | baja | — | ⬜ E2 |
| #77 | Dictado de la ventana: decir «No hay memoria para entenderte ahora» cuando falta RAM para Whisper local | baja | — | ⬜ |
| #78 | Las carpetas de datos de Windows no llevan la ACE de OWNER RIGHTS: un hijo con la barrera podría cambiar su DACL | alta | — | 🔄 E4 (arreglado en W-08c; se fusiona con ella) |
| #79 | D-95 en Windows: carpetas por encima de la carpeta comprobada y unidades de red mapeadas | media | — | ⬜ |
| #80 | W-09a: hallazgos MEDIO y BAJO de la G2 (parte 2a) | media | — | ⬜ |
| #81 | W-08c: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #82 | W-07b: hallazgos MEDIO y BAJO de la G2 | baja | — | ⬜ |
| #83 | W-10b: hallazgos MEDIO y BAJO de la G2 (parte 2) | baja | — | ⬜ |
| #84 | W-05: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #85 | Barrera de Windows: integridad Baja para las órdenes sin aprobación (mixta) | media | Decidir cuándo | ⬜ |
| #86 | W-09a 2b: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #87 | W-12b: hallazgos MEDIO y BAJO de la G2 (parte 2) | baja | — | ⬜ |
| #89 | W-09b: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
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
