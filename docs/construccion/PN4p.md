# PN4p — Bloque PDF (`extract` con `pdftotext`) · Ronda 1 de arreglos

**Fecha:** 2026-11-26
**Unidad:** PN4p (carril `pn4p`, worktree `.worktrees/PN4p`)
**Implementa:** opencode (ronda 1 pedida por Claude, sesión `0cba21bf-0a73-49c8-9046-05a6b0bee76b`)
**Requisitos:** RF-06.2 (adjuntar PDF), ADR-61 (bloque PDF P1–P10), CC-03, RF-05 (RF-05.4, RF-05.5)

---

## 1. Qué se construyó y por qué

El núcleo `crates/dayana/src/tools/fs/pdf.rs`: `extract(...)` extrae el texto de un PDF ya abierto y
comprobado con `pdftotext`, con argv fijo, sin shell, entorno mínimo, barrera Landlock de solo lectura
(`/`), plazo, cancelación, topes de tamaño (20 MiB) y de salida (32 KiB), y limpieza del texto.

Esta ronda 1 atiende los hallazgos de la G2 de Claude:

- **1 ALTO de `pr-test-analyzer`:** faltaba una prueba del camino «sin `pdftotext`».
- **Varios MEDIO de `security-reviewer` y `rust-reviewer`:** la API, el recorte, la limpieza del
texto, el `dead_code`, la prueba Landlock, el token del doble y la tabla de resultados.

### Cambios de API (MEDIO 2)

`extract` ya no devuelve `ToolOutput` sino un enum propio, porque en esta base **no existe todavía**
el tipo `Refusal`/`attach.rs` (PN2a/PN4a sin fusionar). PN4a lo traducirá:

```rust
pub(crate) enum PdfError {
    Refused(String),                              // sin pdftotext, >20 MiB, códigos 1 y 3, no-UTF-8, vacío
    Failed { msg: String, exit_code: Option<i32> }, // launch_error, plazo, señal, otro código
    Cancelled,                                    // parada del usuario
}
```

`PdfError::message(&self) -> &str` da el texto que verá el modelo.

### Otros cambios

- **MEDIO 1:** `extract` no usa el `Stat` de quien llama; hace su propio `fstat(&fd)` dentro de
  `extract_in` y exige `FileType::RegularFile` (`check_regular`).
- **MEDIO 3:** solo se marca recorte si `stdout.len() == PDF_CAP && discarded_bytes > 0`.
- **MEDIO 4:** `#[cfg_attr(not(test), allow(dead_code))]` (no `#![allow(dead_code)]`) en `extract` y
  en `PdfError::message`, con `// shortcut: sin llamador hasta PN4a; quitar al integrarlo en attach.rs`.
- **MEDIO 5:** código 3 → «El PDF no permite copiar su texto».
- **MEDIO 6:** `// shortcut: pdftotext abre por ruta (R-129); pasar el descriptor por stdin si SEC lo pide`
  junto al paso de `real` en el argv.
- **MEDIO 7:** comentario sobre **R-130** junto a `PDF_READ_ONLY` (Landlock ABI 3 solo impide escribir).
- **MEDIO 8:** `clean_text` usa `dayana_common::is_unsafe_char`, conservando `\n` y `\t`.
- **MEDIO 9:** aserciones con el literal `"/"`; la prueba Landlock usa el `CmdSpec` de `pdf_spec`
  (solo cambia el programa por `sh -c`).
- **MEDIO 10:** el doble guarda el token y la prueba lo cancela desde fuera.
- **MEDIO 11:** la tabla compara mensaje **y variante**, e incluye código 0, `left_running` y
  combinaciones que fijan el orden de `exec.rs:154-156`.
- **MEDIO 12:** el stderr no asoma en los mensajes de error (códigos 1 y 99, `launch_error`).
- **MEDIO 13:** la prueba `#[ignore]` real exige el mensaje exacto del código 1.
- **MEDIO 14:** borradas `pdf_fd_is_dropped_and_closed`, el `let _ = (&_t, …)` y el fixture sobrante.
- **MEDIO 15:** borde de 20 MiB con archivos reales (`set_len`): 20 MiB pasa, 20 MiB + 1 no.

