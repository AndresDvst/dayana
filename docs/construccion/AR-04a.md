# AR-04a · Errores de argumentos que se explican solos (RF-07.16, RF-05)

**Fecha:** 2026-11-26 · **Plan:** `docs/planes/arreglos-ef.md` (AR-04a y «Decisiones») · **Requisitos:** RF-07.16, RF-05 · **Riesgo:** medio.

**Código:** commits `9ca3620` (implementación) y `b9d2068` (ronda 1 de G2), fusionados en `main` en `f0002d5`. Cambia `crates/dayana/src/tools/parse.rs`, `mail.rs`, `mail_tests.rs` y `tests.rs`.

**Estado:** en `main`. G1 y G2 ✅. G3 en el PC pendiente (ver `ENELPC.md`, sección «AR-04a · Argumentos que faltan»).

**Quién lo construyó:** `gan-generator` (implementación) y `tdd-guide` (pruebas de la ronda 1).

## Qué se construyó y por qué

Con el modelo principal (DeepSeek), una petición podía acumular hasta 9 rechazos de argumentos en `actions`: el error de «falta la clave» no decía qué había llegado ni dónde iba cada cosa, y el modelo reintentaba a ciegas. Además, `to`/`cc` con una cadena en vez de lista fallaban aunque fuera una sola dirección válida.

## Cambios

**`9ca3620`**
- `Args::missing` (`parse.rs`): si falta una clave, el error nombra las claves que llegaron con valor. Pasan por `shown_key` (tope `SHOWN_KEY_MAX`, sin caracteres de control ni bidi) y `has_value`. **Nunca muestra valores.**
- Pistas fijas de dónde va cada cosa para `fs.write`, `notes.add` y `gmail.send`/`draft`.
- `mail.rs::addresses()`: `to`/`cc` aceptan como lista de uno una cadena con UNA dirección válida (`is_address`). Nunca se parte por comas (P2 = a).
- El error de lista lleva el ejemplo `["ana@ejemplo.com"]`.
- La prueba existente pasa de `json!("a@b.com")` a `json!("a@b")`.
- 6 pruebas, de RED a GREEN.

**`b9d2068` (ronda 1)**
- `fs_write_without_content_says_content_goes_in_content`.
- `gmail_send_without_subject…`, que ahora recorre send y draft.
- `empty_values_do_not_count_as_arrived_keys`.
- `gmail_to_bare_number_is_an_error`.
- cc en la aprobación.
- `missing_key_error_without_any_valued_key_has_no_arrived_list`.

## Decisiones y desvíos

- P2 = a: una cadena con una dirección se acepta; con comas, sigue siendo error (no se parte).
- Sin desvíos del plan.

## G2

- `security-reviewer`: APTO. `is_address` rechaza espacio, coma, `;`, `<>`, comillas y caracteres no ASCII. El tope de destinatarios no cambia. La aprobación enseña el mismo `Mail` que se envía.
- `rust-reviewer` (también de SF): APTO, 3 BAJO.
- `pr-test-analyzer`: APTO, 3 MEDIO (pista de `fs.write` sin prueba, `gmail.draft` sin prueba, claves vacías en «llegaron»). Cerrados en `b9d2068`; cada mutación (sin la pista de `fs.write`, sin draft, sin `has_value`) mata al menos una prueba.

## Pruebas y verificación

- G1 ×3: 4 682 pruebas ×3, 0 fallos. Árbol de `crates` idéntico.

## Atajos y pendientes

- Sin `shortcut:` nuevos. G3 en el PC pendiente.

## Cómo comprobarlo a mano

`ENELPC.md`, sección «AR-04a · Argumentos que faltan». Criterio: en `actions`, como mucho 1 rechazo de argumentos por petición, y el correo pide aprobación con el destinatario correcto.
