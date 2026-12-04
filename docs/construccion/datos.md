# Datos · Quitar datos personales y de infraestructura (#21)

**Fecha:** 2026-12-04 · **Fase:** preparación para abrir el repositorio · **Riesgo:** bajo · **Rama:** `datos` (worktree `.worktrees/datos`). Sin commit: lo hace la sesión que fusiona.

## Qué se construyó y por qué

Issue #21: quitar los datos personales y de infraestructura de los archivos actuales antes de abrir el repositorio (`docs/planes/codigo-abierto.md` §3). No cambia el comportamiento del producto: solo pruebas y documentos.

**Quién:** `gan-generator` cambió las pruebas y `doc-updater`, los documentos. Lo orquestó la sesión empleada E3.

## Qué se cambió

- Una dirección de correo real y su variante (el caso A12a: el modelo tradujo «campos» por «fields») pasan a `camposdemo@example.com` y `fieldsdemo@example.com`, en:
  - las pruebas `policy/recipients.rs`, `policy/approval.rs` y `agent/turn/tests.rs`;
  - `ENELPC.md` y 3 documentos.
- Una ruta de casa real en la prueba de `encode_folder` (`tools/claude_code.rs`) pasa a `/home/user/…`, y `~usuario` en `tests/security.rs` pasa a `~otro`.
- Los datos de acceso de la VPS de desarrollo salen de `docs/planes/fase-2.md`.
- Rutas de casa en 6 documentos pasan a rutas relativas.
- Los identificadores de sesión de opencode salen de 10 documentos (las frases siguen diciendo que lo hizo opencode).

## Decisiones

- Las direcciones ficticias como `ana@gmail.com` se quedan, porque prueban el dictado «arroba gmail punto com».
- Los identificadores públicos de la app se quedan: el nombre de D-Bus, la carpeta de la extensión, el nombre del repositorio y el del autor.
- Los datos quitados se guardaron fuera del repositorio antes de borrarlos.

## Pruebas y verificación (G1)

- `cargo fmt --all -- --check`: bien.
- `cargo clippy --all-targets --all-features -- -D warnings`: bien.
- `cargo test --workspace`: 4 781 pruebas aprobadas, 0 fallos (incluida `tests/security.rs`).
- `cargo deny check`: bien.
- `allow(unsafe_code)`: igual que en `main` (3).
- Un `git grep` de los patrones quitados no da nada.

## Hallazgos de la revisión (G2, riesgo bajo)

- `rust-reviewer`: APROBADO.
- `silent-failure-hunter`: sin hallazgos.
- `pr-test-analyzer`: sin hallazgos. Las pruebas siguen probando lo mismo: mayúsculas, la variante no escrita, el aviso y el «sí» por voz, y `encode_folder` con barra y espacio.
- En la revisión de los documentos, E3 encontró una frase rota en `A12a.md`, y `doc-updater` arregló otras dos que había dejado (`F2-U03.md` y `MA-03-MA-04.md`).

## Pendiente

Los datos siguen en los commits antiguos. Antes de publicar, hay que auditar el historial de git con una herramienta como `gitleaks` (sigue en el #16 y en `codigo-abierto.md` §3).

## Cómo comprobarlo a mano

```
cargo test -p dayana --lib policy::recipients
cargo test -p dayana --test security
```
