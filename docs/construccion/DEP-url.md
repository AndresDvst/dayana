# DEP-url · Actualización de `url` por RUSTSEC-2026-0592

**Fecha:** 2026-11-23 · **Fase:** dependencias durante el arreglo de la G3 en el PC · **Plan:** `docs/planes/arreglos-G3-PC-2026-11-17.md` (aviso de `cargo deny` que salió con AR-02). **Requisitos:** CC-03 (dependencias y seguridad).

**Estado:** `a246bfe` (cambio de dependencias) y fusión `e31eadb`, en `main`. G1 ×3: 4 408 ×3. `cargo deny check` ✅. Revisión de seguridad (SEC): APTO.

## Qué se construyó y por qué

`cargo deny check` marcó el aviso RUSTSEC-2026-0592 sobre `url` durante la G1 de AR-02, un aviso nuevo y ajeno a esa unidad. Se actualizó `url` de 2.5.8 a 2.5.9 y `form_urlencoded` a 1.2.3, que es la versión que cierra el aviso.

## Archivos

- **`Cargo.lock`:** únicamente. No cambia el `Cargo.toml` ni el código.

## Decisiones y desvíos

- **SEC APTO:** el código no llama a `Url::origin()`, así que el riesgo del aviso era teórico en este proyecto. Aun así se actualiza, porque el aviso bloquea `cargo deny`.

## Pruebas y verificación

- G1 ×3: 4 408 ×3, sin fallos.
- `cargo deny check` ✅.

## Hallazgos de la revisión y cómo se resolvieron

- **SEC:** APTO. Sin hallazgos.

## Atajos (`shortcut:`) y pendientes

- **Ninguno.**

## Cómo comprobarlo a mano

1. `cargo deny check` debe pasar sin el aviso RUSTSEC-2026-0592.
2. `grep -A1 'name = "url"' Cargo.lock` debe mostrar la versión 2.5.9.
