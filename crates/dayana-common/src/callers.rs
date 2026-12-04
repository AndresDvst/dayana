//! Tabla de permisos por método D-Bus (RF-05, ADR-28): quién llama y qué puede hacer. Es común a
//! Linux (servidor D-Bus) y Windows (tubería), para que la política sea una sola (ADR-65).

use crate::db::ApprovedBy;
use std::num::NonZeroU64;

/// Contador en memoria desde 1; en D-Bus, 0 significa «ninguna». Por eso nunca es 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ApprovalId(NonZeroU64);

impl ApprovalId {
    /// `None` si `n` es 0. Puede ser pública: una id sola no aprueba nada, hace falta un `Granted`,
    /// que solo crea `Approvals::answer` (G2 de F2, TD A1; el límite de eso, en `Granted`).
    pub fn new(n: u64) -> Option<Self> {
        NonZeroU64::new(n).map(Self)
    }

    pub fn get(self) -> u64 {
        self.0.get()
    }
}

/// ¿Puede esta clase leer lo que muestra la ventana `id`? Solo `SudoWindow(id)` con su mismo id.
#[must_use]
pub fn may_read_sudo_request(class: CallerClass, id: ApprovalId) -> bool {
    match class {
        CallerClass::SudoWindow(own) => own == id,
        CallerClass::Island | CallerClass::Window | CallerClass::Terminal => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Quién llama, en positivo (ADR-28, F4.7). Sin `Denied`: un emisor no reconocido es `None` y no
/// hay clase que olvidar.
pub enum CallerClass {
    /// gnome-shell, y además el dueño verificado de `org.gnome.Shell`.
    Island,
    /// El `dayana-ui` hermano lanzado por la isla: su padre directo es ese dueño.
    Window,
    /// Cualquier otro `dayana-ui` hermano fuera del árbol del demonio (una terminal, `systemd-run`):
    /// envía texto y cancela, pero no decide nada.
    Terminal,
    SudoWindow(ApprovalId),
}

/// Métodos D-Bus protegidos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    SendText,
    Approve,
    Reject,
    /// La Isla, la ventana y `Terminal` (F2.1, F4.7); la ventana `sudo` no cancela turnos.
    Cancel,
    /// Solo la ventana `sudo` (F2-U11), y de su propio id.
    GetSudoRequest,
    /// Solo la Isla y la ventana (F3-U07a); la ventana `sudo` no silencia la voz. Tiene su propio
    /// `Method` y no reutiliza el de `Cancel`: así su permiso se decide aparte en `allowed`.
    SetMuted,
    /// Solo la Isla (F4-U04, ADR-14): la respuesta a `CloseAppRequested`.
    CloseAppDone,
    /// Solo la ventana (F4-U10, ADR-31): reinicia el demonio con la configuración guardada.
    ReloadConfig,
    /// La Isla y la ventana (F5-U01, ADR-32): quita un aviso de `Alerts`.
    DismissAlert,
    /// Solo la Isla (F5-U08b, RF-06.5): empieza a transcribir la reunión.
    StartMeet,
    /// Solo la Isla (F5-U08b, RF-06.5): para la transcripción.
    StopMeet,
    /// Solo la ventana (MB-10b, RF-06.7): empieza el consentimiento de Google y da la URL.
    StartGoogleLogin,
    /// Solo la ventana (MB-10b, RF-06.7): espera la redirección y guarda la cuenta.
    FinishGoogleLogin,
    /// Solo la ventana (MB-10b, RF-06.7): revoca y borra el permiso de Google.
    DisconnectGoogle,
    /// Solo la ventana (MB-10b, RF-08.10): el estado de las cuentas (Google, GitHub, GitLab).
    AccountStatus,
    /// Solo la ventana (PN4b, CC-13.7): dictar con el micrófono; el texto vuelve a quien llama.
    Dictate,
    /// Solo la ventana (MB-07b, RF-06.7): escuchar una voz de Piper antes de elegirla.
    PreviewVoice,
    /// Solo la ventana (MB-17e, RF-06.1, ADR-59 de PN.5): `Send(s, b, t, s, b)` con `aloud=true`
    /// hace que Dayana diga la respuesta en voz alta. Sustituye a `SendTextAloud` y además retoma
    /// una sesión vieja con `resume`. `Terminal` sigue usando `SendText`.
    Send,
    /// Solo la ventana (MB-08b, RF-06.7): el catálogo de voces de Piper.
    VoiceCatalog,
    /// Solo la ventana (MB-08b, RF-06.7): descargar una voz de Piper.
    DownloadVoice,
    /// Solo la ventana (MB-08b, RF-05): borrar una voz de Piper (definitivo; la confirma la ventana).
    DeleteVoice,
}

/// Tabla de permisos método x clase (arquitectura F2.1, F4.7): `SendText`, `Window` y `Terminal`;
/// `Approve` y `Reject`, todas menos `Terminal` (después `approver` comprueba el id); `Cancel`,
/// `Island`, `Window` y `Terminal`; `GetSudoRequest`, solo `SudoWindow` (F2-U11); `SetMuted`,
/// `Island` y `Window`; `CloseAppDone`, solo `Island` (F4-U04); `ReloadConfig`, solo `Window`;
/// `DismissAlert`, `Island` y `Window` (F5-U01); `StartMeet` y `StopMeet`, solo `Island` (F5-U08b);
/// `StartGoogleLogin`, `FinishGoogleLogin`, `DisconnectGoogle` y `AccountStatus`, solo `Window` (MB-10b);
/// `PreviewVoice`, solo `Window` (MB-07b); `VoiceCatalog`, `DownloadVoice` y `DeleteVoice`, solo `Window` (MB-08b).
#[must_use]
pub fn allowed(method: Method, class: CallerClass) -> bool {
    // Sin `_ =>`: cada `Method` o `CallerClass` nuevo debe decidir su permiso.
    match (method, class) {
        (Method::SendText, CallerClass::Window | CallerClass::Terminal) => true,
        (Method::SendText, CallerClass::Island | CallerClass::SudoWindow(_)) => false,
        (
            Method::Approve | Method::Reject,
            CallerClass::Island | CallerClass::Window | CallerClass::SudoWindow(_),
        ) => true,
        // R-22: un `dayana-ui` cualquiera (o un pty que lo maneje) nunca decide una aprobación.
        (Method::Approve | Method::Reject, CallerClass::Terminal) => false,
        (Method::Cancel, CallerClass::Island | CallerClass::Window | CallerClass::Terminal) => true,
        (Method::Cancel, CallerClass::SudoWindow(_)) => false,
        // Después `may_read_sudo_request` comprueba que el id es el suyo.
        (Method::GetSudoRequest, CallerClass::SudoWindow(_)) => true,
        (
            Method::GetSudoRequest,
            CallerClass::Island | CallerClass::Window | CallerClass::Terminal,
        ) => false,
        (Method::SetMuted, CallerClass::Island | CallerClass::Window) => true,
        (Method::SetMuted, CallerClass::SudoWindow(_) | CallerClass::Terminal) => false,
        // Solo la isla cierra apps (`request_quit`); a nadie más se le cree un «ya la cerré».
        (Method::CloseAppDone, CallerClass::Island) => true,
        (
            Method::CloseAppDone,
            CallerClass::Window | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // Solo Ajustes guarda la configuración: nadie más reinicia el demonio (SEC de U08b).
        (Method::ReloadConfig, CallerClass::Window) => true,
        (
            Method::ReloadConfig,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // Los avisos son de las dos interfaces; Terminal y la ventana `sudo` no los tocan.
        (Method::DismissAlert, CallerClass::Island | CallerClass::Window) => true,
        (Method::DismissAlert, CallerClass::Terminal | CallerClass::SudoWindow(_)) => false,
        // Meet solo desde el botón de la isla (CC-07.3): ni la ventana, ni un `dayana-ui` suelto,
        // ni el modelo (que no tiene herramienta para ello) empiezan a grabar una reunión.
        (Method::StartMeet | Method::StopMeet, CallerClass::Island) => true,
        (
            Method::StartMeet | Method::StopMeet,
            CallerClass::Window | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // MB-10b (RF-06.7, RF-08.10): la cuenta de Google es de Ajustes; ni la isla ni un
        // `dayana-ui` suelto conectan, desconectan ni leen el estado de las cuentas.
        (Method::StartGoogleLogin, CallerClass::Window) => true,
        (
            Method::StartGoogleLogin,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        (Method::FinishGoogleLogin, CallerClass::Window) => true,
        (
            Method::FinishGoogleLogin,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        (Method::DisconnectGoogle, CallerClass::Window) => true,
        (
            Method::DisconnectGoogle,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        (Method::AccountStatus, CallerClass::Window) => true,
        (
            Method::AccountStatus,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // PN4b (RF-05.4, CC-13.7): dictar abre el micrófono; solo la ventana, que lo pidió con su botón.
        (Method::Dictate, CallerClass::Window) => true,
        (
            Method::Dictate,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // MB-07b (RF-06.7): cada muestra lanza un Piper (CC-01) y el texto es fijo; solo Ajustes la
        // pide. Ni la isla, ni un `dayana-ui` suelto, ni el modelo (sin herramienta para ello).
        (Method::PreviewVoice, CallerClass::Window) => true,
        (
            Method::PreviewVoice,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // MB-17e (RF-06.1, RF-05, ADR-59 de PN.5): `Send` (con `aloud`) es solo de la ventana;
        // `Terminal` puede usar `SendText`, pero no `Send` (no hace hablar al PC ni retoma sesiones).
        (Method::Send, CallerClass::Window) => true,
        (
            Method::Send,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // MB-08b (RF-06.7, RF-05): la red y el borrado de voces son de Ajustes; ni la isla, ni un
        // `dayana-ui` suelto, ni el modelo (sin herramienta para ello).
        (
            Method::VoiceCatalog | Method::DownloadVoice | Method::DeleteVoice,
            CallerClass::Window,
        ) => true,
        (
            Method::VoiceCatalog | Method::DownloadVoice | Method::DeleteVoice,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
    }
}

/// Quién contesta la aprobación `id` según la clase del emisor. El `by` sale siempre de aquí,
/// nunca de un argumento del mensaje (SEC M5 de F2-U04). `SudoWindow(w)` solo contesta la suya.
/// Nunca da `Voice`: la voz no llega por D-Bus.
#[must_use]
pub fn approver(class: CallerClass, id: ApprovalId) -> Option<ApprovedBy> {
    match class {
        CallerClass::Island => Some(ApprovedBy::Island),
        CallerClass::Window => Some(ApprovedBy::Window),
        CallerClass::Terminal => None,
        CallerClass::SudoWindow(own) => (own == id).then_some(ApprovedBy::SudoWindow),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u64) -> ApprovalId {
        ApprovalId::new(n).expect("el id de prueba no es 0")
    }

    #[test]
    fn get_sudo_request_solo_lo_llama_la_ventana_sudo() {
        assert!(allowed(
            Method::GetSudoRequest,
            CallerClass::SudoWindow(id(7))
        ));
        assert!(!allowed(Method::GetSudoRequest, CallerClass::Island));
        assert!(!allowed(Method::GetSudoRequest, CallerClass::Window));
        assert!(!allowed(Method::GetSudoRequest, CallerClass::Terminal));
    }

    #[test]
    fn la_ventana_sudo_solo_lee_lo_de_su_propio_id() {
        let w = CallerClass::SudoWindow(id(7));
        assert!(may_read_sudo_request(w, id(7)));
        for other in [1, 8, u64::MAX] {
            assert!(!may_read_sudo_request(w, id(other)), "ajeno {other}");
        }
        for class in [
            CallerClass::Island,
            CallerClass::Window,
            CallerClass::Terminal,
        ] {
            for n in [1, 7, 8] {
                assert!(!may_read_sudo_request(class, id(n)), "{class:?} {n}");
            }
        }
    }

    #[test]
    fn tabla_cancel_solo_isla_y_ventana() {
        // Cancelar no aprueba nada, pero la ventana `sudo` no tiene por qué parar turnos ajenos.
        assert!(allowed(Method::Cancel, CallerClass::Island));
        assert!(allowed(Method::Cancel, CallerClass::Window));
        assert!(allowed(Method::Cancel, CallerClass::Terminal));
        assert!(!allowed(Method::Cancel, CallerClass::SudoWindow(id(7))));
    }

    #[test]
    fn tabla_send_text() {
        assert!(allowed(Method::SendText, CallerClass::Window));
        assert!(allowed(Method::SendText, CallerClass::Terminal));
        assert!(!allowed(Method::SendText, CallerClass::Island));
        assert!(!allowed(Method::SendText, CallerClass::SudoWindow(id(7))));
    }

    /// Las cuatro clases, con una `SudoWindow` cualquiera.
    fn all_classes() -> [CallerClass; 4] {
        [
            CallerClass::Island,
            CallerClass::Window,
            CallerClass::Terminal,
            CallerClass::SudoWindow(id(7)),
        ]
    }

    /// El permiso esperado, escrito aparte y sin `_ =>`: un `Method` o una `CallerClass` nuevos
    /// no compilan aquí hasta decidir su permiso, y `allowed` debe coincidir con la tabla.
    fn expected(method: Method, class: CallerClass) -> bool {
        match (method, class) {
            (Method::SendText | Method::Cancel, CallerClass::Window | CallerClass::Terminal) => {
                true
            }
            (Method::SendText, CallerClass::Island | CallerClass::SudoWindow(_)) => false,
            (
                Method::Approve | Method::Reject,
                CallerClass::Island | CallerClass::Window | CallerClass::SudoWindow(_),
            ) => true,
            (Method::Approve | Method::Reject, CallerClass::Terminal) => false,
            (Method::Cancel, CallerClass::Island) => true,
            (Method::Cancel, CallerClass::SudoWindow(_)) => false,
            (Method::GetSudoRequest, CallerClass::SudoWindow(_)) => true,
            (
                Method::GetSudoRequest,
                CallerClass::Island | CallerClass::Window | CallerClass::Terminal,
            ) => false,
            (Method::SetMuted, CallerClass::Island | CallerClass::Window) => true,
            (Method::SetMuted, CallerClass::SudoWindow(_) | CallerClass::Terminal) => false,
            (Method::CloseAppDone, CallerClass::Island) => true,
            (
                Method::CloseAppDone,
                CallerClass::Window | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            (Method::ReloadConfig, CallerClass::Window) => true,
            (
                Method::ReloadConfig,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            // F5-U01 (ADR-32): descartar un aviso es de las dos interfaces; Terminal y la ventana
            // `sudo` no.
            (Method::DismissAlert, CallerClass::Island | CallerClass::Window) => true,
            (Method::DismissAlert, CallerClass::Terminal | CallerClass::SudoWindow(_)) => false,
            // F5-U08b (RF-06.5, CC-07.3): empezar y parar Meet es solo de la isla.
            (Method::StartMeet | Method::StopMeet, CallerClass::Island) => true,
            (
                Method::StartMeet | Method::StopMeet,
                CallerClass::Window | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            // MB-10b (RF-06.7, RF-08.10): las cuentas son solo de la ventana.
            (Method::StartGoogleLogin, CallerClass::Window) => true,
            (
                Method::StartGoogleLogin,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            (Method::FinishGoogleLogin, CallerClass::Window) => true,
            (
                Method::FinishGoogleLogin,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            (Method::DisconnectGoogle, CallerClass::Window) => true,
            (
                Method::DisconnectGoogle,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            (Method::AccountStatus, CallerClass::Window) => true,
            (
                Method::AccountStatus,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            // PN4b: dictar es solo de la ventana (RF-05.4, CC-13.7).
            (Method::Dictate, CallerClass::Window) => true,
            (
                Method::Dictate,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            // MB-07b: lanza un Piper por llamada; solo Ajustes, que es quien lo muestra.
            (Method::PreviewVoice, CallerClass::Window) => true,
            (
                Method::PreviewVoice,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            // MB-17e (RF-06.1, RF-05, ADR-59 de PN.5): `Send` es solo de la ventana; `Terminal`
            // puede usar `SendText`, pero no `Send` (voz alta y retomar sesiones).
            (Method::Send, CallerClass::Window) => true,
            (
                Method::Send,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            // MB-08b (RF-06.7, RF-05): la red y el borrado de voces son de Ajustes; ni la isla, ni un
            // `dayana-ui` suelto, ni el modelo (sin herramienta para ello).
            (
                Method::VoiceCatalog | Method::DownloadVoice | Method::DeleteVoice,
                CallerClass::Window,
            ) => true,
            (
                Method::VoiceCatalog | Method::DownloadVoice | Method::DeleteVoice,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
        }
    }

    #[test]
    fn tabla_allowed_es_exhaustiva_y_coincide_con_la_arquitectura() {
        for method in [
            Method::SendText,
            Method::Approve,
            Method::Reject,
            Method::Cancel,
            Method::GetSudoRequest,
            Method::SetMuted,
            Method::CloseAppDone,
            Method::ReloadConfig,
            Method::DismissAlert,
            Method::StartMeet,
            Method::StopMeet,
            Method::StartGoogleLogin,
            Method::FinishGoogleLogin,
            Method::DisconnectGoogle,
            Method::AccountStatus,
            Method::Dictate,
            Method::PreviewVoice,
            Method::Send,
            Method::VoiceCatalog,
            Method::DownloadVoice,
            Method::DeleteVoice,
        ] {
            for class in all_classes() {
                assert_eq!(
                    allowed(method, class),
                    expected(method, class),
                    "{method:?} {class:?}"
                );
            }
        }
    }

    #[test]
    fn approver_da_el_by_de_cada_clase_con_cualquier_id() {
        for n in [1, 7, 8, u64::MAX] {
            assert_eq!(
                approver(CallerClass::Island, id(n)),
                Some(ApprovedBy::Island),
                "{n}"
            );
            assert_eq!(
                approver(CallerClass::Window, id(n)),
                Some(ApprovedBy::Window),
                "{n}"
            );
        }
    }

    #[test]
    fn terminal_solo_puede_enviar_texto_y_cancelar() {
        let t = CallerClass::Terminal;
        assert!(allowed(Method::SendText, t));
        assert!(allowed(Method::Cancel, t));
        for denied in [
            Method::Approve,
            Method::Reject,
            Method::SetMuted,
            Method::GetSudoRequest,
            Method::CloseAppDone,
            Method::ReloadConfig,
            Method::DismissAlert,
            Method::StartMeet,
            Method::StopMeet,
            Method::StartGoogleLogin,
            Method::FinishGoogleLogin,
            Method::DisconnectGoogle,
            Method::AccountStatus,
            Method::Dictate,
            Method::PreviewVoice,
            Method::Send,
            Method::VoiceCatalog,
            Method::DownloadVoice,
            Method::DeleteVoice,
        ] {
            assert!(!allowed(denied, t), "{denied:?}");
        }
    }

    #[test]
    fn terminal_no_contesta_aprobaciones_con_ningun_id() {
        for n in [1, 7, 8, u64::MAX] {
            assert_eq!(approver(CallerClass::Terminal, id(n)), None, "{n}");
        }
    }

    #[test]
    fn approver_de_la_ventana_sudo_solo_contesta_su_propio_id() {
        let w = CallerClass::SudoWindow(id(7));
        assert_eq!(approver(w, id(7)), Some(ApprovedBy::SudoWindow));
        for other in [1, 8, u64::MAX] {
            assert_eq!(approver(w, id(other)), None, "ajeno {other}");
        }
    }

    #[test]
    fn approver_nunca_da_voice() {
        // La voz no pasa por D-Bus: ninguna clase puede hacerse pasar por ella.
        for class in all_classes() {
            assert_ne!(approver(class, id(7)), Some(ApprovedBy::Voice), "{class:?}");
        }
    }
}
