# abierto · Archivos para abrir el código y los PROGRESO-* (#16, #17)

**Fecha:** 2026-12-04 · **Issues:** #16 (código abierto) y #17 (archivos `PROGRESO-*.md`) · **Riesgo:** bajo (documentos y metadatos de `Cargo.toml`, sin lógica nueva).

**Código:** rama `abierto`, worktree `.worktrees/abierto`.

**Estado:** G1 y G2 ✅. El #16 sigue abierto con `status: waiting` hasta que Andrés cree el correo de contacto.

**Quién lo construyó:** `doc-updater` escribió los `.md` y `build-error-resolver`, los `Cargo.toml`. Lo orquestó la sesión empleada E3.

## Qué se construyó y por qué

- **#16:** los archivos necesarios para abrir el código. Las decisiones están en `docs/planes/codigo-abierto.md`.
- **#17:** los cuatro `PROGRESO-*.md` de la raíz (`docs/planes/version-windows.md`, §6).

## Archivos creados o cambiados

- `LICENSE`: GPL-3.0 íntegra de gnu.org (sha256 `3972dc97…6986`), idéntica a la de Debian.
- `NOTICE`: copyright y atribución (GPL-3.0, §7(b)).
- `CONTRIBUTING.md` y `CONTRIBUTING.en.md`.
- `README.md` y `README.en.md`.
- `SECURITY.md`.
- `CODE_OF_CONDUCT.md`: Contributor Covenant 2.1 oficial, en español.
- `.github/`: plantillas de error, mejora y PR, más `config.yml`.
- `PROGRESO-GENERAL.md`, `PROGRESO-LINUX.md`, `PROGRESO-MACOS.md` y `PROGRESO-WINDOWS.md`.
- `Cargo.toml` del workspace y de las 5 crates: `license = "GPL-3.0-or-later"`.
- `deny.toml`.

## Decisiones y desvíos

- El `metadata.json` de la isla no lleva licencia, porque GNOME Shell no tiene ese campo. La cubre el `LICENSE` de la raíz (lo confirmó `rust-reviewer`).
- Sin donaciones ni `FUNDING.yml`, y sin CLA ni DCO: se decide al abrir el repositorio.
- CONTRIBUTING dice que el aporte se distribuye bajo GPL-3.0-or-later.
- El README deja de decir «solo Linux» y enlaza los `PROGRESO-*.md`.
- La orden de las pruebas de la isla, en CONTRIBUTING y en la plantilla de PR, es el bucle `( for t in tests/*.test.js; do gjs -m "$t" || exit 1; done )`, porque `gjs -m tests/*.test.js` solo ejecutaba el primer archivo (arreglado en CLAUDE.md con el #53).

## Pruebas y verificación (G1)

- `cargo fmt --all -- --check` ✅.
- `cargo clippy --all-targets --all-features -- -D warnings` ✅.
- `cargo test --workspace` ✅: 4 781 pruebas aprobadas, 0 fallos.
- `cargo deny check` ✅ (advisories, bans, licenses y sources).
- `Cargo.lock` sin cambios. `grep allow(unsafe_code)` igual que en `main` (3).
- Sin `gjs` ni banco, porque no cambia código de la isla, de la ventana ni de la voz.

## Hallazgos de la revisión (G2)

- `rust-reviewer` (Cargo): APROBADO, con dos notas BAJO:
  1. `private = { ignore = true }` de `deny.toml` no avisaría si una crate nueva se quedara sin licencia. Se anota, sin cambiarlo.
  2. El `metadata.json` queda sin licencia. Si algún día se empaqueta la isla sola, hay que copiar el `LICENSE` en el zip.
- Los `.md` los revisó E3, con cuatro arreglos de texto: la primera frase del README, el estado de la G3 en `PROGRESO-LINUX.md`, la carpeta de `gjs` y el bucle de `gjs`. Después los revisa la orquestadora.

## Atajos y pendientes

- El contacto del código de conducta queda como `[contacto pendiente: lo decide Andrés]`. El #16 sigue abierto hasta que Andrés cree el correo.
- Del #16 queda para después la auditoría del historial antes de publicar.

## Cómo comprobarlo a mano

- `sha256sum LICENSE`.
- `cargo metadata --no-deps --format-version 1`: muestra la licencia de cada crate.
- `cargo deny check`.
- Abrir los enlaces del README.
