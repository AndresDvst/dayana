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

/// Las emociones de la señal `Mood(s)` (MB-16, ADR-46). Sus nombres son las claves de `MOODS` en
/// `model.js`, que una prueba de `dayana-ui` compara con [`ALL`].
///
/// [`ALL`]: WireMood::ALL
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireMood {
    Happy,
    Celebrate,
    /// El guiño lo emite la voz, no el turno.
    Wink,
}

impl WireMood {
    pub const ALL: [WireMood; 3] = [WireMood::Happy, WireMood::Celebrate, WireMood::Wink];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            WireMood::Happy => "happy",
            WireMood::Celebrate => "celebrate",
            WireMood::Wink => "wink",
        }
    }
}

/// El primer campo de la propiedad `Meet` `(sxu)` (F5-U08b, ADR-43): lo escribe el demonio y lo
/// lee la ventana. `Unknown` nunca lo publica el demonio: es lo que la ventana no reconoce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeetWire {
    Off,
    Recording,
    Finishing,
    /// La app `meet` está apagada en Ajustes.
    Disabled,
    Unknown,
}

impl MeetWire {
    pub const ALL: [MeetWire; 5] = [
        MeetWire::Off,
        MeetWire::Recording,
        MeetWire::Finishing,
        MeetWire::Disabled,
        MeetWire::Unknown,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            MeetWire::Off => "off",
            MeetWire::Recording => "recording",
            MeetWire::Finishing => "finishing",
            MeetWire::Disabled => "disabled",
            MeetWire::Unknown => "unknown",
        }
    }

    /// Un valor que esta versión no conoce es `Unknown` (falla cerrado: no dice que no graba).
    #[must_use]
    pub fn parse(value: &str) -> MeetWire {
        MeetWire::ALL
            .into_iter()
            .find(|m| m.as_str() == value)
            .unwrap_or(MeetWire::Unknown)
    }

    /// Graba o termina de transcribir.
    #[must_use]
    pub fn is_active(self) -> bool {
        matches!(self, MeetWire::Recording | MeetWire::Finishing)
    }
}

/// Los valores de la propiedad `State` tal como viajan: los escribe el demonio y los leen la
/// ventana y la isla (`LABELS` de `model.js`, que una prueba de `dayana-ui` compara con [`ALL`]).
///
/// [`ALL`]: WireState::ALL
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireState {
    Idle,
    Listening,
    Thinking,
    Approval,
    Speaking,
    Muted,
    PausedLocked,
    Deaf,
    VoiceOff,
}

impl WireState {
    pub const ALL: [WireState; 9] = [
        WireState::Idle,
        WireState::Listening,
        WireState::Thinking,
        WireState::Approval,
        WireState::Speaking,
        WireState::Muted,
        WireState::PausedLocked,
        WireState::Deaf,
        WireState::VoiceOff,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            WireState::Idle => "idle",
            WireState::Listening => "listening",
            WireState::Thinking => "thinking",
            WireState::Approval => "approval",
            WireState::Speaking => "speaking",
            WireState::Muted => "muted",
            WireState::PausedLocked => "paused_locked",
            WireState::Deaf => "deaf",
            WireState::VoiceOff => "voice_off",
        }
    }

    /// `None` si el valor no es de esta versión.
    #[must_use]
    pub fn parse(value: &str) -> Option<WireState> {
        WireState::ALL.into_iter().find(|s| s.as_str() == value)
    }

    /// Reposo: no hay turno, ni aprobación, ni la voz oye o habla.
    #[must_use]
    pub fn is_rest(self) -> bool {
        match self {
            WireState::Idle
            | WireState::Deaf
            | WireState::VoiceOff
            | WireState::Muted
            | WireState::PausedLocked => true,
            WireState::Listening
            | WireState::Thinking
            | WireState::Approval
            | WireState::Speaking => false,
        }
    }
}

