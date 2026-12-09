# PW-T2 · Listar y abrir apps en Windows (#123, T2)

**Fecha:** 2026-12-09 · **Requisito:** RF-07.9 · **Issue:** #123 (T2)
**Implementación:** subagentes `tdd-guide` (RED) y `gan-generator` (GREEN) de Claude. Sin commits de los agentes.

## Qué se construyó y por qué

En Windows, «lista mis apps» y «abre <app>» funcionan leyendo los accesos directos (`.lnk`) del menú Inicio.
Decisión D1 de Andrés (2026-12-09): el menú Inicio es la fuente de las apps, sin registro ni UWP.

## Archivos

- `crates/dayana/src/platform/windows/tools/apps.rs` (nuevo, 345 líneas): recorrido del menú Inicio, lista y apertura.
- `crates/dayana/src/platform/windows/tools.rs`: conecta `ListApps` y `OpenApp`.
- `crates/dayana/src/exec.rs`, `crates/dayana/src/tools/mod.rs`, `crates/dayana/src/tools/shell_windows.rs`: ajustes de visibilidad y reutilización (`open_target` pasa a `pub`).
- `crates/dayana-win32/src/lib.rs`: `KnownFolder::Programs` y `CommonPrograms` (con su prueba de unicidad).
- `crates/dayana/tests/it/windows_tools.rs`: pruebas nuevas (+382 líneas).

## Decisiones y desvíos

- Nombres duplicados cuentan como varias apps (`shortcut:` abajo).
- `open_target` es `pub` para reutilizar la apertura ya validada.
- Recorrido con pila (sin recursión), tope de 5000 entradas y profundidad 5.
- `reparse` se mide al recorrer (en `scan`, con `DirEntry::metadata`), para no seguir enlaces.
- `CloseApp` sigue en `unavailable()` hasta T3.

## Pruebas y verificación

G1 con `scripts/g1.sh`, 15 pasos; solo falló uno: `wine-win32`, por
`notify::tests::a_setup_slower_than_the_wait_times_out_and_leaves_no_loop`, una prueba de tiempo con la VPS
cargada (carga 67), en `notify.rs`, que esta unidad no toca. Repetida sola, pasó 3 de 3.

- test-L 6211/0 · banco 295/0 · wine-dayana 2760/0 · wine-win-ui 269/0 · wine-dayana-common 634/0 · wine-dayana-voice 269/0.
- clippy (Linux y Windows) limpio · fmt limpio · `cargo deny` ok.

## Hallazgos de la G2

Revisores: RR, SFH, PTA, SEC y TDA. Sin CRÍTICO.
- 1 ALTO de SEC: resuelto como **riesgo aceptado** por analogía con R-132 / ADR-67. **Pendiente de que la orquestadora lo ratifique.**
- MEDIO y BAJO: subtareas en el #123.

## Atajos y pendientes

- `shortcut:` nombres duplicados se listan como varias apps; unificar si molesta al usuario.
- `shortcut:` TOCTOU entre el recorrido y la apertura; revalidar al abrir si se endurece RF-05.

## Cómo comprobarlo a mano

En el PC, con Andrés: pedir «lista mis apps» y «abre <app>». Prueba `#[ignore]`
`the_real_os_lists_the_real_start_menu`: solo lee el menú Inicio, sin micro, cámara ni altavoz.
