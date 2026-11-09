//! Nombres del bus y proxy cliente de la interfaz del demonio (arquitectura §4, ADR-02).

use std::time::Duration;

/// Nombre del demonio en el bus de sesión.
pub const BUS_NAME: &str = "io.github.andresdvst.Dayana";
/// Objeto del demonio.
pub const OBJECT_PATH: &str = "/io/github/andresdvst/Dayana";
/// Interfaz del demonio.
pub const INTERFACE: &str = "io.github.andresdvst.Dayana1";
/// Rol de la señal `Message` con el texto del usuario; el demonio la emite y `dayana-ui` la busca.
pub const ROLE_USER: &str = "user";
/// Rol de la señal `Message` con la respuesta.
pub const ROLE_ASSISTANT: &str = "assistant";
/// Lo que `dayana-ui` espera la respuesta de `SendText`; el plazo del turno del demonio debe
/// quedar por debajo.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Cliente de la interfaz. Solo lo de F1; el resto de métodos llega con sus unidades.
/// Un atributo no admite constantes: la prueba comprueba que los literales son los de arriba.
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
        assert_eq!((ROLE_USER, ROLE_ASSISTANT), ("user", "assistant"));
    }

    #[test]
    fn proxy_attributes_use_the_same_names_as_the_constants() {
        use zbus::proxy::Defaults;
        type P = DayanaProxy<'static>;
        assert_eq!(P::INTERFACE.as_ref().map(|n| n.as_str()), Some(INTERFACE));
        assert_eq!(P::DESTINATION.as_ref().map(|n| n.as_str()), Some(BUS_NAME));
        assert_eq!(P::PATH.as_ref().map(|p| p.as_str()), Some(OBJECT_PATH));
    }
}
