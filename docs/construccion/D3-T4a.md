# D3-T4a · Ventana minimizada o fuera del área al traerla al frente (#100 A2, #127, #116)

**Estado:** G1 pendiente. G2 ✅ (sin CRÍTICO ni ALTO tras la ronda 1). Rama `d3-t4`. Fecha: 2026-12-09. Issues: #100 (A2), #127 y #116. La unidad la implementó un subagente de Claude (`gan-generator`). `needs real test`: sí.

## Qué se construyó y por qué
Endurecimiento de `bring_to_front` y del vigilante de la bandeja en Windows, para que traer la ventana al frente no se cuelgue ni se pierda:
- `bring_to_front` restaura con `ShowWindowAsync` y sondea `IsIconic` hasta 500 ms (cada 10 ms, con `poll_until`) antes de ajustar con `SWP_ASYNCWINDOWPOS`. Así no espera al hilo de otro proceso.
- Un fallo de la restauración no aborta antes de `SetForegroundWindow`: se sigue y se devuelve el primer error al final.
- `fit_rect` con un área vacía o invertida devuelve la ventana tal cual, y `fit_to_work_area_with` registra un `warn!`.
- El `wndproc` del vigilante devuelve 0 ante un `WM_CLOSE` ajeno.
- `GetMessageW == -1` se registra con `error!`.
- «Abrir isla»: cola llena (`Full`) → `warn!`; supervisor muerto (`Closed`) → `error!`. Con `shortcut:`, solo se registra.

## Archivos cambiados
- `crates/dayana-win32/src/window_style.rs`
- `crates/dayana-win32/src/work_area.rs`
- `crates/dayana-win32/src/notify.rs`
- `crates/dayana/src/main_windows_tray.rs`
- `crates/dayana/src/tray.rs`

## Decisiones y desvíos
- Se descartó `GetWindowPlacement`/`SetWindowPlacement`: es síncrono (cuelga si el otro proceso no responde) y usa coordenadas de espacio de trabajo, no de pantalla.
- Se mantiene el atajo de DPI que ya existía.

## Pruebas y verificación
Pruebas nuevas:
- `fit_rect_leaves_the_window_when_the_area_is_empty_or_inverted`
- `poll_until_stops_when_done_and_gives_up_at_the_deadline`
- de texto: `bring_to_front_never_waits_for_the_other_process`, `the_wndproc_ignores_a_foreign_wm_close` y `open_island_tells_a_full_queue_from_a_dead_supervisor`

`#[ignore]` de PC real (sin micro, cámara ni altavoz):
- `a_foreign_wm_close_leaves_the_window_alive`
- `bring_to_front_fits_a_minimized_window_that_hangs_outside`
- modificada: `bring_to_front_restores_a_minimized_window`

Verificación del ejecutor:
- `cargo fmt` ✅.
- `cargo clippy -D warnings` limpio en Linux y en `x86_64-pc-windows-gnu`.
- `dayana-win32` en Wine: 369/0 (100 ignoradas).
- G1 completa de la orquestadora: pendiente.

## Hallazgos de la revisión
Revisores: `rust-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`.
- 1 ALTO: la ventana minimizada quedaba sin ajustar tras la restauración asíncrona (regresión del #122). Se arregló en la ronda 1 (sondeo de `IsIconic` antes del ajuste) y la re-revisión salió sin CRÍTICO ni ALTO.
- MEDIO y BAJO: como subtareas en el #100.

## Atajos
Solo el `shortcut:` de DPI que ya existía; esta unidad no añade ninguno propio.

## Cómo comprobarlo a mano
En el PC: minimizar la ventana de Dayana, dejarla fuera del área de trabajo y lanzar una aprobación. La ventana debe restaurarse, ajustarse al área y quedar al frente sin colgarse.
