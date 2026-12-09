//! Hilo de D-Bus de la ventana (F4-U05b, F4.5): tokio `current_thread`, como `sudo_window.rs`.
//! Habla con GTK por dos canales `mpsc`: órdenes de GTK y avisos hacia GTK.
//!
//! Siempre contra el nombre único que pasó `verified_owner()`. Cuando `BUS_NAME` cambia de dueño
//! (se cierra, se reinicia o hace re-exec), se vuelve a verificar y se rehace el proxy. Cada
//! enlace verificado tiene su época: una respuesta solo sale hacia el demonio con el que se vio.

use std::future::poll_fn;
use std::pin::Pin;
use std::time::Duration;

use dayana_common::accent::Accent;
use dayana_common::dbus_api::{
    ApprovalWire, BUS_NAME, DayanaProxy, MeetWire, NextMeeting, UNVERIFIED_CALLER,
};
use dayana_common::ui_text::NO_MEMORY;
use dayana_ui::{ClientError, deliverable, reload_refusal, respond};
use tokio::sync::mpsc;
use zbus::export::futures_core::Stream;
use zbus::fdo::{self, DBusProxy, NameOwnerChangedStream};
use zbus::proxy::{PropertyChanged, PropertyStream};

use super::settings::SettingsEvent;
use crate::{dbus_error, fdo_error, verified_owner, warn};

/// Plazo para conectar y verificar al demonio.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// Sin enlace, cada cuánto se vuelve a intentar (solo con la ventana abierta: no es residente).
const RETRY_EVERY: Duration = Duration::from_secs(10);
/// Plazo de `Cancel`, `Approve` y `Reject`. `SendText` no tiene plazo propio: lo lleva el demonio.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// Plazo de `VoiceCatalog` (MB-09): el demonio corta a los 30 s.
const CATALOG_TIMEOUT: Duration = Duration::from_secs(35);
/// Plazo de `DownloadVoice` (MB-09): el demonio corta a los 15 minutos.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(16 * 60);
/// Plazo de `FinishGoogleLogin` (MB-11): el demonio espera al navegador 5 minutos y luego canjea
/// el código (hasta 25 s); un minuto de margen.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(6 * 60);
/// Plazo de `DisconnectGoogle` (MB-11): las dos revocaciones van a la vez, 25 s como mucho.
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(35);
/// Plazo de `Dictate` (PN4c, PN4b): 60 s de escucha más 45 s de transcripción, con margen.
pub(super) const DICTATE_TIMEOUT: Duration = Duration::from_secs(110);
/// Plazo para leer el valor de un cambio de `State` o `Approval`.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// La frase de un `Dictate` fallido (PN4b, tabla «Qué hace»): cada variante del demonio dice una
/// cosa; el resto (sin demonio, sin respuesta, rechazado) pasa por [`fdo_error`].
fn dictate_error(e: zbus::Error) -> String {
    match fdo::Error::from(e) {
        fdo::Error::LimitsExceeded(_) => "Dayana está ocupada: dicta cuando acabe".to_owned(),
        fdo::Error::TimedOut(_) => "No te oí: vuelve a intentarlo".to_owned(),
        fdo::Error::Disconnected(_) => "Dictado cancelado".to_owned(),
        fdo::Error::NotSupported(_) => "La voz no está disponible".to_owned(),
        // Mismo texto que dice la voz (`voice/text.rs::NO_MEMORY` → `ui_text`, ADR-73); la isla no lo pinta.
        fdo::Error::NoMemory(_) => NO_MEMORY.to_owned(),
        fdo::Error::Failed(m) => {
            // El texto del demonio no se enseña (la frase es fija), pero queda en el registro.
            warn(&format!(
                "Dictate falló: {}",
                dayana_common::sanitize_line(&m, 300)
            ));
            "No se pudo transcribir lo que dijiste".to_owned()
        }
        other => format!("No se pudo dictar: {}", fdo_error(other)),
    }
}

/// Lo que pide GTK.
pub enum Order {
    Send {
        text: String,
        new_session: bool,
        /// Sesión que se retoma (PN2b, ADR-59 de PN.5); `0` = conversación normal.
        resume: u64,
        /// Ruta del archivo adjunto (PN4c, ADR-61); vacía si no hay. Nunca viaja el contenido.
        path: String,
        /// «Con voz»: `Send` con `aloud=true` (sustituye al viejo `SendTextAloud`, ADR-59 de PN.5).
        aloud: bool,
    },
    /// `Dictate` (PN4c, ADR-61): pide a Dayana una transcripción y la deja en la entrada, sin
    /// enviarla. El texto vuelve en [`Event::Dictated`].
    Dictate,
    Cancel,
    /// `epoch`: la época con la que se vio la tarjeta.
    Answer {
        id: u64,
        approve: bool,
        epoch: u64,
    },
    /// `ReloadConfig` tras guardar Ajustes (F4-U08b); sin argumentos: nunca lleva una clave.
    Reload,
    /// `SetMuted` desde Silenciar / Activar escucha de la barra lateral (RF-08.2).
    SetMuted(bool),
    /// `DismissAlert` desde Entendido (MB-17b); `epoch`: la época con la que se vio el aviso.
    Dismiss {
        id: u64,
        epoch: u64,
    },
    /// `PreviewVoice` desde ▶ Escuchar de Ajustes (MB-07c): lo que hay en la pestaña, sin guardar.
    PreviewVoice {
        voice: String,
        length_scale: f64,
        noise_scale: f64,
        noise_w: f64,
    },
    /// `VoiceCatalog` desde «Buscar voces» (MB-09).
    VoiceCatalog,
    /// `DownloadVoice` desde «Descargar» (MB-09).
    DownloadVoice {
        key: String,
    },
    /// `DeleteVoice` tras confirmar (MB-09).
    DeleteVoice {
        key: String,
    },
    /// `AccountStatus` (MB-11), al abrir Ajustes y tras cada acción de la cuenta.
    AccountStatus,
    /// Conectar / Reconectar (MB-11): `StartGoogleLogin` y, tras avisar de la URL,
    /// `FinishGoogleLogin`, con el mismo demonio. `client_json` es la ruta elegida o `""` (el
    /// guardado); nunca su contenido. `epoch`: la época con la que se vio la fila.
    GoogleLogin {
        client_json: String,
        apps: Vec<String>,
        epoch: u64,
    },
    /// `DisconnectGoogle` tras confirmar (MB-11); `epoch`, como en `GoogleLogin`.
    DisconnectGoogle {
        epoch: u64,
    },
}

