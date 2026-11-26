# PN4c · Ventana: Adjuntar, Dictar, chip y burbuja (PN-4, ADR-61 puntos 9-11 y P8, RF-06.1)

**Fecha:** 2026-11-26 · **Fase:** petición nueva PN-4 (plan `docs/planes/peticiones-nuevas.md`, PN4c) · **Requisitos:** RF-06.1, ADR-61 y R-117 · **Depende de:** PN4a (`1c6a973`), PN4p (`bd3c58a`) y PN4b, todos en `main`.

**Código:** commits `181555f` y `a08ede0` (wip de opencode, sin compilar al cierre de cada tramo), `9e88196` (base de opencode terminada por `gan-generator`), `590ac2a` (tablero), `4509217` (ronda 1 de G2), con el merge de `main` en `ae12e3d`, fusionados en `main` en `1180055`.

**Estado:** en `main`. G1 ✅ (×3) y G2 completa ✅ tras una ronda de arreglos. G3 en el PC pendiente, junto con PN4a, PN4p y PN4b (ver `ENELPC.md`, sección «PN4c»).

**Quién lo construyó:** opencode (sesión `ses_deb950b2fffe5TLbDQ1s3frPR8`, DeepSeek V4.1 Flash), encargado por Claude (CLAUDE.md §12). Se cortó dos veces: el primer tramo solo dejó `tests/attach.rs`, y el segundo tuvo una llamada a herramienta mal formada que dejó el código sin compilar (7 errores). La terminó `gan-generator`, que también hizo la ronda 1 de arreglos. Su revisión interna no contó como puerta: las puertas G1 y G2 las pasó Claude.

## Qué se construyó y por qué

Petición del usuario (PN-4): poder adjuntar un archivo desde la ventana, dictar con el micrófono sin enviar, y ver en el chat qué se adjuntó. PN4a y PN4b dejaron la lógica (demonio y D-Bus); PN4c pone los botones, el chip y la burbuja.

- **Adjuntar:** botón «Adjuntar» (`mail-attachment-symbolic`) con `gtk::FileDialog`. Filtros «Texto», «Imágenes» y «Documentos PDF». Solo se pasa la **ruta**; el contenido lo lee el demonio (PN4a).
- **Chip:** «nombre ✕» sobre la entrada. Un archivo de más de 8 KiB (no imagen ni PDF) lleva la nota «se leerán los primeros 8 KB». Quitarlo con ✕ borra el adjunto.
- **Dictar:** botón «Dictar» (`audio-input-microphone-symbolic`), que manda `Dictate` con plazo de 105 s (zbus usa 25 s). El texto se añade a la entrada **sin enviarse**. Se apaga con `approval` pendiente (tooltip «Contesta primero la aprobación pendiente»), con la voz silenciada (`paused_locked`) o apagada (`deaf`). Los errores salen con una frase por variante.
- **Envío fallido:** vuelven el texto, el chip y `pending_resume`.
- **Historial y Conversación:** el adjunto sale como una línea «Archivo adjunto», «Imagen adjunta» o «PDF adjunto: nombre», nunca el contenido. Solo se reconoce el marco en turnos `user`.

## Archivos

- `crates/dayana-ui/src/window/conversation.rs`: botones, chip, guardia del dictado y envío con `Send { path }`.
- `crates/dayana-ui/src/window/dbus.rs`: `Order::Send { path }`, `Order::Dictate` → `Event::Dictated`, y el `query_info` del tamaño.
- `crates/dayana-ui/src/view/conversation.rs`: `attach_line`, `chip_text`, `dictate_enabled` y `FILE_FILTERS`.
- `crates/dayana-ui/src/window/mod.rs` y `style.css`: módulo nuevo y estilo de la burbuja.
- `crates/dayana-common/src/lib.rs`: `AttachKind`, `attach_line` y `attach_part` (desvío, ver abajo).
- `crates/dayana-common/src/db/history.rs` y `tests.rs`: la línea del adjunto en el historial y sus pruebas.
- `crates/dayana-ui/tests/attach.rs` (nuevo, puro).

## Decisiones y desvíos

- **Tipos en `dayana-common`.** `AttachKind`, `attach_line` y `attach_part` viven en `dayana-common/src/lib.rs`, no en la UI, porque `history.rs` está en `dayana-common` y lo necesita.
- **`window/turns.rs` no cambia.** La línea ya llega hecha en `ShownTurn.text`.
- **Solo turnos `user` (ronda 1).** Un `assistant` con el marco se enseñaba como línea, y eso podía esconder lo que dijo el modelo (inyección). Ahora solo se reconoce en `user`.
- **Guardia de 115 s con contador (ronda 1).** La respuesta de `Dictate` que llegue tarde se añade igual; ver pendientes.
- **Dictar se apaga con aprobación pendiente (ronda 1).** El plan no lo pedía; `paused_locked` y `deaf` siguen ofreciendo «Dictar» (pendiente).

