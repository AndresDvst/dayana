//! Nombres del bus y proxy cliente de la interfaz del demonio (arquitectura §4, ADR-02).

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
/// `kind` de una aprobación que puede contestar la Isla o la ventana.
pub const KIND_NORMAL: &str = "normal";
/// `kind` de una aprobación `sudo`: solo la contesta su ventana de administrador.
pub const KIND_SUDO: &str = "sudo";
/// El texto del `Failed` que da el demonio cuando no pudo comprobar quién llama (F4-U09): distinto de
/// `AccessDenied`, que es «comprobado y sin permiso». El cliente lo reconoce por este texto.
pub const UNVERIFIED_CALLER: &str = "Dayana no pudo comprobar quién llama; inténtalo de nuevo";

/// La propiedad `Approval` tal como viaja, `(tsssx)`. `Default` (0 y vacíos) es «ninguna
/// pendiente»: el id 0 nunca es una aprobación real.
#[derive(
    Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type,
)]
pub struct ApprovalWire {
    pub id: u64,
    /// [`KIND_NORMAL`] o [`KIND_SUDO`].
    pub kind: String,
    pub title: String,
    /// Entero, sin recortar (G2 de F2-U04).
    pub detail: String,
    /// Tiempo Unix en segundos.
    pub expires_at: i64,
}

/// Cliente de la interfaz.
/// Un atributo no admite constantes: la prueba comprueba que los literales son los de arriba.
#[zbus::proxy(
    interface = "io.github.andresdvst.Dayana1",
    default_service = "io.github.andresdvst.Dayana",
    default_path = "/io/github/andresdvst/Dayana"
)]
pub trait Dayana {
    /// Espera a que termine el turno y devuelve el id de la sesión.
    fn send_text(&self, text: &str, new_session: bool) -> zbus::Result<u64>;

    /// Responde que sí a la aprobación `id`; `true` si esa respuesta la resolvió. El demonio decide
    /// quién eres por tu proceso: aquí no se envía ningún «quién».
    fn approve(&self, id: u64) -> zbus::Result<bool>;

    /// Responde que no a la aprobación `id`; `true` si esa respuesta la resolvió.
    fn reject(&self, id: u64) -> zbus::Result<bool>;

    /// Cancela el turno en curso («Dayana, para»); `true` si había un turno publicado. `false` no
    /// es un error y significa «no había turno publicado», no «ya está parado»: también sale con la
    /// respuesta ya lista o entre dos peticiones de la cola. Solo la Isla y la ventana pueden
    /// llamarlo.
    fn cancel(&self) -> zbus::Result<bool>;

    /// Solo la ventana `sudo` de ese `id` (F2-U11): `(comando exacto, explicación de Dayana,
    /// paquetes)`. Cualquier otro emisor u otro id recibe `AccessDenied`.
    fn get_sudo_request(&self, id: u64) -> zbus::Result<(String, String, Vec<String>)>;

    /// Silencia (`true`) o reactiva (`false`) la escucha de la voz. Solo la Isla y la ventana.
    fn set_muted(&self, muted: bool) -> zbus::Result<()>;

    /// Vuelve a leer `config.toml` y `secrets.toml` (F4-U08). Solo la ventana, sin argumentos: el
    /// demonio lo implementa en F4-U10; hasta entonces da `UnknownMethod`.
    fn reload_config(&self) -> zbus::Result<()>;

    /// Aprobación pendiente; `ApprovalWire::default()` si no hay ninguna.
    #[zbus(property)]
    fn approval(&self) -> zbus::Result<ApprovalWire>;

    #[zbus(property)]
    fn state(&self) -> zbus::Result<String>;

    /// Lo último que la voz entendió, saneado y de 500 caracteres como mucho.
    #[zbus(property)]
    fn transcript(&self) -> zbus::Result<String>;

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
        assert_eq!((KIND_NORMAL, KIND_SUDO), ("normal", "sudo"));
    }

    #[test]
    fn approval_wire_keeps_the_tsssx_signature() {
        use zbus::Type;
        assert_eq!(ApprovalWire::SIGNATURE.to_string(), "(tsssx)");
    }

    /// Contrato de compilación: `cancel()` existe y devuelve `bool`.
    #[allow(dead_code)]
    async fn cancel_returns_bool(proxy: &DayanaProxy<'_>) -> zbus::Result<bool> {
        proxy.cancel().await
    }

    /// Contrato de compilación: `get_sudo_request(id)` devuelve `(comando, explicación, paquetes)`.
    #[allow(dead_code)]
    async fn get_sudo_request_returns_the_three_parts(
        proxy: &DayanaProxy<'_>,
    ) -> zbus::Result<(String, String, Vec<String>)> {
        proxy.get_sudo_request(1).await
    }

    /// Contrato de compilación: `reload_config()` existe y no lleva argumentos.
    #[allow(dead_code)]
    async fn reload_config_takes_no_arguments(proxy: &DayanaProxy<'_>) -> zbus::Result<()> {
        proxy.reload_config().await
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
