# I70 — tanda 7: la `\` en la cabeza de interruptores de `findstr`

**Issue:** #70. **Implementó:** `gan-generator` (la sonda del PC, la orquestadora).

## Qué se construyó y por qué
Sonda del PC (2026-12-06): `findstr /s\ hola *.txt`, `-s\i` y `/i\s` recorren subcarpetas; `/s\x` aplica `s` y `x`. La `\` se ignora como cualquier otro carácter ajeno, y la política daba Allow porque `findstr_switch` devolvía `None` con `\` en la cabeza. [RF-05]
- `findstr_switch` solo devuelve `None` con la cabeza vacía; una `s`/`S` en la cabeza recorre aunque haya `\`. Se quita el `shortcut:` de `\`.
- `path_args`: si el token original empieza por `-`, la lectura como ruta usa el texto original (`as_slash` lo convertía en `/a\..\.ssh`, que se resolvía como raíz de unidad).

## Cambios de valor
`findstr -a\..\.ssh x` pasa de Allow a PROT (lleva una `s` en `.ssh`: recorre, falla cerrado). `findstr x -a\..\.ssh\id_rsa` sigue en PROT.

## Pruebas
13 filas nuevas en `findstr_interruptor_cada_letra_cuenta_sola` (`/s\`, `-s\i`, `/i\s`, `/s\x` con `a.txt` y `*.txt`, `/s\..\.ssh`, `-a\..\.ssh`, y las versiones sin `s` en Allow). `*.txt` da PROT por el comodín; las filas con `a.txt` son las que discriminan.
