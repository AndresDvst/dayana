# F6-SECb · La escritora de notas de la ventana solo escribe en `notes`

**Fecha:** 2026-11-16 · **Fase:** 6, carril C (SEC), adelantada por decisión del usuario, sin esperar a CC-11.1 · **Riesgo:** medio · **Plan:** `docs/planes/fase-6.md`, «F6-SECb». **Requisitos:** RF-05 (defensa en profundidad del registro, RF-08.3), CC-12.4 y CC-03.3. **Rama:** `f6-secb` (worktree `.worktrees/F6-SECb`). Commits: `e265ec2` (RED), `99e49c0` (GREEN) y `0756d23` (arreglos de la G2).

**Estado:** código y pruebas listos. G1: `fmt` ✅, `clippy` sin avisos, 4 014 pruebas, `cargo deny` ✅ y `Cargo.lock` sin cambios. `dayana-ui` sigue sin `reqwest`, `whisper-rs`, `ort` ni `dayana-voice`. G2 (SEC, DB, R, SF y PT): sin ALTO tras los arreglos; PT pendiente de re-revisión. G3 en el PC pendiente, junto con el cierre de F6.

## Qué se construyó y por qué

Cierra la deuda de DB MEDIO-1 (F4-cierre:86) y F4P:1052. La conexión con escritura que usa la ventana para las notas podía, en teoría, escribir en cualquier tabla. Ahora SQLite la limita con un autorizador.

- **Dependencia:** `rusqlite` con `features = ["bundled", "hooks"]`. Sin crates nuevos; `Cargo.lock` no cambia.
- **Apertura (`crates/dayana-common/src/db/mod.rs`):** en `open_checked`, solo si `!read_only` y después de `configure` y de comprobar `user_version`, se llama a `conn.authorizer(Some(notes_only))?`. Si la instalación del autorizador falla, la apertura falla.
- **Regla (`notes_only`, pura):**
  - permite `Select`, `Read` de cualquier tabla, `Function`, `Transaction`, `Insert`, `Update` y `Delete` solo si la tabla es `notes`;
  - niega todo lo demás: `Pragma`, `Attach`, `Detach`, `Savepoint`, `Recursive`, `Create*`, `Drop*`, `Alter`, `Reindex`, `Analyze`, vtables, `Unknown` y un `_ => Deny` final, porque `Action` es `#[non_exhaustive]`.
- **Qué no lo lleva:** `Db::open` (el demonio) y la conexión de solo lectura. El demonio conserva su acceso completo.
- **Error (`db/types.rs`, `DbError::is_denied()`):** la ventana lo reconoce como `NoteFailure::Denied`, con el texto «Dayana bloqueó una escritura fuera de las notas».
- **Ventana (`crates/dayana-ui/src/window/notes.rs`, `view.rs`):** al guardar o borrar una nota denegada, avisa en stderr con `crate::warn`. Un `Denied` no debería pasar nunca, porque la escritora solo emite sentencias sobre `notes`.

## Hallazgos del diseño

- **VACUUM:** SQLite 3.54.1 ejecuta `VACUUM` con un `ATTACH` interno que pasa por el autorizador. Por eso `VACUUM` y `VACUUM INTO` se niegan antes de crear el archivo. Está probado.
- **`INSERT INTO notes … SELECT FROM turns`:** se permite. No copia nada que la ventana no pueda leer ya. Hay una prueba que lo fija.

## Archivos

- `crates/dayana-common/Cargo.toml` (features de `rusqlite`);
- `crates/dayana-common/src/db/mod.rs` (autorizador, `notes_only`);
- `crates/dayana-common/src/db/types.rs` (`is_denied`);
- `crates/dayana-common/src/db/tests.rs` (pruebas de denegación, unitarias);
- `crates/dayana-common/tests/window_notes.rs` (prueba RED);
- `crates/dayana-ui/src/view.rs` y `src/window/notes.rs` (`NoteFailure::Denied`, aviso y búsqueda con la escritora);
- `crates/dayana-ui/tests/window_view.rs`.

## Decisiones y desvíos respecto al plan

- **Dónde van las pruebas de denegación:** en las unitarias de `db/tests.rs` y no en `tests/window_notes.rs`. `Db` no expone SQL libre y `conn` es privado, así que desde fuera no se puede probar.
- **La prueba RED** lee `user_version` con otra `Connection`, porque la escritora ya niega `Pragma`.
- **Búsqueda de notas:** `search_notes` pasa por la escritora, para que la lectura también quede bajo el autorizador.

## Pruebas y verificación

- **RED (`e265ec2`):** la escritora de notas no puede escribir fuera de `notes` ni cambiar el esquema; el demonio no lleva autorizador.
- **GREEN (`99e49c0`):** el autorizador `notes_only` en `open_checked` y `DbError::is_denied()`.
- **Ronda de la G2 (`0756d23`):**
  - `VACUUM` y `VACUUM INTO` probados (quedan bloqueados);
  - 12 sentencias más en la prueba de denegación: `SAVEPOINT`, `RELEASE`, `CREATE TEMP`, `TRIGGER`, `VIEW`, `DETACH`, `ALTER`, `REINDEX`, `ANALYZE`, `INSERT OR REPLACE` y la CTE recursiva;
  - `INSERT … SELECT` fijado con prueba;
  - `NoteFailure::Denied` y aviso propio.
- **G1:** `cargo fmt --all -- --check` y `cargo clippy --all-targets --all-features -- -D warnings` sin avisos; `cargo test --workspace` con 4 014 pruebas; `cargo deny check` ✅.

## Hallazgos de la revisión y cómo se resolvieron

**G2 (SEC, DB, R, SF y PT), solo informe.** SEC, DB, R y SF aprueban sin ALTO.

- **ALTO de PT (VACUUM INTO), cerrado:** resultó que ya se bloqueaba por el `ATTACH` interno. Ahora una prueba lo fija. **Re-revisión de PT: CERRADO.**
- **MEDIO arreglados:** las 12 sentencias de la prueba de denegación, `INSERT … SELECT` fijado, `search_notes` con la escritora y `NoteFailure::Denied`.
- **BAJO no hechos (fuera de la ficha):**
  - autorizador también en la conexión de solo lectura;
  - lista blanca de funciones.

## Atajos (`shortcut:`) y pendientes

- **Pendiente de re-revisión:** PT, sobre el cierre del ALTO de VACUUM INTO.
- **Pendiente de G3:** editar y borrar una nota desde la ventana en el PC. Va con el cierre de F6.
- **Límites abiertos (BAJO):** autorizador en la conexión de solo lectura y lista blanca de funciones. No están en la ficha de F6-SECb.

## Cómo comprobarlo a mano

- En el PC, desde la ventana: crear, editar y borrar una nota. Tiene que funcionar sin avisos.
- Las pruebas de denegación están en `crates/dayana-common/src/db/tests.rs`. Se ejecutan con `cargo test --workspace`.
