//! W-P7 (PN-7, RF-06.11, ADR-74): el tipo de un adjunto por su ruta, su nombre accesible y la
//! lectura inversa de la línea de la burbuja. Corre en todos los SO (la ventana de Windows las
//! comparte con la de Linux).
// CONTRATO nuevo, en `dayana_common`:
// - `pub fn attach_kind(path: &Path) -> AttachKind`: por extensión, sin distinguir mayúsculas;
//   sin extensión o desconocida, `File`.
// - `pub fn attach_a11y(kind: AttachKind, name: &str) -> String`: «Adjunto de texto: x», «Imagen: x»
//   o «PDF: x», con el nombre saneado como en `attach_line`.
// - `pub fn parse_attach_line(line: &str) -> Option<(AttachKind, String)>`: la inversa de
//   `attach_line`; solo una línea entera que empiece por uno de los tres prefijos exactos.

use std::path::Path;

use dayana_common::{AttachKind, attach_a11y, attach_kind, attach_line, parse_attach_line};

const KINDS: [AttachKind; 3] = [AttachKind::File, AttachKind::Image, AttachKind::Pdf];

#[test]
fn attach_kind_table_by_extension_in_any_case() {
    let casos = [
        ("foto.png", AttachKind::Image),
        ("foto.PNG", AttachKind::Image),
        ("foto.jpg", AttachKind::Image),
        ("foto.JPG", AttachKind::Image),
        ("foto.jpeg", AttachKind::Image),
        ("foto.JpEg", AttachKind::Image),
        ("foto.webp", AttachKind::Image),
        ("foto.WEBP", AttachKind::Image),
        ("foto.gif", AttachKind::Image),
        ("foto.GIF", AttachKind::Image),
        ("doc.pdf", AttachKind::Pdf),
        ("doc.PDF", AttachKind::Pdf),
        ("doc.Pdf", AttachKind::Pdf),
        ("notas.txt", AttachKind::File),
        ("notas.md", AttachKind::File),
        ("LEEME", AttachKind::File),
        ("raro.xyz", AttachKind::File),
        (".png", AttachKind::File),
        (".pdf", AttachKind::File),
        ("png", AttachKind::File),
        ("a.png.txt", AttachKind::File),
        ("a.txt.png", AttachKind::Image),
    ];
    for (ruta, esperado) in casos {
        assert_eq!(attach_kind(Path::new(ruta)), esperado, "{ruta}");
    }
}

#[test]
fn attach_kind_ignores_the_directories_of_the_path() {
    assert_eq!(
        attach_kind(Path::new("/home/u/mi.pdf/notas")),
        AttachKind::File
    );
    assert_eq!(
        attach_kind(Path::new("/home/u/fotos.png/foto.jpg")),
        AttachKind::Image
    );
    assert_eq!(attach_kind(Path::new("rel/dir/doc.PDF")), AttachKind::Pdf);
    assert_eq!(
        attach_kind(Path::new("C:\\Users\\u\\doc.pdf")),
        // En Linux la barra invertida es parte del nombre, pero la extensión sigue siendo «pdf».
        AttachKind::Pdf
    );
}

#[test]
fn attach_a11y_names_each_kind() {
    assert_eq!(
        attach_a11y(AttachKind::File, "x.txt"),
        "Adjunto de texto: x.txt"
    );
    assert_eq!(attach_a11y(AttachKind::Image, "x.png"), "Imagen: x.png");
    assert_eq!(attach_a11y(AttachKind::Pdf, "x.pdf"), "PDF: x.pdf");
}

#[test]
fn attach_a11y_sanitizes_the_name_like_attach_line() {
    // El salto de línea pasa a espacio y el control bidi (U+202E) se quita.
    assert_eq!(
        attach_a11y(AttachKind::File, "a\nb.txt"),
        "Adjunto de texto: a b.txt"
    );
    assert_eq!(
        attach_a11y(AttachKind::Image, "a\u{202E}b.png"),
        "Imagen: ab.png"
    );
    // Mismo corte a 80 caracteres que `attach_line`.
    let largo = "n".repeat(200);
    let sano = &attach_line(AttachKind::Pdf, &largo)["PDF adjunto: ".len()..];
    assert_eq!(attach_a11y(AttachKind::Pdf, &largo), format!("PDF: {sano}"));
}

#[test]
fn parse_attach_line_is_the_inverse_of_attach_line() {
    for kind in KINDS {
        for name in ["x.txt", "mi foto (1).png", "a: b.pdf", "ñandú «raro».txt"] {
            assert_eq!(
                parse_attach_line(&attach_line(kind, name)),
                Some((kind, name.to_owned())),
                "{kind:?} · {name}"
            );
        }
    }
}

#[test]
fn parse_attach_line_rejects_what_is_not_a_whole_attach_line() {
    for line in [
        "",
        "Archivo adjunto",             // prefijo a medias, sin «: »
        "Archivo adjunto:",            // sin el espacio ni el nombre
        "Archivo adjunt: x.txt",       // prefijo cortado
        "Imagen adjunta x.png",        // sin los dos puntos
        "PDF: x.pdf",                  // el nombre accesible no es la línea de la burbuja
        "hola Archivo adjunto: x.txt", // texto antes del prefijo
        " Imagen adjunta: x.png",      // un espacio antes
        "archivo adjunto: x.txt",      // el prefijo es exacto, con mayúscula inicial
        "Hola",
        "PDF adjunto: ", // con el espacio pero sin nombre: el productor nunca la escribe
    ] {
        assert_eq!(parse_attach_line(line), None, "{line:?}");
    }
}
