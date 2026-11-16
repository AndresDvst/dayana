# Fix · Pruebas intermitentes de `reaper` y `meet` (solo pruebas)

**Fecha:** 2026-11-16 · **Fase:** fuera de fase (arreglo de pruebas en `main`) · **Riesgo:** bajo, solo afecta a pruebas · **Rama:** `fix-reaper` (worktree `.worktrees/fix-reaper`). Sin commit: lo hace el orquestador.

**Estado:** el código está en el worktree, sin commit. Verificado con 20 rondas seguidas sin fallos. G2 (R y PT) sin ALTO.

## Qué se construyó y por qué

En la G1 ×3 de `main`, con la VPS a carga media 24 (8 vCPU), fallaron por tiempo dos grupos de pruebas. Se arreglaron en su **causa**, sin tocar producción ni subir los plazos.

1. **`reaper.rs`, «// 7»** (`sweep_does_not_collect_the_sudo_window_while_the_slot_has_it`, de F4-U09 y F2-U19):
   - la espera hasta el estado `Z` era asíncrona; al ceder el hilo, arrancaba la vigilancia del `SudoSlot`, que a los 100 ms recogía la ventana antes del `sweep`;
   - **arreglo:** espera síncrona (`wait_until`), sin ningún `await` entre `launch` y `sweep`, y `flavor = "current_thread"` explícito.
2. **`meet.rs`** (F5), cuatro pruebas: `a_broken_vad_marks_the_channel_down_and_relaunches_it_with_a_new_vad`, `a_dead_others_recorder_is_relaunched_at_the_next_tick`, `a_dead_me_recorder_is_relaunched_at_the_next_tick` y `a_channel_that_cannot_be_relaunched_is_marked_once_and_again_when_it_returns`:
   - con `start_paused`, `settle()` no esperaba a que el hilo real del canal terminara, y el tic de la vigilancia llegaba antes de que `is_finished()` fuera `true`;
   - **arreglo:** una fuente de prueba `Tracked` avisa cuando termina el hilo del canal, y la prueba espera ese aviso (`until`) antes de `advance`.

## Archivos

- `crates/dayana/tests/reaper.rs` (prueba «// 7»);
- `crates/dayana/tests/meet.rs` (`Tracked`, `ThreadEnd`, `tracked`, `last_ended` y las cuatro pruebas).

Solo cambian pruebas. No hay cambios en producción.

## Pruebas y verificación

- **Reproducción:** en `reaper` con una pausa de 300 ms; en `meet` con 5 ms de retardo por trama. Antes del arreglo, fallaban.
- **Después del arreglo:** `cargo test -p dayana --test reaper --test meet`, 20 rondas sin fallos (`meet` 56 y `reaper` 15 cada vez), con carga media de 5,7 a 8,3.
- **`cargo fmt --check` y `cargo clippy`:** sin avisos.
- **Compilación:** por la carga, las tres sesiones bajaron a un solo `cargo` a la vez, con `CARGO_BUILD_JOBS=3 nice -n 10` para compilar. Las pruebas se ejecutaron sin `nice` (regla R-6).

## Hallazgos de la revisión y cómo se resolvieron

**G2 (R y PT), sin ALTO.** Los MEDIO quedaron anotados con `shortcut:` en el código, porque dependen de supuestos:

- el aviso depende del orden interno de `std` (`is_finished` antes de los destructores de `thread_local`), que su documentación no garantiza. Si cambia, vuelve la intermitencia, pero no un falso verde;
- `Tracked` supone que la lectura ocurre en el hilo del canal. Si la lectura pasa a otro hilo, la bandera hay que atarla a ese hilo.

**BAJO:** `flavor = "current_thread"` es el valor por defecto de `#[tokio::test]`; solo lo deja explícito.

## Atajos (`shortcut:`) y pendientes

- **Atajos:** 2, ambos en `meet.rs` (`ThreadEnd` y `Tracked`), con su condición de revisión en el propio comentario.
- **Pendiente:** ninguno en la unidad. Si alguna de las dos suposiciones cambia, revisar esas dos pruebas primero.

## Cómo comprobarlo a mano

```
cargo test -p dayana --test reaper --test meet
```

Para forzar la carrera de `reaper`, añadir una pausa de 300 ms entre `launch` y `sweep`: la prueba debe seguir pasando.
