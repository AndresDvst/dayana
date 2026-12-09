# PI-T5 · Arreglos abiertos de `scripts/g1.sh` (#152)

**Requisitos:** CC-03. Implementada por un subagente de Claude (Sonnet 5.5).

## Qué se construyó y por qué

`g1.sh` podía dar un verde falso (un paso con 0 pruebas, un `unsafe` nuevo, una G1 cortada) o colgarse
(RAM que nunca llega, un paso sin tope). Se cerraron los diez puntos abiertos, sin cambiar el uso
`bash scripts/g1.sh <carpeta>` ni el formato de salida (`== paso EXIT n · pasadas · fallidas · ignoradas · s` y `== FIN`).

## Archivos

- `scripts/g1.sh` (cambiado).
- `scripts/test-g1.sh` (nuevo): pruebas con un `cargo` falso en el `PATH` y un repositorio de juguete en un `mktemp -d`.
- `docs/construccion/PI-T5.md` (este archivo).

## Cambios en `g1.sh`

1. Un paso `test` que sale con 0 pero pasa menos del mínimo falla: `test-L` y `wine-dayana` piden 1000, el banco 100 (ronda 250) y el resto 1.
2. `unsafe`: se compara por archivo con la lista `UNSAFE_OK` (`dayana-win32/src/lib.rs`, `dayana/tests/command.rs` y `dayana/src/platform/linux/reaper.rs`); cualquier otro falla y se lista.
3. `espera_ram` lee `MemAvailable` de `/proc/meminfo` y se rinde a los 30 min (`G1_RAM_ESPERA_MAX`): el paso falla con mensaje.
4. Cada paso va con `timeout -k 30` (90 min, `G1_PASO_TIMEOUT`); el código 124 o 137 sale como «tiempo agotado».
5. Sin `2>/dev/null` en el `cd`; si no hay `Cargo.toml`, mensaje y exit 2.
6. `flock` sobre `target/g1.lock`; si está tomado, exit 2. Los hijos cierran el fd 9 (`9>&-`) para que sccache no retenga el cerrojo.
7. Quitado `build-L`.
8. `trap` en EXIT/INT/TERM: si no se llegó a `== FIN`, imprime `== FIN INTERRUMPIDO` y sale distinto de 0.
9. Un paso `wine-*` sin ninguna línea `Running` falla.
10. Si las líneas de paso impresas son menos de `ESPERADAS` (14), falla.

Variables de entorno para poder probar sin esperar (valores por defecto = los reales): `G1_PASO_TIMEOUT`, `G1_RAM_ESPERA_MAX`, `G1_RAM_MIN_GB`, `G1_RAM_POLL`.

## Ronda 1 (ALTO de la G2)

El TERM no cortaba el paso: bash difiere el trap con un hijo en primer plano y `timeout` deja cargo/rustc/wine huérfanos.
Ahora cada paso corre en segundo plano con `setsid` (PGID = PID del hijo) y `wait`; `interrumpido` manda TERM al grupo
(KILL a los 10 s), espera y solo entonces imprime `== FIN INTERRUMPIDO` (143/130). Además: `</dev/null` en el hijo y
comprobación inicial de `flock timeout nice awk setsid` (exit 2). La prueba espera al PID que escribe el cargo falso, exige
salir en menos de 6 s y que ese PID ya no exista; con el hijo en primer plano falla («TERM tardó 30 s»).

## Pruebas

`bash scripts/test-g1.sh` → 20 comprobaciones OK y «todo bien». Cubre: camino feliz (14 líneas EXIT, sin `build-L`),
0 pruebas, mínimo de `test-L`, `unsafe` dentro y fuera de la lista, sin `Cargo.toml` / carpeta inexistente / sin argumento,
cerrojo tomado, timeout, RAM agotada, Wine sin ejecutables e interrupción con TERM. `bash -n` limpio en ambos scripts.
No se lanzó el `g1.sh` real sobre el proyecto.

## Atajos y pendientes

- `shortcut:` al agotarse el tiempo, `timeout` solo alcanza al grupo del paso (`setsid`); un proceso que cree su propio grupo escaparía.
- El punto 10 (14 líneas) no tiene una rotura propia: el contador solo salta si el script sale antes de tiempo, caso que ya cubre el `trap`.
- `shellcheck` no está instalado: sin pasar.
- El plan `docs/planes/plan-instalador-y-publicacion.md` no existe en este worktree; se siguió el encargo.
- `ESPERADAS=14` y `UNSAFE_OK` hay que actualizarlos a mano al añadir pasos o excepciones.

## Cómo comprobarlo a mano

`bash scripts/test-g1.sh`; y `bash scripts/g1.sh <worktree>` dos veces a la vez: la segunda sale con 2.