/// La propiedad `Approval` tal como viaja, `(tsssxb)`. `Default` (0, vacíos y `false`) es «ninguna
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
    /// ¿Puede contestarla la voz? `false` en un correo (CC-11.10): la UI no muestra la pista de
    /// voz. Solo es honestidad de la pista; quién puede contestar lo decide el demonio (MB-15v).
    pub voice_ok: bool,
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

    /// `Send(s text, b new_session, t resume, s path, b aloud) -> t` (ADR-59 de PN.5): el método
    /// único de la ventana. Con `aloud` Dayana dice la respuesta en voz alta (MB-17e); `resume`
    /// retoma una sesión vieja dentro de ella misma (0 = no retomar). `path` reserva el sitio para
    /// los adjuntos de PN4a (hoy debe ir vacío). Solo la ventana.
    fn send(
        &self,
        text: &str,
        new_session: bool,
        resume: u64,
        path: &str,
        aloud: bool,
    ) -> zbus::Result<u64>;

    /// Responde que sí a la aprobación `id`; `true` si esa respuesta la resolvió. El demonio decide
    /// quién eres por tu proceso: aquí no se envía ningún «quién».
    fn approve(&self, id: u64) -> zbus::Result<bool>;

    /// Responde que no a la aprobación `id`; `true` si esa respuesta la resolvió.
    fn reject(&self, id: u64) -> zbus::Result<bool>;

    /// Cancela el turno en curso («Dayana, para») y corta la voz; `true` si había un turno
    /// publicado o la voz hablaba. `false` no es un error y significa «no había nada», no «ya está
    /// parado»: también sale con la respuesta ya lista o entre dos peticiones de la cola. Solo la
    /// Isla y la ventana pueden llamarlo.
    fn cancel(&self) -> zbus::Result<bool>;

    /// Solo la ventana `sudo` de ese `id` (F2-U11): `(comando exacto, explicación de Dayana,
    /// paquetes)`. Cualquier otro emisor u otro id recibe `AccessDenied`.
    fn get_sudo_request(&self, id: u64) -> zbus::Result<(String, String, Vec<String>)>;

    /// Silencia (`true`) o reactiva (`false`) la escucha de la voz. Solo la Isla y la ventana.
    fn set_muted(&self, muted: bool) -> zbus::Result<()>;

    /// Escuchar antes de elegir (MB-07b, RF-06.7): dice una frase fija con la voz `voice` (un nombre
    /// instalado en `models/`) y esos tres parámetros de Piper, y libera Piper al acabar. Solo la
    /// ventana de ajustes y solo en reposo y sin Meet (si no, `LimitsExceeded`); una muestra a la
    /// vez. Una voz que no existe, o valores no finitos o fuera de rango, dan `InvalidArgs`. No
    /// escribe la configuración.
    fn preview_voice(
        &self,
        voice: &str,
        length_scale: f64,
        noise_scale: f64,
        noise_w: f64,
    ) -> zbus::Result<()>;

    /// Dictar (PN4b, CC-13.7): escucha una frase con el micrófono y devuelve el texto (saneado, de 1 a
    /// 2 000 caracteres); nunca es una orden ni contesta una aprobación. Solo la ventana (si no,
    /// `AccessDenied`). Sin texto, un `zbus::Error::FDO` distinto por motivo, sin mirar su texto:
    /// - `LimitsExceeded`: Dayana está ocupada (habla, escucha, Meet, una aprobación, la pantalla
    ///   bloqueada) u otro dictado sigue en marcha;
    /// - `TimedOut`: no se oyó nada en el plazo o el Whisper no sacó texto;
    /// - `Disconnected`: algo cortó el dictado (`Cancel`, «Dayana», bloqueo, Meet, silencio, una
    ///   aprobación, el micrófono);
    /// - `NotSupported`: la voz no está disponible (no arrancó o se paró);
    /// - `NoMemory`: no hay memoria para el Whisper local (ADR-73, #77); el audio no va a ningún remoto;
    /// - `Failed`: el Whisper falló o no respondió (o no se pudo comprobar quién llama:
    ///   [`UNVERIFIED_CALLER`]).
    ///
    /// Tarda lo que dure la frase: la escucha dura hasta 60 s (8 s sin voz) y la transcripción, hasta
    /// 85 s más, así que el cliente necesita un plazo de llamada de más de 145 s.
    fn dictate(&self) -> zbus::Result<String>;

    /// Voces `es` de Piper del catálogo: `(clave, etiqueta, bytes)`, ordenadas por clave (MB-08b).
    /// Solo la ventana; un segundo catálogo a la vez da `LimitsExceeded`.
    fn voice_catalog(&self) -> zbus::Result<Vec<(String, String, u64)>>;

    /// Descarga la voz `key` a `models/` (MB-08b). Solo la ventana; tarda: ponerle un plazo de
    /// 15 minutos. Se cancela si la ventana se va. `InvalidArgs` con una clave no válida.
    fn download_voice(&self, key: &str) -> zbus::Result<()>;

    /// Borra la voz `key` (MB-08b, definitivo). Solo la ventana, que antes pide confirmación. La voz
    /// en uso o la de `config.toml` no se borra (`Failed`).
    fn delete_voice(&self, key: &str) -> zbus::Result<()>;

    /// Reinicia el demonio con `config.toml` y `secrets.toml` (F4-U10). Solo la ventana, sin
    /// argumentos. Con archivos inválidos, `InvalidArgs` con el `Display` del error, sin valores.
    fn reload_config(&self) -> zbus::Result<()>;

    /// Quita el aviso `id` (F5-U01); `true` si existía. Solo la Isla y la ventana.
    fn dismiss_alert(&self, id: u64) -> zbus::Result<bool>;

    /// Empieza el consentimiento de Google (MB-10b, ADR-44). Solo la ventana. `client_json` es la
    /// ruta del JSON del cliente OAuth (`""` = el guardado) y `apps`, los nombres de las apps
    /// (`calendar`). Devuelve la URL de consentimiento, sin secretos.
    fn start_google_login(&self, client_json: &str, apps: &[&str]) -> zbus::Result<String>;

    /// Espera la vuelta del navegador (5 minutos como mucho) y guarda la cuenta. Solo la ventana;
    /// si la ventana se va, el demonio lo cancela.
    fn finish_google_login(&self) -> zbus::Result<()>;

    /// Revoca el permiso en Google y lo borra del PC. `true` si Google lo confirmó (o no había
    /// nada que revocar); `false` si no, aunque lo local se borró igual. Solo la ventana.
    fn disconnect_google(&self) -> zbus::Result<bool>;

    /// Las cuentas `(id, estado, desde, concedidos)`: `google`, `github` y `gitlab`. Solo la ventana.
    fn account_status(&self) -> zbus::Result<Vec<(String, String, i64, Vec<String>)>>;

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

    /// Los avisos `(id, nivel, texto)`, del más viejo al más nuevo; nivel `info` o `warn`.
    #[zbus(property)]
    fn alerts(&self) -> zbus::Result<Vec<(u64, String, String)>>;

    /// `(estado, título, inicio)` de la próxima reunión de hoy (MB-17d): `event`, `none`, `off`,
    /// `disconnected` o `unknown`; salvo `event`, título vacío e inicio 0.
    #[zbus(property)]
    fn next_meeting(&self) -> zbus::Result<(String, String, i64)>;

    /// `(estado, inicio, pendientes)` de Meet: `off`, `recording`, `finishing` o `disabled`.
    #[zbus(property)]
    fn meet(&self) -> zbus::Result<(String, i64, u32)>;

    /// `[ui] island_position` (RF-06.12): `top`, `right`, `bottom` o `left`; fija mientras vive el demonio.
    #[zbus(property)]
    fn island_position(&self) -> zbus::Result<String>;

    /// `[ui] accent` (RF-06.9): `system` o `#RRGGBB`; fijo mientras vive el demonio.
    #[zbus(property)]
    fn accent(&self) -> zbus::Result<String>;

    #[zbus(signal)]
    fn message(&self, session: u64, role: &str, text: &str) -> zbus::Result<()>;
}

