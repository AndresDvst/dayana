# PW-T5b · Funciones puras de sesiones de Claude Code a un módulo común (#125)

**Qué y por qué:** mover `encode_folder`, `first_user_message`, `user_text`, `age`, `elapsed` y `session_of` de `platform/linux/tools/claude_code.rs` a `tools/claude_sessions.rs`, sin cambiar su comportamiento, para que T6 y T7 (sesiones de Claude Code en Windows) las reutilicen. RF-07.8.

**Archivos:** nuevo `crates/dayana/src/tools/claude_sessions.rs`; `tools/mod.rs` (+1 línea); `platform/linux/tools/claude_code.rs` (−84 líneas, `use` y reexport de `encode_folder`).

**Decisiones:** las funciones pasan a `pub` (el módulo es `pub mod`) para evitar `dead_code` en Windows hasta que T6 las use; `encode_folder` se reexporta desde `claude_code` porque `tests/it/claude_code.rs` la importa por esa ruta. Se movió también `elapsed` (pura, solo la usa `age`).

**Verificación:** G1 15/15 `EXIT 0`, 0 pasos con fallo (test-L 6211 pasadas, banco 295, Wine 384+634+269+269+2743). G2 (rust-reviewer, silent-failure-hunter, pr-test-analyzer): sin CRÍTICO ni ALTO.

**Pendientes (subtareas del #125):** mover las pruebas al módulo común (MEDIO, dentro de T6); pruebas puras de `session_of` y `elapsed`; bajar la visibilidad a `pub(crate)` cuando Windows las use. Atajo heredado: `// shortcut:` de `encode_folder` (hipótesis R-13).

**Comprobarlo a mano:** `cargo test -p dayana` y `cargo clippy -p dayana --target x86_64-pc-windows-gnu --all-targets -- -D warnings`.
