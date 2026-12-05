//! Lo de la página Ajustes (F4-U08b, F4.6) que depende de D-Bus: aplicar los cambios y la cuenta de
//! Google, sin GTK. El resto se comparte con Windows en `dayana_common::ui_settings` (W-11b).

use crate::{ClientError, one_line, strip_unsafe};

// Movidos a `dayana-common` (W-11b): los comparte la ventana de Windows.
pub use dayana_common::ui_settings::{
    ACCENTS, ALWAYS_ON, AlertSwitches, AppSection, AppsView, DISPLAY_ORDER, ISLAND_POSITIONS,
    KindEdit, SavePlan, SaveStep, SettingsSnapshot, accent_at, accent_choice, accent_index,
    accent_to_save, add_tooltip, alerts_merge, apps_in, apps_merge, apps_to_show, can_add,
    can_add_repo, can_remove, check_watch_repos, island_position_at, island_position_index,
    island_position_to_save, key_subtitle, kind_edit, live_status, missing_model, move_down,
    move_row, move_up, on_kind_changed, parse_watch_repos, plan_save, provider_status, run_steps,
    save_outcome, save_steps, section_of, section_title, stt_provider, stt_warning, with_notes,
};

/// Lo que dice Ajustes tras pedir `ReloadConfig`, y si ofrece el botón Aplicar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadOutcome {
    pub text: String,
    pub offer_apply: bool,
}

/// Traduce la respuesta de `ReloadConfig`. Todos los textos son fijos: la ventana no puede
/// demostrar que lo que trae un error no lleve una clave, y el detalle ya va al registro del
/// demonio (RNF-05).
pub fn reload_outcome(result: &zbus::Result<()>) -> ReloadOutcome {
    use zbus::fdo::Error as Fdo;
    let fixed = |text: &str, offer_apply| ReloadOutcome {
        text: text.to_owned(),
        offer_apply,
    };
    let e = match result {
        // `Ok` solo dice que el reinicio quedó pedido: la ventana se reconecta al demonio nuevo.
        Ok(()) => return fixed("Reiniciando Dayana…", false),
        Err(e) => Fdo::from(e.clone()),
    };
    match e {
        Fdo::UnknownMethod(_) | Fdo::ServiceUnknown(_) | Fdo::NameHasNoOwner(_) => {
            fixed("Guardado; se aplicará al arrancar Dayana", false)
        }
        Fdo::LimitsExceeded(_) => fixed("Guardado. Dayana está ocupada", true),
        Fdo::AccessDenied(_) => fixed(
            "Guardado. Para aplicarlo, abre la ventana desde la isla",
            false,
        ),
        Fdo::Failed(m) if m == dayana_common::dbus_api::UNVERIFIED_CALLER => fixed(
            "Guardado. Dayana no pudo comprobar la ventana; inténtalo otra vez",
            true,
        ),
        // M4 de la G2 de cierre de F4: el demonio validó los archivos y no valen; reintentar no
        // sirve hasta corregirlos.
        Fdo::InvalidArgs(_) => fixed(
            "Guardado, pero config.toml o secrets.toml no son válidos: revísalos; no se aplicará \
             hasta corregirlos",
            false,
        ),
        Fdo::Failed(_) => fixed(
            "Guardado, pero Dayana no pudo aplicarlo ahora; se aplicará al arrancar.",
            true,
        ),
        _ => fixed("Guardado; no se pudo confirmar si Dayana lo aplicó", false),
    }
}

/// Cuánto espera Ajustes a que vuelva el demonio tras un `ReloadConfig` con `Ok`: un intento de
/// enlace (10 s, `OPEN_TIMEOUT` de la ventana) y un reintento (10 s, `RETRY_EVERY`).
pub const RELOAD_CONFIRM: std::time::Duration = std::time::Duration::from_secs(20);

/// Lo que dice Ajustes al volver el demonio tras un `ReloadConfig` con `Ok` (G3 de F5, SF M1).
pub const RELOAD_APPLIED: &str = "Aplicado";

/// Lo que dice Ajustes si el demonio no vuelve antes de [`RELOAD_CONFIRM`].
pub const RELOAD_UNCONFIRMED: &str = "Dayana no confirmó el reinicio; revisa si se aplicó";

/// La espera de Ajustes tras un `ReloadConfig` con `Ok`: el texto «Reiniciando Dayana…» se
/// sustituye al volver el demonio (`Up`) o al vencer el plazo, lo que llegue antes. Cada espera
/// tiene su ronda: el plazo de una espera vieja no pisa la nueva.
#[derive(Debug, Default)]
pub struct ReloadWait {
    round: u64,
    /// La ronda que se espera y las notas del guardado, que no se pierden con el texto nuevo.
    waiting: Option<(u64, Vec<String>)>,
}

