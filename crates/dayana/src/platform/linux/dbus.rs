//! Servidor D-Bus del demonio (F1-U09b, RF-08.4, RNF-04, ADR-02). Las funciones puras las
//! cubre `tests/dbus.rs`; el cableado (señales y propiedades), las pruebas de este archivo, con
//! zbus sobre un par de sockets y sin bus.

use std::future::{pending, poll_fn};
use std::io;
use std::ops::RangeInclusive;
use std::os::fd::AsFd;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::export::futures_core::Stream;
use zbus::fdo::{self, ConnectionCredentials, DBusProxy, NameOwnerChangedStream};
use zbus::message::Header;
use zbus::names::{BusName, UniqueName, WellKnownName};
use zbus::object_server::{InterfaceRef, SignalEmitter};

use dayana_common::accent::Accent;
use dayana_common::config::{
    App, AppsOff, LENGTH_SCALE_RANGE, NOISE_SCALE_RANGE, NOISE_W_RANGE, is_voice_name,
};
use dayana_common::dbus_api::{
    ApprovalWire, MeetWire, ROLE_ASSISTANT, ROLE_USER, UNVERIFIED_CALLER, WireMood, WireState,
};
use dayana_common::island::IslandPosition;
use dayana_common::paths::Paths;
pub use dayana_common::proc::pidfd_pid;

use crate::accounts::AccountRow;
use crate::agent::TurnError;
use crate::agent::{SessionId, TurnChannel};
use crate::alerts::{Alert, AlertStore, Level, NextMeeting, provider_alerts};
use crate::daemon::{
    self, EnqueueError, PreviewBusy, Request, StartError, State, TurnSlot, TurnState, VoiceLink,
    VoiceSample, VoiceState,
};
use crate::meet::{self, MeetLink, MeetState, MeetView};
use crate::policy::approval::{ApprovalId, ApprovalView, Approvals};
#[cfg(test)]
use crate::policy::caller::SudoSlot;
use crate::policy::caller::{
    CallerClass, DaemonContext, Method, allowed, approver, classify_pid, is_gnome_shell,
    may_read_sudo_request,
};
use crate::providers::{Router, SlotStatus};
use crate::voice::voice_loop::DictateError;

mod accounts;
mod close;
mod voices;
use accounts::LoginSlot;
pub use close::{CLOSE_NO_ISLAND, CloseSlot};

/// Por qué no se da una clase al emisor. El motivo es un texto fijo para el registro: nunca lleva
/// datos del mensaje.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SenderDenied {
    /// Se comprobó quién llama y no tiene permiso: `AccessDenied`.
    #[error("{0}")]
    Denied(&'static str),
    /// No se pudo comprobar quién llama (credenciales que no llegan, el plazo, sin pidfd, el dueño
    /// de `org.gnome.Shell` sin saber): `Failed`, y se puede reintentar (SF 2 de F4-U09).
    #[error("{0}")]
    Unverified(&'static str),
}

impl SenderDenied {
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            Self::Denied(why) | Self::Unverified(why) => why,
        }
    }
}

/// El error D-Bus de una denegación: `AccessDenied` si se verificó, `Failed` con
/// [`UNVERIFIED_CALLER`] si no se pudo verificar. Sin el motivo: el registro ya lo tiene.
#[must_use]
pub fn denied_to_dbus(denied: SenderDenied) -> fdo::Error {
    match denied {
        SenderDenied::Denied(_) => fdo::Error::AccessDenied("emisor no autorizado".into()),
        SenderDenied::Unverified(_) => fdo::Error::Failed(UNVERIFIED_CALLER.into()),
    }
}

/// Un solo aviso por proceso: el bus no cambia de opinión entre llamadas.
static NO_PIDFD: Once = Once::new();

