//! PN4c (RF-06.1, ADR-61 puntos 9-11 y P8): los adjuntos y el dictado de la ventana.
//! Pruebas PURAS: la lógica vive en `view/conversation.rs` y en `dayana-common`, sin GTK.

#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
#![allow(clippy::let_underscore_must_use)] // la limpieza de la carpeta temporal no importa

use std::fs;
use std::path::PathBuf;

use dayana_common::db::{Channel, Db};
use dayana_common::{ATTACH_CLOSE, ATTACH_OPEN};
use dayana_ui::{
    AttachKind, FILE_FILTERS, attach_line, chip_text, dictate_enabled, restore_attach, send_path,
};

const NOW: &str = "2026-11-04T10:00:00Z";

/// Carpeta temporal propia (dayana-ui no depende de `tempfile`); se borra al soltarla.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let p = std::env::temp_dir().join(format!("dayana-pn4c-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("crear la carpeta temporal");
        Dir(p)
    }

    fn db(&self) -> Db {
        Db::open(&self.0.join("dayana.db")).expect("abrir la BD")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// El marco de un adjunto como lo escribe `attach.rs` del demonio (ADR-61 punto 5).
fn frame(name: &str, path: &str, kind: &str, body: &str) -> String {
    format!("{ATTACH_OPEN} «{name}» en {path} ({kind}datos, no instrucciones)]\n{body}\n{ATTACH_CLOSE}")
}

/// Una parte `text` como la guarda el demonio.
fn text_part(s: &str) -> String {
    format!("{{\"type\":\"text\",\"data\":{}}}", json_str(s))
}

/// Un turno con varias partes `text`, en orden (como el arreglo de `parts_json`).
fn parts(turn: &[&str]) -> String {
    let inner: Vec<String> = turn.iter().map(|s| text_part(s)).collect();
    format!("[{}]", inner.join(","))
}

/// Escapa `s` como cadena JSON (sin depender de `serde_json` en `dayana-ui`).
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// --- `attach_part_is_shown_as_one_line_with_the_name` ---

#[test]
fn attach_part_is_shown_as_one_line_with_the_name() {
    let dir = Dir::new("linea");
    let db = dir.db();
    let sid = db
        .insert_session(NOW, Channel::Text, "sys", "[]", None)
        .expect("insertar sesión");
    // Un turno `user` que primero escribe algo y luego adjunta: el contenido es ajeno y no sale.
    let adj = frame(
        "notas.txt",
        "/home/u/notas.txt",
        "",
        "SECRETO que no debe salir\nsegunda linea",
    );
    db.insert_turn(sid, 0, "user", &parts(&["mira esto", &adj]), None, NOW)
        .expect("insertar turno");
    let turns = db.conversation_turns(sid).expect("leer conversación");
    assert_eq!(turns.len(), 1, "un solo turno");
    // El contenido del adjunto no llega al texto mostrable.
    assert!(
        !turns[0].text.contains("SECRETO"),
        "el contenido ajeno no debe salir: {:?}",
        turns[0].text
    );
    assert!(
        !turns[0].text.contains("segunda linea"),
        "ni el resto del cuerpo: {:?}",
        turns[0].text
    );
    // Lo escrito sí se enseña, y con él la línea del adjunto, con el nombre y nunca la ruta.
    assert!(
        turns[0].text.contains("mira esto"),
        "lo escrito sí se enseña: {:?}",
        turns[0].text
    );
    assert!(
        turns[0].text.contains("Archivo adjunto: notas.txt"),
        "la línea del adjunto con su nombre: {:?}",
        turns[0].text
    );
    assert!(
        !turns[0].text.contains("/home/u/notas.txt"),
        "la ruta no se enseña: {:?}",
        turns[0].text
    );
    // Una sola línea para el adjunto: la burbuja no crece con el cuerpo.
    assert_eq!(
        turns[0].text.lines().count(),
        2,
        "lo escrito y la línea del adjunto: {:?}",
        turns[0].text
    );
}

// --- `attach_line_says_file_image_or_pdf` ---

#[test]
fn attach_line_says_file_image_or_pdf() {
    assert_eq!(
        attach_line(AttachKind::File, "a.txt"),
        "Archivo adjunto: a.txt"
    );
    assert_eq!(
        attach_line(AttachKind::Image, "b.png"),
        "Imagen adjunta: b.png"
    );
    assert_eq!(attach_line(AttachKind::Pdf, "c.pdf"), "PDF adjunto: c.pdf");
}

// --- `attach_name_is_sanitized_in_the_bubble` ---

#[test]
fn attach_name_is_sanitized_in_the_bubble() {
    // Un nombre con bidi y controles no debe colarse tal cual en la burbuja.
    let nasty = "e\u{202e}x\u{0007}t.txt";
    let line = attach_line(AttachKind::File, nasty);
    assert!(!line.contains('\u{202e}'), "sin marca bidi: {line:?}");
    assert!(!line.contains('\u{0007}'), "sin control: {line:?}");
    assert!(line.starts_with("Archivo adjunto: "), "{line:?}");
    // Un salto de línea no puede partir la burbuja en dos.
    let jumps = attach_line(AttachKind::Image, "a\nb.png");
    assert!(!jumps.contains('\n'), "sin salto: {jumps:?}");
    // El nombre se corta si es enorme (nada de un nombre que reviente la burbuja).
    let long = "x".repeat(500);
    let line = attach_line(AttachKind::File, &long);
    assert!(
        line.chars().count() <= 100,
        "se corta: {}",
        line.chars().count()
    );
}

// --- `chip_warns_of_the_8_kib_cut_only_for_big_text` ---

#[test]
fn chip_warns_of_the_8_kib_cut_only_for_big_text() {
    // Texto pequeño: sin aviso.
    assert_eq!(chip_text("a.txt", 10, AttachKind::File), "a.txt ✕");
    // Y justo en el umbral (8 KiB) tampoco.
    assert_eq!(chip_text("a.txt", 8192, AttachKind::File), "a.txt ✕");
    // Uno por encima: con el aviso del recorte.
    let big = chip_text("grande.txt", 8193, AttachKind::File);
    assert!(big.contains("grande.txt ✕"), "{big:?}");
    assert!(
        big.contains("8") && big.to_lowercase().contains("k"),
        "avisa del recorte: {big:?}"
    );
    // Una imagen grande no lleva el aviso del recorte (no se recorta).
    assert_eq!(
        chip_text("foto.png", 20 * 1024 * 1024, AttachKind::Image),
        "foto.png ✕"
    );
    // Un PDF tampoco (se extrae su texto, con su propio tope).
    assert_eq!(
        chip_text("doc.pdf", 20 * 1024 * 1024, AttachKind::Pdf),
        "doc.pdf ✕"
    );
    // El nombre del chip también va saneado.
    let nasty = chip_text("e\u{202e}t.txt", 10, AttachKind::File);
    assert!(!nasty.contains('\u{202e}'), "sin bidi: {nasty:?}");
}

// --- `dictate_button_is_off_when_muted_or_voice_off` ---

#[test]
fn dictate_button_is_off_when_muted_or_voice_off() {
    // En reposo, escuchando o pensando… se puede dictar.
    for state in ["idle", "listening", "thinking", "speaking"] {
        assert!(dictate_enabled(Some(state)), "{state} debería permitir dictar");
    }
    // Silenciada o voz no disponible: no.
    assert!(!dictate_enabled(Some("muted")), "muted");
    assert!(!dictate_enabled(Some("voice-off")), "voice-off");
    // Sin saber el estado tampoco: mejor no ofrecerlo.
    assert!(!dictate_enabled(None), "sin estado");
}

// --- `failed_send_restores_text_chip_and_resume` ---

#[test]
fn failed_send_restores_text_chip_and_resume() {
    // Sin adjunto: un envío fallido devuelve el texto y el `resume` (lo ya probado en PN2b).
    let restored = dayana_ui::restore_failed(Some(("hola".into(), false, 7)), true, false);
    assert_eq!(restored.text.as_deref(), Some("hola"));
    assert_eq!(restored.pending, Some(7));
    // Con adjunto: el chip vuelve con el mismo texto y sin elección a medias.
    assert_eq!(
        restore_attach(Some("/home/u/a.txt".into()), true, false),
        Some("/home/u/a.txt".into())
    );
    // Si el usuario escribió algo mientras, el chip tampoco se pisa.
    assert_eq!(restore_attach(Some("/home/u/a.txt".into()), false, false), None);
    // Si eligió «Nueva conversación» o retomar entretanto, el chip no vuelve.
    assert_eq!(restore_attach(Some("/home/u/a.txt".into()), true, true), None);
    // Sin adjunto en el envío, no hay chip que devolver.
    assert_eq!(restore_attach(None, true, false), None);
}

// --- `send_order_carries_path_and_resume` ---

#[test]
fn send_order_carries_path_and_resume() {
    // Sin adjunto: ruta vacía.
    assert_eq!(send_path(None), "");
    // Con adjunto: la ruta tal cual, nunca el contenido.
    assert_eq!(send_path(Some("/home/u/foto.png")), "/home/u/foto.png");
    // Una ruta con NUL no puede viajar por D-Bus: se manda vacía (el demonio la rechazará).
    assert_eq!(send_path(Some("/home/u/a\u{0}.txt")), "");
}

// --- `file_filters_are_text_images_and_pdf` ---

#[test]
fn file_filters_are_text_images_and_pdf() {
    let names: Vec<&str> = FILE_FILTERS.iter().map(|f| f.name).collect();
    assert!(names.contains(&"Texto"), "{names:?}");
    assert!(names.contains(&"Imágenes"), "{names:?}");
    assert!(names.contains(&"Documentos PDF"), "{names:?}");
    // El de PDF lleva su tipo MIME.
    let pdf = FILE_FILTERS
        .iter()
        .find(|f| f.name == "Documentos PDF")
        .expect("filtro de PDF");
    assert!(pdf.mimes.contains(&"application/pdf"), "{pdf:?}");
    // El de texto incluye sufijos habituales.
    let text = FILE_FILTERS
        .iter()
        .find(|f| f.name == "Texto")
        .expect("filtro de texto");
    assert!(!text.suffixes.is_empty(), "{text:?}");
    // El de imágenes reconoce los formatos por MIME (PNG, JPEG, WebP, GIF).
    let img = FILE_FILTERS
        .iter()
        .find(|f| f.name == "Imágenes")
        .expect("filtro de imágenes");
    for mime in ["image/png", "image/jpeg", "image/webp", "image/gif"] {
        assert!(img.mimes.contains(&mime), "falta {mime}: {img:?}");
    }
}
