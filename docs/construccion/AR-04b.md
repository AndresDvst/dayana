# AR-04b · Descripción mínima en los campos ambiguos (RF-07.16)

**Fecha:** 2026-11-27 · **Plan:** `docs/planes/arreglos-ef.md` (AR-04b y «Decisiones») · **Requisitos:** RF-07.16 · **Riesgo:** bajo.

**Código:** commit `60b302f`, fusionado en `main` en `41c4cc4`. Cambia `crates/dayana/src/tools/specs.rs` y `tools/tests.rs`.

**Estado:** en `main`. G1 y G2 ✅. G3 en el PC pendiente (ver `ENELPC.md`, sección «AR-04b · Campos ambiguos»).

**Quién lo construyó:** `gan-generator`.

## Qué se construyó y por qué

Algunos modelos (DeepSeek) rechazaban argumentos porque no sabían para qué acción servía cada campo. Se añadió una descripción mínima a los ambiguos, medida contra el presupuesto de tokens.

## Cambios

- Descripciones en `tools/specs.rs`: `fs.query`: «solo search»; `fs.content`: «texto de write»; `notes.title`/`body`: «obligatorio en add»; `gmail.subject`: «obligatorio en send y draft»; `gmail.to`: «lista de correos».
- Presupuesto: 1 811 → 1 877 de 2 000 (voz: 1 889).
- Prueba nueva: `ambiguous_props_have_a_description`.

## G2

- `security-reviewer` (también R, SF y PT): APTO, sin MEDIO.

## Pruebas y verificación

- G1 ×3: 4 711 pruebas ×3, 0 fallos.
- G3 con DeepSeek de principal: una nota, un borrador y un `fs write` → 0 rechazos de argumentos.

## Atajos y pendientes

- Ninguno. Quedan 123 tokens de margen en texto.

## Cómo comprobarlo a mano

`ENELPC.md`, sección «AR-04b · Campos ambiguos».
