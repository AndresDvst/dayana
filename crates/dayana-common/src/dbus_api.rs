//! Nombres del bus y proxy cliente de la interfaz del demonio (arquitectura §4, ADR-02).

/// Nombre del demonio en el bus de sesión.
pub const BUS_NAME: &str = "io.github.andresdvst.Dayana";
/// Objeto del demonio.
pub const OBJECT_PATH: &str = "/io/github/andresdvst/Dayana";
/// Interfaz del demonio.
pub const INTERFACE: &str = "io.github.andresdvst.Dayana1";

/// Cliente de la interfaz. Solo lo de F1; el resto de métodos llega con sus unidades.
#[zbus::proxy(
    interface = "io.github.andresdvst.Dayana1",
    default_service = "io.github.andresdvst.Dayana",
    default_path = "/io/github/andresdvst/Dayana"
)]
pub trait Dayana {
    /// Espera a que termine el turno y devuelve el id de la sesión.
    fn send_text(&self, text: &str, new_session: bool) -> zbus::Result<u64>;

    #[zbus(property)]
    fn state(&self) -> zbus::Result<String>;

    /// `(proveedor, modelo, estado legible)`.
    #[zbus(property)]
    fn providers(&self) -> zbus::Result<Vec<(String, String, String)>>;

    #[zbus(signal)]
    fn message(&self, session: u64, role: &str, text: &str) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_architecture_section_4() {
        assert_eq!(BUS_NAME, "io.github.andresdvst.Dayana");
        assert_eq!(OBJECT_PATH, "/io/github/andresdvst/Dayana");
        assert_eq!(INTERFACE, "io.github.andresdvst.Dayana1");
    }
}
