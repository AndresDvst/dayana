# I70 — tanda 6: la regla de los interruptores de `findstr` en un solo sitio

**Issue:** #70. **Implementó:** `gan-generator` (la sonda del PC la hizo la orquestadora).

## Qué se construyó y por qué
Un ALTO real: `findstr /s.z x *` y `/s_i` recorren subcarpetas en `findstr` real (el PC dice «se ha omitido /.», pero la `s` se aplica) y la política daba Allow desde el perfil. Era la cuarta vuelta de la familia, hecha forma por forma, así que se modela **la regla** una vez: `findstr_switch(arg) -> Option<FindstrSwitch { recursive, value }>`. [RF-05]
- Cada letra de la cabeza cuenta sola; lo demás (dígitos, `.`, `_`, `/`, `-`) se ignora; `s` en cualquier posición recorre.
- `c`, `g`, `f`, `d` toman valor solo si van justo antes de `:`/`=` (la última letra de la cabeza). Si no, se descartan (sonda del PC: `/cz:x`, `-1gz:`, `-1dz:`).
- Se eliminan `findstr_switch_flags_rest`, `findstr_switch_value_flags_rest`, `findstr_dash_to_slash_head`, `findstr_switch_head`, `findstr_digit_switch_recurses` y `findstr_value_switch_letter`.

## Cambios de comportamiento
- `findstr /Users2/x y` pasa de PROT a Deny (el token se mira también como ruta, igual que `/Users/otro/Documentos`).
- En `findstr`, `/r`, `/e` y `/t` ya no recorren; solo `s`.
- Con un dígito en la cabeza, el valor de `/c` se mira además como ruta (más estricto).

## Archivos
`crates/dayana/src/policy/windows/command.rs`.

## Pruebas
`findstr_interruptor_cada_letra_cuenta_sola` (30 casos) más las de #141, #142, #143 y #70. `cargo test -p dayana --lib policy::windows`: 253 en Linux y Wine.

## Ronda 2 (MEDIO-ALTO de la G2)
Una cabeza con `/` interior y caracteres ajenos (`/s.z/x`, `/s~/x`, `/in/g.:…`) caía como operando-ruta y no recorría ni leía el valor. `findstr_switch` ya no la descarta: se lee como interruptor y, por `slash_path`, también como ruta (como `/Users2/x`). `/s\x` (con `\` en la cabeza) queda como ruta, sin comprobar en `findstr` real (`shortcut:`). Cambio: `/Users/x/a.txt x` pasa de Allow a Deny (más estricto). La tabla gana filas con valores sensibles, `=`, mayúsculas, valor vacío y `/d:` con lista.
