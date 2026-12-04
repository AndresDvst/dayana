# W-P7 · Icono y nombre accesible del tipo de adjunto en la burbuja

**Fecha:** 2026-12-04 · **Issue:** #7 · **Plan:** `docs/planes/fase-W.md` (W-P7) · **Requisitos:** PN-7, RF-06.11 y ADR-74 · **Riesgo:** bajo.

**Estado:** G1 ✅ y G2 ✅ (0 CRÍTICO, 0 ALTO; 4 MEDIO arreglados y 3 justificados en el plan). G3: `needs real test` en Linux, con Orca.

**Quién lo construyó:** subagentes (`code-explorer`, `tdd-guide` para las pruebas RED y `gan-generator` para el GREEN y los arreglos), orquestados por la sesión empleada E3.

## Qué se construyó y por qué

La burbuja del usuario muestra cada adjunto con el icono simbólico de Adwaita de su clase y un nombre accesible para Orca:

| Clase | Icono | Nombre accesible |
|---|---|---|
| Texto | `text-x-generic-symbolic` | «Adjunto de texto: x» |
| Imagen | `image-x-generic-symbolic` | «Imagen: x» |
| PDF | `x-office-document-symbolic` | «PDF: x» |

El texto visible sigue siendo la línea de siempre (`attach_line`). La lógica pura vive en `dayana-common`, para que la ventana de Windows (W-11b) la comparta.

## Archivos

- `crates/dayana-common/src/lib.rs`:
  - `attach_kind(path)`, movida desde `dayana-ui`;
  - `attach_a11y(kind, name)`, con el nombre saneado a 80 caracteres;
  - `parse_attach_line(line)`, la inversa de `attach_line`; rechaza un nombre vacío;
  - la privada `attach_label`, que comparten las dos últimas.
- `crates/dayana-ui/src/view/conversation.rs`: `pub use` de esas funciones, más `attach_icon(kind)` y `bubble_attachments(role, text)`. Esta última solo separa adjuntos en los turnos del usuario y quita los saltos iniciales que deja la línea quitada.
- `crates/dayana-ui/src/window/turns.rs`: `attachment_row`, con un `gtk::Image` de papel `Presentation` (para que Orca no lo lea dos veces) y una etiqueta con `wrap` y su nombre accesible.
- Pruebas: `crates/dayana-common/tests/attach_kind.rs` (nuevo) y `crates/dayana-ui/tests/attach.rs`.
- `docs/planes/fase-W.md`: desvíos y MEDIO justificados.

## Decisiones y desvíos del plan

- **No hay tipo nuevo `AttachmentKind`:** se reutiliza `AttachKind {File, Image, Pdf}`; `File` hace de «Texto».
- **No hay `Other` ni MIME:** la ventana solo tiene la ruta, y el selector solo admite texto, imágenes y PDF.
- **La línea del adjunto se reconoce por su prefijo** (`parse_attach_line`), marcado con `shortcut:` en `turns.rs`.

## Pruebas y verificación

- `crates/dayana-common/tests/attach_kind.rs` (6): tabla de extensiones (mayúsculas, sin extensión, ocultos, doble extensión y rutas de Windows); nombres accesibles y su saneado; ida y vuelta de `parse_attach_line` con `attach_line`; rechazos, con el nombre vacío.
- `crates/dayana-ui/tests/attach.rs`: 5 del GREEN y 4 de la ronda de arreglos (un turno de Dayana no se toca; orden y resto del texto; solo los saltos iniciales; y de extremo a extremo, como lo escribe `history.rs`). Las nuevas se comprobaron rompiendo el arreglo: fallan sin él.
- `cargo test -p dayana-common -p dayana-ui`: 794 aprobadas.

**G1**, con `main` en `92d3259`: `cargo fmt --all -- --check` ✅, `cargo clippy --all-targets --all-features -- -D warnings` ✅, `cargo deny check` ✅ (advisories, bans, licenses y sources ok), `cargo test --workspace` **4 857 pasadas, 0 fallos**, `allow(unsafe_code)` solo en las excepciones previstas (`dayana-win32/src/lib.rs`, `platform/linux/reaper.rs` y `tests/command.rs`) y las cinco `gjs` de la isla «todo bien».

## Hallazgos de la revisión (G2: `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer`, `type-design-analyzer`)

Ningún CRÍTICO ni ALTO.

- **MEDIO, arreglados:**
  - la etiqueta sin `wrap` (RR);
  - `parse_attach_line` aceptaba un nombre vacío (SFH);
  - la línea en blanco inicial (SFH);
  - la guarda «solo turnos del usuario» no tenía prueba (PTA); ahora vive en la función pura y está probada.
- **MEDIO, justificados en el plan:**
  - «Adjunto de texto» para `File` (TDA): lo que llega a la burbuja como `File` es texto;
  - `attachment_row` sin prueba automática (PTA), porque es GTK y el proyecto no tiene pruebas de widgets;
  - el texto tecleado con el mismo prefijo sale con icono (SFH, `shortcut:`).
- **BAJO, sin cambio:**
  - `bubble_attachments` y `attach_icon` solo se prueban en Linux; si la ventana de Windows separa adjuntos, que se muevan a `dayana-common`;
  - una línea con CRLF no se reconoce como adjunto, pero no se pierde texto.

## Atajos y pendientes

- `shortcut:` uno, en `crates/dayana-ui/src/window/turns.rs`: la línea se reconoce por su prefijo, así que un texto tecleado con ese prefijo sale con icono. Mejorar si la burbuja pasa a recibir los adjuntos como datos y no como texto.
- Pendiente: G3 en Linux con Orca (`needs real test`).

## Cómo comprobarlo a mano

- `cargo test -p dayana-common --test attach_kind` y `cargo test -p dayana-ui --test attach`.
- En la ventana de GNOME: adjuntar un `.txt`, un `.png` y un `.pdf`, mandar el mensaje y recorrer la burbuja con Orca.
  - La fila se lee «PDF: x.pdf» una sola vez.
  - Los iconos se ven en tema claro y oscuro.
  - Un nombre largo pasa a la línea siguiente.