/// Lo que avisa el hilo a GTK.
pub enum Event {
    /// Hay un demonio verificado, con esta época.
    Up(u64),
    /// No hay demonio verificado; dentro, el motivo.
    Down(ClientError),
    /// Cambió el dueño y se vuelve a verificar: lo que se sabía de `Providers` ya no vale, pero
    /// tampoco es una lista vacía de verdad.
    Relinking,
    State(String),
    Approval(ApprovalWire),
    /// No se pudo leer un cambio de `State` o `Providers`, ni releyendo la propiedad.
    ReadFailed,
    /// Lo mismo con `Approval` (p. ej., un demonio de otra versión con otra firma): la tarjeta se
    /// quita, para que no quede una vieja que se pueda contestar; el estado de Dayana no cambia.
    ApprovalFailed,
    /// Lo mismo con `Alerts`: los avisos pasan a «no disponibles»; el estado de Dayana no cambia.
    AlertsFailed,
    /// Volvió `SendText`.
    Sent(Result<u64, ClientError>),
    /// Volvió `Dictate` (PN4c): el texto dictado (que se añade a la entrada) o el porqué no.
    Dictated(Result<String, String>),
    Cancelled(Result<bool, ClientError>),
    Answered(Result<bool, ClientError>),
    /// Volvió `SetMuted`; el estado nuevo llega por `State`.
    Muted(Result<bool, ClientError>),
    /// Lo de Ajustes: `Providers` y la vuelta de `ReloadConfig` (ADR-42).
    Settings(SettingsEvent),
    /// La propiedad `Alerts` (MB-17b).
    Alerts(Vec<(u64, String, String)>),
    /// Volvió `DismissAlert`; la lista nueva llega por `Alerts`.
    Dismissed(zbus::Result<bool>),
    /// La propiedad `NextMeeting` (MB-17c). Un demonio sin ella (sin MB-17d) no manda ninguna.
    NextMeeting(NextMeeting),
    /// No se pudo leer `NextMeeting`: la tarjeta se oculta; nada más cambia.
    MeetingFailed,
    /// El estado de la propiedad `Meet`; uno que no se conoce llega como `Unknown`.
    Meet(MeetWire),
    /// No se pudo leer `Meet`: no se sabe si graba, y la pista de la voz se oculta.
    MeetFailed,
    /// La propiedad `Accent` (RF-06.9), ya validada.
    Accent(Accent),
    /// No se pudo leer `Accent` o no se entiende: se queda el acento que había.
    AccentFailed,
}

fn meeting_event((state, title, start): (String, String, i64)) -> Event {
    Event::NextMeeting(NextMeeting::from_wire(&state, &title, start))
}

fn meet_event((state, _, _): (String, i64, u32)) -> Event {
    Event::Meet(MeetWire::parse(&state))
}

fn accent_event(text: String) -> Event {
    match Accent::parse(&text) {
        Some(accent) => Event::Accent(accent),
        None => {
            // Sin citar el valor: viene del bus.
            warn("el demonio mandó un acento que no se reconoce");
            Event::AccentFailed
        }
    }
}

fn providers_event(live: Vec<(String, String, String)>) -> Event {
    Event::Settings(SettingsEvent::Providers(live))
}

fn reloaded_event(result: zbus::Result<()>) -> Event {
    Event::Settings(SettingsEvent::Reloaded(result))
}

/// Por qué termina un tramo del bucle.
enum Next {
    /// Verificar otra vez: cambió el dueño, se fue el demonio o toca reintentar.
    Reopen,
    /// GTK soltó las órdenes: la ventana se cerró.
    Quit,
}

/// Arranca el hilo. Queda suelto: termina cuando GTK suelta las órdenes o con el proceso. Los
/// dos `mpsc` no tienen límite pero no crecen: las órdenes van al ritmo de los clics y cada lado
/// vacía su canal en cuanto le llega algo.
pub fn spawn(orders: mpsc::UnboundedReceiver<Order>, events: mpsc::UnboundedSender<Event>) {
    let spawned = std::thread::Builder::new()
        .name("dayana-ui-dbus".into())
        .spawn(move || thread(orders, events));
    if let Err(e) = spawned {
        warn(&format!("no se pudo crear el hilo de D-Bus: {e}"));
    }
}

fn thread(mut orders: mpsc::UnboundedReceiver<Order>, events: mpsc::UnboundedSender<Event>) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let e = ClientError::Dbus(format!("no se pudo iniciar tokio: {e}"));
            give(&events, Event::Down(e.clone()));
            // Sin runtime no hay `recv().await`: se contesta con un bucle bloqueante.
            while let Some(order) = orders.blocking_recv() {
                refuse(&events, order, e.clone());
            }
            return;
        }
    };
    rt.block_on(serve(orders, events));
}