/// Tope del título de [`Meeting`], en caracteres (el mismo de los avisos de la isla).
pub const MEETING_TITLE_MAX: usize = 80;

/// Una reunión de la propiedad `NextMeeting`. Solo se construye con [`Meeting::new`], que sanea el
/// título: un título de terceros no puede llegar al cable sin pasar por ahí.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meeting {
    start: i64,
    title: String,
}

impl Meeting {
    /// `start` en segundos Unix; `raw_title` tal como viene de Google, sin espacios en los bordes y
    /// con [`crate::sanitize_line`] a [`MEETING_TITLE_MAX`] (como `alerts::clip`). Si no queda nada
    /// visible, «(sin título)», como un evento sin `summary`.
    #[must_use]
    pub fn new(start: i64, raw_title: &str) -> Self {
        let title = crate::sanitize_line(raw_title.trim(), MEETING_TITLE_MAX);
        let title = if title.trim().is_empty() {
            "(sin título)".to_owned()
        } else {
            title
        };
        Self { start, title }
    }

    #[must_use]
    pub fn start(&self) -> i64 {
        self.start
    }

    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }
}

/// La próxima reunión de hoy (MB-17d, D-61): la propiedad `NextMeeting` `(ssx)` = (estado, título,
/// inicio). Los estados del cable salen solo de [`NextMeeting::state`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextMeeting {
    /// La app `calendar` está apagada en Ajustes (`off`).
    Off,
    /// Sin credenciales, sin cliente o con el permiso revocado (`disconnected`).
    Disconnected,
    /// Sin un sondeo bueno reciente: no se sabe (`unknown`).
    Unknown,
    /// Sondeo bueno y hoy no queda ninguna (`none`).
    NoneToday,
    /// La próxima (`event`).
    At(Meeting),
}

