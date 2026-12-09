# PW-T3 · Cerrar apps en Windows con `WM_CLOSE`

**Issue:** #123 (T3) · **Requisitos:** RF-07.9, RF-05.10 · **Decisión D2 (Andrés, 2026-12-09):** `close_app` cierra como la X de la ventana (`WM_CLOSE`); nunca termina el proceso.
**Implementación:** `tdd-guide` (pruebas) y `gan-generator` (código) de Claude.
**Depende de T1:** la ráfaga de cierres viene de [`PW-T1.md`](PW-T1.md) y no se repite aquí. T1 debe fusionarse en `main` antes que T3 (aquí ya viene por merge).

## Qué se construyó y por qué

Hasta ahora `close_app` no hacía nada en Windows. Ahora avisa con `WM_CLOSE` a las ventanas visibles de los procesos cuya imagen se llama como la app pedida. La app decide si pregunta por lo que no está guardado. Nada termina un proceso a la fuerza. En Ajustes aparece el interruptor «Abrir y cerrar apps».

## Archivos cambiados

- `crates/dayana-win32/src/window_list.rs`: `post_close(pid, hwnd)` y su prueba.
- `crates/dayana/src/platform/windows/tools.rs`: `Os::visible_windows` y `Os::post_close`, con su implementación en `RealOs`.
- `crates/dayana/src/platform/windows/tools/apps.rs`: `close`, `close_now` e `image_stem`.
- `crates/dayana/src/exec.rs`: `CloseApp` se encamina a `apps::run` en Windows.
- `crates/dayana-win-ui/src/settings.rs` y `tests/settings.rs`: `App::Apps` entra en `WINDOWS_APPS`, de 7 a 8.
- `crates/dayana/tests/it/windows_tools.rs` y `windows_tools_gaps.rs`: pruebas con el doble `FakeOs`.

## Decisiones

- **`Os::post_close(pid, hwnd)` lleva el `pid`.** El HWND viene de una lista ya vieja y pudo pasar a otro proceso. `post_close` comprueba el dueño con `GetWindowThreadProcessId` y, si no es `pid`, devuelve `NotFound` sin mandar nada.
- **`Os::visible_windows`** da las ventanas de primer nivel con título (el título es texto ajeno).
- **Coincidencia exacta por nombre de imagen**, sin subcadena y con o sin `.exe` (`image_stem`). Se abre cada proceso dueño y se guarda el handle, así el PID no se reutiliza mientras se decide.
- **Decisión por proceso** de protegidos, Dayana y antepasados (`pid_refusal`, `protected.refusal`, `ancestors`). Si no se pueden leer las carpetas protegidas, la instantánea de procesos o la cadena de antepasados, no se cierra nada (falla cerrado, `NotExecuted`).
- **`App::Apps` entra en `WINDOWS_APPS`** (de 7 a 8). Con la app apagada, `close_app` se deniega aunque esté aprobado.
- Cada ventana permitida recibe su `WM_CLOSE`; es `Ok` si el aviso salió a alguna. Se comprueba la cancelación entre ventana y ventana.
- `Ok` significa que el aviso salió, no que la app se cerrara.

## Pruebas y verificación

G1 ligera, por los informes de los subagentes:
- `cargo fmt` limpio.
- `cargo clippy -p dayana -p dayana-win32 -p dayana-win-ui --all-targets` limpio en Linux y en Windows-gnu.
- `cargo test` de los tres crates verde en Linux y en Wine.

Pruebas nuevas:
- 13 pruebas `close_app*` con el doble de prueba.
- `post_close_refuses_a_window_that_is_not_the_process_s`, con una ventana propia solo de mensajes.
- La del contador de ráfaga en Windows.
- Una `#[ignore]` con un notepad real.

Aviso: la comprobación de que `post_close_refuses…` falla sin la verificación del dueño se hizo antes de partir los `unsafe` en uno por operación.

## Hallazgos de la revisión (G2)

`rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y `security-reviewer`: **sin CRÍTICO ni ALTO**. Los MEDIO y BAJO van como subtareas en la lista de deuda de herramientas (#155): por ejemplo, cierres parciales devueltos como `Ok` y apps elevadas con `PermissionDenied` omitidas sin aviso.

## Atajos y pendientes

- shortcut: la coincidencia no mira la ruta, solo el nombre de la imagen; dos apps con el mismo nombre se cierran juntas (salvo las rechazadas por la política).
- Queda un TOCTOU residual entre comprobar el dueño del HWND y `PostMessageW`; el aviso es solo un `WM_CLOSE`.

## Cómo comprobarlo a mano

En el PC de Andrés, con él delante (no usa micrófono, cámara ni altavoz):

1. `cargo test -p dayana --test it -- windows_tools::the_real_os_closes_its_own_notepad_with_wm_close --include-ignored`: copia un notepad, lo abre y lo cierra con `WM_CLOSE`.
2. Con Dayana abierta, pedir «cierra el bloc de notas» y ver que se cierra.
3. En Ajustes, comprobar el interruptor «Abrir y cerrar apps»; apagado, el cierre se deniega.
