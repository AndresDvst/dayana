# Tablero de Dayana

> Se muestra **al final de cada mensaje** al usuario. **Solo tiene lo que está abierto**, una fila por issue de GitHub (`#n`). Si no coinciden, manda el issue (CLAUDE.md §13).
> - Cuando un issue se cierra, su fila sale del tablero.
> - Lo anterior al 2026-12-04 está en [`tablero-historico.md`](tablero-historico.md).
> - Estados: ⬜ pendiente · 🔄 en curso · ⏸ esperando a Andrés · ❌ bloqueado.

| Issue | Qué | Prioridad | Tú | Estado |
|---|---|---|---|---|
| **WINDOWS** | **Va primero.** Fase W aprobada en el G0 (#4): `docs/planes/fase-W.md` | | | |
| #105 G3-E1 | G3 de la entrega 1 de Windows en el PC | alta | Por la mañana: instalar con `install.ps1` (UAC) y los puntos a mano de la guía | 🔄 Esta noche: S1 ✅ (con registro, #106), S2 ✅, S3 ✅, S13 ✅ (misma sesión) y RAM ✅ 38 MB; **#104 y #106 ✅ en main** (sin consolas, clave Run con `--pipe`) (`docs/guias/resultados-PC-2026-12-05.md`). S8, S10, S12 y S14, tras las partes 2-4 de W-08a |
| #38 W-08a | --shell-op (papelera y open) y sudo con UAC | alta | Mañana: la papelera (con diálogo), runas aceptar/cancelar/tiempo, abrir https y la papelera sin papelera | 🔄 Partes 1 y 2 ✅, parte 3 **tandas A y B** ✅ en main (73631a3: abrir y papelera por `--shell-op`; sudo y winget por UAC con la excepción acotada de WindowsApps; PC 18/18 y 3/3). Siguen la tanda C (ventana `--sudo`) y la parte 4 (E7) |
| #43 W-10a | Isla de Windows siempre visible y su posición (PN-8) | alta | — | 🔄 A, B1 y **A2** ✅ en main (A2: la ventana vuelve al frente al pulsar la isla, abierta, tapada o minimizada, y la isla pegada al borde; PC 17/17, 11/11, 2/2, 1/1 y clics simulados 3/3). **B2** ✅ en main (personaje, acento y animaciones; PC: capturas de los 10 estados, reposo 31 ms de CPU en 30 s, isla 31,6 MB + demonio 20,8 MB). **C** ✅ en main (aprobaciones desde la isla: 1,5 s, foco en «Cancelar», el clic inyectado en «Aprobar» se rechaza con aviso, sudo solo avisa; PC 21/21 e isla real 1/1 con capturas). Queda para Andrés: aprobar con el ratón de verdad, Narrador, 125/150 %. Siguen W-10d y W-11a (E6) |
| #119 | Grabar las referencias de «Dayana» (`dayana.exe --record-wake`) | alta | — | 🔄 E8 |
| #111 | Windows: aprobar por voz sin `no_speech` de whisper-cli (hoy falla cerrado: solo con clic) | media | Decidir: sin voz, otro dato de whisper-cli o whisper-rs con msvc | ⏸ |
| #114 | Notas «sobre ti»: ¿pedir aprobación para crearlas? (entran en todas las instrucciones) | media | Decidir: así o con aprobación | ⏸ |
| #122 | Windows: la ventana no cabe en 1366×768; el cuadro de texto queda bajo la barra de tareas | alta | — | ⬜ E6 |
| #45 W-10c | Fondo, captura, cerrar procesos y wt | media | — | ⬜ E6, tras el #122 |
| #46 W-11a | Ventana: historial y notas | media | Mañana: historial real, nota con acentos y aviso, X con nota sin guardar, Narrador | 🔄 ✅ en main (historial y notas; PC: Slint 4/4 y zona horaria 4/4 y 2/2; L 5803/0, Wine 1947/0 y common 516/0, gjs 6/6); falta lo de a mano |
| #48 W-12a | Meet con loopback por proceso | media | — | 🔄 tanda A ✅ en main (PC 6/6 ×5 y 7/7); la tanda B, tras W-09b y W-10a |
| #88 W-13b-2 | install.ps1: descargas de terceros y modelos con sha256 fijado | media | — | ⬜ Decidido (Piper fijada de rhasspy si hace falta, ORT la de `ort`, reintentar y parar limpio). E8, tras W-09b y W-12c |
| #115 | Windows: el resto de rutas usa reglas de Linux y una UNC se toca al clasificar | alta | — | ⬜ |
| #120 | W-11b: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #118 | W-09c: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #116 | W-10d: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #113 | W-11a: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #112 | W-09b: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ (el primero va en W-09c) |
| #110 | #104: hallazgos MEDIO y BAJO de la G2 | media | `--text` en una terminal: ¿lanzador `dayana.com`? | ⬜ |
| #109 | W-12c: hallazgos MEDIO y BAJO de la G2 | baja | — | ⬜ |
| #107 | W-08a parte 1: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #70 | W-07a: hallazgos BAJO aplazados de la G2 (política de Windows) | baja | — | ⬜ |
| #79 | D-95 en Windows: carpetas por encima de la carpeta comprobada y unidades de red mapeadas | media | — | ⬜ |
| #80 | W-09a: hallazgos MEDIO y BAJO de la G2 (parte 2a) | media | — | ⬜ |
| #81 | W-08c: hallazgos MEDIO y BAJO de la G2 | media | — | ⬜ |
| #82 | W-07b: hallazgos MEDIO y BAJO de la G2 | baja | — | ⬜ |
| #83 | W-10b: hallazgos MEDIO y BAJO de la G2 (parte 2) | baja | — | ⬜ |
| #84 | W-05: hallazgos MEDIO y BAJO de la G2 | media | — | 🔄 parte en main (Refs, 28/28 en el PC); quedan hallazgos |
| #85 | Barrera de Windows: integridad Baja para las órdenes sin aprobación (mixta) | media | — | ⬜ Esta noche (E7) si da tiempo; primero la sonda en el PC |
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
| #96 | Publicar Dayana como código abierto en `AndresDvst/dayana`: historia completa limpiada (filter-repo), CLA, el público pasa a principal | alta | — | 🔄 **PÚBLICO** ✅ · issues migrados (43) ✅ · 7 avisos privados ✅ · Codex solicitado ✅ · falta: CLA obligatorio, archivar el privado y cambiar los origin |
| #99 | README público: presentación, instalación con un comando (`curl`/`irm`), redes y donaciones | media | — | ✅ en main (falta solo la URL del instalador y las capturas reales) |
| **LINUX · FASE 6** | **Instalador de Linux** (`docs/planes/fase-6.md`), rehecho en el #18 y **aprobado en el G0 (#54)** | | | |
| #55 F6-U01 | `dayana --check`, unidad de systemd y Piper en `/opt` | alta | — | ⬜ (G0 ✅; tras Windows o cuando haya hueco) |
| #56 F6-U02a | install.sh: estructura, apt, compilación y binarios | alta | — | ⬜ (G0 ✅; tras Windows o cuando haya hueco) |
| #57 F6-U02b | install.sh: preguntas y secretos en 600 | alta | — | ⬜ (G0 ✅; tras Windows o cuando haya hueco) |
| #58 F6-U03a | install.sh: descargas con sha256 y Piper en `/opt` | alta | — | ⬜ (G0 ✅; tras Windows o cuando haya hueco) |
| #59 F6-U02c | install.sh: escritorio, GNOME 48 y RAM con `dayana --detect` | media | — | ⬜ (G0 ✅; tras Windows o cuando haya hueco) |
| #60 F6-U03b | install.sh: PipeWire, servicio, extensión de la isla y README | alta | — | ⬜ (G0 ✅; tras Windows o cuando haya hueco) |
| #61 F6-U04 | install.sh --uninstall | media | — | ⬜ (G0 ✅; tras Windows o cuando haya hueco) |
| #62 F6-cierre | Cierre de la fase 6 y G3 en el PC con Linux | media | — | ⬜ (G0 ✅; tras Windows o cuando haya hueco) |
