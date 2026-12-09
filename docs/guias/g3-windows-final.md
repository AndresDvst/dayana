# G3 final de Windows: guion de la orquestadora

Sale de [`docs/planes/plan-G3-y-linux.md`](../planes/plan-G3-y-linux.md) (§1 y §2, G0 aprobado el 2026-12-09). Formato como en [`g3-windows-2026-12-06.md`](g3-windows-2026-12-06.md). Los nombres de módulo y prueba salen de `grep -rn 'ignore = ' crates/` sobre `main` (421aac41). Cierra, si todo sale bien: #85, #151, #147, #133, #148, #135, #43, #150, #46, #45 y #105.

## 0. Reglas para todo el guion

- **Todo se lanza sin elevar** (`/RL LIMITED` en la tarea, o PowerShell normal). Por SSH se va elevado: nunca se prueba así.
- **Siempre un filtro de módulo exacto.** Nunca `--include-ignored` a todo el binario. El filtro es por subcadena: `sudo::` casa con `win_sudo::`; usa el prefijo completo (`win_sudo::`).
- Forma: `cargo test -p <crate> <binario> -- <filtro> --include-ignored --test-threads=1`. Binarios: `--test it` (crate `dayana`), `--lib`, `--test <nombre>`.
- Antes de cada `--include-ignored`: `grep -rn 'ignore = ' <archivo>` del filtro, para ver los motivos.
- Variables que piden algunas pruebas: `DAYANA_WIN_UI_EXE`, `DAYANA_EXE` (rutas absolutas), `DAYANA_MODELS_DIR`, `DAYANA_TEST_WAV`, `DAYANA_TEST_DB`.
- Los fallos se anotan como subtarea `- [ ]` en el issue indicado (no se abren issues nuevos).
- Dayana arranca **cerrada** y solo se abre con Andrés delante.

**Etiqueta de seguridad:** `SOLO CON ANDRÉS` = abre micrófono, cámara o altavoz, pide aceptar un UAC, o captura la pantalla. Sin Andrés delante, no se lanza.

**Antes de empezar:** `main` compilado e instalado, Dayana cerrada, Andrés avisado de que no toque las tarjetas salvo cuando se le pida, y `grep` de motivos hecho.

---

## Bloque A · Barrera (#85) · NO exige micrófono ni UAC

| Paso | Qué se lanza / hace | Se espera | Si falla |
|---|---|---|---|
| A1 | Visto bueno al arreglo de WinSta0 (`i85`). Ya dado el 2026-12-09. Comprobar que está en `main`. | Presente en `main` | #85 |
| A2 | Con Cursor o Edge **abiertos**: `cargo test -p dayana --test it -- win_real:: --include-ignored --test-threads=1` | 3 pruebas OK (`protecting_the_process_still_lets_a_child_launch`, `dir_on_system32_succeeds_through_the_real_barrier`, `git_status_runs_no_hostile_hook_or_fsmonitor`). `git`, `where`, `whoami`, `tasklist`, `dir`, `findstr` y `winget list` terminan sin 0xC0000142 | #85 |
| A3 | Barrera de `dayana-win32` (misma sesión): `cargo test -p dayana-win32 --lib -- real_barrier real_restricted_token protect_own_process --include-ignored --test-threads=1` | Todas OK, en especial `real_barrier_probe_with_the_marker_denied_on_winsta0` y `real_barrier_probe_winsta_escape_by_config`; `OpenProcess` con VM_WRITE hacia Media, denegado | #85 |
| A4 | A mano, en la ventana: «¿qué hay en mi carpeta de Documentos?» y «¿cuál es mi estado de git en `<repo>`?» | Responde sin tarjeta; la barrera sale en el registro | #85 |

Nota A3: los nombres de la lista de arriba son los de `crates/dayana-win32/src/lib.rs` (`mod tests`); `win32` no tiene submódulo `barrier`.

- [ ] A1 · [ ] A2 · [ ] A3 · [ ] A4

---

## Bloque B · Voz · SOLO CON ANDRÉS: micrófono / altavoz

