# PW-T4b · Firma Authenticode de `claude.exe` (#124)

**Requisitos:** RF-05 (aprobaciones), CC-03. Implementó: `gan-generator` (Sonnet 5.5); revisó la sesión P3.

## Qué se construyó
Antes de abrir `claude.exe` en Windows, Dayana comprueba su firma con `WinVerifyTrust` y el sujeto del firmante
(«Anthropic, PBC», nunca una huella). Si no es la esperada, **pide aprobación con tarjeta** (decisión de Andrés);
no hay revocación por red (`WTD_REVOKE_NONE`, `WTD_CACHE_ONLY_URL_RETRIEVAL`).

- `ClaudeSig {Trusted, Unsigned, Invalid, OtherSigner, Unknown}` en `dayana-win32/src/authenticode.rs` (con copia `cfg(not(windows))` en `policy/risk.rs` por el ciclo de dependencias).
- `Reason::ClaudeSignature` (severidad 9) en `New/Continue/Resume`; `PolicyEnv.claude_sig`; texto de tarjeta en `policy/approval.rs`.
- `Os::claude_launch(args, cwd, approved)` y `Os::claude_signature()`; `launch_in` retiene el handle con `open_deny_write` y rechaza con `SIG_CHANGED` si la firma cambió tras la tarjeta.
- `needs_link_check(authorized, folder_risk(..))` conserva la guardia de enlaces en carpetas protegidas.
- Todo el `unsafe` vive en `dayana-win32` (con `// SAFETY:`). Features nuevas de `windows`, sin crates nuevos.

## Archivos
`dayana-win32/{Cargo.toml,src/authenticode.rs,console.rs,lib.rs}`; `dayana/src/{policy/{risk,approval,mod}.rs,agent/turn/{gate,mod}.rs,exec.rs,platform/windows/{tools.rs,tools/claude_code.rs}}`; pruebas `tests/it/{claude_signature,windows_tools,windows_tools_gaps}.rs`.

## Atajos
- `launch_in` aprueba la categoría de firma, no la identidad del ejecutable (`// shortcut:`).
- `claude_sig: Trusted` por defecto en `agent/turn/mod.rs` (MEDIO, debe pasar a `Unknown` en Windows).

## Verificación
G1 15/15 en la rama (1850 s) y de nuevo tras traer `origin/main` (conflicto en `windows_tools.rs`; `windows_tools_gaps.rs` adaptado al trait nuevo).
G2: RR, SFH, PTA, SEC, TDA. Dos ALTO (ProtectedPath×firma y red) cerrados en la ronda 1; re-revisión SEC+PTA sin ALTO.
MEDIO/BAJO: subtareas en #124.

## A mano, en el PC
`cargo test -p dayana-win32 --lib -- authenticode:: --include-ignored --test-threads=1 --nocapture` sin elevar: el `claude.exe` real da `Trusted` en <5 s (si da `Invalid`, quitar `WTD_CACHE_ONLY_URL_RETRIEVAL`). Y `windows_tools::protected_folder_with_doubtful --include-ignored` con la mutación de quitar `|| folder == protected`.