---

## 2. Archivos

- `crates/dayana/src/tools/fs/pdf.rs` — único archivo tocado (producción + `#[cfg(test)] mod tests`).
  **No se tocó** `exec.rs`, `barrier.rs`, `read.rs`, `attach.rs`, `agent/*`, `dbus.rs`, `daemon.rs`,
  `dayana-ui` ni `extension/`.

---

## 3. Pruebas y verificación (G1)

Ver §5 para la salida real. Comandos:

```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
cargo deny check
grep -rn '"pdftotext"' crates/dayana/src   # debe dar 1 línea
```

---

## 4. RED del ALTO (prueba que fallaba antes)

Se rompió temporalmente `no_pdftotext()` (mensaje `"RED-TEMPORAL"`) y la prueba nueva del ALTO falló
por la razón correcta; después se restauró. Ver §5.

---

## 5. Salida real

### 5.1 `cargo fmt --all -- --check`

```
FMT_OK
```

### 5.2 `cargo clippy --all-targets --all-features -- -D warnings`

```
    Checking dayana v0.1.0 (.../crates/dayana)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 21.38s
```

Sin avisos. En particular **no hay `dead_code`** con `--all-targets` (MEDIO 4): el atributo
`#[cfg_attr(not(test), allow(dead_code))]` cubre el camino sin pruebas.

### 5.3 `cargo test --workspace`

Todos los bloques `test result: ok`. El bloque de la lib de `dayana`:

```
test result: ok. 1563 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 15.67s
```

El resto de crates y binarios, todos `ok` con 0 fallos (67 bloques `ok` en total). El `ignored` de
`dayana` es la prueba `#[ignore]` del `pdftotext` real.

Las **19 pruebas** del módulo nuevo de `pdf.rs` pasan (18 activas + 1 ignorada):

```
test tools::fs::pdf::tests::pdf_without_pdftotext_refuses_exactly_and_never_runs ... ok
test tools::fs::pdf::tests::pdf_argv_is_exact_with_double_dash_before_the_real_path ... ok
test tools::fs::pdf::tests::pdf_path_with_spaces_or_leading_dash_is_one_argument ... ok
test tools::fs::pdf::tests::pdf_env_is_clean_workdir_is_root_and_barrier_is_set ... ok
test tools::fs::pdf::tests::pdf_outcomes_map_in_cmdoutput_order ... ok
test tools::fs::pdf::tests::pdf_cancel_token_is_the_one_passed_in ... ok
test tools::fs::pdf::tests::pdf_empty_or_blank_output_is_refused_as_scanned ... ok
test tools::fs::pdf::tests::pdf_output_over_32_kib_is_cut_on_a_char_boundary_and_says_so ... ok
test tools::fs::pdf::tests::pdf_valid_utf8_over_cap_is_kept_whole_and_says_so ... ok
test tools::fs::pdf::tests::pdf_short_stdout_with_discarded_bytes_is_not_flagged_as_cut ... ok
test tools::fs::pdf::tests::pdf_control_and_bidi_chars_become_spaces_keeping_newlines_and_tabs ... ok
test tools::fs::pdf::tests::pdf_invalid_utf8_is_refused ... ok
test tools::fs::pdf::tests::pdf_stderr_never_reaches_the_text ... ok
test tools::fs::pdf::tests::pdf_stderr_never_reaches_error_messages ... ok
test tools::fs::pdf::tests::pdf_non_regular_fd_is_refused_before_launching ... ok
test tools::fs::pdf::tests::pdf_size_boundary_is_20_mib ... ok
test tools::fs::pdf::tests::cancel_during_pdftotext_is_cancelled ... ok
test tools::fs::pdf::tests::pdf_read_only_barrier_denies_writes_everywhere ... ok
test tools::fs::pdf::tests::pdf_real_pdftotext_runs_the_exact_argv ... ignored, necesita `pdftotext` (poppler-utils)
```