| Paso | Qué se lanza / hace | Se espera | Si falla |
|---|---|---|---|
| B1 | Activar la voz desde la bandeja | Isla en «Escuchando» | #151 |
| B2 | Decir «Dayana, ¿qué hora es?» de un tirón, y otra vez «Dayana» … pausa … «¿qué hora es?» | Contesta las dos veces; en el registro salen el nivel y las tramas perdidas (W1-T3) | #151 (adjuntar el registro y seguir) |
| B3 | 2 minutos de música | 0 falsas activaciones y la música no se pausa | #147 |
| B4 | RAM (CC-01): medir escuchando y 30 s después de una orden | ≤ 100 MB y vuelve a reposo (~52 MB) | #105 |
| B5 | Win+L mientras escucha, y volver | Suelta el micrófono y lo reabre (cambió `capture/thread.rs`) | #151 |
| B6 | Botón «Grabar "Dayana"» (si W2-T3 está en `main`) y `dayana.com --record-wake` | Graba las tomas en `%LOCALAPPDATA%\Dayana-models\wake\` | #110 |
| B7 | Pruebas con micrófono: `cargo test -p dayana --test it -- voice_win:: --include-ignored --test-threads=1` y `cargo test -p dayana-voice --lib -- audio::capture:: --include-ignored --test-threads=1` | `voice_win::`: `el_lanzador_abre_el_microfono_una_y_otra_vez`, `una_carpeta_que_otros_pueden_escribir_no_arranca_la_voz`, `silero_real_carga_se_suelta_y_vuelve_a_cargar`. `audio::capture::`: `la_captura_real_da_muestras_f32_mono_a_16k_y_drop_la_cierra` (micro), `system_loopback_*`, `app_loopback_*` (incluye un tono de 440 Hz por el altavoz) | #151 / #105 |

Al terminar el bloque, silenciar o cerrar Dayana si Andrés lo pide (el silencio no se guarda).

- [ ] B1 · [ ] B2 · [ ] B3 · [ ] B4 · [ ] B5 · [ ] B6 · [ ] B7

---

## Bloque C · UAC · SOLO CON ANDRÉS: UAC (lo acepta o cancela él)

| Paso | Qué se lanza / hace | Se espera | Si falla |
|---|---|---|---|
| C1 | `sudo` real: pedir «ejecuta sudo reg query HKLM\SOFTWARE». Repetir cancelando el UAC | Ventana de Dayana, luego UAC, luego resultado. Cancelado: «cancelado» y no se ejecuta nada | #133 |
| C2 | Justo después: pulsar la isla y lanzar `dayana.com --window` | La ventana se abre las dos veces | #148 |
| C3 | `cargo test -p dayana-win32 --lib -- elevate::tests::runas_fltmc_exits_zero_only_when_really_elevated --include-ignored` (Andrés **acepta**) | OK | #133 |
| C4 | `cargo test -p dayana-win32 --lib -- elevate::tests::runas_cancelled_uac_is_reported_as_cancelled --include-ignored` (Andrés **cancela**) | OK | #133 |
| C5 | `cargo test -p dayana-win32 --lib -- elevate::tests::runas_timeout_ends_the_elevated_process_or_says_it_is_still_alive --include-ignored --nocapture` | OK (salida visible) | #133 |
| C6 | `install.ps1 -WhatIf`, y después la instalación real con su UAC | Comprueba la firma de Microsoft; el VC++ queda instalado | #135 |
| C7 | `sudo` y la ventana: `cargo test -p dayana --lib -- pipe_server::os::after_sudo_without_nonce_the_window_still_opens --include-ignored` (lanza `--sudo 1` x3 con `DAYANA_WIN_UI_EXE`) | OK; la ventana sigue abriéndose | #148 |

S9 (UAC desactivado) **no se prueba** (D5): se anota «no aplica» en el #105.

- [ ] C1 · [ ] C2 · [ ] C3 · [ ] C4 · [ ] C5 · [ ] C6 · [ ] C7

---

## Bloque D · Pantalla, avisos y escritorio

Los pasos D1, D4, D5 llevan la etiqueta **SOLO CON ANDRÉS: pantalla** (captura o avisos visibles).

| Paso | Qué se lanza / hace | Se espera | Si falla |
|---|---|---|---|
| D1 | **SOLO CON ANDRÉS: pantalla.** `cargo test -p dayana --bin dayana -- main_windows_tray:: --include-ignored --test-threads=1` (`a_hostile_text_is_accepted_by_the_real_load_xml`, `a_locked_session_hides_the_alert_text`). La segunda pide **Win+L** mientras corre | Andrés ve el aviso con el nombre «Dayana»; con la sesión bloqueada, sin texto | #91 / #105 |
| D2 | Nota con acentos y aviso a 2 min; editar y borrar | Al borrar, el diálogo tiene «Cancelar» por defecto. Con una tarjeta abierta, clic derecho sobre la nota: no se rompe nada | #46 |
| D3 | `cargo test -p dayana-win32 --lib -- wallpaper:: --include-ignored --test-threads=1` (`reading_the_wallpaper_works_repeatedly_and_from_new_threads` solo lee; `sets_a_generated_image_and_restores_the_original` **cambia el fondo** y lo restaura) + a mano «pon de fondo `<imagen>`» pide tarjeta. **SOLO CON ANDRÉS: pantalla** | OK; el fondo vuelve al original | #45 |
| D4 | **SOLO CON ANDRÉS: pantalla.** `cargo test -p dayana-win32 --lib -- capture:: --include-ignored --test-threads=1` (`the_real_screen_is_captured_again_and_again_from_several_threads`) | OK; la imagen se borra al terminar | #45 |
| D5 | **SOLO CON ANDRÉS: pantalla.** Terminal: «abre Claude Code en `<proyecto>`» y «cierra el Bloc de notas»; y `cargo test -p dayana-win32 --lib -- console:: --include-ignored --test-threads=1` (abre una terminal) | La terminal se abre y el Bloc de notas se cierra; pruebas OK | #45 |
| D6 | Bandeja: «Abrir ventana»; el Narrador lee el menú y la isla | La ventana sale delante | #149 |
| D7 | Aprobaciones reales (#43): aprobar con el ratón, con Tab+Intro pasados 1,5 s, y cancelar | No roba el foco ni sale en Alt+Tab | #43 |
| D8 | Escala al 125 % y 150 % (con 1366×768 vale lo simulado de W2-T2): isla en los 4 bordes, vertical a izquierda y derecha; con «Efectos de animación» desactivado, el personaje se queda quieto | Texto sin cortar; vertical correcta | #150 |
| D8b | **SOLO CON ANDRÉS** (#84, D1-T11, RF-05). Con una tarjeta de aprobación pendiente, un cliente de la tubería (ventana o isla) deja de leer 10 s: se le corta y la aprobación se ANULA para todos | Turno «cancelada», no se ejecuta nada y una ventana nueva ya no recibe la tarjeta. Si falla, subtarea en el #84 | #84 |
| D8c | **SOLO CON ANDRÉS: altavoz** (#101, D2-T9). `cargo test -p dayana-voice -- audio::capture::tests::app_loopback_of_a_silent_child_ignores_our_own_tone --include-ignored --test-threads=1`; y en una reunión de Meet, cambiar el dispositivo de salida con «todo el sistema» | La prueba pasa (suena un tono). La grabación sigue tras el cambio de dispositivo | #101 |
| D8d | **SOLO CON ANDRÉS** (#93, D4-T14; pueden escribir en su configuración real si fallan). Con `DAYANA_EXE` = ruta absoluta de `dayana.exe`: `--test it -- setup_cli::windows::set_key_with_bad_stdin_exits_4_without_echoing_it --include-ignored --exact` sin elevar, y `setup_cli::windows::an_elevated_token_is_refused_by_both_commands` elevado. Antes, copia de seguridad de `%APPDATA%\Dayana` y `%LOCALAPPDATA%\Dayana` | Código 4 sin eco de la clave; con el token elevado, las dos órdenes se niegan; la configuración no cambia | #93 |
| D8e | **SOLO CON ANDRÉS** (#110, W1-T8, `dayana.com`). En PowerShell: (1) `dayana.com --text "hola"`; (2) `$LASTEXITCODE` tras un caso bueno y otro malo (sin proveedor); (3) Ctrl+C durante la espera (riesgo abierto); (4) con el PATH del usuario puesto por el instalador (D4), `dayana --text` desde una terminal nueva | (1) espera a que termine, sin devolver el *prompt* antes; (2) 0 si va bien y otro valor si falla; (3) corta `dayana.com` y el demonio no se cuelga; (4) se encuentra solo | #110 |
| D8f | (#157, D3-T5) Con el menú de la bandeja abierto, llega una tarjeta de aprobación; cerrar la ventana con algo pendiente; Ajustes → voces; «Contraste alto» de Windows activado | El menú de la bandeja se cierra solo y la tarjeta queda a la vista; al cerrar avisa de lo pendiente; solo salen voces instaladas; el texto de Contraste alto se lee (ADR-74) | |
| D8g | (#117, W2-T8) Historial → «Retomar» una conversación anterior | La conversación sigue donde se dejó y el siguiente turno la tiene en cuenta | |
| D8h | (#154, D2-T5b) **Voz con Whisper local**: «Dayana, ¿qué hora es?» con la instalación real | Contesta sin «la transcripción tardó demasiado»; mirar en `dayana.log` cuánto tardan la verificación y la transcripción | |
| D9 | Cierre: escribir `docs/guias/resultados-PC-<fecha>.md` y limpiar (sección 3). Si G3-E1 sale entera, cerrar el #105 | | #105 |

- [ ] D1 · [ ] D2 · [ ] D3 · [ ] D4 · [ ] D5 · [ ] D6 · [ ] D7 · [ ] D8 · [ ] D9

---

## Pasada sin Andrés (SSH, tarea `/RL LIMITED`)

Reglas: sin micrófono, cámara, altavoz, UAC ni captura de pantalla. Todo con `--skip voice_win::` en el binario `it`. Nunca `--include-ignored` a un binario entero. Se lanza antes del guion con Andrés (cuando estén en `main` el arreglo de WinSta0, W1-T4 y W2-T3).

| Paso | Crate · binario | Comando (filtros, todos con `-- … --include-ignored --test-threads=1`) | Se espera | Si falla |
|---|---|---|---|---|
| S1 | `dayana` · `--test it` | `-- win_real:: win_sudo:: win_short_names:: windows_tools::the_real_os_ island_process:: setup_cli::windows::set_key_with_bad_stdin_exits_4_without_echoing_it --skip voice_win::` | OK. `win_sudo::` no lanza nada (solo valida). `setup_cli::windows::an_elevated_token_is_refused_by_both_commands` **no** se lanza: exige sesión elevada | #85 / #105 |
| S2 | `dayana` · `--lib` | `-- pipe_server::os:: tools::fs::windows:: tools::fs::pdf_windows::` | OK (#131). `pipe_server::os::` abre ventanas de Dayana visibles unos segundos: avisar si Andrés está en el PC | #131 |
| S3 | `dayana-win32` · `--lib` | `-- window_style:: work_area:: input_guard:: session_lock:: bt:: radio:: media:: process:: window_list:: appearance:: power::` | OK. `session_lock::` no bloquea la sesión (los motivos lo dicen) | #105 |
| S4 | `dayana-win32` · `--lib` | `-- audio:: elevate:: --skip runas_ --skip shell_open_https` | `audio::` solo lee el volumen. `elevate::` solo ACL, registro y papelera de ficheros temporales; sin los 3 `runas_` (UAC) ni el navegador | #105 |
| S5 | `dayana-win-ui` | `--test island_real -- island_real:: --include-ignored` y `--test window_real -- window_real:: --include-ignored` (demonio **parado**; abren la isla/ventana reales) | OK | #43 |
| S6 | `dayana-common` | `--test window_db -- window_db:: --include-ignored` con `DAYANA_TEST_DB` (copia de la BD real) | OK | #105 |
| S7 | `dayana-voice` · `--lib` | `-- vad::files:: audio::lock::` | OK; `audio::lock::` lee WTS sin bloquear | #105 |
| S8 | `dayana` · `--test it` | W1-T2, WAV de referencia: `-- voice_chain:: --include-ignored` con `DAYANA_TEST_WAV`, `DAYANA_MODELS_DIR` y ONNX Runtime 1.21 | `the_real_chain_runs_clean_and_emits_no_false_phrase` y `the_real_chain_with_real_voice_opens_and_closes_a_phrase` OK (usan un WAV, **no** el micrófono) | #147 / #151 |
| S9 | Sueltas | RAM en reposo con el micrófono **silenciado**; S6 con el proceso restringido; `dayana.com --text` espera en PowerShell | ≤ 100 MB; el hijo restringido no lee lo prohibido; PowerShell espera | #105 / #104 |

**Se saltan sin Andrés:** `voice_win::`, `audio::capture::` (dayana-voice), `audio::player::`, `speaker_win::`, `capture::` (pantalla), `wallpaper::` (la de cambiar el fondo), `main_windows_tray::`, `console::`, `notify::`, los 3 `runas_`, `shell_open_https`, `setup_cli::windows::an_elevated_token…`.

- [ ] S1 · [ ] S2 · [ ] S3 · [ ] S4 · [ ] S5 · [ ] S6 · [ ] S7 · [ ] S8 · [ ] S9

---

## 3. Limpieza final

- [ ] Tareas programadas: `DayanaArrancar`, `DayanaInstalarG3`, `DayanaInstalar2`, `DayanaEscalaG3`.
- [ ] La nota de prueba (con su aviso), `Documents\dayana-g3-*` (txt, lnk) y los archivos de prueba en la papelera.
- [ ] `%LOCALAPPDATA%\Temp\dayana-pruebas`, los modelos de prueba de `%LOCALAPPDATA%\Dayana-models` y la clave falsa de `secrets.bin`.
- [ ] Capturas de pantalla (también las del scratchpad).
- [ ] Fondo de pantalla original restaurado y Dayana cerrada (o silenciada) al irse.
- [ ] `docs/guias/resultados-PC-<fecha>.md` escrito.

---

## Discrepancias con el plan

1. **`time_zone`** (plan §2, `dayana-common`): no existe ninguna prueba `#[ignore]` con ese nombre. Hay `tests/localtime.rs` y pruebas de zona en `db/tests.rs`, sin `#[ignore]` real. Se omite.
2. **«Las `#[ignore]` de la barrera de `dayana-win32`»**: no hay módulo `barrier`; están dentro de `mod tests` de `lib.rs`. Se filtra por los prefijos `real_barrier`, `real_restricted_token`, `protect_own_process`.
3. **Arreglo de WinSta0 (`i85`)**: no está en este worktree (421aac41). Verificar que esté en `main` antes de A2 y A3; no hay una prueba con ese nombre en el código visto, solo `real_barrier_probe_with_the_marker_denied_on_winsta0` y `real_barrier_probe_winsta_escape_by_config`.
4. **Botón «Grabar "Dayana"» (#110)**: en este worktree `Grabar` solo aparece en `dayana-common/src/ui_text.rs`; el botón de `dayana-win-ui` depende de W2-T3. Comprobar antes de B6.
5. **`audio::capture::`** vive en `dayana-voice` (micrófono); el plan lo llama junto a `capture::` de `dayana-win32` (pantalla). Son dos módulos distintos.
6. **`dayana --lib` `pipe_server::os::`**: tres de sus pruebas abren ventanas visibles (`open_brings_…`, `after_sudo_…`, `the_real_child_…`); el plan las deja en «sin Andrés». Se avisa en S2; `after_sudo_…` se repite en C7 porque toca el flujo de `sudo`.
