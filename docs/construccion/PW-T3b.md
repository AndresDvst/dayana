# PW-T3b · Cerrar apps clásicas de System32 con lista cerrada de críticos

**Issue:** #123 (subtarea ALTA de T3) · **Requisitos:** RF-07.9, RF-05, CC-12.4 · **Referencia:** ADR-70 M6.
**Implementación:** `tdd-guide` (RED) y `gan-generator` (GREEN y arreglos de la G2), subagentes de Claude.
**Parte de:** [`PW-T3.md`](PW-T3.md) (`close_app` con `WM_CLOSE`).

## Qué se construyó y por qué

En el PC de Andrés (Windows 11 LTSC 2024) `System32\notepad.exe` es el Bloc de notas clásico real, y `close_app("notepad")` no hacía nada: `Protected::refusal` (`policy/windows/process.rs`) protegía todo el árbol System32/SysWOW64. Eso lo metió el código en W-10c (#126); el ADR-70 M6 pedía una lista cerrada de nombres. Ningún D-xx de Andrés habla de System32. La orquestadora aprobó el arreglo.

Ahora cerrar apps tiene su propia regla, `Protected::refusal_for_close`. Cierra con `WM_CLOSE`, nunca termina el proceso, y la ráfaga de 3 cierres en 60 s (CC-12.4) sigue igual.

## Archivos cambiados

- `crates/dayana/src/policy/windows/process.rs`: `refusal_for_close`, `close_trees` y la constante `CLOSE_NEVER` (`&[&str]`).
- `crates/dayana/src/platform/windows/tools/apps.rs`: una línea en `close_now` para usar `refusal_for_close`.
- `crates/dayana/tests/it/windows_tools.rs`: pruebas con `FakeOs`, la real `#[ignore]` `the_real_system32_notepad_closes_with_wm_close` y la sonda `probe_what_close_app_would_see`.

## Decisiones

- **Sin cambio:** Defender, `explorer`, `dayana*`, rutas no comparables (UNKNOWN, falla cerrado), PID 0 y 4, el demonio y sus antepasados se rechazan como antes.
- **Dentro de System32, SysWOW64 y `%windir%\SystemApps`:** se rechaza todo lo que no sea `.exe` y todo `.exe` cuyo nombre esté en `CLOSE_NEVER`. Es la lista del ADR más ctfmon, textinputhost, ShellExperienceHost, StartMenuExperienceHost, SearchHost, RuntimeBroker, fontdrvhost, taskhostw, ApplicationFrameHost, dllhost, wmiprvse, spoolsv, securityhealthhost, conhost, logonui, lockapp, shellhost y smartscreen (la constante real es la fuente).
- **El resto se cierra** con `WM_CLOSE`: notepad, mspaint, calc, charmap, winver, mstsc, taskmgr…
- **`ProcessKill` y `process_list` no cambian:** siguen con todo System32 protegido.

## Pruebas y verificación

G1 ligera:
- `cargo fmt`: EXIT 0.
- `cargo clippy -D warnings -p dayana -p dayana-win32 -p dayana-win-ui`, Linux y Windows-gnu: EXIT 0.
- `cargo test -p dayana -p dayana-win32`: Linux 4888/0 y Wine 3517/0 (203 ignoradas, de PC real).

## Hallazgos de la revisión (G2)

`security-reviewer`, `rust-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`: **sin CRÍTICO ni ALTO**. Arreglado en la unidad:
- `conhost` entró en `CLOSE_NEVER` (regresión: un `WM_CLOSE` a su ventana cierra la consola y todo lo adjunto, incluida una Dayana lanzada desde ella).
- También `logonui`, `lockapp`, `shellhost` y `smartscreen`.
- Se rechaza todo lo que no sea `.exe` en los árboles de sistema.
- La lista pasó a `&[&str]`.
- Aserciones de las pruebas (`assert_never_forced`, `kills_last_minute`) y `CHAIN_UNKNOWN` en la sonda.

A la deuda (#155, MEDIO/BAJO):
- (MEDIO) `SystemApps` sin proteger en `ProcessKill`.
- ADR-70 M6 por actualizar.
- Nombres 8.3.
- Duplicación con `refusal`.
- Prefijo `securityhealth*`.
- Carrera de la prueba real.
- `KillOnDrop` con `.ok()`.
- `is_notepad`.
- La sonda no está alineada con `close_now`.

## Atajos y pendientes

Sin atajos `shortcut:`. Pendiente solo la deuda de arriba.

## Cómo comprobarlo a mano

En el PC de Andrés, con él delante (la orquestadora lo ejecuta; no usa micrófono, cámara ni altavoz):

1. Sin ningún Bloc de notas abierto: `cargo test -p dayana --test it -- windows_tools::the_real_system32_notepad_closes_with_wm_close --include-ignored`. La prueba se niega a correr si ya hay un `notepad` con ventana.
2. Con un Bloc de notas abierto: `cargo test -p dayana --test it -- windows_tools::probe_what_close_app_would_see --include-ignored --nocapture`. Debe salir `coincidencias para «notepad»: 1`.
