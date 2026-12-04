//! W-06b (tanda A), M10: el *digest* de lo que la ventana MUESTRA en una aprobación.
//! `Card`, `approval_card` y `RUN_DELAY` pasan de `dayana-ui` a `dayana_common::ui_text` (las usan las
//! dos ventanas) y `shown_digest` es nuevo; el demonio calculará el mismo valor con la misma función.
//!
//! Contrato:
//! - `dayana_common::ui_text::{Card, approval_card, shown_digest, RUN_DELAY}`; `Card` conserva sus
//!   campos (`kind`, `approve_id`, `title`, `text`) y es `Clone`.
//! - `shown_digest(card: &Card) -> [u8; 32]` = `sha256(title ‖ 0x00 ‖ text)` en UTF-8.

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO};
use dayana_common::sha256::sha256;
use dayana_common::ui_text::{Card, approval_card, shown_digest};

fn card(kind: &str, title: &str, detail: &str) -> Card {
    let wire = ApprovalWire {
        id: 3,
        kind: kind.to_owned(),
        title: title.to_owned(),
        detail: detail.to_owned(),
        ..ApprovalWire::default()
    };
    match approval_card(&wire) {
        Some(card) => card,
        None => panic!("la aprobación debía dar tarjeta"),
    }
}

fn normal(title: &str, detail: &str) -> Card {
    card(KIND_NORMAL, title, detail)
}

fn hex(digest: [u8; 32]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn digest_is_the_sha256_of_title_nul_and_text() {
    let card = normal("Borrar archivo", "Mover a la papelera: informe.txt");
    assert_eq!(card.title, "Borrar archivo");
    assert_eq!(card.text, "Mover a la papelera: informe.txt");
    let bytes = [card.title.as_bytes(), &[0u8], card.text.as_bytes()].concat();
    assert_eq!(shown_digest(&card), sha256(&bytes));
    // Valor calculado aparte con `sha256sum`: fija el formato de los bytes.
    assert_eq!(
        hex(shown_digest(&card)),
        "3fc84ba5e5417541703c754233aa3a7f7c4a752e01b6a28d67409f2f5392d4ed"
    );
}

#[test]
fn digest_covers_unicode_text() {
    // Acentos, emoji (fuera del plano básico), hebreo y árabe (de derecha a izquierda), un salto de línea.
    let card = normal("Enviar correo a José 😀", "שלום עולם\nمرحبا ñ — fin");
    let bytes = [card.title.as_bytes(), &[0u8], card.text.as_bytes()].concat();
    assert_eq!(shown_digest(&card), sha256(&bytes));
    // Valor calculado aparte con `sha256sum` sobre esos mismos bytes UTF-8.
    assert_eq!(
        hex(shown_digest(&card)),
        "d31de7987bc7ceee57e7a0264ab4832ade36ad986d5c0179bcf927d04a7e1413"
    );
}

#[test]
fn the_separator_matters() {
    assert_ne!(
        shown_digest(&normal("ab", "c")),
        shown_digest(&normal("a", "bc"))
    );
    // Y un título o un detalle vacíos tampoco se confunden con el otro vacío.
    assert_ne!(
        shown_digest(&normal("x", "")),
        shown_digest(&normal("", "x"))
    );
}

#[test]
fn digest_is_of_the_sanitised_card_not_of_the_raw_text() {
    // `approval_card` quita controles, bidi e invisibles: el digest ve lo que se pinta, no lo recibido.
    let dirty = normal("Borrar\u{202E} x\u{0}", "a\u{1b}b\u{200B}c\u{2066}");
    let clean = normal("Borrar x", "abc");
    assert_eq!(dirty.title, clean.title);
    assert_eq!(dirty.text, clean.text);
    assert_eq!(shown_digest(&dirty), shown_digest(&clean));
    assert_eq!(
        shown_digest(&dirty),
        sha256(&[b"Borrar x".as_slice(), &[0u8], b"abc"].concat())
    );
}

#[test]
fn a_different_shown_text_gives_a_different_digest() {
    assert_ne!(
        shown_digest(&normal("Borrar", "informe.txt")),
        shown_digest(&normal("Borrar", "informe.txt "))
    );
}

#[test]
fn the_sudo_card_is_digested_from_its_fixed_text() {
    // Lo que se muestra de `sudo` es un texto fijo: lo que traiga el demonio no cuenta.
    let a = card(KIND_SUDO, "sudo rm -rf /", "detalle uno");
    let b = card(KIND_SUDO, "otra cosa", "detalle dos");
    assert_eq!(shown_digest(&a), shown_digest(&b));
}