/// Avisa a GTK. Si ya no escucha, la ventana se está cerrando y no hay a quién avisar.
fn give(events: &mpsc::UnboundedSender<Event>, event: Event) {
    if events.send(event).is_err() {
        warn("la ventana ya no escuchaba al hilo de D-Bus");
    }
}

/// Lo que se vigila con un demonio verificado.
struct Link {
    proxy: DayanaProxy<'static>,
    epoch: u64,
    state: PropertyStream<'static, String>,
    approval: PropertyStream<'static, ApprovalWire>,
    providers: PropertyStream<'static, Vec<(String, String, String)>>,
    alerts: PropertyStream<'static, Vec<(u64, String, String)>>,
    next_meeting: PropertyStream<'static, (String, String, i64)>,
    meet: PropertyStream<'static, (String, i64, u32)>,
    accent: PropertyStream<'static, String>,
}

async fn serve(mut orders: mpsc::UnboundedReceiver<Order>, events: mpsc::UnboundedSender<Event>) {
    let started = async {
        let conn = zbus::Connection::session()
            .await
            .map_err(|e| ClientError::Dbus(format!("no se pudo conectar al bus de sesión: {e}")))?;
        // Antes de la primera verificación: un cambio de dueño entre medias no se pierde.
        let owners = owner_changes(&conn).await?;
        Ok::<_, ClientError>((conn, owners))
    };
    let (conn, mut owners) = match started.await {
        Ok(started) => started,
        Err(e) => return refuse_all(e, &mut orders, &events).await,
    };
    let mut epoch = 0u64;
    loop {
        let next = match open(&conn, epoch + 1).await {
            Ok(link) => {
                epoch = link.epoch;
                give(&events, Event::Up(epoch));
                linked(link, &mut orders, &mut owners, &events).await
            }
            Err(e) => {
                give(&events, Event::Down(e.clone()));
                unlinked(e, &mut orders, &mut owners, &events).await
            }
        };
        match next {
            Ok(Next::Reopen) => forget(&mut orders, &events),
            Ok(Next::Quit) => return,
            Err(e) => {
                give(&events, Event::Down(e.clone()));
                return refuse_all(e, &mut orders, &events).await;
            }
        }
    }
}

/// Antes de verificar a otro dueño: la tarjeta vieja se vacía y lo que quedaba en cola no se
/// envía al demonio nuevo (sus ids vuelven a empezar).
fn forget(orders: &mut mpsc::UnboundedReceiver<Order>, events: &mpsc::UnboundedSender<Event>) {
    give(events, Event::Approval(ApprovalWire::default()));
    // Sin datos del demonio hasta el siguiente enlace: el estado en vivo se vacía.
    give(events, Event::Relinking);
    while let Ok(order) = orders.try_recv() {
        let why = ClientError::Dbus("Dayana cambió mientras tanto; vuelve a intentarlo".into());
        refuse(events, order, why);
    }
}

/// Sin bus: cada orden recibe `why` hasta que se cierre la ventana.
async fn refuse_all(
    why: ClientError,
    orders: &mut mpsc::UnboundedReceiver<Order>,
    events: &mpsc::UnboundedSender<Event>,
) {
    while let Some(order) = orders.recv().await {
        refuse(events, order, why.clone());
    }
}

/// Los cambios de dueño de `BUS_NAME`, y solo de él.
async fn owner_changes(conn: &zbus::Connection) -> Result<NameOwnerChangedStream, ClientError> {
    let dbus = DBusProxy::new(conn).await.map_err(dbus_error)?;
    dbus.receive_name_owner_changed_with_args(&[(0, BUS_NAME)])
        .await
        .map_err(dbus_error)
}

/// Verifica al dueño y crea el proxy hacia su nombre único, con las suscripciones hechas.
async fn open(conn: &zbus::Connection, epoch: u64) -> Result<Link, ClientError> {
    let opened = async {
        let owner = verified_owner(conn).await?;
        let proxy = DayanaProxy::builder(conn)
            .destination(owner)
            .build()
            .await
            .map_err(dbus_error)?;
        let state = proxy.receive_state_changed().await;
        let approval = proxy.receive_approval_changed().await;
        let providers = proxy.receive_providers_changed().await;
        let alerts = proxy.receive_alerts_changed().await;
        // Sin la propiedad en el demonio, su flujo no da nada nunca: la tarjeta sigue oculta.
        let next_meeting = proxy.receive_next_meeting_changed().await;
        let meet = proxy.receive_meet_changed().await;
        // Tras un `ReloadConfig` el demonio se reabre y este flujo da el acento nuevo.
        let accent = proxy.receive_accent_changed().await;
        Ok(Link {
            proxy,
            epoch,
            state,
            approval,
            providers,
            alerts,
            next_meeting,
            meet,
            accent,
        })
    };
    tokio::time::timeout(OPEN_TIMEOUT, opened)
        .await
        .unwrap_or_else(|_| {
            Err(ClientError::Dbus(format!(
                "Dayana no respondió en {} s",
                OPEN_TIMEOUT.as_secs()
            )))
        })
}

