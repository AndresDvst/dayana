# PW-T6 · Listar sesiones de Claude Code en Windows (#125)

**Requisitos:** RF-07.8 («elegir sesión anterior»), RF-05 (listar solo lee), CC-03. RED: `tdd-guide`; GREEN: `gan-generator` (Sonnet 5.5); revisó la sesión P3.

## Qué se construyó
`claude_code list_sessions` en Windows, con la misma salida que Linux: una línea `<id> · <antigüedad> · <título>` por cada una de las 10 sesiones más recientes de la carpeta, `(y N más)`, y avisos si algo no se pudo leer.

- `Os::claude_sessions(home, folder) -> io::Result<SessionsDir>` (`Missing`, `Link`, `Listed(SessionList)`); `RealOs` lo implementa en `platform/windows/tools/sessions.rs` solo con std, sin `unsafe`: abre la carpeta de sesiones sin seguir enlaces (`FILE_FLAG_OPEN_REPARSE_POINT`), mira 1000 entradas como mucho, solo `<uuid>.jsonl` regulares sin reparse, orden por mtime y luego id, y lee 64 KiB de las 10 primeras.
- `platform/windows/tools/claude_code.rs`: `resolve` deja pasar una ruta y sigue rechazando un nombre (T7 lo hará); `list` no lee la firma, no lanza nada y no relanza la clasificación con firma.
- Común en `tools/claude_sessions.rs`: constantes, `session_line`, `list_footer`, `unsure` (Linux las usa, sin cambio de comportamiento) y las pruebas movidas de `encode_folder`, `first_user_message` y `age`, más las de rutas de Windows, `session_of` y `elapsed`.

## Decisiones y atajos
- Una lectura incompleta nunca dice «no hay sesiones»; un enlace o unión en la carpeta de sesiones es un error, no se sigue.
- `// shortcut:` solo se vigila el último componente de la ruta (`.claude`/`projects` pueden ser enlaces del usuario), como Linux; y `read_dir` reabre la ruta por nombre.
- `encode_folder` en Windows sigue siendo hipótesis: se confirma en la G3 listando una carpeta con sesiones reales.

## Verificación
G1 ligera: fmt; clippy `dayana` y `dayana-win32` en Linux y Windows `-D warnings`; tests Linux y Wine de ambos paquetes (8208 pasadas, 0 fallidas). En Wine corren 6 de las 8 pruebas `real_sessions`; las 2 de unión/enlace (`mklink`) son solo PC.
G2: RR, SFH, PTA y SEC. 2 ALTO de PTA (lógica de disco solo con `#[ignore]` y falta del corte a 10 en `sessions_text`) cerrados y re-revisados sin ALTO nuevo. MEDIO/BAJO en la lista de deuda de tools (#155).

## A mano, en el PC
`cargo test -p dayana --test it -- real_sessions:: --include-ignored` (filtro exacto, con `--skip voice_win::` si Andrés no está delante): la unión y el enlace deben dar `Link` y no contar. Y, con Claude Code instalado, pedir «sesiones de Claude Code en <carpeta con sesiones>» para confirmar la codificación de la carpeta.
