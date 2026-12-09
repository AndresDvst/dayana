# PI-T7 · Guías y verificación de las pruebas `it` (#152)

**Fecha:** 2026-12-09 · **Refs:** #152 · Solo documentación.

## Qué se hizo y por qué
Las pruebas de `crates/dayana/tests/` se juntaron en un solo ejecutable `it` (`tests/it/main.rs`). Se documenta cómo correr un módulo y se deja constancia de la verificación.

## Archivos
- `docs/desarrollo/compilacion.md` y `docs/en/development.md`: cómo correr un módulo, filtro por subcadena y reglas de las `#[ignore]` en Windows.
- `docs/construccion/PI-T7.md`: esta bitácora.

## Verificación (2026-12-09)
- `cargo test -p dayana --test it -- --skip voice_win::` ×10 en Linux: 10 de 10 pasadas, 2076 pruebas ok, 8 ignoradas, ~23 s cada una.
- Wine, módulo a módulo (todos los de `tests/it/main.rs` salvo `voice_win`, que abre el micrófono): `cargo test -p dayana --test it --target x86_64-pc-windows-gnu -- <módulo>::`. Ningún módulo con FAILED (los que no tienen pruebas en Windows salen con 0 passed, p. ej. `voice_*`).
- `cargo deny check`: EXIT 0 en la G1 con el `g1.sh` nuevo. De 14 pasos, 13 pasaron y los 2 pasos de Wine dieron 101 por pruebas con tiempo bajo carga que pasan solas (`notify.rs:306` y `providers/http.rs:460`), anotadas como subtarea del #152.
- G1 de I-T5: ver `PI-T5.md`.

## Atajos y pendientes
- Las dos pruebas sensibles al tiempo, en el #152.

## Cómo comprobarlo a mano
`cargo test -p dayana --test it -- installer_contract::` debe correr solo ese módulo.
