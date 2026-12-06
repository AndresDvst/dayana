# I70 — tanda 4: MEDIO/BAJO del barrido (net1, diantz, finger, scalar, `where`, `git`)

**Issue:** #70. **Implementó:** Grok Build (composer-2.5).

## Qué se construyó y por qué
Cuatro hallazgos MEDIO/BAJO del barrido de seguridad de #141. [RF-05]
- `net1`, `diantz`, `finger` y `scalar` daban Allow: ahora UnverifiedCommand (`net1` con `net` en `SETTINGS`, `diantz` en `ARCHIVERS`, `finger` y `scalar` en `UNVERIFIED`).
- `where carpeta:patrón` busca en esa carpeta: la parte anterior a `:` se comprueba como búsqueda; `where $VAR:patrón` da UnverifiedCommand (no se sabe qué carpetas son).
- `git log -p -- .en[v]`: en los pathspecs de `git`, `[` y `]` cuentan como comodín (`GIT_WILD`).
- `git blame -S<ruta>` y `-S <ruta>`: el valor es un archivo que git lee, se mira como lectura.

## Archivos
`crates/dayana/src/policy/windows/command.rs` (y su módulo de pruebas).

## Pruebas
`aliases_y_lolbins_de_la_tanda_70_dan_unv`, `where_carpeta_patron_y_env_de_la_tanda_70`, `git_corchetes_y_blame_pickaxe_tanda_70`.

## Atajos y pendientes
`-S` se trata así en cualquier subcomando de `git` (no solo `blame`). No hay prueba de la forma suelta `-S <ruta>`. `GIT_WILD` solo cambia `git`.
