# P2-T1 · Las apps cerradas cuentan en la ráfaga de cierres

**Issue:** #123 (T1) · **Requisitos:** RF-05, CC-12.4 · **Decisión D5 (Andrés, 2026-12-09):** el 4.º cierre de apps en 60 s pregunta también en Linux.
**Implementación:** `tdd-guide` (pruebas), `gan-generator` (código) y `build-error-resolver` de Claude.

## Qué se construyó y por qué

CC-12.4 pide aprobación para más de 3 cierres en 60 s, pero `CloseApp` no entraba en la cuenta: solo contaban los `ProcessKill`. Ahora `kills_last_minute` es **un único contador de cierres, de procesos y de apps**. El 4.º cierre en 60 s, sea del tipo que sea, devuelve `Risk::Confirm(Reason::External)`.

## Archivos cambiados

- `crates/dayana/src/exec.rs`: `note_recent` anota también `DesktopAction::CloseApp` como cierre.
- `crates/dayana/src/policy/risk.rs`: `classify` pide confirmación para `CloseApp` si `kills_last_minute >= KILL_BURST`; si no, `Allow`. Se actualiza el comentario de `Recent` y se añade una prueba.
- `crates/dayana/src/platform/linux/dbus_f4_tests.rs`: tres pruebas con la isla simulada por D-Bus.

## Decisiones

- **Contador compartido** entre procesos y apps, sin un segundo contador.
- **Solo cuenta lo que sale `Ok`:** un cierre fallido, ambiguo, rechazado o cancelado no suma.
- **Windows:** `CloseApp` aún no hace nada hasta T3. La prueba de política (`risk.rs`) es común y sí corre allí. Las de D-Bus son solo de Linux.

## Pruebas y verificación

G1 ligera, según los informes de los subagentes (no la repetí):
- `cargo fmt` limpio.
- `cargo clippy -p dayana --all-targets` limpio en Linux y en Windows-gnu.
- `cargo test -p dayana` en verde en Linux y en Wine.
- 4 pruebas nuevas: la de política común, el 4.º cierre de app que pregunta, el cierre fallido o cancelado que no cuenta, y el contador compartido entre apps y procesos.
- Dos fallos de Wine en `voice::tts::speaker_win`, con carga ~33, pasaron al repetir.

## Hallazgos de la revisión (G2)

`rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y `security-reviewer`: sin CRÍTICO ni ALTO. Los MEDIO y BAJO van como subtareas en la lista de deuda de herramientas (#155).

## Atajos

Ninguno nuevo.

## Cómo comprobarlo a mano

En Linux (o en el PC con Andrés delante, cuando T3 lo permita): pedir a Dayana cerrar 4 apps seguidas en menos de 60 s. Las 3 primeras se cierran sin preguntar y la 4.ª pide aprobación.