impl ReloadWait {
    /// Empieza a esperar (sustituye a otra espera); da la ronda para el plazo.
    pub fn start(&mut self, notes: Vec<String>) -> u64 {
        self.round += 1;
        self.waiting = Some((self.round, notes));
        self.round
    }

    /// Otra respuesta de `ReloadConfig` (un error): ya no se espera nada.
    pub fn cancel(&mut self) {
        self.waiting = None;
    }

    /// Volvió el demonio: «Aplicado», con las notas, si se esperaba.
    pub fn up(&mut self) -> Option<String> {
        let (_, notes) = self.waiting.take()?;
        Some(with_notes(RELOAD_APPLIED, &notes))
    }

    /// Venció el plazo de la ronda `round`: el aviso, solo si aún se esperaba esa ronda.
    pub fn expired(&mut self, round: u64) -> Option<String> {
        let (_, notes) = self.waiting.take_if(|(r, _)| *r == round)?;
        Some(with_notes(RELOAD_UNCONFIRMED, &notes))
    }
}

/// El error que recibe `ReloadConfig` cuando el hilo de D-Bus no tiene un demonio verificado. Sin
/// el texto de `why`: solo «no está» (se aplicará al arrancar) o «no se sabe».
pub fn reload_refusal(why: &ClientError) -> zbus::Error {
    match why {
        ClientError::NotRunning => {
            zbus::Error::FDO(Box::new(zbus::fdo::Error::ServiceUnknown(String::new())))
        }
        _ => zbus::Error::Failure(String::new()),
    }
}

// Movido a `dayana-common` (W-11a): lo comparte la ventana de Windows.
pub use dayana_common::ui_views::app_label;

/// MB-11 (RF-06.7, RF-08.10, ADR-44): la fila de la cuenta de Google en Apps.
///
/// Una fila de `AccountStatus` (`a(ssxas)`): `(id, estado, desde, concedidos)`.
pub type AccountRow = (String, String, i64, Vec<String>);

/// Días que dura el permiso de Google mientras la app de Google Cloud sigue en «Testing».
pub const GOOGLE_TOKEN_DAYS: i64 = 7;

const DAY_SECS: i64 = 86_400;

/// Los días que faltan para que caduque un permiso dado en `since` (segundos Unix), redondeados
/// hacia arriba; 0 o menos si ya caducó. `None` si no se sabe cuándo se dio (`since <= 0`).
#[must_use]
pub fn google_expiry_days(since: i64, now: i64) -> Option<i64> {
    if since <= 0 {
        return None;
    }
    // Saturando: un `since` absurdo del cable no desborda.
    let left = since
        .saturating_add(GOOGLE_TOKEN_DAYS * DAY_SECS)
        .saturating_sub(now);
    Some(left.saturating_add(DAY_SECS - 1).div_euclid(DAY_SECS))
}

/// Lo que dice la fila cuando no se sabe el estado de la cuenta: nunca «Sin conectar».
pub const ACCOUNT_UNKNOWN: &str = "No se pudo comprobar";

/// Los estados que publica `AccountStatus` (MB-10b); otro es un demonio de otra versión.
const ACCOUNT_STATES: [&str; 6] = [
    "connected",
    "disconnected",
    "expired",
    "partial",
    "missing_tool",
    "unknown",
];

/// La fila de la cuenta de Google: subtítulo, botones y, si algo no cuadra, qué dejar en el registro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountView {
    pub text: String,
    pub actions: AccountActions,
    pub warning: Option<&'static str>,
}

/// La fila de Google a partir de `AccountStatus` (`None`: falló o no se pudo pedir). Sin la fila
/// `"google"`, o con un fallo, se ve como desconocido y sin botones, nunca como «Sin conectar».
#[must_use]
pub fn account_view(rows: Option<&[AccountRow]>, now: i64, testing: bool) -> AccountView {
    let unknown = |warning| AccountView {
        text: ACCOUNT_UNKNOWN.to_owned(),
        actions: AccountActions::default(),
        warning,
    };
    let Some(rows) = rows else {
        return unknown(None);
    };
    let Some((_, state, since, _)) = rows.iter().find(|(id, ..)| id == "google") else {
        return unknown(Some("AccountStatus no trae la fila de Google"));
    };
    AccountView {
        text: account_status_text(state, *since, now, testing),
        actions: account_actions(state),
        warning: (!ACCOUNT_STATES.contains(&state.as_str()))
            .then_some("AccountStatus trae un estado de Google desconocido"),
    }
}

/// El aviso de la cuenta tras un *login* bueno cuyo `ReloadConfig` no se hizo: la cuenta quedó
/// guardada, pero el demonio que corre no la usa hasta reiniciarse.
#[must_use]
pub fn login_unapplied_text(offer_apply: bool) -> &'static str {
    if offer_apply {
        "Cuenta de Google conectada; Dayana la usará al reiniciarse: pulsa Aplicar."
    } else {
        "Cuenta de Google conectada; Dayana la usará cuando vuelva a arrancar."
    }
}