/// Con demonio. `Err` si se perdió la vigilancia de `NameOwnerChanged` (el bus).
async fn linked(
    link: Link,
    orders: &mut mpsc::UnboundedReceiver<Order>,
    owners: &mut NameOwnerChangedStream,
    events: &mpsc::UnboundedSender<Event>,
) -> Result<Next, ClientError> {
    let Link {
        proxy,
        epoch,
        mut state,
        mut approval,
        mut providers,
        mut alerts,
        mut next_meeting,
        mut meet,
        mut accent,
    } = link;
    loop {
        tokio::select! {
            order = orders.recv() => {
                let Some(order) = order else {
                    return Ok(Next::Quit);
                };
                let Some(order) = admit(order, epoch, events) else {
                    continue;
                };
                // Cada llamada en su tarea: un `SendText` largo no frena `Cancel` ni `Approve` (R-15).
                tokio::spawn(call(proxy.clone(), order, events.clone()));
            }
            // El primero es el valor actual. Si un flujo acaba, el demonio se fue.
            change = next(&mut state) => match change {
                Some(change) => {
                    read(change, proxy.state(), events, Event::State, Event::ReadFailed).await
                }
                None => return Ok(Next::Reopen),
            },
            change = next(&mut approval) => match change {
                Some(change) => {
                    read(change, proxy.approval(), events, Event::Approval, Event::ApprovalFailed).await
                }
                None => return Ok(Next::Reopen),
            },
            change = next(&mut providers) => match change {
                Some(change) => {
                    read(change, proxy.providers(), events, providers_event, Event::ReadFailed).await
                }
                None => return Ok(Next::Reopen),
            },
            change = next(&mut alerts) => match change {
                Some(change) => {
                    read(change, proxy.alerts(), events, Event::Alerts, Event::AlertsFailed).await
                }
                None => return Ok(Next::Reopen),
            },
            change = next(&mut next_meeting) => match change {
                Some(change) => {
                    let reread = proxy.next_meeting();
                    read(change, reread, events, meeting_event, Event::MeetingFailed).await
                }
                None => return Ok(Next::Reopen),
            },
            change = next(&mut meet) => match change {
                Some(change) => {
                    read(change, proxy.meet(), events, meet_event, Event::MeetFailed).await
                }
                None => return Ok(Next::Reopen),
            },
            change = next(&mut accent) => match change {
                Some(change) => {
                    read(change, proxy.accent(), events, accent_event, Event::AccentFailed).await
                }
                None => return Ok(Next::Reopen),
            },
            changed = next(owners) => return changed.map(|_| Next::Reopen).ok_or_else(bus_lost),
        }
    }
}

/// Una orden que contesta a algo del demonio solo sale hacia el de la época `current`: los ids de
/// aprobaciones y avisos vuelven a empezar con cada demonio. Si no, su rechazo va a `events`.
fn admit(order: Order, current: u64, events: &mpsc::UnboundedSender<Event>) -> Option<Order> {
    if let Order::Answer { epoch: seen, .. }
    | Order::Dismiss { epoch: seen, .. }
    | Order::GoogleLogin { epoch: seen, .. }
    | Order::DisconnectGoogle { epoch: seen } = order
        && !deliverable(seen, current)
    {
        let why = ClientError::Dbus("eso era de un Dayana anterior".into());
        refuse(events, order, why);
        return None;
    }
    Some(order)
}

/// Lee el valor de un cambio con [`READ_TIMEOUT`]. Si no puede, vuelve a leer la propiedad con
/// `reread` (M8 de la G2 de cierre de F4); si tampoco, la ventana lo avisa con `failed`.
async fn read<T>(
    change: PropertyChanged<'static, T>,
    reread: impl Future<Output = zbus::Result<T>>,
    events: &mpsc::UnboundedSender<Event>,
    wrap: fn(T) -> Event,
    failed: Event,
) where
    T: zbus::export::serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    if let Some(value) = timed_read(change.get(), "un cambio").await {
        return give(events, wrap(value));
    }
    match timed_read(reread, "la propiedad").await {
        Some(value) => give(events, wrap(value)),
        None => give(events, failed),
    }
}

/// `read` con [`READ_TIMEOUT`]; `None` (y un aviso con `what`) si falla o no llega a tiempo.
async fn timed_read<T>(read: impl Future<Output = zbus::Result<T>>, what: &str) -> Option<T> {
    match tokio::time::timeout(READ_TIMEOUT, read).await {
        Ok(Ok(value)) => Some(value),
        Ok(Err(e)) => {
            warn(&format!(
                "no se pudo leer {what} de Dayana ({})",
                dbus_error(e)
            ));
            None
        }
        Err(_) => {
            warn(&format!("{what} de Dayana no se pudo leer a tiempo"));
            None
        }
    }
}

/// Sin demonio: cada orden recibe `why`. Se reintenta al llegar una orden, cada
/// [`RETRY_EVERY`] y cuando `BUS_NAME` cambia de dueño.
async fn unlinked(
    why: ClientError,
    orders: &mut mpsc::UnboundedReceiver<Order>,
    owners: &mut NameOwnerChangedStream,
    events: &mpsc::UnboundedSender<Event>,
) -> Result<Next, ClientError> {
    tokio::select! {
        order = orders.recv() => {
            let Some(order) = order else {
                return Ok(Next::Quit);
            };
            refuse(events, order, why);
            Ok(Next::Reopen)
        }
        () = tokio::time::sleep(RETRY_EVERY) => Ok(Next::Reopen),
        changed = next(owners) => changed.map(|_| Next::Reopen).ok_or_else(bus_lost),
    }
}

fn bus_lost() -> ClientError {
    ClientError::Dbus(
        "el bus dejó de avisar de los cambios de Dayana; cierra y abre la ventana".into(),
    )
}

