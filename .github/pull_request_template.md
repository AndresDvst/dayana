## Español / English

**Issue:** Closes #n / Refs #n

**Qué cambia / What changes:**

### Puertas / Gates
- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --all-targets --all-features -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `cargo deny check`
- [ ] Si toca `dayana-voice` / if it touches it: `cargo test -p dayana-voice --features bench`
- [ ] Si toca `dayana-ui` o `extension/` / if it touches them: `( for t in tests/*.test.js; do gjs -m "$t" || exit 1; done )` (desde / from `extension/dayana@andresdvst.github.io/`)

### Seguridad / Security
- [ ] Ninguna acción crítica (RF-05) se ejecuta sin aprobación, y hay pruebas. / No critical action runs without approval, with tests.
- [ ] Sin secretos en el código, los commits ni los logs. / No secrets in code, commits or logs.
- [ ] No rompe otro SO. / Does not break another OS.

### IA / AI
- [ ] Usé IA. Herramienta: ______ y el commit lleva `Co-Authored-By`. / I used AI. Tool: ______ and the commit has `Co-Authored-By`.
- [ ] No usé IA. / I did not use AI.
