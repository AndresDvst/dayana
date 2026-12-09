# PW-T7 · Buscar una carpeta por su nombre en Windows (#125)

**Requisitos:** RF-07.8, RF-05 (nada se aprueba por la búsqueda; lo hallado vuelve a pasar por `classify` y por la firma), CC-03. RED: `tdd-guide`; GREEN: `gan-generator` (Sonnet 5.5); revisó la sesión P3.

## Qué se construyó
En Windows, `claude_code` acepta un NOMBRE de carpeta (`new`, `continue`, `resume`, `list_sessions`) y lo resuelve a una ruta buscando bajo `%USERPROFILE%`, como en Linux (D1): a lo ancho, 4 niveles, 10 000 entradas, 2 s; sin distinguir mayúsculas; sin entrar ni contar lo oculto (nombre con `.` o atributo HIDDEN), los enlaces y uniones (REPARSE_POINT) ni lo que no sea `Allow` para `Search`. Solo vale como única si la búsqueda acabó entera; si no, dice por qué y pide la ruta completa.

- `platform/windows/tools/claude_code.rs`: `resolve`/`resolve_with` (`#[doc(hidden)] pub`, para las pruebas de integración) y `find_folder` solo con std. Un `\` en el nombre da `BAD_NAME`. Sin política instalada, la búsqueda falla (`SEARCH_FAILED`), nunca «no encontré» (ALTO de SFH).
- `tools/claude_sessions.rs`: lo común movido desde Linux (`marked`, `incomplete`, `Stop`, `folder_outcome`, topes y textos). Linux lo usa sin cambiar comportamiento ni pruebas.
- Se quita `NO_SEARCH`.

## Decisiones y atajos
- Decidido (D1, como Linux): lo protegido no se nombra ni cuenta como búsqueda incompleta.
- `// shortcut:` el plazo se mira entre entradas; una llamada colgada en una unidad de red puede bloquear.
- Se puede mejorar (deuda #155): reparse de OneDrive, predicado puro de atributos, `resolve_with` con topes, TOCTOU entre atributo y `read_dir`.

## Verificación
G1 ligera: fmt; clippy `dayana` y `dayana-win32` L y W `-D warnings`; tests L y Wine de ambos paquetes.
G2: RR, SFH, PTA, SEC. Un ALTO de SFH (sin política, «no hay» falso) cerrado y re-revisado. MEDIO/BAJO en #155.

## A mano, en el PC
`cargo test -p dayana --test it -- windows_tools:: --include-ignored` (filtro exacto, con `--skip voice_win::` si Andrés no está delante): las dos `#[ignore]` de T7 (`attrib +h` y `mklink /J`) deben pasar. Con Claude Code instalado, pedir «abre Claude Code en <nombre de una carpeta de tu perfil>».
