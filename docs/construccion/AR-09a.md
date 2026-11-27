# AR-09a · Horas bien y cortas (RF-06.1)

**Fecha:** 2026-11-26 · **Plan:** `docs/planes/arreglos-c4.md` (AR-09a) · **Requisitos:** RF-06.1 · **Riesgo:** bajo.

**Código:** commits `70bfb28` (implementación) y `deca700` (ronda 1 de G2), fusionados en `main` en `7026698`. Cambia `crates/dayana-common/src/db/history.rs`, `db/tests.rs`, `db/types.rs`, `crates/dayana-common/tests/window_db.rs`, `crates/dayana-ui/src/view/conversation.rs` y `window/turns.rs`.

**Estado:** en `main`. G1 y G2 ✅. G3 en el PC pendiente (ver `ENELPC.md`, sección «AR-09a · Horas»).

**Quién lo construyó:** `gan-generator` (implementación) y `tdd-guide` (ronda 1).

## Qué se construyó y por qué

`Db::local_now` ya guarda la hora local (`AAAA-MM-DD HH:MM`), pero al leerla se pasaba otra vez a local con `datetime(…,'localtime')`. De ahí el desfase de 5 h y los segundos.

## Cambios

**`70bfb28`**
- Se quita la conversión en las 3 consultas de `history.rs`: Conversación, Historial (`history_rows`) y Registro (`action_rows`). Las de Historial y Registro también estaban mal.
- `turn_time(at_local, today)` en `view/conversation.rs`: «HH:MM» si es de hoy y «dd/mm HH:MM» si no. Con una entrada rara devuelve el texto tal cual.
- En `window/turns.rs`, `today` sale de `glib::DateTime::now_local()`; si falla, se muestra siempre la fecha.
- Pruebas: `conversation_rows_keep_stored_local_time`, `turn_time_today_shows_only_hhmm`, `turn_time_other_day_shows_date`, `turn_time_drops_seconds`, `turn_time_malformed_is_passed_through`.

**`deca700` (ronda 1)**
- Constante `LOCAL = "2026-11-17 16:03"` y pruebas `history_time_is_read_as_stored_local` y `action_time_is_read_as_stored_local`; se elimina `local_of`.
- `turn_time_non_ascii_in_the_first_16_bytes_does_not_panic` (`"2026-11-17 16:0ñ"`) y un caso corto.
- Mueren las mutaciones con `strftime`, con `localtime` y sin `is_ascii`.

## Decisiones y desvíos

- No se migra nada: las 3 columnas se guardan en local desde F1-U09a (`280c75c`), así que no hay datos viejos en UTC.

## G2

- `rust-reviewer` (también SF): APTO. 1 MEDIO (fixtures con `Z`) y 3 BAJO.
- `pr-test-analyzer`: APTO, con el mismo MEDIO. Cerrado en `deca700`.

## Pruebas y verificación

- G1 ×3: 4 710 pruebas ×3, 0 fallos.

## Atajos y pendientes

- Ninguno. G3 en el PC pendiente.

## Cómo comprobarlo a mano

`ENELPC.md`, sección «AR-09a · Horas».