La prueba `pdf_read_only_barrier_denies_writes_everywhere` corrió de verdad (hay Landlock ABI 3 en
la VPS, núcleo 6.12) y pasó.

### 5.4 `cargo deny check`

```
advisories ok, bans ok, licenses ok, sources ok
```

### 5.5 `grep -rn '"pdftotext"' crates/dayana/src`

```
crates/dayana/src/tools/fs/pdf.rs:38:const PDF_PROGRAM: &str = "pdftotext";
```

Una sola línea.

### 5.6 RED del ALTO (prueba que fallaba antes)

Rompí `no_pdftotext()` temporalmente a `PdfError::Refused("RED-TEMPORAL")` y la prueba nueva del
ALTO falló por la razón correcta:

```
---- tools::fs::pdf::tests::pdf_without_pdftotext_refuses_exactly_and_never_runs stdout ----
thread '...' panicked at crates/dayana/src/tools/fs/pdf.rs:431:9:
assertion `left == right` failed
  left: Refused("RED-TEMPORAL")
 right: Refused("Para adjuntar PDF hace falta `pdftotext` (paquete `poppler-utils`); vuelve a ejecutar el instalador")
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 1563 filtered out
```

Restaurado el mensaje correcto, la prueba pasa.

### 5.7 RED de MEDIO 3 (recorte solo con stdout lleno)

Con `let more = out.discarded_bytes > 0` (el comportamiento viejo) la prueba
`pdf_short_stdout_with_discarded_bytes_is_not_flagged_as_cut` falla:

```
  left: "texto corto\n(recortado: 32 KiB de unos 5 KiB)"
 right: "texto corto"
```

### 5.8 RED de MEDIO 8 (`is_unsafe_char`)

Con `is_control_or_bidi` (el comportamiento viejo), el U+200B no se tacha:

```
  left: "linea1\n\tlinea2 fin x\u{200b}y"
 right: "linea1\n\tlinea2 fin x y"
```

---

## 6. Hallazgos de la revisión y cómo se resolvieron

- **ALTO (pr-test-analyzer):** resuelto con la prueba `pdf_without_pdftotext_refuses_exactly_and_never_runs`
  (mensaje exacto + `fake.calls().is_empty()`). RED demostrado en §5.6.
- **MEDIO 1–15:** aplicados como describe §1. RED de los MEDIO 3 y 8 en §5.7 y §5.8.

---

## 7. Atajos (`shortcut:`) y pendientes

- `pdf.rs:59` y `pdf.rs:74` — `// shortcut: sin llamador hasta PN4a; quitar al integrarlo en attach.rs`.
- `pdf.rs:160` — `// shortcut: pdftotext abre por ruta (R-129); pasar el descriptor por stdin si SEC lo pide`.
- **R-130** (comentario en `pdf.rs:32-34`): Landlock ABI 3 solo impide escribir. Se cierra en PN4a.
- **Pruebas que necesitan entorno:** `pdf_real_pdftotext_runs_the_exact_argv` (`#[ignore]`, requiere
  `poppler-utils` y `DAYANA_TEST_PDFTOTEXT=1`) y `pdf_read_only_barrier_denies_writes_everywhere`
  (requiere Landlock ABI >= 3; se salta con `DAYANA_SKIP_LANDLOCK=1`).

---

## 8. Cómo comprobarlo a mano

```bash
cd '/home/<usuario>/Documentos/Proyecto Dayana/.worktrees/PN4p'
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
cargo deny check
grep -rn '"pdftotext"' crates/dayana/src   # una línea
# el pdftotext real (si está poppler-utils instalado):
DAYANA_TEST_PDFTOTEXT=1 cargo test -p dayana --lib tools::fs::pdf -- --ignored --nocapture
```
