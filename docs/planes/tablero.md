# Tablero de Dayana

> Se muestra **al final de cada mensaje** al usuario. **Solo tiene lo que está abierto**, una fila por issue de GitHub (`#n`). Si no coinciden, manda el issue (CLAUDE.md §13).
> - Cuando un issue se cierra, su fila sale del tablero.
> - Lo anterior al 2026-12-04 está en [`tablero-historico.md`](tablero-historico.md).
> - Estados: ⬜ pendiente · 🔄 en curso · ⏸ esperando a Andrés · ❌ bloqueado. E1 a E4 son las sesiones empleadas que lo llevan; la orquestadora fusiona en `main`.

| Issue | Qué | Prioridad | Tú | Estado |
|---|---|---|---|---|
| **WINDOWS** | **Va primero.** Fase W aprobada en el G0 (#4): `docs/planes/fase-W.md` | | | |
| #37 W-07b | run_command: barrera completa y fallo cerrado | — | — | ⏸ PARADA. T2-T4: el fallo de win_real era de la prueba (enlaces duros de System32); falta la G1 y win_real en el PC |
| #38 W-08a | --shell-op (papelera y open) y sudo con UAC | alta | — | ⏸ PARADA. Parte 1: G2 bloqueada por 2 ALTO (OpenUrl, winget_exe); parte 2 en RED (wip). Decisión pendiente: lista blanca de extensiones para open |
| #42 W-09b | Whisper y Piper con barrera | alta | — | ⏸ PARADA (VPS). Pasos 0-0c hechos, 24/24 en el PC; el paso 1, tras W-10a C; el resto, tras W-07b |
| #43 W-10a | Isla de Windows siempre visible y su posición (PN-8) | alta | — | ⏸ PARADA (VPS). Tanda A ✅ (G2 sin CRÍTICO; MEDIO/BAJO en #100); B1 (proceso --island) en RED a medias (wip); después B2 y C |
| #97 W-10d | W-10d · Posición de la isla de Windows en Ajustes (PN-8), sacada de W-10a | media | — | ⬜ E3 (sale de W-10a) |
| #45 W-10c | Fondo, captura, cerrar procesos y wt | media | — | ⬜ E2 |
| #46 W-11a | Ventana: historial y notas | media | — | ⏸ espera a W-10a |
| #47 W-11b | Ventana: acciones, ajustes, acento, adjuntos y posición de la isla | media | — | ⬜ E1 |
| #48 W-12a | Meet con loopback por proceso | media | — | ⏸ PARADA (VPS). Tanda A: RED+GREEN hechas; G2 con 1 ALTO (el loopback muerto no se detecta) → arreglo, G1 y re-revisión al volver; la tanda B, tras W-09b y W-10a |
| #50 W-12c | pdftotext en Windows con barrera | baja | — | ⏸ PARADA (E1). Análisis hecho; la RED al volver |
| #88 W-13b-2 | install.ps1: descargas de terceros y modelos con sha256 fijado | media | Decidir el origen de Piper (R-146), la versión de ORT y qué hacer si falla una descarga | ⬜ tras W-09b y W-12c |
| #70 | W-07a: hallazgos BAJO aplazados de la G2 (política de Windows) | baja | — | ⬜ E2 |
| #77 | Dictado de la ventana: decir «No hay memoria para entenderte ahora» cuando falta RAM para Whisper local | baja | — | ⏸ LISTA (E1): falta la fusión con su G1 (solo Linux) |
| #79 | D-95 en Windows: carpetas por encima de la carpeta comprobada y unidades de red mapeadas | media | — | ⬜ |
| #80 | W-09a: hallazgos MEDIO y BAJO de la G2 (parte 2a) | media | — | ⬜ |
| #81 | W-08c: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #82 | W-07b: hallazgos MEDIO y BAJO de la G2 | baja | — | ⬜ |
| #83 | W-10b: hallazgos MEDIO y BAJO de la G2 (parte 2) | baja | — | ⬜ |
| #84 | W-05: hallazgos MEDIO y BAJO de la G2 | media | — | 🔄 parte en main (Refs, 28/28 en el PC); quedan hallazgos |
| #85 | Barrera de Windows: integridad Baja para las órdenes sin aprobación (mixta) | media | — | ⬜ tras W-07b T2-T4 y antes de la G3 de Windows (decidido); primero la sonda en el PC |
| #86 | W-09a 2b: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #87 | W-12b: hallazgos MEDIO y BAJO de la G2 (parte 2) | baja | — | ⬜ |
| #89 | W-09b: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #91 | W-08b: hallazgos MEDIO y BAJO de la G2 | media | — | 🔄 parte en main (Refs); quedan hallazgos |
| #93 | W-13b-1: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #94 | W-06b tanda C: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #95 | Prueba intermitente en Wine: the_real_ram_has_a_total_and_the_available_fits_in_it | baja | — | ⬜ |
| #100 | W-10a: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #101 | W-12a: hallazgos MEDIO y BAJO de la G2 (tanda A) | media | — | ⬜ |
| #102 | #77: hallazgos MEDIO y BAJO de la G2 | baja | — | ⬜ |
| **ARREGLOS DE LA G3** | **Del 2026-11-27** (`docs/guias/resultados-PC-2026-11-27.md`) | | | |
| #10 AR-04 | DeepSeek pone los datos en el campo equivocado (reabierto) | alta | Lanzar la sonda (orden en el #10) | ⏸ fusionado (34ff86b); falta la sonda real |
| #11 AR-16 | La isla deja avisos al desactivarla y activarla (resto) | media | Comprobarlo cuando haya Linux | ⬜ |
| #12 AR-18 | Medir si la RAM vuelve a reposo tras hablar | media | Medirlo cuando haya Linux | ⬜ |
| #13 AR-01 | Meet sin micrófono: aplicar el `.conf` y una llamada real | alta | Cuando haya Linux | ⏸ |
| #15 | G3 de Linux en el PC (en pausa) | media | Cuando haya Linux | ⏸ |
| **CÓDIGO ABIERTO** | **Reglas para contribuir** (`docs/planes/codigo-abierto.md`) | | | |
| #16 | Licencia, NOTICE, CONTRIBUTING, README en inglés, SECURITY y plantillas | media | Correo corporativo para el código de conducta | ⏸ fusionado (4cac41b); falta el contacto |
| #96 | Publicar Dayana como código abierto en `AndresDvst/dayana`: historia completa limpiada (filter-repo), CLA, el público pasa a principal | alta | Aprobar instalar `git-filter-repo`; el correo corporativo; el visto bueno final | 🔄 pasada 1 ✅ · historia limpiada ✅ · pasada 2 ✅ («se puede publicar») · falta el correo corporativo y tu visto bueno |
| #99 | README público: presentación, instalación con un comando (`curl`/`irm`), redes y donaciones | media | Pasar los enlaces de redes y donaciones | ⬜ opencode |
| **LINUX · FASE 6** | **Instalador de Linux** (`docs/planes/fase-6.md`), rehecho en el #18 y **aprobado en el G0 (#54)** | | | |
| #55 F6-U01 | `dayana --check`, unidad de systemd y Piper en `/opt` | alta | — | ⬜ (G0 ✅; tras Windows o cuando quede una empleada libre) |
| #56 F6-U02a | install.sh: estructura, apt, compilación y binarios | alta | — | ⬜ (G0 ✅; tras Windows o cuando quede una empleada libre) |
| #57 F6-U02b | install.sh: preguntas y secretos en 600 | alta | — | ⬜ (G0 ✅; tras Windows o cuando quede una empleada libre) |
| #58 F6-U03a | install.sh: descargas con sha256 y Piper en `/opt` | alta | — | ⬜ (G0 ✅; tras Windows o cuando quede una empleada libre) |
| #59 F6-U02c | install.sh: escritorio, GNOME 48 y RAM con `dayana --detect` | media | — | ⬜ (G0 ✅; tras Windows o cuando quede una empleada libre) |
| #60 F6-U03b | install.sh: PipeWire, servicio, extensión de la isla y README | alta | — | ⬜ (G0 ✅; tras Windows o cuando quede una empleada libre) |
| #61 F6-U04 | install.sh --uninstall | media | — | ⬜ (G0 ✅; tras Windows o cuando quede una empleada libre) |
| #62 F6-cierre | Cierre de la fase 6 y G3 en el PC con Linux | media | — | ⬜ (G0 ✅; tras Windows o cuando quede una empleada libre) |
