# AR-11b · La política niega los programas y `open_app` de una app apagada (RF-05, CC-11)

**Fecha:** 2026-11-27 · **Plan:** `docs/planes/arreglos-ef.md` (AR-11 y «Decisiones») · **Requisitos:** RF-05, CC-11, MA-01 · **Riesgo:** medio.

**Código:** commits `2618e3c` (implementación) y `b694a72` (ronda 1 de G2), fusionados en `main` en `95e89f7`. Cambia `crates/dayana/src/policy/blacklist/{mod,rules,tables,tests}.rs` y `crates/dayana/src/policy/risk.rs`.

**Estado:** en `main`. G1 y G2 ✅. G3 en el PC pendiente (ver `ENELPC.md`, sección «AR-11b · Programas de apps apagadas»).

**Quién lo construyó:** `gan-generator` (implementación y ronda 1).

## Qué se construyó y por qué

AR-11 solo avisaba al modelo en el *prompt*. Andrés decidió el 2026-11-26 cerrar en la política los caminos que dejaba abiertos: con una app apagada, sus programas y `open_app` de su cliente se niegan con `APP_OFF`.

## Cambios

**`2618e3c`**
- `PROGRAM_APPS` (`policy/blacklist/tables.rs`) gana programas de Música, Gmail y Calendar. `thunderbird` y `evolution` van a la vez en Calendar y Gmail: se niegan si cualquiera de las dos está apagada.
- `word_off` y `program_off` admiten varias apps por programa.
- `opens_off_app` en `blacklist/mod.rs`, y `OpenApp` → `Deny(APP_OFF)` en `risk.rs::classify`.
- `open_url mailto:` ya estaba rechazado por `normalize_url`.

**`b694a72` (ronda 1)**
- `Kind::Snap`: `snap run` → `Deny(GUI)`, como `flatpak run`. El resto de `snap` sigue como `install`, con el mismo `with(.., &[Read])`.
- `opens_off_app` parte por `-`, quita las cifras finales y une parejas con `-` (ids como `org.gnome.Calendar` o `spotify-launcher`).
- 16 programas más: `cvlc`, `mplayer`, `ffplay`, `cmus`, `mocp`, `ncmpcpp`, `totem`, `celluloid`, `spotify-launcher`, `geary`, `claws-mail`, `alpine`, `ssmtp`, `sendemail`, `korganizer` y `calcurse`.
- La prueba de nombres repetidos es más estricta y se quita la excepción de `TABLE`.
- `APP_WRAPPERS` sin cambios, con `shortcut:` (`ionice`, `taskset`, `systemd-run` y `flatpak-spawn` llevan valores que no son cifras).
- `shortcut:` en `open_path`: un `.mp3`, `.eml` o `.ics` sigue abriendo el reproductor o el cliente.

## G2

- `security-reviewer` (también R y SF): APTO, 3 MEDIO: `snap run` se colaba, los ids con guion o cifra también, y faltaban programas habituales. Cerrados en `b694a72`.
- `pr-test-analyzer`: APTO, 2 MEDIO: la prueba de repetidos saltaba `thunderbird` y `evolution`, y la excepción estaba también en la prueba de `TABLE`. Cerrados.
- Mutaciones: mueren las de `snap`, la de no partir por `-` y la de no unir parejas.

## Pruebas y verificación

- G1 ×3, con A12a dentro: 4 743 pruebas ×3, 0 fallos.

## Atajos, riesgos y pendientes

- Partir por `-` puede negar de más: un id con un trozo `mail` o `gh`.
- `mail` como palabra suelta en un comando que no se puede analizar da `APP_OFF_UNPARSED` con Gmail apagado.
- `opens_off_app` es textual y no mira el `.desktop` real.
- Nombres traducidos («Calendario», «Cliente de correo») se cuelan.
- `shortcut:` en `APP_WRAPPERS` y en `open_path` (arriba).
- G3 en el PC pendiente.

## Cómo comprobarlo a mano

`ENELPC.md`, sección «AR-11b · Programas de apps apagadas».