fn refuse(events: &mpsc::UnboundedSender<Event>, order: Order, why: ClientError) {
    let event = match order {
        Order::Send { .. } => Event::Sent(Err(why)),
        Order::Dictate => Event::Dictated(Err(format!("No se pudo dictar: {why}"))),
        Order::Cancel => Event::Cancelled(Err(why)),
        Order::Answer { .. } => Event::Answered(Err(why)),
        Order::SetMuted(_) => Event::Muted(Err(why)),
        // La ventana lo dice con un texto fijo (`dismiss_error_text`), nunca con el de `why`.
        Order::Dismiss { .. } => Event::Dismissed(Err(zbus::Error::Failure(why.to_string()))),
        // Sin demonio verificado: «se aplicará al arrancar» solo si no está; si no, «no se sabe».
        // Nunca con el texto de `why` (ver `reload_refusal`).
        Order::Reload => reloaded_event(Err(reload_refusal(&why))),
        // La ventana lo dice con un texto fijo (`preview_error_text`), nunca con el de `why`.
        Order::PreviewVoice { .. } => Event::Settings(SettingsEvent::Previewed(Err(
            zbus::Error::Failure(why.to_string()),
        ))),
        // Igual: `catalog_error_text`, `download_error_text` y `delete_error_text`.
        Order::VoiceCatalog => Event::Settings(SettingsEvent::Catalog(Err(zbus::Error::Failure(
            why.to_string(),
        )))),
        Order::DownloadVoice { key } => Event::Settings(SettingsEvent::Downloaded(
            key,
            Err(zbus::Error::Failure(why.to_string())),
        )),
        Order::DeleteVoice { key } => Event::Settings(SettingsEvent::Deleted(
            key,
            Err(zbus::Error::Failure(why.to_string())),
        )),
        // `account_error_text` lo dice con un texto fijo: `Failure` no es de D-Bus.
        Order::AccountStatus => Event::Settings(SettingsEvent::Accounts(Err(
            zbus::Error::Failure(why.to_string()),
        ))),
        Order::GoogleLogin { .. } => Event::Settings(SettingsEvent::LoginDone(Err(
            zbus::Error::Failure(why.to_string()),
        ))),
        Order::DisconnectGoogle { .. } => Event::Settings(SettingsEvent::Disconnected(Err(
            zbus::Error::Failure(why.to_string()),
        ))),
    };
    give(events, event);
}

async fn call(proxy: DayanaProxy<'static>, order: Order, events: mpsc::UnboundedSender<Event>) {
    let limit = limit_for(&order);
    let event = match order {
        Order::Send {
            text,
            new_session,
            resume,
            path,
            aloud,
        } => Event::Sent(
            proxy
                .send(&text, new_session, resume, &path, aloud)
                .await
                .map_err(dbus_error),
        ),
        Order::Dictate => Event::Dictated(
            timed_for(limit, proxy.dictate())
                .await
                .map_err(dictate_error),
        ),
        Order::Cancel => {
            Event::Cancelled(in_time(async { proxy.cancel().await.map_err(dbus_error) }).await)
        }
        Order::Answer { id, approve, .. } => Event::Answered(
            in_time(async { respond(&proxy, id, approve).await.map_err(answer_error) }).await,
        ),
        Order::SetMuted(muted) => Event::Muted(
            in_time(async {
                proxy
                    .set_muted(muted)
                    .await
                    .map(|()| true)
                    .map_err(dbus_error)
            })
            .await,
        ),
        Order::Reload => reloaded_event(timed_for(limit, proxy.reload_config()).await),
        Order::Dismiss { id, .. } => {
            Event::Dismissed(timed_for(limit, proxy.dismiss_alert(id)).await)
        }
        Order::PreviewVoice {
            voice,
            length_scale,
            noise_scale,
            noise_w,
        } => Event::Settings(SettingsEvent::Previewed(
            timed_for(
                limit,
                proxy.preview_voice(&voice, length_scale, noise_scale, noise_w),
            )
            .await,
        )),
        Order::VoiceCatalog => Event::Settings(SettingsEvent::Catalog(
            timed_for(limit, proxy.voice_catalog()).await,
        )),
        Order::DownloadVoice { key } => {
            let result = timed_for(limit, proxy.download_voice(&key)).await;
            Event::Settings(SettingsEvent::Downloaded(key, result))
        }
        Order::DeleteVoice { key } => {
            let result = timed_for(limit, proxy.delete_voice(&key)).await;
            Event::Settings(SettingsEvent::Deleted(key, result))
        }
        Order::AccountStatus => Event::Settings(SettingsEvent::Accounts(
            timed_for(limit, proxy.account_status()).await,
        )),
        Order::GoogleLogin {
            client_json, apps, ..
        } => {
            let apps: Vec<&str> = apps.iter().map(String::as_str).collect();
            let started =
                timed_for(CALL_TIMEOUT, proxy.start_google_login(&client_json, &apps)).await;
            let result = match started {
                Ok(url) => {
                    give(&events, Event::Settings(SettingsEvent::LoginUrl(url)));
                    timed_for(limit, proxy.finish_google_login()).await
                }
                Err(e) => Err(e),
            };
            Event::Settings(SettingsEvent::LoginDone(result))
        }
        Order::DisconnectGoogle { .. } => Event::Settings(SettingsEvent::Disconnected(
            timed_for(limit, proxy.disconnect_google()).await,
        )),
    };
    give(&events, event);
}

/// `call` con el plazo `limit`, para las llamadas que devuelven el error del bus tal cual:
/// agotarlo es un `NoReply`.
async fn timed_for<T>(
    limit: Duration,
    call: impl Future<Output = zbus::Result<T>>,
) -> zbus::Result<T> {
    tokio::time::timeout(limit, call).await.unwrap_or_else(|_| {
        Err(zbus::Error::FDO(Box::new(fdo::Error::NoReply(format!(
            "Dayana no contestó en {} s",
            limit.as_secs()
        )))))
    })
}

