#![cfg(target_os = "linux")]

//! W-P5 tanda 2 (RF-06.9): Guardar tiene que pasar el acento elegido a `ConfigDraft`. Sin GTK; es el
//! único eslabón que las demás pruebas no ven (como `write_config_passes_the_island_position_to_the_draft`).

#[test]
fn write_config_passes_the_accent_to_the_draft() {
    let save_rs = include_str!("../src/window/settings/save.rs");
    // Solo el código de producción (hasta el primer `#[cfg(test)]`): esta misma prueba no puede
    // satisfacerse a sí misma. La cadena buscada se parte con `concat!` por la misma razón.
    let production = save_rs
        .split(concat!("#[cfg(", "test)]"))
        .next()
        .unwrap_or(save_rs);
    // Solo líneas de código: un comentario con la cadena no la satisface.
    let code: String = production
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        code.contains(concat!("accent: dayana_ui::", "accent_to_save(")),
        "el ConfigDraft de write_config debe pasar `accent:` con accent_to_save(): con `accent: None` el \
         selector de acento no se guardaría nunca (RF-06.9)"
    );
}