/// Lo último que se vio del dueño de `org.gnome.Shell` (motivo, PID): sus avisos salen una vez por
/// cambio y el resto va a `debug!` (SF 3 de F4-U09).
static SHELL_SEEN: Mutex<Option<(&'static str, Option<u32>)>> = Mutex::new(None);

/// Objeto `io.github.andresdvst.Dayana1`.
pub struct Service {
    tx: mpsc::Sender<Request>,
    ctx: DaemonContext,
    state: watch::Receiver<TurnState>,
    router: Arc<Router>,
    /// La misma máquina que usa el turno: `Approve`/`Reject` la responden y `Approval` la publica.
    approvals: Arc<Approvals>,
    /// El token del turno en curso, que publica el trabajador y cancela `Cancel()`.
    slot: Arc<TurnSlot>,
    /// Token de cierre del demonio: padre del de cada petición.
    shutdown: CancellationToken,
    /// Lo que comparte con el controlador de voz: estado, silencio, transcripción y aviso de `Cancel()`.
    voice: Arc<VoiceLink>,
    /// Ritmo de los avisos «emisor denegado»: un emisor insistente no llena el registro.
    deny_log: Mutex<DenyLimiter>,
    /// El hueco de `close_app` que comparte con el ejecutor: `CloseAppDone` lo contesta (F4-U04).
    close: Arc<CloseSlot>,
    /// De donde `ReloadConfig` valida `config.toml` y `secrets.toml`.
    paths: Paths,
    /// `ReloadConfig` pide aquí a `serve` que cierre y haga el re-exec (F4-U10).
    reload: mpsc::Sender<ReloadRequest>,
    /// `ReloadConfig` aceptado: desde ahí no empieza trabajo nuevo, que el re-exec cortaría.
    reloading: AtomicBool,
    /// Los avisos de la isla (F5-U01): `Alerts` los publica y `DismissAlert` los quita.
    alerts: Arc<AlertStore>,
    /// Meet (F5-U08b): `StartMeet` / `StopMeet` y la propiedad `Meet`. `None` = sin Meet.
    meet: Option<MeetLink>,
    /// La próxima reunión de hoy (MB-17d): la propiedad `NextMeeting`. `None` = sin enlace.
    next_meeting: Option<watch::Receiver<NextMeeting>>,
    /// La app `meet` está apagada en Ajustes → Apps (ADR-43): la propiedad da `disabled` y
    /// `StartMeet` falla.
    meet_off: bool,
    /// Las apps apagadas en Ajustes → Apps (ADR-43): la fila de Google solo pide reconectar por las
    /// encendidas (MC-02). La pone `with_meet_app`, como `meet_off`.
    apps_off: AppsOff,
    /// La cuenta de Google compartida con Calendar (MB-10b); `None` sin el trío al arrancar.
    google: Option<Arc<crate::google::GoogleAuth>>,
    /// El *login* de Google de la ventana (MB-10b): `Idle` en reposo.
    login: Mutex<LoginSlot>,
    /// Lo concedido en el último `FinishGoogleLogin` bueno desde el arranque (MB-10b): anula un
    /// `expired` viejo y sustituye los permisos del compartido. `DisconnectGoogle` lo borra.
    fresh_login: Mutex<Option<crate::accounts::FreshLogin>>,
    /// `AccountStatus` de uno en uno: un bucle de llamadas no apila procesos `gh` / `glab`.
    forges: tokio::sync::Mutex<()>,
    /// Las voces de Piper (MB-08b) y la voz con la que arrancó el demonio. `None` = sin gestor: los
    /// tres métodos de voces dan `Failed`.
    voices: Option<(Arc<crate::voices::Voices>, String)>,
    /// `[ui] island_position` (RF-06.12): la propiedad `IslandPosition`. La pone `with_island_position`.
    island_position: IslandPosition,
    /// `[ui] accent` (RF-06.9): la propiedad `Accent`. La pone `with_accent`.
    accent: Accent,
    /// `VoiceCatalog` de uno en uno: un bucle de llamadas no apila conexiones TLS.
    catalog_gate: tokio::sync::Mutex<()>,
    /// Solo pruebas: las URL de OAuth `(token, revoke)` en lugar de las de Google.
    #[cfg(test)]
    test_google_urls: Option<(String, String)>,
    /// Solo pruebas: donde se buscan `gh` y `glab` en lugar de `SYSTEM_PATH`.
    #[cfg(test)]
    test_forge_dirs: Option<Vec<std::path::PathBuf>>,
    /// Solo en las pruebas unitarias: la clase del emisor, porque su conexión no tiene un bus
    /// que dé credenciales. No existe en el binario.
    #[cfg(test)]
    test_caller: Option<CallerClass>,
    /// Solo en las pruebas unitarias: cancelarlo simula que desaparece el emisor de `SendText`
    /// (el par de sockets no tiene bus, así que no hay `NameOwnerChanged`). Siempre es `Some`; el
    /// `Option` solo evita que el resto de `sender_gone` sea inalcanzable en las pruebas.
    #[cfg(test)]
    test_gone: Option<CancellationToken>,
}

/// Un atributo no admite constantes: una prueba comprueba que es `dbus_api::INTERFACE`.
#[zbus::interface(name = "io.github.andresdvst.Dayana1")]
impl Service {
    /// Espera a que termine el turno; emite `Message` antes de responder. Para `Terminal` (no
    /// retoma sesiones ni hace hablar al PC).
    async fn send_text(
        &self,
        text: String,
        new_session: bool,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<u64> {
        self.turn(
            Method::SendText,
            false,
            text,
            new_session,
            None,
            None,
            &hdr,
            conn,
            emitter,
        )
        .await
    }

    /// `Send(s text, b new_session, t resume, s path, b aloud) -> t` (ADR-59 de PN.5). El método
    /// único de la ventana: hace lo que `SendText` y, con `aloud`, Dayana dice la respuesta de ESE
    /// turno en voz alta (MB-17e, RF-06.1). `resume` retoma una sesión vieja dentro de ella misma.
    /// Solo la ventana. Nunca aprueba nada: solo habla y retoma (RF-05).
    #[allow(clippy::too_many_arguments)] // 3 los inyecta zbus (hdr, conn, emitter); el resto impone el contrato D-Bus.
    async fn send(
        &self,
        text: String,
        new_session: bool,
        resume: u64,
        path: String,
        aloud: bool,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<u64> {
        // MEDIO 5: primero quién llama. Un emisor no autorizado recibe `AccessDenied` aunque sus
        // argumentos sean inválidos (no le revelamos nada sobre la validez del resto).
        self.check_caller(Method::Send, &hdr, conn).await?;
        // Después, los argumentos. Cada rechazo deja un `warn!` (MEDIO 6).
        // `resume > i64::MAX`: no es un id de sesión válido (los rowid de SQLite son i64).
        if resume > i64::MAX as u64 {
            tracing::warn!(resume, "Send rechazado: el id de sesión no es válido");
            return Err(fdo::Error::InvalidArgs(
                "el id de sesión no es válido".into(),
            ));
        }
        // Retomar y abrir una nueva son excluyentes: `new_session` ignora la conversación actual.
        if new_session && resume != 0 {
            tracing::warn!(
                new_session,
                resume,
                "Send rechazado: retomar y abrir sesión nueva a la vez"
            );
            return Err(fdo::Error::InvalidArgs(
                "no se puede retomar una sesión y abrir una nueva a la vez".into(),
            ));
        }
        // `path` es la ruta absoluta de un adjunto (PN4a, ADR-61). Vacía = sin adjunto; si viene,
        // debe ser absoluta y de 4096 bytes como mucho (el límite del sistema). Es UTF-8 y sin NUL
        // por ser una cadena de D-Bus; el demonio la lee y la clasifica (la ventana no decide).
        let attachment = if path.is_empty() {
            None
        } else {
            if !path.starts_with('/') {
                tracing::warn!("Send rechazado: la ruta del adjunto no es absoluta");
                return Err(fdo::Error::InvalidArgs(
                    "la ruta del adjunto debe ser absoluta".into(),
                ));
            }
            if path.len() > MAX_ATTACHMENT_PATH_BYTES {
                tracing::warn!(
                    bytes = path.len(),
                    "Send rechazado: la ruta del adjunto es muy larga"
                );
                return Err(fdo::Error::InvalidArgs(
                    "la ruta del adjunto es demasiado larga".into(),
                ));
            }
            Some(path)
        };
        let resume_id = (resume != 0).then_some(SessionId(resume as i64));
        self.turn(
            Method::Send,
            aloud,
            text,
            new_session,
            resume_id,
            attachment,
            &hdr,
            conn,
            emitter,
        )
        .await
    }

    /// Responde que sí. `&self`, no `&mut self`: un `&mut` esperaría al candado de escritura de
    /// zbus mientras `SendText` sigue pendiente, y nadie podría aprobar (R-15).
    /// `true` si esta respuesta resolvió la pendiente; `AccessDenied` si el emisor no puede
    /// contestarla.
    async fn approve(
        &self,
        id: u64,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<bool> {
        self.respond(Method::Approve, id, true, &hdr, conn).await
    }

    /// Responde que no; mismas reglas que `Approve`.
    async fn reject(
        &self,
        id: u64,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<bool> {
        self.respond(Method::Reject, id, false, &hdr, conn).await
    }

    /// Cancela el turno en curso («Dayana, para»). `&self` por la misma razón que `Approve` (R-15).
    /// `true` si había un turno publicado al que cancelar o la voz hablaba (M5 de la G2 de cierre
    /// de F4). `false` no es un error ni quiere decir «ya está parado»: también sale con la
    /// respuesta ya lista o entre dos peticiones de la cola.
    /// Solo la Isla y la ventana pueden llamarlo; cancelar nunca aprueba nada (la aprobación
    /// pendiente pasa a `Cancelled`).
    async fn cancel(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<bool> {
        self.check_caller(Method::Cancel, &hdr, conn).await?;
        // Antes del aviso: si la voz hablaba, el aviso la corta y eso también es «detener».
        let speaking = self.voice.current_state() == VoiceState::Speaking;
        // La voz se entera aunque no esté esperando: el `watch` guarda el aviso (U07b lo consume).
        self.voice.cancel();
        // Solo el turno en curso: ni el token de cierre ni la cola (F2.9).
        let cancelled = self.slot.cancel();
        if cancelled {
            tracing::info!("turno cancelado por Cancel()");
        } else if speaking {
            tracing::info!("Cancel cortó la voz");
        } else {
            tracing::info!("Cancel sin turno en curso");
        }
        Ok(cancelled || speaking)
    }

    /// Silencia o reactiva la escucha (RF-08.2). Solo la Isla y la ventana; no se guarda entre
    /// reinicios.
    async fn set_muted(
        &self,
        muted: bool,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<()> {
        self.check_caller(Method::SetMuted, &hdr, conn).await?;
        self.voice.set_muted(muted);
        // Sin datos del emisor (RF-08.3): solo qué cambió.
        if muted {
            tracing::info!("voz silenciada por SetMuted");
        } else {
            tracing::info!("voz reactivada por SetMuted");
        }
        Ok(())
    }

    /// Escuchar una voz de Piper antes de elegirla (MB-07b, RF-06.7, ADR-45). Solo la ventana de
    /// ajustes. Valida la voz (nombre válido, `.onnx` y `.onnx.json` en `models/`) y los tres
    /// parámetros (finitos y dentro de sus `*_RANGE`) antes de nada: `InvalidArgs` sin citar el
    /// valor. Con una conversación o Meet en marcha, o con otra muestra sonando, `LimitsExceeded`.
    /// No escribe la configuración ni llega al modelo; el texto es fijo.
    async fn preview_voice(
        &self,
        voice: String,
        length_scale: f64,
        noise_scale: f64,
        noise_w: f64,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<()> {
        self.check_caller(Method::PreviewVoice, &hdr, conn).await?;
        let sample = preview_sample(&self.paths, voice, length_scale, noise_scale, noise_w)
            .ok_or_else(|| {
                fdo::Error::InvalidArgs("la voz no está instalada o un valor no es válido".into())
            })?;
        if self.voice.current_state() == VoiceState::Off {
            return Err(fdo::Error::Failed("la voz no está disponible".into()));
        }
        let (turn, voice) = (*self.state.borrow(), self.voice.current_state());
        let meet_on = self.meet.as_ref().is_some_and(MeetLink::is_on);
        if !daemon::may_reload(daemon::combined(turn, voice)) || meet_on {
            return Err(fdo::Error::LimitsExceeded("Dayana está ocupada".into()));
        }
        // Sin audio el bucle descarta la muestra (`Phase::Deaf`): un `Ok` no sonaría nunca.
        if voice == VoiceState::Deaf {
            return Err(fdo::Error::LimitsExceeded(
                "el micrófono no da audio: la muestra no sonaría".into(),
            ));
        }
        self.voice
            .request_preview(sample)
            .map_err(|PreviewBusy| fdo::Error::LimitsExceeded("ya suena una muestra".into()))
    }

    /// Solo la ventana (PN4b, RF-02.1, CC-13.7): escucha una frase con el Whisper de Ajustes (con el
    /// local de respaldo) y devuelve el texto, saneado y en 2 000 caracteres como mucho. Nunca se
    /// encola como orden ni contesta una aprobación. Cada motivo sin texto tiene su error (véase
    /// `dictate_error`). Si quien llama se va, el dictado se corta.
    async fn dictate(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<String> {
        self.check_caller(Method::Dictate, &hdr, conn).await?;
        let answer = self.voice.request_dictation().map_err(dictate_error)?;
        let result = tokio::select! {
            // Si la respuesta ya está, no hay nada que cortar.
            biased;
            result = answer => result,
            () = self.sender_gone(&hdr, conn) => {
                self.voice.cancel_dictation();
                tracing::info!("el emisor se desconectó: dictado cortado");
                return Err(dictate_error(DictateError::Cancelled));
            }
        };
        match result {
            Ok(Ok(text)) => Ok(text),
            Ok(Err(e)) => Err(dictate_error(e)),
            // El controlador soltó la petición sin contestar: la voz se paró.
            Err(_) => Err(dictate_error(DictateError::Unavailable)),
        }
    }

    /// Para la ventana `sudo` (F2-U11): `(comando exacto, explicación, paquetes)` de su `id`. Solo
    /// la ventana de ese mismo `id`, y con la ranura suya; si no, `AccessDenied`, sin decir si el id
    /// existe.
    async fn get_sudo_request(
        &self,
        id: u64,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<(String, String, Vec<String>)> {
        let class = self
            .check_caller(Method::GetSudoRequest, &hdr, conn)
            .await?;
        let Some(id) = ApprovalId::new(id) else {
            return Err(fdo::Error::InvalidArgs(
                "el id 0 no es una aprobación".into(),
            ));
        };
        let request = may_read_sudo_request(class, id)
            .then(|| self.ctx.sudo.request(id))
            .flatten();
        let Some(request) = request else {
            tracing::warn!(
                id = id.get(),
                "una ventana sudo pidió una petición ajena o vacía"
            );
            return Err(fdo::Error::AccessDenied("emisor no autorizado".into()));
        };
        // Sin ambigüedad: la validación rechaza argumentos con espacios, comillas o controles.
        Ok((
            request.argv().join(" "),
            request.why().to_owned(),
            request.packages().to_vec(),
        ))
    }

    /// La pendiente, o `ApprovalWire::default()` si no hay.
    #[zbus(property)]
    fn approval(&self) -> ApprovalWire {
        self.approvals
            .watch()
            .borrow()
            .as_ref()
            .map_or_else(ApprovalWire::default, ApprovalWire::from)
    }

    #[zbus(property)]
    fn state(&self) -> String {
        let (turn, voice) = (*self.state.borrow(), self.voice.current_state());
        state_str(daemon::combined(turn, voice)).to_owned()
    }

    /// Lo último que la voz entendió, saneado y de 500 caracteres como mucho.
    #[zbus(property)]
    fn transcript(&self) -> String {
        self.voice.transcript().borrow().clone()
    }

    /// `top`, `right`, `bottom` o `left` (RF-06.12).
    // shortcut: sin PropertiesChanged porque ReloadConfig hace exec; si algún día se recarga sin exec, emitir la señal.
    #[zbus(property)]
    fn island_position(&self) -> String {
        self.island_position.as_str().to_owned()
    }

    /// `system` o `#RRGGBB` (RF-06.9).
    // shortcut: sin PropertiesChanged porque ReloadConfig hace exec; si algún día se recarga sin exec, emitir la señal.
    #[zbus(property)]
    fn accent(&self) -> String {
        self.accent.as_config_str()
    }

    #[zbus(property)]
    fn providers(&self) -> Vec<(String, String, String)> {
        providers_view(&self.router.status())
    }

    /// Los avisos `(id, nivel, texto)`, del más viejo al más nuevo (F5-U01, ADR-32).
    #[zbus(property)]
    fn alerts(&self) -> Vec<(u64, String, String)> {
        // El nivel pasa a texto solo aquí, en la frontera D-Bus.
        self.alerts
            .snapshot()
            .into_iter()
            .map(|a| (a.id, a.level.as_str().to_owned(), a.text))
            .collect()
    }

    /// Quita un aviso (F5-U01). La Isla y la ventana. `true` si existía; un id desconocido da `false`.
    async fn dismiss_alert(
        &self,
        id: u64,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<bool> {
        self.check_caller(Method::DismissAlert, &hdr, conn).await?;
        Ok(self.alerts.dismiss(id))
    }

    /// La isla cerró (o no pudo cerrar) la app de `req` (F4-U04, ADR-14). Solo la isla. `true` si
    /// contestó la petición en curso; un `req` ajeno o ya usado da `false`.
    /// `outcome`: 0 pedido cerrar, 1 no encontrada, 2 ambigua, 3 no aceptó cerrarse, 4 fallo de la
    /// isla; `names`, la app o las candidatas.
    async fn close_app_done(
        &self,
        req: u64,
        outcome: u32,
        names: Vec<String>,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<bool> {
        self.check_caller(Method::CloseAppDone, &hdr, conn).await?;
        Ok(self.close.answer(req, outcome, &names))
    }

    /// Voces `es` del catálogo de Piper: `(clave, etiqueta, bytes)` (MB-08b). Solo la ventana.
    async fn voice_catalog(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<Vec<(String, String, u64)>> {
        self.check_caller(Method::VoiceCatalog, &hdr, conn).await?;
        self.voice_catalog_body(&hdr, conn).await
    }

    /// Descarga una voz de Piper (MB-08b). Solo la ventana; se cancela si la ventana se va.
    async fn download_voice(
        &self,
        key: String,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<()> {
        self.check_caller(Method::DownloadVoice, &hdr, conn).await?;
        self.download_voice_body(&key, &hdr, conn).await
    }

    /// Borra una voz de Piper (MB-08b, RF-05). Solo la ventana, que antes pide confirmación.
    async fn delete_voice(
        &self,
        key: String,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<()> {
        self.check_caller(Method::DeleteVoice, &hdr, conn).await?;
        self.delete_voice_body(&key)
    }

    /// Aplica la configuración guardada en Ajustes reiniciando el demonio (F4-U10, ADR-31). Solo la
    /// ventana. Valida los archivos y el estado antes de pedir nada: si falla, todo sigue igual.
    /// `Ok` solo dice que el reinicio quedó pedido; la ventana se reconecta al nuevo demonio.
    async fn reload_config(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<()> {
        self.check_caller(Method::ReloadConfig, &hdr, conn).await?;
        let already = || fdo::Error::Failed("ya hay un reinicio en marcha".into());
        // Antes de validar: la segunda da siempre este error, sea cual sea el estado.
        if self.reloading.load(Ordering::SeqCst) {
            return Err(already());
        }
        validate_reload_files(&self.paths)?;
        if self.busy_for_reload() {
            return Err(fdo::Error::LimitsExceeded("Dayana está ocupada".into()));
        }
        // `swap` y no solo el `load` de arriba: dos llamadas a la vez no pasan las dos.
        if self.reloading.swap(true, Ordering::SeqCst) {
            return Err(already());
        }
        // `try_send`: nunca bloquea. Con la bandera, `Full` no debería darse.
        self.reload.try_send(ReloadRequest).map_err(|e| match e {
            TrySendError::Full(_) => already(),
            TrySendError::Closed(_) => fdo::Error::Failed("Dayana se está cerrando".into()),
        })?;
        tracing::info!("ReloadConfig: Dayana se reinicia");
        Ok(())
    }

    /// Empieza el consentimiento de Google (MB-10b, RF-06.7, ADR-44). Solo la ventana. `client_json`
    /// es la ruta del JSON del cliente OAuth (`""` = el cliente guardado); `apps` son los nombres de
    /// las apps a conectar. Devuelve la URL de consentimiento, sin secretos.
    async fn start_google_login(
        &self,
        client_json: String,
        apps: Vec<String>,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<String> {
        self.check_caller(Method::StartGoogleLogin, &hdr, conn)
            .await?;
        self.start_login(&client_json, &apps)
    }

    /// Espera la redirección del navegador y guarda la cuenta (MB-10b). Solo la ventana. Si la
    /// ventana se va, se cancela y se libera la ranura.
    async fn finish_google_login(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<()> {
        self.check_caller(Method::FinishGoogleLogin, &hdr, conn)
            .await?;
        self.finish_login(&hdr, conn).await
    }

    /// Revoca el permiso en Google y borra `gcal_refresh` y `gcal_since` (MB-10b). Solo la ventana.
    /// `true` si Google confirmó, o si no había ningún *token* que revocar; `false` si no confirmó
    /// (red caída): lo local se borra igualmente. Si el borrado falla, `Failed`; con un *login* en
    /// marcha o un reinicio pedido, `LimitsExceeded`.
    async fn disconnect_google(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<bool> {
        self.check_caller(Method::DisconnectGoogle, &hdr, conn)
            .await?;
        self.disconnect().await
    }

    /// El estado de las cuentas, `a(ssxas)` (MB-10b, RF-08.10): Google, GitHub y GitLab. Solo la ventana.
    async fn account_status(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<Vec<AccountRow>> {
        self.check_caller(Method::AccountStatus, &hdr, conn).await?;
        self.account_rows().await
    }

    /// Empieza a transcribir la reunión de Edge (F5-U08b, RF-07.13). Solo la isla. Contesta en
    /// `meet::ANSWER_WITHIN` como mucho; `Failed` con un texto para el usuario si no puede.
    async fn start_meet(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<()> {
        self.check_caller(Method::StartMeet, &hdr, conn).await?;
        if self.meet_off {
            return Err(fdo::Error::Failed(meet::DISABLED.into()));
        }
        if self.reloading.load(Ordering::SeqCst) {
            return Err(fdo::Error::LimitsExceeded(
                "Dayana se está reiniciando".into(),
            ));
        }
        let Some(link) = &self.meet else {
            return Err(fdo::Error::Failed(meet::UNAVAILABLE.into()));
        };
        link.start()
            .await
            .map_err(|text| fdo::Error::Failed(text.into()))
    }

    /// Para la transcripción (F5-U08b). Solo la isla. `true` si había una reunión; `false` en `off`,
    /// sin error. Responde al pasar a `finishing`: la cola se vacía después. Si la rama no contesta
    /// en el plazo, `Failed`: la parada sigue pedida.
    async fn stop_meet(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<bool> {
        self.check_caller(Method::StopMeet, &hdr, conn).await?;
        match &self.meet {
            Some(link) => link
                .stop()
                .await
                .map_err(|text| fdo::Error::Failed(text.into())),
            None => Ok(false),
        }
    }

    /// `(estado, inicio, pendientes)`: `off` / `recording` / `finishing` (`disabled` con la app
    /// apagada, ADR-43), el inicio en segundos
    /// Unix (0 con `off`) y los trozos aún sin transcribir (F5-U08b).
    #[zbus(property)]
    fn meet(&self) -> (String, i64, u32) {
        if self.meet_off {
            return (MeetWire::Disabled.as_str().into(), 0, 0);
        }
        let view = self
            .meet
            .as_ref()
            .map_or_else(MeetView::default, |link| *link.view().borrow());
        meet_wire(view)
    }

    /// `(estado, título, inicio)` de la próxima reunión de hoy (MB-17d, D-61): `event` / `none` /
    /// `off` / `disconnected` / `unknown`; sin enlace, `unknown`, para no pintar nada falso.
    #[zbus(property)]
    fn next_meeting(&self) -> (String, String, i64) {
        match &self.next_meeting {
            Some(rx) => rx.borrow().to_wire(),
            None => NextMeeting::Unknown.to_wire(),
        }
    }

    #[zbus(signal)]
    async fn message(
        emitter: &SignalEmitter<'_>,
        session: u64,
        role: &str,
        text: &str,
    ) -> zbus::Result<()>;

    /// Pide a la isla que cierre la app de `query` (F4-U04). Va a todos: la isla solo hace caso al
    /// dueño del nombre del demonio.
    #[zbus(signal)]
    async fn close_app_requested(
        emitter: &SignalEmitter<'_>,
        req: u64,
        query: &str,
    ) -> zbus::Result<()>;

    /// Una emoción de la isla (MB-16, ADR-46): `WireMood::as_str`. Va a todos; sin propiedad, es un
    /// instante.
    #[zbus(signal)]
    async fn mood(emitter: &SignalEmitter<'_>, name: &str) -> zbus::Result<()>;
}

/// Lo que necesita [`Service::new`]: lo que comparte con el turno, la voz y el ejecutor.
pub struct ServiceInit {
    pub tx: mpsc::Sender<Request>,
    pub ctx: DaemonContext,
    pub state: watch::Receiver<TurnState>,
    pub router: Arc<Router>,
    /// La misma máquina que usa el turno: `Approve`/`Reject` la responden y `Approval` la publica.
    pub approvals: Arc<Approvals>,
    /// El token del turno en curso, que publica el trabajador y cancela `Cancel()`.
    pub slot: Arc<TurnSlot>,
    /// Token de cierre del demonio: padre del de cada petición.
    pub shutdown: CancellationToken,
    pub voice: Arc<VoiceLink>,
    /// El mismo hueco que usa el ejecutor para `close_app`.
    pub close: Arc<CloseSlot>,
    /// De donde `ReloadConfig` valida la configuración.
    pub paths: Paths,
    /// Hacia `serve`: el bucle principal cierra y hace el re-exec.
    pub reload: mpsc::Sender<ReloadRequest>,
    /// Los avisos de la isla (F5-U01).
    pub alerts: Arc<AlertStore>,
}

/// Lo que `ReloadConfig` pide a `serve`: reiniciar. El silencio lo lee `serve` al final, tras el
/// vaciado, para no perder un `SetMuted` de entretanto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReloadRequest;

/// Lo guardado, con la lectura estricta (`daemon::load_files`), sin quedarse con nada:
/// el demonio nuevo lo vuelve a cargar. Si no vale, `InvalidArgs` (no `Failed`: la ventana lo
/// distingue y no ofrece reintentar) con el `Display` del error, que nunca lleva valores (solo ruta
/// y línea).
pub fn validate_reload_files(paths: &Paths) -> fdo::Result<()> {
    // `drop` al momento: las claves no se quedan en la memoria de este demonio.
    drop(daemon::load_files(paths).map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?);
    Ok(())
}

/// La muestra de `PreviewVoice`, si todo vale: un nombre de voz (regla de `file_name`) con su
/// `.onnx` y su `.onnx.json` en `models_dir`, y los tres valores finitos y en sus `*_RANGE`.
/// Se mira en `models_dir` porque Piper lanza la muestra en la carpeta de `PiperConfig::voice`,
/// que `PiperConfig::system` pone siempre en `models_dir` (lo fija una prueba de `tts/config.rs`).
fn preview_sample(
    paths: &Paths,
    voice: String,
    length_scale: f64,
    noise_scale: f64,
    noise_w: f64,
) -> Option<VoiceSample> {
    // `contains` es falso con NaN; un `f64` enorme pasa a infinito en `f32` y tampoco cabe.
    let value = |v: f64, range: &RangeInclusive<f32>| {
        // Los rangos son de `f32`, como `PiperConfig`.
        let v = v as f32;
        (v.is_finite() && range.contains(&v)).then_some(v)
    };
    let installed = is_voice_name(&voice)
        && ["onnx", "onnx.json"]
            .iter()
            .all(|ext| paths.models_dir.join(format!("{voice}.{ext}")).is_file());
    if !installed {
        return None;
    }
    Some(VoiceSample {
        length_scale: value(length_scale, &LENGTH_SCALE_RANGE)?,
        noise_scale: value(noise_scale, &NOISE_SCALE_RANGE)?,
        noise_w: value(noise_w, &NOISE_W_RANGE)?,
        voice,
    })
}

/// El error D-Bus de un dictado sin texto (PN4b): un nombre distinto por motivo, para que la ventana
/// no tenga que mirar el texto (TD M2). El contrato está en `DayanaProxy::dictate`. Nunca lleva lo
/// dictado.
fn dictate_error(e: DictateError) -> fdo::Error {
    match e {
        DictateError::Busy => fdo::Error::LimitsExceeded("Dayana está ocupada".into()),
        DictateError::NothingHeard => fdo::Error::TimedOut("no se oyó nada".into()),
        DictateError::Cancelled => fdo::Error::Disconnected("el dictado se cortó".into()),
        DictateError::Unavailable => fdo::Error::NotSupported("la voz no está disponible".into()),
        DictateError::Failed => fdo::Error::Failed("no se pudo transcribir".into()),
    }
}

impl Service {
    /// El cuerpo de `SendText` y `Send`: con `aloud`, un turno bueno con respuesta no vacía la
    /// publica en `VoiceLink` para que la voz la diga (MB-17e). Con `resume`, el trabajador retoma
    /// esa sesión dentro de la vieja (ADR-59 de PN.5); la validación de `resume` (rango, exclusión
    /// con `new_session`, `path`) la hace `send` antes de llegar aquí.
    #[allow(clippy::too_many_arguments)] // los argumentos de zbus, tal cual
    async fn turn(
        &self,
        method: Method,
        aloud: bool,
        text: String,
        new_session: bool,
        resume: Option<SessionId>,
        attachment: Option<String>,
        hdr: &Header<'_>,
        conn: &zbus::Connection,
        emitter: SignalEmitter<'_>,
    ) -> fdo::Result<u64> {
        self.check_caller(method, hdr, conn).await?;
        if self.reloading.load(Ordering::SeqCst) {
            return Err(fdo::Error::LimitsExceeded(
                "Dayana se está reiniciando".into(),
            ));
        }
        // El nombre del adjunto, saneado, solo para la señal de la ventana (`(adjunto: <nombre>)`).
        let attachment_shown = attachment.as_deref().map(|p| {
            let name = std::path::Path::new(p)
                .file_name()
                .map_or_else(|| p.into(), |n| n.to_string_lossy());
            dayana_common::sanitize_line(&name, 80)
        });
        let (reply, request_cancel) = daemon::enqueue_attached(
            &self.tx,
            &self.shutdown,
            &text,
            new_session,
            TurnChannel::Text,
            resume,
            attachment,
        )
        .map_err(|e| {
            match e {
                EnqueueError::Empty => {}
                // Solo el tamaño: el texto nunca va al registro.
                EnqueueError::TooLong => {
                    tracing::warn!(
                        bytes = text.len(),
                        "mensaje demasiado largo: petición rechazada"
                    );
                }
                EnqueueError::Busy => tracing::warn!("cola llena: petición rechazada"),
                // Durante el cierre es lo previsto; sin cierre, el trabajador murió.
                EnqueueError::Closed if self.shutdown.is_cancelled() => {
                    tracing::info!("Dayana se está cerrando: petición rechazada")
                }
                EnqueueError::Closed => {
                    tracing::error!("la cola está cerrada: petición rechazada")
                }
            }
            enqueue_error_to_dbus(e)
        })?;
        let outcome = tokio::select! {
            // Si la respuesta ya está, no hay nada que cancelar.
            biased;
            outcome = reply => outcome,
            () = self.sender_gone(hdr, conn) => {
                // Nadie espera ya la respuesta: el turno acaba con su marcador.
                request_cancel.cancel();
                tracing::info!(metodo = ?method, "el emisor se desconectó: turno cancelado");
                return Err(fdo::Error::Failed("el emisor se desconectó".into()));
            }
        };
        let (session, answer) = match outcome {
            Ok(Ok(done)) => done,
            Ok(Err(e)) => return Err(turn_error_to_dbus(&e)),
            // Al cerrar, el trabajador descarta la cola sin responder: no es un fallo.
            Err(_) if self.shutdown.is_cancelled() => {
                return Err(enqueue_error_to_dbus(EnqueueError::Closed));
            }
            Err(_) => {
                tracing::error!("el trabajador soltó la petición sin responder");
                return Err(fdo::Error::Failed("Dayana se detuvo".into()));
            }
        };
        // Los rowid de SQLite son positivos; uno negativo sería un fallo de programación.
        let Ok(id) = u64::try_from(session.get()) else {
            tracing::error!("id de sesión negativo: no se puede enviar por D-Bus");
            return Err(turn_error_to_dbus(&TurnError::Internal));
        };
        // Solo al emisor de `SendText`: otra conexión no ve la conversación (F2.6).
        let emitter = match reply_destination(hdr) {
            Some(destination) => emitter.set_destination(destination),
            None => emitter,
        };
        // D-Bus conserva el orden de un mismo emisor: las señales llegan antes que la respuesta.
        // Con un adjunto y sin texto, la señal del usuario lleva «(adjunto: <nombre>)» para que la
        // ventana enseñe algo (PN4a, ADR-61).
        let user_body = match &attachment_shown {
            Some(name) if text.trim().is_empty() => format!("(adjunto: {name})"),
            _ => text.clone(),
        };
        for (role, body) in [
            (ROLE_USER, user_body.as_str()),
            (ROLE_ASSISTANT, answer.as_str()),
        ] {
            if let Err(e) = Self::message(&emitter, id, role, body).await {
                // El turno ya está guardado: devolver un error haría que el cliente lo repitiera.
                tracing::warn!(sesion = id, rol = role, error = %e, "no se pudo emitir Message");
            }
        }
        // Solo un turno bueno con algo que decir; el texto nunca va al registro.
        if aloud && !answer.trim().is_empty() {
            self.voice.say_reply(answer);
        }
        Ok(id)
    }

    pub fn new(init: ServiceInit) -> Self {
        let ServiceInit {
            tx,
            ctx,
            state,
            router,
            approvals,
            slot,
            shutdown,
            voice,
            close,
            paths,
            reload,
            alerts,
        } = init;
        Self {
            tx,
            ctx,
            state,
            router,
            approvals,
            slot,
            shutdown,
            voice,
            deny_log: Mutex::new(DenyLimiter::default()),
            close,
            paths,
            reload,
            reloading: AtomicBool::new(false),
            alerts,
            meet: None,
            next_meeting: None,
            meet_off: false,
            apps_off: AppsOff::default(),
            google: None,
            login: Mutex::new(LoginSlot::Idle),
            fresh_login: Mutex::new(None),
            forges: tokio::sync::Mutex::new(()),
            voices: None,
            island_position: IslandPosition::Top,
            accent: Accent::default(),
            catalog_gate: tokio::sync::Mutex::new(()),
            #[cfg(test)]
            test_google_urls: None,
            #[cfg(test)]
            test_forge_dirs: None,
            #[cfg(test)]
            test_caller: None,
            #[cfg(test)]
            test_gone: Some(CancellationToken::new()),
        }
    }

    /// Con Meet (F5-U08b): `StartMeet` y `StopMeet` van a la rama de `link`.
    #[must_use]
    pub fn with_meet(mut self, link: MeetLink) -> Self {
        self.meet = Some(link);
        self
    }

    /// Con la próxima reunión de hoy (MB-17d): la propiedad `NextMeeting` lee `rx`.
    #[must_use]
    pub fn with_next_meeting(mut self, rx: watch::Receiver<NextMeeting>) -> Self {
        self.next_meeting = Some(rx);
        self
    }

    /// Meet como lo monta `serve` (ADR-43): el `MeetLink` siempre (si se soltara, la rama de Meet
    /// acabaría y el demonio con ella) y, con `meet` apagada en Ajustes → Apps, `disabled`. También
    /// fija `apps_off`, que usa la fila de Google de `AccountStatus` (MC-02).
    #[must_use]
    pub fn with_meet_app(mut self, link: MeetLink, apps_off: AppsOff) -> Self {
        self.apps_off = apps_off;
        self.with_meet(link)
            .with_meet_off(apps_off.is_off(App::Meet))
    }

    /// Con `meet` apagada: la propiedad `Meet` da `disabled` y `StartMeet` falla.
    #[must_use]
    fn with_meet_off(mut self, off: bool) -> Self {
        self.meet_off = off;
        self
    }

    /// Con las voces de Piper (MB-08b): `running` es la voz con la que arrancó el demonio y no se
    /// puede borrar.
    #[must_use]
    pub fn with_voices(mut self, voices: Arc<crate::voices::Voices>, running: String) -> Self {
        self.voices = Some((voices, running));
        self
    }

    /// Con la posición de la isla de `[ui] island_position` (RF-06.12).
    #[must_use]
    pub fn with_island_position(mut self, position: IslandPosition) -> Self {
        self.island_position = position;
        self
    }

    /// Con el acento de `[ui] accent` (RF-06.9).
    #[must_use]
    pub fn with_accent(mut self, accent: Accent) -> Self {
        self.accent = accent;
        self
    }

    /// Con la cuenta de Google del demonio (MB-10b): la compartida con Calendar, si el trío está
    /// completo. Sin ella, `DisconnectGoogle` y `AccountStatus` solo miran `secrets.toml`.
    #[must_use]
    pub fn with_google(mut self, auth: Option<Arc<crate::google::GoogleAuth>>) -> Self {
        self.google = auth;
        self
    }

    /// Solo pruebas: las URL de OAuth (canje del código y revocación) en lugar de las de Google.
    #[cfg(test)]
    #[must_use]
    pub fn with_google_urls(mut self, token_url: String, revoke_url: String) -> Self {
        self.test_google_urls = Some((token_url, revoke_url));
        self
    }

    /// Solo pruebas: las carpetas donde se buscan `gh` y `glab` (en el binario, `SYSTEM_PATH`), para
    /// no lanzar procesos reales.
    #[cfg(test)]
    #[must_use]
    pub fn with_forge_dirs(mut self, dirs: Vec<std::path::PathBuf>) -> Self {
        self.test_forge_dirs = Some(dirs);
        self
    }

    /// Lo que impide `ReloadConfig`, porque el re-exec lo cortaría: un turno o la voz en marcha,
    /// Meet (D-28) o un *login* de Google (MB-10b). MB-08b le añade la descarga de voces.
    fn busy_for_reload(&self) -> bool {
        let (turn, voice) = (*self.state.borrow(), self.voice.current_state());
        let meet_on = self.meet.as_ref().is_some_and(MeetLink::is_on);
        !daemon::may_reload(daemon::combined(turn, voice))
            || meet_on
            || self.login_busy()
            || self.voices_busy()
    }

    /// El resumen de los avisos de denegación suprimidos que aún no se registró; `main` lo vuelca
    /// al cerrar, porque no esperaría a la ventana siguiente.
    pub fn take_deny_summary(&self) -> Option<String> {
        self.deny_lock()
            .take_summary()
            .map(|suppressed| format!("al cerrar: {suppressed}"))
    }

    fn deny_lock(&self) -> MutexGuard<'_, DenyLimiter> {
        daemon::lock_recovering(&self.deny_log, "de los avisos de denegación")
    }

    /// Termina cuando desaparece el emisor del mensaje `hdr` (`NameOwnerChanged` de su nombre
    /// único, vía `wait_sender_gone`). Sin emisor, no termina nunca.
    pub async fn sender_gone(&self, hdr: &Header<'_>, conn: &zbus::Connection) {
        // En las pruebas no hay bus: suscribirse mandaría `AddMatch` al otro extremo del par.
        #[cfg(test)]
        if let Some(gone) = &self.test_gone {
            gone.cancelled().await;
            return;
        }
        // shortcut: el adaptador real OwnerChanges/owner_changes solo se prueba a mano (G3 con dbus-run-session); añadir prueba de integración con dbus-daemon si se automatiza
        let Some(sender) = hdr.sender() else {
            return pending().await;
        };
        match owner_changes(conn, sender).await {
            Ok(Some(events)) => wait_sender_gone(events, sender.as_str()).await,
            Ok(None) => {}
            // Falla abierto solo para la cancelación: el turno sigue hasta acabar o hasta
            // `Cancel()`, y ningún permiso depende de esta vigilancia.
            Err(e) => {
                tracing::warn!(error = %e, "no se pudo vigilar al emisor de SendText: el turno no se cancelará si el cliente se va");
                pending().await
            }
        }
    }

    /// Cuerpo de `Approve` y `Reject`: `check_caller`, el id (0 no existe: `InvalidArgs`),
    /// `approver(clase, id)` (sin `by` → `AccessDenied`) y `Approvals::answer`. El `by` sale de
    /// la clase del emisor, nunca de un argumento (SEC M5 de F2-U04).
    async fn respond(
        &self,
        method: Method,
        id: u64,
        approve: bool,
        hdr: &Header<'_>,
        conn: &zbus::Connection,
    ) -> fdo::Result<bool> {
        let class = self.check_caller(method, hdr, conn).await?;
        let Some(id) = ApprovalId::new(id) else {
            return Err(fdo::Error::InvalidArgs(
                "el id 0 no es una aprobación".into(),
            ));
        };
        let Some(by) = approver(class, id) else {
            tracing::warn!(
                id = id.get(),
                metodo = ?method,
                "una ventana sudo contestó una aprobación ajena"
            );
            return Err(fdo::Error::AccessDenied("emisor no autorizado".into()));
        };
        // `answer` toma un `Mutex` de std un instante y nunca espera: no bloquea a `SendText`.
        Ok(self.approvals.answer(id, by, approve))
    }

    /// Lo primero de cada método. Se clasifica en cada llamada, nunca por conexión; cada
    /// denegación queda en el registro con el PID y el motivo, sin datos del mensaje.
    async fn check_caller(
        &self,
        method: Method,
        hdr: &Header<'_>,
        conn: &zbus::Connection,
    ) -> fdo::Result<CallerClass> {
        #[cfg(test)]
        if let Some(class) = self.test_caller {
            // Solo se salta la lectura de credenciales; el permiso sigue siendo el de `allowed`.
            return check_sender(method, Some(0), || Some(Ok(0)), |_| Some(class))
                .map_err(|_| fdo::Error::AccessDenied("emisor no autorizado".into()));
        }
        let check = match hdr.sender() {
            None => CallerCheck {
                pid: None,
                shell: ShellOwner::Unknown,
                verdict: Err(SenderDenied::Denied("mensaje sin emisor")),
            },
            Some(sender) => {
                // A la vez: el peor caso sigue siendo un plazo, no dos (R 2). El dueño de
                // `org.gnome.Shell` es el ancla de Island y Window (ADR-28): en cada llamada, sin caché.
                let (from, shell) = tokio::join!(
                    in_time(CREDENTIALS_TIMEOUT, ask_credentials(conn, sender.into())),
                    in_time(
                        CREDENTIALS_TIMEOUT,
                        ask_credentials(conn, BusName::WellKnown(SHELL_NAME))
                    ),
                );
                verify_caller(
                    method,
                    rustix::process::getuid().as_raw(),
                    from.map(peer),
                    shell.map(peer),
                    is_gnome_shell,
                    |p, shell_pid| classify_pid(p, &self.ctx, shell_pid),
                )
            }
        };
        let CallerCheck {
            pid,
            shell,
            verdict,
        } = check;
        verdict.map_err(|denied| {
            let reason = format!(
                "{} (dueño de org.gnome.Shell: {})",
                denied.reason(),
                shell.describe()
            );
            let warning = deny_warning(&mut self.deny_lock(), Instant::now(), pid, method, &reason);
            match warning {
                Some(text) => tracing::warn!("{text}"),
                // Con `DAYANA_DEBUG` no se pierde el rastro de lo que el límite suprime.
                None => tracing::debug!(
                    pid,
                    metodo = ?method,
                    motivo = reason,
                    "emisor denegado (aviso suprimido por el límite)"
                ),
            }
            denied_to_dbus(denied)
        })
    }
}

/// Un `NameOwnerChanged` ya reducido a lo que importa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerChange {
    /// El nombre cuyo dueño cambió.
    pub name: String,
    /// `None` si el nombre se quedó sin dueño.
    pub new_owner: Option<String>,
}

/// Termina cuando `events` anuncia que `sender` se quedó sin dueño; ignora otros nombres y los
/// cambios con nuevo dueño. Si el flujo se agota, no termina (el bus cayó: lo trata `main`).
pub async fn wait_sender_gone<S>(events: S, sender: &str)
where
    S: Stream<Item = OwnerChange>,
{
    let mut events = pin!(events);
    while let Some(change) = poll_fn(|cx| events.as_mut().poll_next(cx)).await {
        if change.name == sender && change.new_owner.as_deref().is_none_or(str::is_empty) {
            return;
        }
    }
    pending().await
}

/// Se suscribe al `NameOwnerChanged` de `sender`; `None` si ya se había ido.
async fn owner_changes(
    conn: &zbus::Connection,
    sender: &UniqueName<'_>,
) -> zbus::Result<Option<OwnerChanges>> {
    let bus = DBusProxy::new(conn).await?;
    let events = bus
        .receive_name_owner_changed_with_args(&[(0, sender.as_str())])
        .await?;
    // Después de suscribirse: si se fue antes, su `NameOwnerChanged` ya no llegará.
    if !bus.name_has_owner(sender.into()).await? {
        return Ok(None);
    }
    Ok(Some(OwnerChanges(events)))
}

/// `NameOwnerChanged` del bus reducido a `OwnerChange`.
struct OwnerChanges(NameOwnerChangedStream);

impl Stream for OwnerChanges {
    type Item = OwnerChange;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<OwnerChange>> {
        loop {
            let Some(signal) = ready!(Pin::new(&mut self.0).poll_next(cx)) else {
                return Poll::Ready(None);
            };
            match signal.args() {
                Ok(args) => {
                    return Poll::Ready(Some(OwnerChange {
                        name: args.name().to_string(),
                        new_owner: args.new_owner().as_ref().map(ToString::to_string),
                    }));
                }
                // Uno ilegible no dice si el emisor se fue: se espera al siguiente.
                Err(e) => tracing::warn!(error = %e, "NameOwnerChanged ilegible; se ignora"),
            }
        }
    }
}

/// Límite de avisos de denegación por ventana de un minuto (SEC B1 de F2-U05a).
pub const DENY_WARN_PER_WINDOW: u32 = 5;
/// Duración de la ventana del limitador.
pub const DENY_WARN_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);
/// PID y métodos distintos que nombra, como mucho, el resumen de lo suprimido.
pub const DENY_SUMMARY_LIST: usize = 8;

/// Qué hacer con el aviso de una denegación.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DenyWarn {
    /// Registrar el aviso normal.
    Log,
    /// No registrar nada; se cuenta como suprimido.
    Skip,
    /// Empieza una ventana nueva y en la anterior se suprimieron avisos: registrar un solo
    /// resumen. La denegación actual cuenta como el primer aviso de la ventana nueva y no se
    /// registra aparte.
    Summary(Suppressed),
}

/// Lo suprimido en una ventana: cuántas denegaciones y, de ellas, los PID (`None` si el bus no
/// lo dio) y métodos distintos, como mucho `DENY_SUMMARY_LIST` de cada uno. Acotado: un emisor
/// que cambia de PID no hace crecer la memoria; las denegaciones de PID que ya no caben se
/// cuentan en `unlisted`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Suppressed {
    pub count: u32,
    pub pids: Vec<Option<u32>>,
    pub unlisted: u32,
    /// Hay 11 métodos y caben `DENY_SUMMARY_LIST`: los que no caben solo suman en `count`.
    pub methods: Vec<Method>,
}

impl Suppressed {
    fn record(&mut self, pid: Option<u32>, method: Method) {
        self.count = self.count.saturating_add(1);
        if !self.pids.contains(&pid) {
            if self.pids.len() < DENY_SUMMARY_LIST {
                self.pids.push(pid);
            } else {
                self.unlisted = self.unlisted.saturating_add(1);
            }
        }
        if !self.methods.contains(&method) && self.methods.len() < DENY_SUMMARY_LIST {
            self.methods.push(method);
        }
    }
}

impl std::fmt::Display for Suppressed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let pids: Vec<String> = self.pids.iter().map(|&p| pid_text(p)).collect();
        let methods: Vec<String> = self.methods.iter().map(|m| format!("{m:?}")).collect();
        write!(
            f,
            "se suprimieron {} avisos de emisor denegado (PID: {}",
            self.count,
            pids.join(", ")
        )?;
        if self.unlisted > 0 {
            write!(f, " y {} más", self.unlisted)?;
        }
        write!(f, "; métodos: {})", methods.join(", "))
    }
}

fn pid_text(pid: Option<u32>) -> String {
    pid.map_or_else(|| "desconocido".to_owned(), |p| p.to_string())
}

/// Limitador de `warn!`: hasta `DENY_WARN_PER_WINDOW` avisos por ventana de `DENY_WARN_WINDOW`,
/// contada desde el primer aviso; los demás se suprimen y se resumen al abrirse la ventana
/// siguiente (o al cerrar el demonio, con `take_summary`). Pura: recibe el instante, no lo lee.
// shortcut: límite global y no por emisor; pasar a por-emisor si aparece abuso
#[derive(Debug, Default)]
pub struct DenyLimiter {
    window_start: Option<Instant>,
    logged: u32,
    suppressed: Suppressed,
}

impl DenyLimiter {
    /// Decide qué hacer con la denegación de `pid` en `method` ocurrida en `now`.
    pub fn check(&mut self, now: Instant, pid: Option<u32>, method: Method) -> DenyWarn {
        let expired = self
            .window_start
            .is_none_or(|start| now.saturating_duration_since(start) >= DENY_WARN_WINDOW);
        if expired {
            self.window_start = Some(now);
            self.logged = 1;
            return match self.take_summary() {
                None => DenyWarn::Log,
                Some(suppressed) => DenyWarn::Summary(suppressed),
            };
        }
        if self.logged < DENY_WARN_PER_WINDOW {
            self.logged += 1;
            DenyWarn::Log
        } else {
            self.suppressed.record(pid, method);
            DenyWarn::Skip
        }
    }

    /// Lo suprimido aún sin resumir, si hay algo; lo vacía.
    pub fn take_summary(&mut self) -> Option<Suppressed> {
        (self.suppressed.count > 0).then(|| std::mem::take(&mut self.suppressed))
    }
}

/// El texto del `warn!` de una denegación, según el limitador; `None` si se suprime. Es lo que
/// usa `check_caller`: sin datos del mensaje, solo el PID, el método y el motivo fijo.
pub fn deny_warning(
    limiter: &mut DenyLimiter,
    now: Instant,
    pid: Option<u32>,
    method: Method,
    reason: &str,
) -> Option<String> {
    let line = format!(
        "emisor denegado: PID {}, método {method:?}, motivo: {reason}",
        pid_text(pid)
    );
    match limiter.check(now, pid, method) {
        DenyWarn::Log => Some(line),
        DenyWarn::Skip => None,
        DenyWarn::Summary(suppressed) => {
            Some(format!("{line}; en la ventana anterior {suppressed}"))
        }
    }
}

/// Lo que se espera a `GetConnectionCredentials`: un bus que no contesta no deja colgado el método
/// que se está comprobando (G2 de F2, R B5).
const CREDENTIALS_TIMEOUT: Duration = Duration::from_secs(2);

/// Ruta de adjunto más larga que acepta `Send` (PN4a, ADR-61): el límite de `PATH_MAX` de Linux.
const MAX_ATTACHMENT_PATH_BYTES: usize = 4096;

/// El nombre que tiene gnome-shell en el bus de sesión; su dueño verificado es la isla (ADR-28).
const SHELL_NAME: WellKnownName<'static> =
    WellKnownName::from_static_str_unchecked("org.gnome.Shell");

/// `GetConnectionCredentials(name)`, sin plazo: quien la llama pone el suyo.
async fn ask_credentials(
    conn: &zbus::Connection,
    name: BusName<'_>,
) -> fdo::Result<ConnectionCredentials> {
    DBusProxy::new(conn)
        .await?
        .get_connection_credentials(name)
        .await
}

/// `ask` con `timeout`. Si el bus no contesta a tiempo es `TimedOut`, y quien llama falla cerrado.
pub async fn in_time<T>(
    timeout: Duration,
    ask: impl Future<Output = fdo::Result<T>>,
) -> fdo::Result<T> {
    match tokio::time::timeout(timeout, ask).await {
        Ok(answer) => answer,
        Err(_) => Err(fdo::Error::TimedOut(format!(
            "GetConnectionCredentials no contestó en {} ms",
            timeout.as_millis()
        ))),
    }
}

/// Lo que dijo el bus de un proceso. `pidfd` lee el `Pid:` de su pidfd (`None` si el bus no dio
/// pidfd); en las pruebas es un doble.
pub struct Peer<F: Fn() -> Option<io::Result<i32>>> {
    pub uid: Option<u32>,
    pub pid: Option<u32>,
    pub pidfd: F,
}

/// Las credenciales de zbus como [`Peer`].
fn peer(creds: ConnectionCredentials) -> Peer<impl Fn() -> Option<io::Result<i32>>> {
    Peer {
        uid: creds.unix_user_id(),
        pid: creds.process_id(),
        pidfd: move || creds.process_fd().map(|fd| pidfd_pid(fd.as_fd())),
    }
}

/// El dueño de `org.gnome.Shell` tras mirarlo (ADR-28).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellOwner {
    /// Es la isla: del uid propio, fijado por su pidfd y con gnome-shell de ejecutable.
    Verified(u32),
    /// Se sabe que no hay isla: sin dueño (la VPS), de otro usuario o un falso dueño del nombre.
    Absent,
    /// No se pudo saber: un error del bus, el plazo, sin PID o sin pidfd. Falla cerrado.
    Unknown,
}

impl ShellOwner {
    /// El PID que recibe `classify`: solo el del dueño verificado.
    #[must_use]
    pub fn pid(self) -> Option<u32> {
        match self {
            Self::Verified(pid) => Some(pid),
            Self::Absent | Self::Unknown => None,
        }
    }

    /// Para la línea del registro de una denegación.
    fn describe(self) -> String {
        match self {
            Self::Verified(pid) => format!("PID {pid}"),
            Self::Absent => "ninguno".to_owned(),
            Self::Unknown => "sin comprobar".to_owned(),
        }
    }
}

/// Lo que da [`verify_caller`]: el PID del emisor y el dueño, para el registro, y el veredicto.
#[derive(Debug)]
pub struct CallerCheck {
    pub pid: Option<u32>,
    pub shell: ShellOwner,
    pub verdict: Result<CallerClass, SenderDenied>,
}

/// Junta las credenciales del emisor (`from`) y las del dueño de `org.gnome.Shell` (`shell`) y
/// decide (lo que hace `check_caller`, sin bus). `classify(pid, shell_pid)` recibe solo el PID del
/// dueño verificado por [`shell_owner`], que además se vuelve a fijar por su pidfd tras clasificar.
/// Sin pidfd del emisor no se mira al dueño. Si el dueño no se pudo saber, lo que se habría denegado
/// es `Unverified`: con él quizá sí era Island o Window.
pub fn verify_caller<F, G>(
    method: Method,
    own_uid: u32,
    from: fdo::Result<Peer<F>>,
    shell: fdo::Result<Peer<G>>,
    is_shell: impl FnOnce(u32) -> bool,
    classify: impl Fn(u32, Option<u32>) -> Option<CallerClass>,
) -> CallerCheck
where
    F: Fn() -> Option<io::Result<i32>>,
    G: Fn() -> Option<io::Result<i32>>,
{
    let from = match from {
        Ok(from) => from,
        Err(e) => {
            tracing::warn!(error = %e, "no se pudieron leer las credenciales del emisor");
            return CallerCheck {
                pid: None,
                shell: ShellOwner::Unknown,
                verdict: Err(SenderDenied::Unverified("sin credenciales del emisor")),
            };
        }
    };
    if (from.pidfd)().is_none() {
        // Sin pidfd `check_sender` deniega igual; el aviso sale una sola vez.
        NO_PIDFD.call_once(|| {
            tracing::warn!("el bus no da ProcessFD: se deniega a todos los emisores");
        });
        return CallerCheck {
            pid: from.pid,
            shell: ShellOwner::Unknown,
            verdict: Err(SenderDenied::Unverified(
                "el bus no dio el pidfd del emisor",
            )),
        };
    }
    let owner = shell_owner(own_uid, &shell, is_shell);
    let verdict = check_sender(method, from.pid, &from.pidfd, |p| classify(p, owner.pid()));
    // El dueño, fijado por su pidfd antes de clasificar (en `shell_owner`) y otra vez ahora.
    let moved = match (owner, &shell) {
        (ShellOwner::Verified(pid), Ok(peer)) => same_process((peer.pidfd)(), pid).is_err(),
        _ => false,
    };
    if moved {
        tracing::warn!("el dueño de org.gnome.Shell cambió mientras se comprobaba al emisor");
        return CallerCheck {
            pid: from.pid,
            shell: ShellOwner::Unknown,
            verdict: Err(SenderDenied::Unverified(
                "el dueño de org.gnome.Shell cambió al comprobarlo",
            )),
        };
    }
    let verdict = match (verdict, owner) {
        (Err(SenderDenied::Denied(_)), ShellOwner::Unknown) => Err(SenderDenied::Unverified(
            "no se pudo comprobar el dueño de org.gnome.Shell",
        )),
        (verdict, _) => verdict,
    };
    CallerCheck {
        pid: from.pid,
        shell: owner,
        verdict,
    }
}

/// `PropertiesChanged` de `State` (el combinado) cuando cambia el turno o la voz, y de `Providers`
/// cuando el turno vuelve a `Idle` (tras cada turno, que es cuando cambian los enfriamientos). Al
/// volver a `Idle` también avisa de cada proveedor que quedó desactivado por la clave o el saldo
/// (F5-U01). Termina cuando se suelta el emisor del turno; si se suelta el de la voz, sigue con el
/// turno solo.
pub async fn publish_changes(
    iface: InterfaceRef<Service>,
    mut state: watch::Receiver<TurnState>,
    mut voice: watch::Receiver<VoiceState>,
) {
    let (router, alerts) = {
        let service = iface.get().await;
        (Arc::clone(&service.router), Arc::clone(&service.alerts))
    };
    // Antes del primer cambio: el estado de partida con el que se compara el primer turno.
    let mut last = router.status();
    let mut voice_open = true;
    loop {
        let idle = tokio::select! {
            turn = state.changed() => {
                if turn.is_err() {
                    break;
                }
                *state.borrow_and_update() == TurnState::Idle
            }
            seen = voice.changed(), if voice_open => {
                if seen.is_err() {
                    // Lo tiene el `VoiceLink` del servicio: en el demonio no debería pasar nunca.
                    tracing::error!("se cerró el estado de la voz: State solo sigue al turno");
                    voice_open = false;
                    continue;
                }
                false
            }
        };
        // Guard de lectura asíncrono de zbus: los métodos `&self` también leen y nadie escribe.
        let service = iface.get().await;
        let emitter = iface.signal_emitter();
        if let Err(e) = service.state_changed(emitter).await {
            tracing::warn!(error = %e, "no se pudo publicar State");
        }
        if idle && let Err(e) = service.providers_changed(emitter).await {
            tracing::warn!(error = %e, "no se pudo publicar Providers");
        }
        if idle {
            let now = router.status();
            for text in provider_alerts(&last, &now) {
                alerts.push(Level::Warn, &text);
            }
            last = now;
        }
    }
}

/// `PropertiesChanged` de `Transcript` cada vez que la voz la escribe (la isla de F4 la muestra).
pub async fn publish_transcript(iface: InterfaceRef<Service>, mut text: watch::Receiver<String>) {
    while text.changed().await.is_ok() {
        let service = iface.get().await;
        if let Err(e) = service.transcript_changed(iface.signal_emitter()).await {
            tracing::warn!(error = %e, "no se pudo publicar Transcript");
        }
    }
}

/// `PropertiesChanged` de `Alerts` con cada aviso nuevo o descartado (F5-U01).
pub async fn publish_alerts(iface: InterfaceRef<Service>, mut rows: watch::Receiver<Vec<Alert>>) {
    while rows.changed().await.is_ok() {
        let service = iface.get().await;
        if let Err(e) = service.alerts_changed(iface.signal_emitter()).await {
            tracing::warn!(error = %e, "no se pudo publicar Alerts");
        }
    }
}

/// Una señal `Mood` por cada suceso de `moods` (MB-16), en orden. Termina al soltarse todos los
/// emisores.
pub async fn publish_mood(iface: InterfaceRef<Service>, mut moods: mpsc::Receiver<WireMood>) {
    while let Some(mood) = moods.recv().await {
        if let Err(e) = Service::mood(iface.signal_emitter(), mood.as_str()).await {
            tracing::warn!(emocion = mood.as_str(), error = %e, "no se pudo publicar Mood");
        }
    }
}

/// `PropertiesChanged` de `NextMeeting` con cada cambio de la próxima reunión (MB-17d).
/// Termina al soltarse el último emisor: por eso `serve` guarda `next_tx` vivo hasta el final.
pub async fn publish_next_meeting(
    iface: InterfaceRef<Service>,
    mut rx: watch::Receiver<NextMeeting>,
) {
    while rx.changed().await.is_ok() {
        let service = iface.get().await;
        if let Err(e) = service.next_meeting_changed(iface.signal_emitter()).await {
            tracing::warn!(error = %e, "no se pudo publicar NextMeeting");
        }
    }
}

/// `PropertiesChanged` de `Meet` con cada cambio de la vista (F5-U08b).
pub async fn publish_meet(iface: InterfaceRef<Service>, mut view: watch::Receiver<MeetView>) {
    while view.changed().await.is_ok() {
        let service = iface.get().await;
        if let Err(e) = service.meet_changed(iface.signal_emitter()).await {
            tracing::warn!(error = %e, "no se pudo publicar Meet");
        }
    }
}

/// La vista de Meet en el cable `(sxu)`. El inicio satura en `i64::MAX` (solo se muestra).
#[must_use]
pub fn meet_wire(view: MeetView) -> (String, i64, u32) {
    let state = match view.state {
        MeetState::Off => MeetWire::Off,
        MeetState::Recording => MeetWire::Recording,
        MeetState::Finishing => MeetWire::Finishing,
    };
    (
        state.as_str().to_owned(),
        i64::try_from(view.started_at).unwrap_or(i64::MAX),
        view.pending,
    )
}

/// `PropertiesChanged` de `Approval` al pedirse y al resolverse una aprobación.
pub async fn publish_approval(
    iface: InterfaceRef<Service>,
    mut view: watch::Receiver<Option<ApprovalView>>,
) {
    // `changed` marca la vista como vista; la propiedad lee el valor actual al emitir.
    while view.changed().await.is_ok() {
        // Para el registro: 0 es «ninguna», la resolución de la anterior.
        let id = view.borrow().as_ref().map_or(0, |v| v.id.get());
        let service = iface.get().await;
        let emitter = iface.signal_emitter();
        // Sin este aviso la Isla y `--send` no ven la pendiente y caduca sin respuesta: un reintento.
        if let Err(first) = service.approval_changed(emitter).await {
            tracing::warn!(id, error = %first, "no se pudo publicar Approval: se reintenta");
            if let Err(e) = service.approval_changed(emitter).await {
                tracing::error!(id, error = %e, "no se pudo publicar Approval");
            }
        }
    }
}

/// La vista en el cable; el detalle va entero (nadie lo recorta, G2 de F2-U04) y `expires_at` satura
/// en `i64::MAX`. Sin aprobación pendiente, el cable lleva `ApprovalWire::default()`.
impl From<&ApprovalView> for ApprovalWire {
    fn from(v: &ApprovalView) -> Self {
        ApprovalWire {
            id: v.id.get(),
            kind: v.kind.as_wire().to_owned(),
            title: v.title.clone(),
            detail: v.detail.clone(),
            // Solo falla pasado `i64::MAX` segundos Unix (y `request` ya satura al sumar el plazo):
            // saturar dice «aún no caduca», que es verdad, y el plazo real lo aplica `Approvals`, no
            // la isla.
            expires_at: i64::try_from(v.expires_at).unwrap_or(i64::MAX),
            voice_ok: v.voice_ok,
        }
    }
}

/// Destino de `Message`: el nombre único del emisor de `SendText`.
fn reply_destination(hdr: &Header<'_>) -> Option<BusName<'static>> {
    // Sin emisor (solo en las pruebas sobre un par de sockets) la señal queda sin destino.
    hdr.sender()
        .map(|sender| BusName::Unique(sender.to_owned()))
}

/// El valor de la propiedad `State` para `state`: el texto de [`WireState`], el mismo tipo que
/// leen la ventana y la isla.
pub fn state_str(state: State) -> &'static str {
    let wire = match state {
        State::Idle => WireState::Idle,
        State::Thinking => WireState::Thinking,
        State::Approval => WireState::Approval,
        State::Listening => WireState::Listening,
        State::Speaking => WireState::Speaking,
        State::Muted => WireState::Muted,
        State::PausedLocked => WireState::PausedLocked,
        State::Deaf => WireState::Deaf,
        State::VoiceOff => WireState::VoiceOff,
    };
    wire.as_str()
}

/// `(proveedor, modelo, estado legible)` por posición.
pub fn providers_view(slots: &[SlotStatus]) -> Vec<(String, String, String)> {
    slots
        .iter()
        .map(|s| {
            (
                s.kind.name().to_owned(),
                s.model.clone(),
                // El mismo texto que lista `NoneAvailable`.
                s.state.to_string(),
            )
        })
        .collect()
}

pub fn enqueue_error_to_dbus(e: EnqueueError) -> fdo::Error {
    let text = e.to_string();
    match e {
        EnqueueError::Empty | EnqueueError::TooLong => fdo::Error::InvalidArgs(text),
        EnqueueError::Busy => fdo::Error::LimitsExceeded(text),
        EnqueueError::Closed => fdo::Error::Failed(text),
    }
}

pub fn turn_error_to_dbus(e: &TurnError) -> fdo::Error {
    let text = e.to_string();
    match e {
        // Nombre propio: el cliente distingue el plazo vencido de un fallo.
        TurnError::TimedOut => fdo::Error::TimedOut(text),
        // `Refused` (retomar): la sesión no se puede retomar o su historial no es válido. Va como
        // `InvalidArgs`, no como `Failed`: ocurrió antes de escribir nada (ADR-59 de PN.5).
        TurnError::Refused(_) => fdo::Error::InvalidArgs(text),
        // `AttachRefused` (adjunto): rechazo previo a escribir nada; a D-Bus va como `InvalidArgs`.
        TurnError::AttachRefused(_) => fdo::Error::InvalidArgs(text),
        TurnError::EmptyInput
        | TurnError::Cancelled
        | TurnError::AttachFailed(_)
        | TurnError::Router(_)
        | TurnError::StillTooLong
        | TurnError::Invalid
        | TurnError::Internal => fdo::Error::Failed(text),
    }
}

/// Primera línea de cada método: decide si el emisor puede llamarlo. Cualquier duda es
/// `SenderDenied`. `read_pidfd` da `None` si el bus no dio pidfd; se lee antes y después de
/// clasificar.
pub fn check_sender(
    method: Method,
    pid: Option<u32>,
    mut read_pidfd: impl FnMut() -> Option<io::Result<i32>>,
    classify: impl Fn(u32) -> Option<CallerClass>,
) -> Result<CallerClass, SenderDenied> {
    let pid = pid.ok_or(SenderDenied::Unverified("el bus no dio el PID del emisor"))?;
    same_process(read_pidfd(), pid)?;
    let class = classify(pid).ok_or(SenderDenied::Denied("emisor no reconocido"))?;
    // Si el emisor murió y su PID se reutilizó mientras se leía `/proc`, ya no coincide.
    same_process(read_pidfd(), pid)?;
    if allowed(method, class) {
        Ok(class)
    } else {
        Err(SenderDenied::Denied(
            "el emisor no tiene permiso para este método",
        ))
    }
}

/// El pidfd fija el proceso que se conectó: su `Pid:` debe ser el del bus (-1 si ya no existe).
/// Sin poder fijarlo no se sabe quién es: `Unverified`.
fn same_process(fd_pid: Option<io::Result<i32>>, pid: u32) -> Result<(), SenderDenied> {
    match fd_pid {
        // El pidfd es obligatorio (F2.6): sin él no se puede fijar el proceso.
        None => Err(SenderDenied::Unverified(
            "el bus no dio el pidfd del emisor",
        )),
        Some(Ok(fd_pid)) if u32::try_from(fd_pid) == Ok(pid) => Ok(()),
        Some(Ok(_)) => Err(SenderDenied::Unverified(
            "el pidfd no corresponde al PID del emisor",
        )),
        Some(Err(e)) => {
            tracing::debug!(error = %e, "no se pudo leer el pidfd del emisor");
            Err(SenderDenied::Unverified(
                "no se pudo leer el pidfd del emisor",
            ))
        }
    }
}

/// Si el dueño de `org.gnome.Shell` es de verdad la isla: `answer` son sus credenciales (o el
/// error, ya con el plazo de [`in_time`]); el uid debe ser `own_uid`, su pidfd debe fijar el PID y
/// `is_shell(pid)` debe confirmar que su ejecutable es gnome-shell. `NameHasNoOwner` (lo normal sin
/// escritorio, como en la VPS), otro uid o un falso dueño del nombre dan `Absent`; el resto de
/// errores, el plazo, sin PID o sin pidfd, `Unknown`. En los dos, nadie es Island ni Window.
pub fn shell_owner<G: Fn() -> Option<io::Result<i32>>>(
    own_uid: u32,
    answer: &fdo::Result<Peer<G>>,
    is_shell: impl FnOnce(u32) -> bool,
) -> ShellOwner {
    let peer = match answer {
        Ok(peer) => peer,
        Err(fdo::Error::NameHasNoOwner(_)) => {
            shell_seen("sin dueño de org.gnome.Shell", None, None, true);
            return ShellOwner::Absent;
        }
        Err(e @ fdo::Error::TimedOut(_)) => {
            shell_seen("org.gnome.Shell no contestó a tiempo", None, Some(e), false);
            return ShellOwner::Unknown;
        }
        Err(e) => {
            shell_seen(
                "error del bus al pedir org.gnome.Shell",
                None,
                Some(e),
                false,
            );
            return ShellOwner::Unknown;
        }
    };
    let Some(pid) = peer.pid else {
        shell_seen("el bus no dio el PID de org.gnome.Shell", None, None, false);
        return ShellOwner::Unknown;
    };
    if peer.uid != Some(own_uid) {
        shell_seen("org.gnome.Shell es de otro usuario", Some(pid), None, false);
        return ShellOwner::Absent;
    }
    if same_process((peer.pidfd)(), pid).is_err() {
        shell_seen(
            "no se pudo fijar org.gnome.Shell por su pidfd",
            Some(pid),
            None,
            false,
        );
        return ShellOwner::Unknown;
    }
    if !is_shell(pid) {
        shell_seen(
            "el dueño de org.gnome.Shell no es gnome-shell",
            Some(pid),
            None,
            false,
        );
        return ShellOwner::Absent;
    }
    shell_seen("org.gnome.Shell verificado", Some(pid), None, true);
    ShellOwner::Verified(pid)
}

/// Registra lo visto del dueño: `warn!` la primera vez que cambia (motivo, PID) y `debug!` el resto.
/// Lo `normal` (sin dueño o verificado) va siempre a `debug!`, pero cuenta como cambio.
fn shell_seen(reason: &'static str, pid: Option<u32>, error: Option<&fdo::Error>, normal: bool) {
    let changed = first_change(
        &mut SHELL_SEEN.lock().unwrap_or_else(PoisonError::into_inner),
        (reason, pid),
    );
    let error = error.map(ToString::to_string);
    let error = error.as_deref();
    if changed && !normal {
        tracing::warn!(pid, error, "{reason}: nadie es Island ni Window");
    } else {
        tracing::debug!(pid, error, "{reason}");
    }
}

/// `true` si `now` no es lo último visto, y lo guarda.
fn first_change<T: PartialEq + Copy>(last: &mut Option<T>, now: T) -> bool {
    let changed = *last != Some(now);
    *last = Some(now);
    changed
}

/// `NameTaken` es "ya hay un Dayana en marcha"; el resto, un fallo genérico del bus.
pub fn bus_error_to_start(e: zbus::Error) -> StartError {
    match e {
        zbus::Error::NameTaken => StartError::AlreadyRunning,
        other => StartError::Bus(other),
    }
}

#[cfg(test)]
#[path = "dbus_tests.rs"]
mod tests;

// F4-U04: el cableado de `close_app`, en su propio archivo (`test_pipe` es `pub(crate)`).
#[cfg(test)]
#[path = "dbus_f4_tests.rs"]
mod f4_tests;

// F5-U01: el cableado de los avisos (`Alerts`, `DismissAlert`), en su propio archivo.
#[cfg(test)]
#[path = "dbus_f5_tests.rs"]
mod f5_tests;

// MB-10b: las cuentas por D-Bus (`StartGoogleLogin`, `FinishGoogleLogin`, `DisconnectGoogle`,
// `AccountStatus`) y `ReloadConfig` ocupado durante un login.
#[cfg(test)]
#[path = "dbus_mpc_tests.rs"]
mod mpc_tests;

// MB-07b: `PreviewVoice` por D-Bus.
#[cfg(test)]
#[path = "dbus_preview_tests.rs"]
mod preview_tests;

// PN4b: `Dictate` por D-Bus.
#[cfg(test)]
#[path = "dbus_dictate_tests.rs"]
mod dictate_tests;

// MB-08b: el catálogo, la descarga y el borrado de voces por D-Bus.
#[cfg(test)]
#[path = "dbus_voices_tests.rs"]
mod voices_tests;

// MB-17e-d: `Send` con `aloud=true` por D-Bus (sustituye a `SendTextAloud`; ADR-59 de PN.5).
#[cfg(test)]
#[path = "dbus_aloud_tests.rs"]
mod aloud_tests;

// MB-16: la señal `Mood(s)` y su publicador.
#[cfg(test)]
#[path = "dbus_mood_tests.rs"]
mod mood_tests;

// MB-17d: la propiedad `NextMeeting`.
#[cfg(test)]
#[path = "dbus_next_meeting_tests.rs"]
mod next_meeting_tests;

// W-P8: la propiedad `IslandPosition`.
#[cfg(test)]
#[path = "dbus_island_tests.rs"]
mod island_tests;

// W-P5: la propiedad `Accent`.
#[cfg(test)]
#[path = "dbus_accent_tests.rs"]
mod accent_tests;

// A2 de la G2 de cierre de F4: RF-05 de punta a punta, de `Approvals` al ejecutor por D-Bus.
#[cfg(test)]
#[path = "rf05_e2e_tests.rs"]
mod rf05_e2e_tests;