impl NextMeeting {
    /// El estado tal como viaja.
    #[must_use]
    pub fn state(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Disconnected => "disconnected",
            Self::Unknown => "unknown",
            Self::NoneToday => "none",
            Self::At(_) => "event",
        }
    }

    /// `(estado, título, inicio)`; salvo `At`, título vacío e inicio 0.
    #[must_use]
    pub fn to_wire(&self) -> (String, String, i64) {
        match self {
            Self::At(m) => (self.state().to_owned(), m.title.clone(), m.start),
            _ => (self.state().to_owned(), String::new(), 0),
        }
    }

    /// Lo contrario de [`NextMeeting::to_wire`]. Un estado que no conoce es `Unknown` (un demonio
    /// más nuevo no hace pintar nada falso), y el título se vuelve a sanear.
    #[must_use]
    pub fn from_wire(state: &str, title: &str, start: i64) -> Self {
        let event = Self::At(Meeting::new(start, title));
        [Self::Off, Self::Disconnected, Self::NoneToday, event]
            .into_iter()
            .find(|v| v.state() == state)
            .unwrap_or(Self::Unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_meeting_title_of_only_invisibles_is_untitled() {
        assert_eq!(
            Meeting::new(0, " \u{200B}\u{202E}\u{0600} ").title(),
            "(sin título)"
        );
        assert_eq!(Meeting::new(0, "").title(), "(sin título)");
        assert_eq!(Meeting::new(0, "Plan").title(), "Plan");
    }

    #[test]
    fn names_match_architecture_section_4() {
        assert_eq!(BUS_NAME, "io.github.andresdvst.Dayana");
        assert_eq!(OBJECT_PATH, "/io/github/andresdvst/Dayana");
        assert_eq!(INTERFACE, "io.github.andresdvst.Dayana1");
        assert_eq!((ROLE_USER, ROLE_ASSISTANT), ("user", "assistant"));
        assert_eq!((KIND_NORMAL, KIND_SUDO), ("normal", "sudo"));
    }

    /// Un `match` sin `_`: una variante nueva no compila hasta añadirla aquí y a `ALL`.
    fn variant_index(state: WireState) -> usize {
        match state {
            WireState::Idle => 0,
            WireState::Listening => 1,
            WireState::Thinking => 2,
            WireState::Approval => 3,
            WireState::Speaking => 4,
            WireState::Muted => 5,
            WireState::PausedLocked => 6,
            WireState::Deaf => 7,
            WireState::VoiceOff => 8,
        }
    }
    const VARIANTS: usize = 9;

    #[test]
    fn wire_state_all_is_complete_and_round_trips() {
        assert_eq!(WireState::ALL.len(), VARIANTS);
        // Cada variante una vez, y en el orden del `match`.
        let indexes: Vec<usize> = WireState::ALL.into_iter().map(variant_index).collect();
        assert_eq!(indexes, (0..VARIANTS).collect::<Vec<_>>());
        for state in WireState::ALL {
            assert_eq!(WireState::parse(state.as_str()), Some(state), "{state:?}");
        }
        for unknown in [
            "",
            "Idle",
            "idle ",
            "paused-locked",
            "voiceoff",
            "otra cosa",
        ] {
            assert_eq!(WireState::parse(unknown), None, "{unknown:?}");
        }
    }

    #[test]
    fn wire_state_round_trips_and_knows_which_states_are_rest() {
        for state in WireState::ALL {
            assert_eq!(WireState::parse(state.as_str()), Some(state));
        }
        assert_eq!(WireState::parse("Idle"), None);
        assert_eq!(WireState::parse(""), None);
        let rest: Vec<&str> = WireState::ALL
            .into_iter()
            .filter(|s| s.is_rest())
            .map(WireState::as_str)
            .collect();
        assert_eq!(
            rest,
            ["idle", "muted", "paused_locked", "deaf", "voice_off"]
        );
    }

    #[test]
    fn approval_wire_keeps_the_tsssxb_signature() {
        use zbus::Type;
        assert_eq!(ApprovalWire::SIGNATURE.to_string(), "(tsssxb)");
    }

    /// Un demonio de antes de MB-15v publica `(tsssx)`: el proxy no debe leerlo como una
    /// aprobación (la ventana lo trata como `ApprovalFailed` y quita la tarjeta).
    #[test]
    fn an_old_five_field_approval_is_not_an_approval_wire() {
        use zbus::{Structure, Variant};
        let old = Variant::Structure(Structure::from((7u64, "normal", "t", "d", 9i64)));
        let read = zbus::as_variant::deserialize_for_property::<ApprovalWire>(&old);
        assert!(read.is_err(), "{read:?}");
        let new = Variant::Structure(Structure::from((7u64, "normal", "t", "d", 9i64, true)));
        let read = zbus::as_variant::deserialize_for_property::<ApprovalWire>(&new);
        assert!(read.is_ok_and(|w| w.id == 7 && w.voice_ok));
    }

    #[test]
    fn the_default_approval_wire_cannot_be_answered_by_voice() {
        assert!(!ApprovalWire::default().voice_ok);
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

    /// MB-17e/ADR-59 de PN.5, contrato de compilación: `send(&str, bool, u64, &str, bool) -> u64`.
    #[allow(dead_code)]
    async fn send_takes_text_flags_resume_path_aloud_and_gives_a_session(
        proxy: &DayanaProxy<'_>,
    ) -> zbus::Result<u64> {
        proxy.send("hola", false, 0, "", true).await
    }

    /// PN4b, contrato de compilación: `dictate() -> s` sin argumentos (el texto dictado).
    #[allow(dead_code)]
    async fn dictate_takes_nothing_and_gives_the_text(
        proxy: &DayanaProxy<'_>,
    ) -> zbus::Result<String> {
        proxy.dictate().await
    }

    /// Contrato de compilación: `preview_voice` lleva la voz y tres `f64` (`s` y `ddd`).
    #[allow(dead_code)]
    async fn preview_voice_takes_a_voice_and_three_doubles(
        proxy: &DayanaProxy<'_>,
    ) -> zbus::Result<()> {
        proxy.preview_voice("voz", 1.0, 0.667, 0.8).await
    }

    /// MB-08b, contrato de compilación: `voice_catalog() -> a(sst)`.
    #[allow(dead_code)]
    async fn voice_catalog_gives_key_label_and_bytes(
        proxy: &DayanaProxy<'_>,
    ) -> zbus::Result<Vec<(String, String, u64)>> {
        proxy.voice_catalog().await
    }

    /// MB-08b, contrato de compilación: `download_voice(&str)` y `delete_voice(&str)`.
    #[allow(dead_code)]
    async fn download_and_delete_voice_take_a_key(proxy: &DayanaProxy<'_>) -> zbus::Result<()> {
        proxy.download_voice("es_ES-davefx-medium").await?;
        proxy.delete_voice("es_ES-davefx-medium").await
    }

    /// Contrato de compilación: `reload_config()` existe y no lleva argumentos.
    #[allow(dead_code)]
    async fn reload_config_takes_no_arguments(proxy: &DayanaProxy<'_>) -> zbus::Result<()> {
        proxy.reload_config().await
    }

    /// MB-17b, contrato de compilación: la propiedad `Alerts` es `a(tss)` = `(id, nivel, texto)`.
    #[allow(dead_code)]
    async fn alerts_is_id_level_text(
        proxy: &DayanaProxy<'_>,
    ) -> zbus::Result<Vec<(u64, String, String)>> {
        proxy.alerts().await
    }

    /// MB-17b, contrato de compilación: `dismiss_alert(id)` da `true` si el aviso existía.
    #[allow(dead_code)]
    async fn dismiss_alert_takes_the_id_and_returns_bool(
        proxy: &DayanaProxy<'_>,
    ) -> zbus::Result<bool> {
        proxy.dismiss_alert(7).await
    }

    /// MB-17b: el proxy llama a los nombres que publica el demonio (`Alerts`, `DismissAlert`).
    #[test]
    fn the_proxy_uses_the_daemon_names_for_alerts() {
        let src = include_str!("dbus_api.rs");
        let proxy = &src[src.find("pub trait Dayana").expect("trait")..];
        let proxy = &proxy[..proxy.find("#[cfg(test)]").expect("cfg(test)")];
        assert!(proxy.contains("fn alerts(&self)"), "falta alerts");
        assert!(
            proxy.contains("fn dismiss_alert(&self, id: u64)"),
            "falta dismiss_alert"
        );
        assert!(
            !proxy.contains("zbus(name") && !proxy.contains("property(emits_changed_signal"),
            "los nombres salen del snake_case, sin renombrar"
        );
    }

    /// W-P8 (RF-06.12), contrato de compilación: `IslandPosition` es una propiedad `s` del proxy.
    #[allow(dead_code)]
    async fn island_position_is_a_string(proxy: &DayanaProxy<'_>) -> zbus::Result<String> {
        proxy.island_position().await
    }

    /// W-P8: el proxy lee la propiedad con el nombre que publica el demonio (`IslandPosition`), sin renombrar.
    #[test]
    fn the_proxy_uses_the_daemon_name_for_island_position() {
        let src = include_str!("dbus_api.rs");
        let proxy = &src[src.find("pub trait Dayana").expect("trait")..];
        let proxy = &proxy[..proxy.find("#[cfg(test)]").expect("cfg(test)")];
        assert!(
            proxy.contains("fn island_position(&self)"),
            "falta island_position"
        );
    }

    /// W-P5 (RF-06.9), contrato de compilación: `Accent` es una propiedad `s` del proxy (`system` o `#RRGGBB`).
    #[allow(dead_code)]
    async fn accent_is_a_string(proxy: &DayanaProxy<'_>) -> zbus::Result<String> {
        proxy.accent().await
    }

    /// W-P5: el proxy lee la propiedad con el nombre que publica el demonio (`Accent`), sin renombrar.
    #[test]
    fn the_proxy_uses_the_daemon_name_for_accent() {
        let src = include_str!("dbus_api.rs");
        let proxy = &src[src.find("pub trait Dayana").expect("trait")..];
        let proxy = &proxy[..proxy.find("#[cfg(test)]").expect("cfg(test)")];
        assert!(proxy.contains("fn accent(&self)"), "falta accent");
    }

    /// MB-11: el proxy llama a los métodos de cuentas que publica el demonio (MB-10b,
    /// `crates/dayana/src/platform/linux/dbus.rs`): `StartGoogleLogin(s, as)`, `FinishGoogleLogin`,
    /// `DisconnectGoogle` y `AccountStatus`, sin renombrar.
    #[test]
    fn the_proxy_uses_the_daemon_names_for_accounts() {
        let src = include_str!("dbus_api.rs");
        let proxy = &src[src.find("pub trait Dayana").expect("trait")..];
        let proxy = &proxy[..proxy.find("#[cfg(test)]").expect("cfg(test)")];
        for name in [
            "fn start_google_login(&self, client_json: &str, apps: &[&str]) -> zbus::Result<String>",
            "fn finish_google_login(&self) -> zbus::Result<()>",
            "fn disconnect_google(&self) -> zbus::Result<bool>",
            "fn account_status(&self) -> zbus::Result<Vec<(String, String, i64, Vec<String>)>>",
        ] {
            assert!(proxy.contains(name), "falta {name}");
        }
        // La firma del demonio, sin espacios, desde `async fn` hasta su `{`: así una divergencia
        // de tipos no compila en verde aunque cada lado compile por su cuenta.
        let daemon = include_str!("../../dayana/src/platform/linux/dbus.rs");
        let signature = |name: &str| -> String {
            let start = daemon
                .find(&format!("async fn {name}("))
                .unwrap_or_else(|| panic!("el demonio ya no publica {name}"));
            let rest = &daemon[start..];
            rest[..rest.find('{').expect("cuerpo")]
                .split_whitespace()
                .collect()
        };
        for (name, parts) in [
            (
                "start_google_login",
                &[
                    "(&self,client_json:String,apps:Vec<String>,",
                    "->fdo::Result<String>",
                ][..],
            ),
            ("finish_google_login", &["->fdo::Result<()>"][..]),
            ("disconnect_google", &["->fdo::Result<bool>"][..]),
            ("account_status", &["->fdo::Result<Vec<AccountRow>>"][..]),
        ] {
            let sig = signature(name);
            for part in parts {
                assert!(sig.contains(part), "{name}: falta {part} en {sig}");
            }
        }
        let rows = include_str!("../../dayana/src/accounts.rs");
        assert!(
            rows.contains("pub type AccountRow = (String, String, i64, Vec<String>);"),
            "AccountRow del demonio ya no es (String, String, i64, Vec<String>)"
        );
    }

    /// MB-17c, contrato de compilación: la propiedad `Meet` es `(sxu)` = (estado, inicio, pendientes).
    #[allow(dead_code)]
    async fn meet_is_state_start_pending(
        proxy: &DayanaProxy<'_>,
    ) -> zbus::Result<(String, i64, u32)> {
        proxy.meet().await
    }

    #[test]
    fn meet_wire_round_trips_and_an_odd_value_is_unknown() {
        for m in MeetWire::ALL {
            assert_eq!(MeetWire::parse(m.as_str()), m);
        }
        for odd in ["", "Recording", "recording ", "algo-nuevo"] {
            assert_eq!(MeetWire::parse(odd), MeetWire::Unknown, "{odd:?}");
        }
        let active: Vec<&str> = MeetWire::ALL
            .into_iter()
            .filter(|m| m.is_active())
            .map(MeetWire::as_str)
            .collect();
        assert_eq!(active, ["recording", "finishing"]);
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