/// El plazo de [`timed_for`] para `order`: [`CATALOG_TIMEOUT`] y [`DOWNLOAD_TIMEOUT`] para buscar y
/// descargar voces, [`LOGIN_TIMEOUT`] y [`DISCONNECT_TIMEOUT`] para la cuenta de Google,
/// [`DICTATE_TIMEOUT`] para dictar y [`CALL_TIMEOUT`] para el resto. `Send` no lo usa (el plazo
/// lo lleva el demonio) y `Cancel`, `Answer` y `SetMuted` van por [`in_time`].
fn limit_for(order: &Order) -> Duration {
    match order {
        Order::VoiceCatalog => CATALOG_TIMEOUT,
        Order::DownloadVoice { .. } => DOWNLOAD_TIMEOUT,
        // El de `FinishGoogleLogin`; `StartGoogleLogin` va con `CALL_TIMEOUT`.
        Order::GoogleLogin { .. } => LOGIN_TIMEOUT,
        Order::DisconnectGoogle { .. } => DISCONNECT_TIMEOUT,
        Order::Dictate => DICTATE_TIMEOUT,
        Order::AccountStatus
        | Order::Send { .. }
        | Order::Cancel
        | Order::Answer { .. }
        | Order::Reload
        | Order::SetMuted(_)
        | Order::Dismiss { .. }
        | Order::PreviewVoice { .. }
        | Order::DeleteVoice { .. } => CALL_TIMEOUT,
    }
}

/// Un `AccessDenied` al contestar es que esta ventana no la abrió la isla (ADR-28): se dice cómo
/// abrir una que sí pueda. El `Failed` de [`UNVERIFIED_CALLER`] es que el demonio no pudo
/// comprobarla: se puede reintentar. El resto, como cualquier error del bus.
fn answer_error(e: zbus::Error) -> ClientError {
    match fdo::Error::from(e) {
        fdo::Error::AccessDenied(_) => ClientError::Unauthorized,
        fdo::Error::Failed(text) if text == UNVERIFIED_CALLER => ClientError::Unverified,
        other => fdo_error(other),
    }
}

/// [`CALL_TIMEOUT`]: un demonio colgado no deja a la ventana esperando sin aviso. Agotarlo no
/// dice que la orden no llegó: pudo aplicarse.
async fn in_time<F: Future<Output = Result<bool, ClientError>>>(
    call: F,
) -> Result<bool, ClientError> {
    tokio::time::timeout(CALL_TIMEOUT, call)
        .await
        .unwrap_or(Err(ClientError::Unconfirmed {
            secs: CALL_TIMEOUT.as_secs(),
        }))
}