/// El subtítulo de la fila según el estado de `AccountStatus`. `testing` lo decide quien llama: el
/// demonio no sabe si la app de Google sigue en «Testing». Un estado desconocido nunca se repite.
#[must_use]
pub fn account_status_text(state: &str, since: i64, now: i64, testing: bool) -> String {
    let fixed = match state {
        "connected" => {
            return match google_expiry_days(since, now).filter(|_| testing) {
                None => "Conectado".to_owned(),
                Some(days) if days <= 0 => "Caducada".to_owned(),
                Some(1) => "Conectado · caduca en 1 día".to_owned(),
                Some(days) => format!("Conectado · caduca en {days} días"),
            };
        }
        "disconnected" => "Sin conectar",
        "expired" => "Caducada: vuelve a conectar",
        "partial" => "Permisos incompletos: vuelve a conectar",
        "missing_tool" => "Falta la herramienta en el PC",
        _ => ACCOUNT_UNKNOWN,
    };
    fixed.to_owned()
}

/// El aviso tras `DisconnectGoogle`: su `bool` dice si Google confirmó que quitó el permiso.
#[must_use]
pub fn disconnect_outcome_text(erased_remotely: bool) -> &'static str {
    if erased_remotely {
        "Cuenta de Google desconectada"
    } else {
        "Borrado del PC; quítale el acceso a Dayana en tu cuenta de Google"
    }
}

/// Qué botones enseña la fila de la cuenta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AccountActions {
    pub connect: bool,
    pub reconnect: bool,
    pub disconnect: bool,
}

/// Los botones de cada estado. Sin saber el estado (`unknown`, otro), ninguno.
#[must_use]
pub fn account_actions(state: &str) -> AccountActions {
    match state {
        "disconnected" => AccountActions {
            connect: true,
            ..AccountActions::default()
        },
        "connected" | "expired" | "partial" => AccountActions {
            connect: false,
            reconnect: true,
            disconnect: true,
        },
        _ => AccountActions::default(),
    }
}

/// Las apps de «Cuentas de Google» encendidas en `off`, por el nombre que entiende el demonio.
#[must_use]
pub fn google_apps_to_request(off: dayana_common::config::AppsOff) -> Vec<&'static str> {
    apps_in(AppSection::Google)
        .filter(|app| !off.is_off(*app))
        .map(dayana_common::config::App::name)
        .collect()
}

/// Sin ninguna app de Google encendida no hay nada que pedirle a Google.
#[must_use]
pub fn can_connect(apps: &[&str]) -> bool {
    !apps.is_empty()
}

/// Tope del texto de un error de la cuenta, en caracteres.
const ACCOUNT_ERROR_MAX: usize = 300;

/// Un fallo de `StartGoogleLogin`, `FinishGoogleLogin`, `DisconnectGoogle` o `AccountStatus`. Los
/// `Failed`, `LimitsExceeded` e `InvalidArgs` del demonio ya traen un texto para la ventana, sin
/// secretos (MB-10b): se enseña saneado, en una línea y recortado. El resto, con textos fijos.
#[must_use]
pub fn account_error_text(e: &zbus::Error) -> String {
    use zbus::fdo::Error as Fdo;
    let fixed = match Fdo::from(e.clone()) {
        Fdo::AccessDenied(_) => {
            "Esta ventana no se abrió desde la isla: ciérrala y vuelve a abrirla desde la isla"
        }
        Fdo::Failed(m) if m == dayana_common::dbus_api::UNVERIFIED_CALLER => {
            "Dayana no pudo comprobar la ventana; inténtalo otra vez"
        }
        Fdo::NoReply(_) | Fdo::Timeout(_) => "Dayana no contestó a tiempo; inténtalo otra vez",
        Fdo::Failed(m) | Fdo::LimitsExceeded(m) | Fdo::InvalidArgs(m) => {
            let text = dayana_common::cut_chars(
                one_line(&strip_unsafe(m.trim())).chars(),
                ACCOUNT_ERROR_MAX,
            );
            let mut chars = text.chars();
            if let Some(first) = chars.next() {
                return first.to_uppercase().chain(chars).collect();
            }
            "No se pudo hablar con Dayana de la cuenta de Google"
        }
        _ => "No se pudo hablar con Dayana de la cuenta de Google",
    };
    fixed.to_owned()
}

/// La URL que se abre en el navegador: solo la de consentimiento de Google, por HTTPS. Otra cosa
/// (un `file:`, otra web) no se abre aunque venga del demonio.
#[must_use]
pub fn is_consent_url(url: &str) -> bool {
    url.starts_with("https://accounts.google.com/")
        && !url
            .chars()
            .any(|c| c.is_whitespace() || dayana_common::is_unsafe_char(c))
}
