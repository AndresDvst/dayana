# Plan: G3 de Windows y vuelta a Linux

> Lo escribió `planner` el 2026-12-09. **Falta el G0 de Andrés: no se implementa nada hasta entonces.**

## Resumen

**Windows.** Para cerrarlo hace falta **una sesión con Andrés delante** (unos 60-75 min). Antes va una pasada de la orquestadora por SSH, sin él. Lo demás de #43, #46 y #105 ya pasó en el PC.

**Linux.** Cuatro unidades: L1-L4.
- Se pone al día el código común que cambió por Windows.
- Se cierran #11, #12 y #13.
- Se hace una G3 de Linux solo de lo que cambió (#15).

**Después**, la fase 6 tal como está (#55-#62).

**Descartado:**
- Repetir en Linux la G3 del 27-11.
- Una G3 de macOS.
- #146 y #114.

## 1. Guion con Andrés delante (PC con Windows)

**Antes de empezar:**
- `main` compilado e instalado.
- Dayana cerrada.
- Andrés no toca las tarjetas salvo cuando se le pida.
- Todas las `#[ignore]` se lanzan sin elevar (`/RL LIMITED`), con filtro de módulo exacto y, salvo en el bloque B, `--skip voice_win::`.
- Antes de cada `--include-ignored`, `grep 'ignore = '` del filtro.

### Bloque A · Barrera (#85): lo que más desbloquea

1. **Visto bueno al arreglo** de WinSta0 de W1. *Hecho: Andrés lo aprobó el 2026-12-09.*
2. **Con Cursor o Edge abiertos:**
   - Qué se lanza: `it` con `win_real:: --include-ignored --test-threads=1`, y las `#[ignore]` de la barrera de `dayana-win32`.
   - Qué se espera:
     - `git`, `where`, `whoami`, `tasklist`, `dir`, `findstr` y `winget list` terminan sin 0xC0000142, en Baja y en Media;
     - `OpenProcess` con VM_WRITE hacia Media se deniega.
   - Cierra el #85.
3. **A mano, en la ventana:**
   - Pedir: «¿qué hay en mi carpeta de Documentos?» y «¿cuál es mi estado de git en <repo>?».
   - Se espera: responde sin tarjeta y la barrera sale en el registro.

### Bloque B · Voz (micrófono, solo con Andrés)

4. **Activar la voz** desde la bandeja.
5. **#151:**
   - Decir «Dayana, ¿qué hora es?» de un tirón, y otra vez como «Dayana» … pausa … «¿qué hora es?».
   - Se espera: contesta las dos veces, y en el registro salen el nivel y las tramas perdidas (W1-T3).
   - Si falla: el registro va al #151 y se sigue con el guion.
6. **#147:** 2 minutos de música.
   - Se espera: 0 falsas activaciones y la música no se pausa.
7. **RAM (CC-01):**
   - Se mide escuchando, y otra vez 30 s después de una orden.
   - Se espera: ≤ 100 MB y que vuelve al reposo (~52 MB).
8. **Win+L mientras escucha:**
   - Se espera: suelta el micrófono y lo vuelve a abrir.
   - Se repite porque cambió `capture/thread.rs`.
9. **#110:**
   - El botón «Grabar "Dayana"», si W2-T3 ya está en `main`.
   - `dayana.com --record-wake`.
10. **Pruebas que abren el micrófono:**
    - Se lanzan: `voice_win:: --include-ignored --test-threads=1` y `dayana-voice` `audio::capture::`.
    - Al terminar, se silencia o se cierra Dayana si Andrés lo pide.

### Bloque C · UAC (lo acepta o lo cancela Andrés)

11. **`sudo` real (#133, S11):**
    - Pedir: «ejecuta sudo reg query HKLM\SOFTWARE».
    - Se espera: la ventana de Dayana, después el UAC y después el resultado.
    - Repetir cancelando el UAC: se espera «cancelado» y que no se ejecute nada.
12. **#148:**
    - Justo después, pulsar la isla y lanzar `dayana.com --window`.
    - Se espera: la ventana se abre las dos veces.
13. **`dayana-win32` `elevate::`**, cada prueba con su nombre exacto:
    - `runas_fltmc_exits_zero_only_when_really_elevated`: Andrés acepta el UAC;
    - `runas_cancelled_uac_is_reported_as_cancelled`: Andrés lo cancela;
    - `runas_timeout_ends_the_elevated_process_or_says_it_is_still_alive`, con `--nocapture`.
14. **#135, VC++:**
    - Primero `install.ps1 -WhatIf`; después la instalación real con su UAC.
    - Se espera: comprueba la firma de Microsoft y el VC++ queda instalado.
15. **S9** no se prueba (D5).

### Bloque D · Pantalla, avisos y escritorio

16. **`main_windows_tray::` con `--include-ignored`:**
    - Se espera: Andrés ve el aviso con el nombre «Dayana».
    - Otra de esas pruebas pide Win+L mientras corre.
17. **Nota con aviso (#46):**
    - Crear una nota con acentos y aviso a 2 minutos, editarla y borrarla.
    - Se espera: al borrar, el diálogo tiene «Cancelar» por defecto.
    - Con una tarjeta abierta, clic derecho sobre la nota: no se rompe nada.
18. **Fondo (#45):**
    - Se lanza: `dayana-win32` `wallpaper::` con `--include-ignored`.
    - A mano: «pon de fondo <imagen>» pide tarjeta.
19. **Captura (#45):** `capture::`. La imagen se borra al terminar.
20. **Terminal y Claude Code (#45):**
    - Pedir: «abre Claude Code en <proyecto>» y «cierra el Bloc de notas».
21. **Bandeja:**
    - «Abrir ventana».
    - El Narrador lee el menú (#149.7) y la isla.
22. **Aprobaciones reales (#43):**
    - Aprobar con el ratón, con Tab+Intro pasados 1,5 s, y cancelar.
    - Se espera: no roba el foco ni sale en Alt+Tab.
23. **Escala al 125 % y al 150 %**, si la pantalla lo permite (con 1366×768, vale lo simulado de W2-T2):
    - la isla, en los 4 bordes, vertical a izquierda y derecha;
    - con «Efectos de animación» desactivado, el personaje se queda quieto.
24. **Cierre:**
    - Se escribe `docs/guias/resultados-PC-<fecha>.md`. Si G3-E1 sale entera, se cierra el #105.
    - Se borra:
      - las tareas `DayanaArrancar`, `DayanaInstalarG3`, `DayanaInstalar2` y `DayanaEscalaG3`;
      - la nota de prueba, `Documents\dayana-g3-*` y la papelera de prueba;
      - `Temp\dayana-pruebas`, los `Dayana-models` de prueba y la clave falsa;
      - las capturas.

## 2. En el PC sin Andrés (SSH, `/RL LIMITED`, sin micrófono, cámara, altavoz ni UAC)

**`dayana`, binario `it`, con `--skip voice_win::`:**
- `win_real::`
- `win_sudo::`, sin lanzar nada
- `win_short_names::`
- `windows_tools::the_real_os_`
- `island_process::`
- `setup_cli::windows::set_key_with_bad_stdin_exits_4_without_echoing_it`

**`dayana`, `--lib`:**
- `pipe_server::os::`
- `tools::fs::windows::` (#131)
- `tools::fs::pdf_windows::`

**`dayana-win32`:**
- `window_style::`, `work_area::`, `input_guard::`
- `session_lock::`, sin bloquear la sesión
- `bt::`, `radio::`, `media::`
- `process::`, `window_list::`, `appearance::`
- `audio::`, que solo lee
- las de ACL de `elevate::` (**sin las 3 de UAC**)

**`dayana-win-ui`:**
- `island_real`
- `window_real`, con el demonio parado

**`dayana-common`:**
- `window_db`
- `time_zone`

**`dayana-voice`:**
- `vad::files::`
- la prueba de W1-T2 con el WAV de referencia

**Comprobaciones sueltas:**
- RAM en reposo con el micrófono silenciado.
- S6 con el proceso restringido.
- `dayana.com --text` espera en PowerShell.

## 3. Linux

**Requisito:** un equipo con Debian y GNOME 48 en Wayland (D3).

### Diferencias de paridad Windows→Linux (comprobadas en el código)

| # | Diferencia | Dónde | Acción |
|---|---|---|---|
| P1 | W1-T3 (`end_listen` y el diagnóstico) es código común sin probar en Linux real | `voice/capture/thread.rs`, `dayana-voice/src/vad/mod.rs` | L1 |
| P2 | Si W1-T4 (#147) toca `wake.rs`, cambia también en Linux: hay que recalibrar con WAV de PipeWire | `wake.rs` | L1 |
| P3 | `MARGIN` depende del SO (Linux, 8 px; decidido) | `dayana-common/src/island.rs:6` | Comprobar con `gjs` en L2 |
| P4 | Isla vertical (#150): `extension/` no tiene modo vertical | `island.rs:95-96`, `extension/…/island.js` | L2 |
| P5 | El botón «Grabar "Dayana"» solo existe en Windows | `dayana-ui/src/window/settings/` | L3 |
| P6 | La posición en Ajustes (PN-8) ya está en Linux | `settings/alerts.rs:220-228` | Ninguna |
| P7 | La descripción de `run_command` solo cambió en Windows | `tools/specs.rs:125-129` | Ninguna |
| P8 | La lista sensible y la escritura ya igualan a Linux | — | Ninguna |

### L1 · Voz común en Linux (#12, #15 R3, R4 y R7)

- **Pruebas en el PC con Linux:**
  - `voice_capture` con `--include-ignored` (micrófono, con Andrés);
  - el banco;
  - la prueba de W1-T2 con una referencia grabada en Linux.
- **Criterios:**
  - «Dayana, ¿qué hora es?» funciona de un tirón y en dos tiempos;
  - 2 minutos de música sin falsas activaciones;
  - **RSS ≤ 100 MB en reposo, y de vuelta en reposo 30 s después** (cierra el #12).
- **Riesgo:** medio. Si falla, el arreglo va al código común y hay que repetir el bloque B de Windows.

### L2 · Isla de GNOME: avisos y modo vertical (#11, P4)

- **Archivos:** `island.js`, `model.js` y sus `tests/*.test.js`.
- **#11:** quitar los avisos al desactivar y activar.
  - Criterio: 0 líneas en `journalctl --user -b /usr/bin/gnome-shell` tras 10 ciclos de `disable`/`enable`.
- **P4:** en `left` y `right`, una columna estrecha:
  - el estado, en la descripción emergente y en el nombre accesible;
  - con una tarjeta, se abre en horizontal.
- **Pruebas:**
  - el bucle de `gjs`;
  - casos nuevos en `island_origin_cases.tsv`;
  - GNOME real.
- **G2:** con `gnome-shell-reviewer`.
- **Riesgo:** medio.

### L3 · Botón «Grabar "Dayana"» en GTK (P5)

- **Archivos:** `dayana-ui/src/window/settings/` y la vista.
- Reutiliza `--record-wake` y el texto de Windows.
- **Riesgo:** bajo.

### L4 · Meet real y G3 de Linux por diferencia (#13, #15)

- **#13:** aplicar el `.conf` de PipeWire (`docs/planes/exploraciones/AR-01.md`). Toca `~/.config`, así que necesita el visto bueno de Andrés. Después, una llamada real de Meet.
- **#15:** pasar solo lo pendiente:
  - R3, R4, R7, R9, R10 y R10b;
  - PN2a, PN2b y PN4p;
  - los AR que lista el #15;
  - las capturas a 900×640;
  - `accent_view.rs:348`.
- Los resultados van a `docs/guias/resultados-PC-<fecha>.md`.
- **Riesgo:** medio.

## 4. Orden

1. **Sección 2**, cuando estén en `main` el arreglo de WinSta0, W1-T4 y W2-T3.
2. **Sección 1**, con Andrés. Cierra #85, #151, #147, #133, #148, #135, #43, #150, #46, #45 y #105, y con eso **Windows queda cerrado**.
3. **L1 → L2 ∥ L3 → L4.**
4. **La fase 6 (#55-#61)**, en paralelo con L2 y L3.
5. **El #62**, al final.

## 5. Decisiones de Andrés

| # | Pregunta | Recomendación |
|---|---|---|
| D1 | ¿Se fusiona el arreglo de la barrera? | **Ya decidido el 2026-12-09:** sí, tras probarlo en el PC |
| D2 | #84: ¿anular la aprobación o dejar que caduque? | **Ya decidido el 2026-12-09:** se ANULA al cortar |
| D3 | ¿Qué equipo con Linux, y cuándo? | Arranque dual o un disco aparte; una VM no sirve ni para el micrófono ni para Meet |
| D4 | ¿Se aplica el `.conf` de PipeWire en su `~/.config` (#13)? | Sí, en L4, con copia del original |
| D5 | ¿Se prueba S9 (con UAC desactivado)? | No: se anota como «no aplica» en el #105 |

## Decidido por Andrés (2026-12-09)

- D1 y D2: decididos (ver la tabla).
- D3: el equipo de Linux se decide después de cerrar Windows.
- D4 y D5: sin decidir todavía.

- **G0 aprobado (2026-12-09).** El guion de la sección 1 se hace con Andrés delante.
