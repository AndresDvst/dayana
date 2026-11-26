# PN4p · Bloque PDF: núcleo de `extract` con `pdftotext` (RF-05, RF-05.7, CC-01)

**Fecha:** 2026-11-26 · **Unidad:** PN4p (carril `pn4p`) · **Requisitos:** RF-06.2, ADR-61 (bloque PDF, P1–P10), RF-05, RF-05.7, CC-01, G0-7 = B (tope de 32 KiB).
**Código:** `249d316` (núcleo), `4d52a53` (ronda 1 de arreglos), fusionados en `main` en `bd3c58a`. Worktree `.worktrees/PN4p` ya borrado.
**Plan:** `docs/planes/peticiones-nuevas.md`, PN4p.

## Quién lo construyó

- **Implementada por opencode**, sesión `ses_dea1ba0deffeXvIw5TJcag4I2C`, con el modelo **DeepSeek V4.1 Flash** (decisión del usuario del 2026-11-26).
- **Encargada por Claude** (sesión aa, CLAUDE.md §12). Su revisión interna no contó como puerta; las puertas G1 y G2 las pasó Claude.

## Qué se construyó y por qué

Núcleo `crates/dayana/src/tools/fs/pdf.rs`. `extract` extrae el texto de un PDF con `pdftotext`:

- argv fijo, con `--` antes de la ruta; sin shell; entorno mínimo (`CmdEnv::Clean`); `workdir /`; plazo de 15 s;
- `CaptureUpTo(32 KiB)` para la salida;
- tope de 20 MiB comprobado con `fstat` sobre el propio descriptor, que exige un archivo normal;
- barrera Landlock con `read_only: ["/"]`. No escribe en ningún sitio. R-130: no impide leer ni `connect()`;
- stderr solo al registro, y nunca en el texto ni en los mensajes de error;
- el texto pasa por `is_unsafe_char` (se conservan `\n` y `\t`), se corta en un límite de carácter y se avisa del recorte. Solo se avisa si el stdout llegó al tope.

Tipo de error: `PdfError { Refused(String), Failed { msg, exit_code }, Cancelled }`, con `message()`. `Refused` cubre: sin `pdftotext`, más de 20 MiB, códigos 1 y 3, no UTF-8 y texto vacío. El código 3 se muestra como «El PDF no permite copiar su texto».

**Todavía sin integrar en los adjuntos:** eso es PN4a. Se fusionó antes porque no depende de nada. Por eso hay dos `allow(dead_code)` con `shortcut:`.

## Archivos

- `crates/dayana/src/tools/fs/pdf.rs`, producción y pruebas (`#[cfg(test)]`). Único archivo tocado.
- No se tocaron `exec.rs`, `barrier.rs`, `read.rs`, `attach.rs`, `agent/*`, `dbus.rs`, `daemon.rs`, `dayana-ui` ni `extension/`.

## Comprobaciones previas

- **C1:** `pdftotext` **no está** instalado en la VPS. La prueba real es `#[ignore]`.
- **C2:** la barrera `["/"]` se probó con Landlock real (ABI 3, núcleo 6.12): denegar escrituras en cualquier sitio funciona.
- **C7:** `exec.rs` no se tocó.

## Pruebas y verificación (G1 de Claude)

- `cargo fmt --all -- --check` ✅
- `cargo clippy --all-targets --all-features -- -D warnings` ✅
- `cargo deny check` ✅
- `cargo test --workspace`: **4 483 pruebas ×3 sin fallos.**
- `grep -rn '"pdftotext"' crates/dayana/src` = 1 línea (`pdf.rs`).

## G2 de Claude (R, SEC y PT: revisión, seguridad y cobertura)

- **Ronda 0:** R y SEC APTO con MEDIO. PT NO APTO, con **1 ALTO**: no había prueba del camino «sin `pdftotext`».
- **Ronda 1 (`4d52a53`):** el ALTO cerrado con la prueba `pdf_without_pdftotext_refuses_exactly_and_never_runs` (RED demostrado: falla al romper el mensaje). Además, **15 MEDIO** cerrados: API `PdfError` con `exit_code`, `fstat` dentro de `extract`, recorte solo con stdout lleno, código 3, `shortcut:` de R-129, comentario de R-130, `is_unsafe_char`, barrera sin tautología, token de cancelación, tabla de resultados con mensaje y variante, stderr fuera de los errores y borde de 20 MiB.
- **Re-revisión de PT:** APTO. Se probaron 11 mutaciones y todas fueron detectadas.

## BAJO pendientes (no bloquean)

- La prueba `#[ignore]` real sale con `return` si falta la variable `DAYANA_TEST_PDFTOTEXT`, en vez de fallar.
- La rama de error de `fstat` no tiene prueba.
- La frase «de unos N KiB» del aviso de recorte no tiene aserción.
- Los `allow(dead_code)` quedan hasta PN4a.

## Atajos (`shortcut:`) y pendientes

- `pdf.rs`: `// shortcut: sin llamador hasta PN4a; quitar al integrarlo en attach.rs` (en `extract` y en `PdfError::message`).
- `pdf.rs`: `// shortcut: pdftotext abre por ruta (R-129); pasar el descriptor por stdin si SEC lo pide`.
- **R-130:** Landlock ABI 3 solo impide escribir. Se cierra en PN4a.
- **Pendiente:** instalar `poppler-utils` en la VPS (C1) y en el PC. Con él, la prueba real `pdf_real_pdftotext_runs_the_exact_argv` se ejecuta con `DAYANA_TEST_PDFTOTEXT=1`.

## Cómo comprobarlo a mano (G3, cuando exista PN4a/PN4c)

Con `poppler-utils` instalado, adjuntar en la ventana: un PDF real, uno escaneado, uno con contraseña, uno protegido contra copia y uno de 30 páginas. Ver el mensaje de cada caso.

Prueba real del núcleo:

```bash
cd '/home/<usuario>/Documentos/Proyecto Dayana'
DAYANA_TEST_PDFTOTEXT=1 cargo test -p dayana --lib tools::fs::pdf -- --ignored --nocapture
```
