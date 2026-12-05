//! W-08a (tanda C), #38, RF-05 y RF-05.5: la ventana `--sudo` no puede aprobar sin sus guardas.
//!
//! El texto de `src/ui_sudo.rs` se revisa aquí porque aprobar un `sudo` es una acción crítica: la
//! ventana debe construir la tarjeta con `CardHost::for_sudo` (las mismas guardas que la ventana),
//! llamar a `try_approve` antes que a `approve` y escuchar el cambio de foco del botón. Las
//! cadenas buscadas se escriben con `concat!` para que este archivo no se confunda a sí mismo.

/// El código de `ui_sudo.rs` sin las pruebas, si algún día las lleva.
fn source() -> &'static str {
    let all = include_str!("../src/ui_sudo.rs");
    match all.find("#[cfg(test)]") {
        Some(at) => &all[..at],
        None => all,
    }
}

/// Cuenta cuántas veces aparece `needle` en `text`.
fn count(text: &str, needle: &str) -> usize {
    text.matches(needle).count()
}

/// Posición de la primera aparición de `needle`, si la hay.
fn position(text: &str, needle: &str) -> Option<usize> {
    text.find(needle)
}

// 1) La tarjeta se construye con `CardHost::for_sudo(`, no con `CardHost::new(`.
#[test]
fn the_card_is_built_for_sudo_with_the_same_guards() {
    let src = source();
    assert!(
        src.contains(concat!("CardHost::for_sudo(")),
        "la ventana `--sudo` debe construir la tarjeta con CardHost::for_sudo"
    );
    assert_eq!(
        count(src, concat!("CardHost::new(")),
        0,
        "la ventana `--sudo` no debe construir la tarjeta con CardHost::new"
    );
}

// 2) `.approve(` aparece una sola vez y va después de `.try_approve(` dentro de `on_approve_clicked(`.
#[test]
fn approve_is_reached_only_after_try_approve_inside_the_click_handler() {
    let src = source();
    assert_eq!(
        count(src, concat!(".approve(")),
        1,
        "`.approve(` debe aparecer exactamente una vez"
    );

    let handler_at = position(src, "on_approve_clicked(")
        .expect("debe conectarse el manejador on_approve_clicked(");
    let try_at = position(&src[handler_at..], concat!(".try_approve("))
        .expect("dentro de on_approve_clicked( debe llamarse a .try_approve(")
        + handler_at;
    let approve_at = position(src, concat!(".approve(")).expect("debe llamarse a .approve(");
    assert!(
        try_at < approve_at,
        ".try_approve( debe ir antes que .approve( dentro del bloque de on_approve_clicked"
    );
}

// 3) Se conecta `on_approve_focus_changed` y se llama a `on_approve_focus(`.
#[test]
fn the_focus_change_of_the_button_is_connected() {
    let src = source();
    assert!(
        src.contains("on_approve_focus_changed"),
        "debe conectarse on_approve_focus_changed"
    );
    assert!(
        src.contains(concat!("on_approve_focus(")),
        "debe llamarse a on_approve_focus("
    );
}