## G2 (riesgo medio: R, SF y PT)

- **Ronda 0:** R, SF y PT **APTO**, sin CRÍTICO ni ALTO. Hubo 9 MEDIO y varios BAJO:
  - R: el marco se reconocía también en turnos `assistant` (inyección).
  - R y SF: `std::fs::metadata` síncrono en el hilo de GTK, con el error tragado.
  - SF: `dictating` se quedaba atascado si moría el hilo de D-Bus; `Failed` no se registraba; el adjunto perdido sin aviso y un toast que no decía la verdad.
  - PT: la prueba de «voice off» usaba `"voice-off"` (el valor real es `"voice_off"`); sin prueba del cableado de `Send { path }` ni del plazo de `Dictate`.
- **Ronda 1 (`4509217`, `gan-generator`):** todos los MEDIO y BAJO arreglados. `history.rs` solo en `user` (prueba `an_assistant_turn_with_an_attach_frame_is_shown_as_it_is`, que falla sin el arreglo). `query_info_async` con toast si falla. Guardia de 115 s con la prueba `the_dictation_guard_only_closes_its_own_dictation`. `warn` en `Failed`. `failed_send_text`. Prueba `call_carries_the_path_and_dictates_past_the_usual_limit` con zbus sobre `UnixStream::pair()` (unos 11 s; falla al mutar `&path` o el plazo). Pruebas de `attach_kind`, `attach_name`, los filtros y un nombre con `»`.
- **Verificación:** no hubo re-revisión de agente porque no había ALTO. El orquestador lo comprobó con `git diff` y las pruebas.

## Pruebas y verificación

- **G1 inicial** (tras `gan-generator`): 4 660 pruebas, 0 fallos.
- **G1 final ×3** (con `main` dentro): `cargo fmt --all -- --check` ✅, `cargo clippy --all-targets --all-features -- -D warnings` ✅, `cargo deny check` ✅, `git ls-files -o -i --exclude-standard crates/` vacío ✅, `allow(unsafe_code)`: 3 (ADR-22 y las pruebas con `set_var`), `cargo test --workspace`: **4 667 pruebas ×3, 0 fallos.**
- **Fusión `1180055`:** el árbol de `crates` queda idéntico a la rama.
- **Pruebas que cubren el comportamiento:**
  - en `crates/dayana-ui/tests/attach.rs`: `attach_part_is_shown_as_one_line_with_the_name`, `attach_line_says_file_image_or_pdf`, `attach_name_is_sanitized_in_the_bubble` (bidi y controles), `chip_warns_of_the_8_kib_cut_only_for_big_text`, `dictate_button_is_off_when_muted_or_voice_off`, `failed_send_restores_text_chip_and_resume`, `send_order_carries_path_and_resume`, `file_filters_are_text_images_and_pdf`, `the_dictation_guard_only_closes_its_own_dictation`;
  - en `crates/dayana-common/src/db/tests.rs`: `an_assistant_turn_with_an_attach_frame_is_shown_as_it_is`;
  - en `crates/dayana-ui/src/window/dbus.rs`: `call_carries_the_path_and_dictates_past_the_usual_limit` (zbus sobre `UnixStream::pair()`, unos 11 s).
- **Sin prueba automática:** el cableado de GTK en vivo. Nada se ha probado con la ventana abierta; eso queda en la G3 del PC.

## Atajos (`shortcut:`) y pendientes

- `crates/dayana-ui/src/view/conversation.rs:208`: el aviso de recorte mira el tamaño del archivo (`gio`), no lo que leyó el demonio. Un PDF no avisa aunque se recorte. Usar un evento del demonio si confunde.
- **Filtro por defecto «Texto»:** el selector abre con ese filtro. Sin decidir si conviene otro por defecto.
- **Plazo real del bus de sesión:** el de 105 s no se ha medido con un bus real.
- **Respuesta tardía de `Dictate`:** si llega después de la guardia de 115 s, se añade igual a la entrada.
- **Dos `query_info` en desorden:** si el usuario cambia de archivo deprisa, el tamaño de uno puede llegar después del otro.
- **`paused_locked` y `deaf`:** el botón «Dictar» sigue ofreciéndose en ambos casos (solo se apaga con aprobación pendiente).
- **Nada probado con GTK en vivo.**
- Pendiente de G3 en el PC: ver `ENELPC.md`, sección «PN4c» (junto con PN4a, PN4p y PN4b).

## Cómo comprobarlo a mano

G3 en el PC, junto con PN4a, PN4p y PN4b. Los pasos están en `ENELPC.md`, sección «PN4c», y enlazan con las de PN4a, PN4p y PN4b, sin repetirlas.
