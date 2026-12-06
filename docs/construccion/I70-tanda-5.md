# I70 — tanda 5: `findstr` con valor `g:`/`f:`/`d:` en cualquier lista de interruptores y corchetes en `glob_match`

**Issue:** #70. **Implementó:** Grok Build (composer-2.5).

## Qué se construyó y por qué
- `findstr`: un interruptor con dígitos, letras, `/` y `-` antes de `:`/`=`, con valor y última letra `d`, `f` o `g` (`/1g:`, `/i1f:`, `-1d:.ssh`) se trata como `/d:`, `/f:`, `/g:`: el valor se mira como ruta y pide confirmación (ruta protegida si lo es). Los dígitos solo se admiten para decidir la letra del valor; no cambian qué es ruta y qué es interruptor para el resto. `/in/g:` y `/in/f:` con ruta protegida ya daban ruta protegida. [RF-05]
- `glob_match`: un grupo `[…]` casa con un carácter cualquiera (como `?`; sobre-casar solo pide más protección). Así `git log -- …\gclou[d]\x` da Deny, no solo confirmación.

## Archivos
`crates/dayana/src/policy/windows/command.rs`; `docs/arquitectura-windows.md` (ADR-68: riesgos aceptados de #70, decididos por la orquestadora el 2026-12-06).

## Ronda 2 (ALTO de la G2)
La G2 halló que `findstr /1s KEY config` (y `/s1`, `/1si`, `-1s`) daba Allow: el dígito impedía detectar la `s` de recorrido. `findstr_digit_switch_recurses` lo cubre solo si todas las letras son de interruptor de `findstr` (`abcdefgilmnoprsvx`), para no convertir `/Users2/x` en recorrido. Además: `/c1:`/`/1c:` vuelven a mirar el valor como ruta, y `glob_match` cierra `[…]` con el primer `]` (saltando `!`/`^` y un `]` inicial) y deja `[` literal si no cierra.

## Ronda 3 (2 ALTO de la re-revisión)
- `findstr_digit_switch_recurses` ya no filtra letras: `findstr` ignora las desconocidas, así que `/1sz KEY config` recorre. Coste aceptado: `/Users2/x` pasa a recorrer (falla cerrado).
- `/1c:x` y `/c1:x` vuelven a dar `Some('c')` (los operandos cuentan como archivos) y, con dígito, el valor se mira además como ruta.

## Atajos
`[` sin `]` queda como carácter literal. `[…]` se trata como un solo carácter, sin entender clases ni rangos (`[a-c]`): sobre-casa.

## Pruebas
`findstr_con_letras_pegadas_en_interruptores` (formas `/in/g:`, `/1g:`, `/1d:`, `-1f:`), `glob_match` (`gclou[d]`) y `git_log_con_corchetes_en_pathspec_casa_gcloud_nunca`. `cargo test -p dayana --lib policy::windows::command`: 114 en Linux y Wine.
