#![cfg(target_os = "linux")]

//! W-P8 (RF-06.12, ADR-76): Guardar tiene que pasar la posición elegida a `ConfigDraft`. El resto
//! de las pruebas del selector están en `dayana-common/tests/ui_settings_island_position.rs`.

#[test]
fn write_config_passes_the_island_position_to_the_draft() {
    // Sin esto, Guardar pisaría o ignoraría la posición de la isla aunque el selector funcione.
    let save_rs = include_str!("../src/window/settings/save.rs");
    // Solo líneas de código y solo producción: ni un comentario ni esta misma prueba la satisfacen.
    let code: String = save_rs
        .split(concat!("#[cfg(", "test)]"))
        .next()
        .unwrap_or(save_rs)
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        code.contains(concat!(
            "island_position: dayana_ui::",
            "island_position_to_save("
        )),
        "el ConfigDraft de write_config debe pasar `island_position:` con island_position_to_save(): sin eso \
         Guardar pisaría o ignoraría la posición de la isla (ADR-76)"
    );
}