async fn next<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_send_comes_back_as_sent_with_or_without_voice() {
        for aloud in [false, true] {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let order = Order::Send {
                text: "hola".into(),
                new_session: false,
                resume: 0,
                path: String::new(),
                aloud,
            };
            refuse(&tx, order, ClientError::NotRunning);
            assert!(matches!(rx.try_recv(), Ok(Event::Sent(Err(_)))));
        }
    }

    #[test]
    fn dictate_waits_past_the_listening_and_says_each_error_apart() {
        // PN4b: 60 s de escucha más 45 s de transcripción; el plazo de siempre la cortaría.
        assert!(limit_for(&Order::Dictate) > Duration::from_secs(105));
        let said = |e: fdo::Error| dictate_error(zbus::Error::FDO(Box::new(e)));
        // Cada variante, atada a su fragmento (no basta con que algún texto lo contenga).
        let cases = [
            (fdo::Error::LimitsExceeded("x".into()), "ocupada"),
            (fdo::Error::TimedOut("x".into()), "No te oí"),
            (fdo::Error::Disconnected("x".into()), "cancelado"),
            (
                fdo::Error::NotSupported("x".into()),
                "voz no está disponible",
            ),
            (fdo::Error::Failed("x".into()), "No se pudo transcribir"),
            // #77 / #102: el mismo texto que dice la voz (`ui_text::NO_MEMORY`).
            (fdo::Error::NoMemory("x".into()), NO_MEMORY),
        ];
        let mut all = Vec::new();
        for (error, fragment) in cases {
            let name = format!("{error:?}");
            let text = said(error);
            assert!(text.contains(fragment), "{name} → {text:?}");
            all.push(text);
        }
        assert_eq!(said(fdo::Error::NoMemory("x".into())), NO_MEMORY);
        let mut distinct = all.to_vec();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), all.len(), "{all:?}");
        // Sin demonio, el mensaje de siempre, en español.
        let gone = said(fdo::Error::NameHasNoOwner("x".into()));
        assert!(gone.starts_with("No se pudo dictar: "), "{gone}");
    }

    #[test]
    fn a_refused_preview_comes_back_as_a_settings_error() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let order = Order::PreviewVoice {
            voice: "v".into(),
            length_scale: 1.0,
            noise_scale: 0.667,
            noise_w: 0.8,
        };
        refuse(&tx, order, ClientError::NotRunning);
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Settings(SettingsEvent::Previewed(Err(_))))
        ));
    }

    #[test]
    fn a_dismiss_from_an_older_daemon_is_refused_and_never_sent() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        // Época vieja: no sale y la ventana recibe el rechazo de Entendido.
        assert!(admit(Order::Dismiss { id: 7, epoch: 1 }, 2, &tx).is_none());
        assert!(matches!(rx.try_recv(), Ok(Event::Dismissed(Err(_)))));
        // La misma época sale tal cual, sin avisar de nada.
        assert!(matches!(
            admit(Order::Dismiss { id: 7, epoch: 2 }, 2, &tx),
            Some(Order::Dismiss { id: 7, epoch: 2 })
        ));
        // Una respuesta vieja tampoco sale; lo que no depende del demonio sí.
        assert!(
            admit(
                Order::Answer {
                    id: 7,
                    approve: true,
                    epoch: 1
                },
                2,
                &tx
            )
            .is_none()
        );
        assert!(matches!(rx.try_recv(), Ok(Event::Answered(Err(_)))));
        assert!(matches!(admit(Order::Cancel, 2, &tx), Some(Order::Cancel)));
        assert!(rx.try_recv().is_err(), "nada más que avisar");
    }

    #[test]
    fn access_denied_on_an_answer_says_how_to_open_an_authorized_window() {
        // `fdo::Error::from` reconoce también el `MethodError` con el nombre de D-Bus.
        let boxed = zbus::Error::FDO(Box::new(fdo::Error::AccessDenied("x".into())));
        assert_eq!(answer_error(boxed), ClientError::Unauthorized);
        assert_eq!(
            ClientError::Unauthorized.to_string(),
            "Esta ventana no se abrió desde la isla: ciérrala y vuelve a abrirla desde la isla"
        );
        // No pudo comprobarla: otro texto, el de reintentar.
        let unverified = zbus::Error::FDO(Box::new(fdo::Error::Failed(UNVERIFIED_CALLER.into())));
        assert_eq!(answer_error(unverified), ClientError::Unverified);
        assert_eq!(
            ClientError::Unverified.to_string(),
            "Dayana no pudo comprobar la ventana; inténtalo de nuevo"
        );
        // Un `Failed` cualquiera sigue siendo el mensaje del demonio.
        let failed = zbus::Error::FDO(Box::new(fdo::Error::Failed("ningún proveedor".into())));
        assert_eq!(
            answer_error(failed),
            ClientError::Dbus("ningún proveedor".into())
        );
        // Otro error sigue la conversión de siempre.
        let other = zbus::Error::FDO(Box::new(fdo::Error::NoReply("x".into())));
        assert_eq!(
            answer_error(other),
            ClientError::Dbus("Dayana no respondió a tiempo".into())
        );
    }

    #[test]
    fn a_refused_voice_download_order_comes_back_as_a_settings_error() {
        let refused = |order: Order| {
            let (tx, mut rx) = mpsc::unbounded_channel();
            refuse(&tx, order, ClientError::NotRunning);
            let event = rx.try_recv();
            assert!(rx.try_recv().is_err(), "nada más que avisar");
            event
        };
        assert!(
            matches!(
                refused(Order::VoiceCatalog),
                Ok(Event::Settings(SettingsEvent::Catalog(Err(_))))
            ),
            "catálogo"
        );
        let key = || "es_ES-x".to_owned();
        assert!(
            matches!(
                refused(Order::DownloadVoice { key: key() }),
                Ok(Event::Settings(SettingsEvent::Downloaded(k, Err(_)))) if k == key()
            ),
            "descarga"
        );
        assert!(
            matches!(
                refused(Order::DeleteVoice { key: key() }),
                Ok(Event::Settings(SettingsEvent::Deleted(k, Err(_)))) if k == key()
            ),
            "borrado"
        );
    }

    #[test]
    fn the_catalog_and_the_download_have_their_own_limits() {
        assert_eq!(limit_for(&Order::VoiceCatalog), Duration::from_secs(35));
        let key = "es_ES-x".to_owned();
        assert_eq!(
            limit_for(&Order::DownloadVoice { key: key.clone() }),
            Duration::from_secs(16 * 60)
        );
        assert_eq!(limit_for(&Order::DeleteVoice { key }), CALL_TIMEOUT);
        assert_eq!(limit_for(&Order::Reload), CALL_TIMEOUT);
    }

    #[test]
    fn account_orders_have_their_limits_and_come_back_as_settings_errors() {
        let login = || Order::GoogleLogin {
            client_json: String::new(),
            apps: vec!["calendar".into()],
            epoch: 2,
        };
        assert!(limit_for(&login()) >= Duration::from_secs(5 * 60 + 25));
        assert!(limit_for(&Order::DisconnectGoogle { epoch: 2 }) > Duration::from_secs(25));
        assert_eq!(limit_for(&Order::AccountStatus), CALL_TIMEOUT);
        let refused = |order: Order| {
            let (tx, mut rx) = mpsc::unbounded_channel();
            refuse(&tx, order, ClientError::NotRunning);
            let event = rx.try_recv();
            assert!(rx.try_recv().is_err(), "nada más que avisar");
            event
        };
        assert!(matches!(
            refused(Order::AccountStatus),
            Ok(Event::Settings(SettingsEvent::Accounts(Err(_))))
        ));
        assert!(matches!(
            refused(login()),
            Ok(Event::Settings(SettingsEvent::LoginDone(Err(_))))
        ));
        assert!(matches!(
            refused(Order::DisconnectGoogle { epoch: 2 }),
            Ok(Event::Settings(SettingsEvent::Disconnected(Err(_))))
        ));
    }

    #[test]
    fn an_account_action_from_an_older_daemon_is_refused_and_never_sent() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let login = |epoch| Order::GoogleLogin {
            client_json: String::new(),
            apps: vec!["calendar".into()],
            epoch,
        };
        assert!(admit(login(1), 2, &tx).is_none());
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Settings(SettingsEvent::LoginDone(Err(_))))
        ));
        assert!(admit(Order::DisconnectGoogle { epoch: 1 }, 2, &tx).is_none());
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Settings(SettingsEvent::Disconnected(Err(_))))
        ));
        assert!(admit(login(2), 2, &tx).is_some());
        assert!(admit(Order::DisconnectGoogle { epoch: 2 }, 2, &tx).is_some());
        // Leer el estado no depende del demonio con el que se vio.
        assert!(admit(Order::AccountStatus, 2, &tx).is_some());
        assert!(rx.try_recv().is_err(), "nada más que avisar");
    }

    /// Un extremo de `UnixStream::pair()` como socket zbus ya autenticado (copia de `test_pipe.rs`
    /// del demonio: zbus no trae `p2p` en este proyecto ni `Socket` para `UnixStream` de tokio).
    #[derive(Debug)]
    struct Pipe(tokio::net::UnixStream);

    #[derive(Debug)]
    struct PipeRead(tokio::net::unix::OwnedReadHalf);

    #[derive(Debug)]
    struct PipeWrite(tokio::net::unix::OwnedWriteHalf);

    impl zbus::connection::socket::Socket for Pipe {
        type ReadHalf = PipeRead;
        type WriteHalf = PipeWrite;

        fn split(self) -> zbus::connection::socket::Split<PipeRead, PipeWrite> {
            let (read, write) = self.0.into_split();
            zbus::connection::socket::Split::new(PipeRead(read), PipeWrite(write))
        }
    }

    // Sin `AsyncReadExt` / `AsyncWriteExt`: la feature `io-util` de tokio no está en `dayana-ui`
    // (solo llega con el demonio en `--workspace`); se espera a que el socket esté listo.
    #[zbus::export::async_trait::async_trait]
    impl zbus::connection::socket::ReadHalf for PipeRead {
        async fn recvmsg(
            &mut self,
            buf: &mut [u8],
        ) -> std::io::Result<(usize, Vec<std::os::fd::OwnedFd>)> {
            loop {
                self.0.readable().await?;
                match self.0.try_read(buf) {
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    read => return read.map(|n| (n, vec![])),
                }
            }
        }
    }

    #[zbus::export::async_trait::async_trait]
    impl zbus::connection::socket::WriteHalf for PipeWrite {
        async fn sendmsg(
            &mut self,
            buf: &[u8],
            _fds: &[std::os::fd::BorrowedFd<'_>],
        ) -> std::io::Result<usize> {
            loop {
                self.0.writable().await?;
                match self.0.try_write(buf) {
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    written => return written,
                }
            }
        }

        // Soltar la mitad de escritura ya cierra ese lado del socket.
        async fn close(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// G2 de PN4c (PT): el demonio de mentira del cableado de `call`. Guarda la ruta de cada
    /// `Send` y contesta `Dictate` pasado [`CALL_TIMEOUT`]: solo llega si `call` usa el plazo
    /// propio del dictado.
    struct Fake {
        paths: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    /// Mismo nombre de interfaz que `dbus_api::INTERFACE` (un atributo no admite constantes).
    #[zbus::interface(name = "io.github.andresdvst.Dayana1")]
    impl Fake {
        async fn send(
            &self,
            _text: &str,
            _new_session: bool,
            _resume: u64,
            path: &str,
            _aloud: bool,
        ) -> u64 {
            self.paths.lock().expect("candado").push(path.to_owned());
            7
        }

        async fn dictate(&self) -> String {
            tokio::time::sleep(CALL_TIMEOUT + Duration::from_secs(1)).await;
            "hola".to_owned()
        }
    }

    // zbus de verdad sobre `UnixStream::pair()`, sin bus (CLAUDE.md §4). Tarda algo más de
    // `CALL_TIMEOUT` (11 s): sin `test-util` no se puede adelantar el reloj.
    #[tokio::test]
    async fn call_carries_the_path_and_dictates_past_the_usual_limit() {
        const GUID: &str = "0123456789abcdef0123456789abcdef";
        let (a, b) = tokio::net::UnixStream::pair().expect("par de sockets");
        let paths = std::sync::Arc::default();
        let fake = Fake {
            paths: std::sync::Arc::clone(&paths),
        };
        let server = zbus::connection::Builder::authenticated_socket(Pipe(a), GUID)
            .serve_at(dayana_common::dbus_api::OBJECT_PATH, fake)
            .build();
        let client = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID).build();
        let (_server, client) = tokio::try_join!(server, client).expect("conexiones");
        let proxy = DayanaProxy::builder(&client)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
            .expect("proxy");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let send = Order::Send {
            text: "mira".into(),
            new_session: false,
            resume: 0,
            path: "/home/u/foto.png".into(),
            aloud: false,
        };
        tokio::join!(
            call(proxy.clone(), send, tx.clone()),
            call(proxy, Order::Dictate, tx),
        );
        assert_eq!(
            *paths.lock().expect("candado"),
            vec!["/home/u/foto.png".to_owned()]
        );
        let mut sent = None;
        let mut dictated = None;
        while let Ok(event) = rx.try_recv() {
            match event {
                Event::Sent(r) => sent = Some(r),
                Event::Dictated(r) => dictated = Some(r),
                _ => panic!("solo se esperaban Sent y Dictated"),
            }
        }
        assert_eq!(sent, Some(Ok(7)));
        assert_eq!(dictated, Some(Ok("hola".to_owned())));
    }

    // Sin `tokio::time::pause`: pide la feature `test-util`, que `dayana-ui` no tiene y Cargo.toml
    // no se toca; con un plazo de 20 ms y una llamada que nunca acaba da lo mismo.
    #[test]
    fn timed_for_gives_no_reply_when_the_limit_runs_out() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build();
        let Ok(rt) = rt else {
            panic!("no se pudo crear el runtime de la prueba");
        };
        let limit = Duration::from_millis(20);
        // Si `timed_for` no cortara, la red de seguridad hace fallar la prueba en vez de colgarla.
        let hung = rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                timed_for(limit, std::future::pending::<zbus::Result<()>>()),
            )
            .await
        });
        let Ok(hung) = hung else {
            panic!("`timed_for` no cortó la llamada colgada");
        };
        let Err(e) = hung else {
            panic!("una llamada colgada no puede dar Ok");
        };
        assert!(matches!(fdo::Error::from(e), fdo::Error::NoReply(_)));
        // Una que acaba a tiempo da su valor tal cual, sin pasarla por el plazo.
        let fast = rt.block_on(timed_for(limit, async { Ok::<_, zbus::Error>(7) }));
        assert!(matches!(fast, Ok(7)));
    }
}
