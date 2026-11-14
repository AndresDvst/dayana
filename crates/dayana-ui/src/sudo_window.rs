//! `dayana-ui --sudo <id>` (F2-U12, RF-05.5, ADR-10): la ventana de administrador. Muestra el
//! comando exacto que el demonio ejecutará con `pkexec` y contesta `Approve` o `Reject` a la
//! aprobación `id`. La contraseña la pide después polkit y nunca pasa por aquí.
//!
//! D-Bus va en un hilo propio con tokio `current_thread`; GTK, en el principal. Se hablan con tres
//! canales de un solo uso: la petición (D-Bus → GTK), la decisión (GTK → D-Bus) y el final
//! (D-Bus → GTK).

use std::cell::{Cell, RefCell};
use std::future::poll_fn;
use std::num::NonZeroU64;
use std::pin::Pin;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use adw::prelude::*;
use dayana_common::dbus_api::{ApprovalWire, DayanaProxy};
use dayana_ui::{
    ClientError, RUN_DELAY, WindowAction, decision_for, expiry_text, is_own_sudo, one_line,
    outcome_text, packages_heading, packages_note, respond, strip_controls,
};
use gtk::{gdk, glib};
use tokio::sync::oneshot;
use zbus::export::futures_core::Stream;
use zbus::proxy::{OwnerChangedStream, PropertyStream};

use super::{dbus_error, verified_owner, warn};

/// Plazo para conectar, verificar al demonio y leer la petición; sin ella no hay ventana.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// Plazo para que el demonio conteste a `Approve` o `Reject`.
const RESPOND_TIMEOUT: Duration = Duration::from_secs(10);
/// Plazo para leer un cambio de `Approval`: mientras se lee, no se atiende la decisión.
const READ_TIMEOUT: Duration = Duration::from_secs(3);

/// Ancho natural máximo, en caracteres, de las etiquetas que se parten en líneas: con él no
/// ensanchan la ventana más allá de sus 520 px (margen y relleno incluidos).
const WRAP_CHARS: i32 = 60;

/// Texto accesible y de ayuda de la X: cerrar no es neutro, es rechazar.
const CLOSE_LABEL: &str = "Cerrar (equivale a cancelar)";

/// Lo que muestra la ventana, leído del demonio antes de crearla.
struct Request {
    argv: String,
    why: String,
    packages: Vec<String>,
    /// Segundos Unix, de la propiedad `Approval`.
    expires_at: i64,
}

/// Cómo acaba el hilo de D-Bus con la ventana ya abierta.
enum End {
    /// Se envió la decisión; dentro, la respuesta del demonio o el fallo al enviarla.
    Sent(Result<bool, ClientError>),
    /// La aprobación pendiente ya no es la de esta ventana: resuelta, caducada u otra.
    Gone,
    /// El demonio se desconectó del bus: ya no hay a quién contestar.
    DaemonGone,
}

/// Lo que el hilo de D-Bus sigue vigilando con la ventana abierta.
struct Session {
    proxy: DayanaProxy<'static>,
    changes: PropertyStream<'static, ApprovalWire>,
    owner: OwnerChangedStream<'static>,
}

/// Abre la ventana de la aprobación `id` y espera a que se decida o deje de hacer falta. El
/// demonio rechaza la aprobación al ver terminar la ventana sin contestar y no mira el código, que
/// es solo informativo:
///
/// | Código | Cuándo |
/// |---|---|
/// | 0 | la respuesta se aplicó (`Approve`/`Reject` dio `true`) o la aprobación ya no es la suya |
/// | 1 | sin ventana: falló el arranque (bus, verificación, otra aprobación, plazo, sin pantalla) |
/// | 1 | con ventana: la respuesta no se aplicó (`false`), no llegó o el demonio se desconectó |
pub fn run(id: NonZeroU64) -> ExitCode {
    let (ready_tx, ready_rx) = oneshot::channel();
    let (decision_tx, decision_rx) = oneshot::channel();
    let (end_tx, end_rx) = oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("dayana-ui-dbus".into())
        .spawn(move || dbus_thread(id, ready_tx, decision_rx, end_tx));
    // El hilo queda suelto: termina solo tras enviar el final, o con el proceso.
    if let Err(e) = spawned {
        warn(&format!("no se pudo crear el hilo de D-Bus: {e}"));
        return ExitCode::FAILURE;
    }
    // Sin la petición entera no se crea la ventana: nada a medias que se pueda aprobar.
    let request = match ready_rx.blocking_recv() {
        Ok(Ok(request)) => request,
        Ok(Err(e)) => {
            warn(&e.to_string());
            return ExitCode::FAILURE;
        }
        Err(_) => {
            warn("el hilo de D-Bus terminó sin dar la petición");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = adw::init() {
        warn(&format!(
            "no se pudo abrir la ventana (¿hay pantalla?): {e}"
        ));
        return ExitCode::FAILURE;
    }
    show(&request, decision_tx, end_rx)
}

/// Muestra la ventana y corre el bucle de GTK hasta que llega el final del hilo de D-Bus.
fn show(
    request: &Request,
    decision: oneshot::Sender<bool>,
    end: oneshot::Receiver<End>,
) -> ExitCode {
    let ui = build(request);
    let main_loop = glib::MainLoop::new(None, false);
    let code = Rc::new(Cell::new(ExitCode::FAILURE));
    let gate = Rc::new(Gate {
        window: ui.window.downgrade(),
        run: ui.run.downgrade(),
        cancel: ui.cancel.downgrade(),
        active_since: Cell::new(None),
        pending: RefCell::new(Some(decision)),
    });

    // «Ejecutar» solo se arma con la ventana activa: al perder el foco se desarma y la cuenta
    // vuelve a empezar al recuperarlo (SEC M1). Un clic para traerla al frente no ejecuta nada.
    ui.window.connect_is_active_notify({
        let gate = gate.clone();
        move |window| {
            if window.is_active() {
                gate.active_since.set(Some(Instant::now()));
                arm_run(gate.clone(), RUN_DELAY);
            } else {
                gate.active_since.set(None);
                gate.set_run_sensitive(false);
            }
        }
    });
    ui.run.connect_clicked({
        let gate = gate.clone();
        move |_| gate.decide(WindowAction::Run)
    });
    ui.cancel.connect_clicked({
        let gate = gate.clone();
        move |_| gate.decide(WindowAction::Cancel)
    });
    ui.close.connect_clicked({
        let window = ui.window.downgrade();
        move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        }
    });
    // La X, Escape y el gestor de ventanas pasan por aquí: cerrar sin decidir es rechazar.
    ui.window.connect_close_request({
        let gate = gate.clone();
        move |_| {
            gate.decide(WindowAction::Close);
            glib::Propagation::Proceed
        }
    });
    let escape = gtk::ShortcutController::new();
    // En la fase de captura, para que ningún hijo con el foco se quede la tecla.
    escape.set_propagation_phase(gtk::PropagationPhase::Capture);
    escape.add_shortcut(gtk::Shortcut::new(
        Some(gtk::KeyvalTrigger::new(
            gdk::Key::Escape,
            gdk::ModifierType::empty(),
        )),
        Some(gtk::NamedAction::new("window.close")),
    ));
    ui.window.add_controller(escape);

    // La cuenta atrás es solo visual: el plazo real lo lleva el demonio, que cierra la ventana.
    glib::timeout_add_local(Duration::from_secs(1), {
        let (expiry, expires_at) = (ui.expiry.clone(), request.expires_at);
        move || {
            expiry.set_text(&expiry_text(expires_at, now_unix()));
            glib::ControlFlow::Continue
        }
    });

    glib::spawn_future_local({
        let (main_loop, code, gate) = (main_loop.clone(), code.clone(), gate.clone());
        async move {
            let exit = match end.await {
                Ok(End::Sent(sent)) => {
                    if let Some(text) = outcome_text(&sent) {
                        warn(&text);
                    }
                    // Solo una respuesta aplicada es un éxito; `Ok(false)` no resolvió nada.
                    if sent == Ok(true) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Ok(End::Gone) => ExitCode::SUCCESS,
                Ok(End::DaemonGone) => {
                    warn("Dayana se cerró antes de la respuesta; no se envió nada");
                    ExitCode::FAILURE
                }
                Err(_) => {
                    warn("el hilo de D-Bus terminó sin avisar; no se envió nada a Dayana");
                    ExitCode::FAILURE
                }
            };
            // A partir de aquí nada puede contar como respuesta: ni un clic ni el cierre.
            drop(gate.pending.borrow_mut().take());
            code.set(exit);
            // Al salir del bucle termina el proceso, y con él la ventana.
            main_loop.quit();
        }
    });

    ui.window.present();
    main_loop.run();
    code.get()
}

/// Lo que decide qué hace cada gesto: la ventana, desde cuándo está activa y la decisión aún sin
/// tomar. Los widgets van por referencia débil, sin ciclos entre ellos y sus señales.
struct Gate {
    window: glib::WeakRef<adw::Window>,
    run: glib::WeakRef<gtk::Button>,
    cancel: glib::WeakRef<gtk::Button>,
    /// Desde cuándo está activa la ventana; `None` mientras no lo está.
    active_since: Cell<Option<Instant>>,
    /// La decisión sale una sola vez: quien la toma deja `None`.
    pending: RefCell<Option<oneshot::Sender<bool>>>,
}

impl Gate {
    fn verdict(&self, action: WindowAction) -> Option<bool> {
        let active = self.window.upgrade().is_some_and(|w| w.is_active());
        let since = self.active_since.get().map(|at| at.elapsed());
        decision_for(action, active, since)
    }

    fn set_run_sensitive(&self, sensitive: bool) {
        if let Some(run) = self.run.upgrade() {
            run.set_sensitive(sensitive);
        }
    }

    /// Responde según [`decision_for`], una sola vez; después los dos botones quedan desactivados.
    fn decide(&self, action: WindowAction) {
        let Some(approve) = self.verdict(action) else {
            return;
        };
        let Some(tx) = self.pending.borrow_mut().take() else {
            return;
        };
        self.set_run_sensitive(false);
        if let Some(cancel) = self.cancel.upgrade() {
            cancel.set_sensitive(false);
        }
        // Si el hilo de D-Bus ya terminó, su final está en camino y cierra la ventana.
        if tx.send(approve).is_err() {
            warn("la respuesta no llegó al hilo de D-Bus; no se envió nada a Dayana");
        }
    }
}

/// Activa «Ejecutar» dentro de `wait` si [`decision_for`] lo permite entonces. Un temporizador de
/// una activación anterior no activa nada antes de tiempo, porque se mira el instante de la última.
/// GLib cuenta el plazo desde el inicio de la iteración del bucle y puede llegar unos milisegundos
/// antes: entonces se vuelve a armar con lo que falta.
fn arm_run(gate: Rc<Gate>, wait: Duration) {
    glib::timeout_add_local_once(wait, move || {
        if gate.pending.borrow().is_none() {
            return;
        }
        if gate.verdict(WindowAction::Run) == Some(true) {
            gate.set_run_sensitive(true);
        } else if let Some(left) = gate
            .active_since
            .get()
            .and_then(|at| RUN_DELAY.checked_sub(at.elapsed()))
            .filter(|left| !left.is_zero())
        {
            arm_run(gate, left);
        }
    });
}

/// Los widgets que hay que tocar después de construir la ventana.
struct Ui {
    window: adw::Window,
    run: gtk::Button,
    cancel: gtk::Button,
    close: gtk::Button,
    expiry: gtk::Label,
}

/// La ventana según el mockup (`docs/mockup/Aprobacion-sudo.dc.html`), solo con clases de
/// libadwaita. Todo el texto de fuera va en etiquetas de texto plano, sin markup ni mnemónicos.
fn build(request: &Request) -> Ui {
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .margin_top(20)
        .margin_bottom(18)
        .margin_start(24)
        .margin_end(24)
        .build();

    // Cabecera: también sirve para arrastrar la ventana, que no lleva barra de título.
    let close = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text(CLOSE_LABEL)
        .valign(gtk::Align::Start)
        .css_classes(["circular"])
        .build();
    close.update_property(&[gtk::accessible::Property::Label(CLOSE_LABEL)]);
    let title = text(
        "Dayana quiere ejecutar un comando como administrador",
        &["title-4"],
    );
    title.set_wrap(true);
    title.set_hexpand(true);
    let top = row(12);
    let warning = icon("dialog-warning-symbolic", 32, &["warning"]);
    // Arriba, junto a la primera línea del título aunque este ocupe dos.
    warning.set_valign(gtk::Align::Start);
    top.append(&warning);
    top.append(&title);
    top.append(&close);
    body.append(&gtk::WindowHandle::builder().child(&top).build());

    // El comando se ve siempre entero (SEC A1): se parte por cualquier carácter, sin scroll que
    // esconda el final. El demonio lo limita a 512 caracteres para que quepa en la pantalla.
    let command = text(&one_line(&request.argv), &["monospace"]);
    command.set_selectable(true);
    command.set_wrap(true);
    command.set_wrap_mode(gtk::pango::WrapMode::Char);
    command.set_max_width_chars(WRAP_CHARS);
    // Espacios visibles solo al dibujar: un corte en un espacio no confunde uno y dos argumentos.
    let attrs = gtk::pango::AttrList::new();
    attrs.insert(gtk::pango::AttrInt::new_show(gtk::pango::ShowFlags::SPACES));
    command.set_attributes(Some(&attrs));
    pad(&command);
    let command_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .css_classes(["card"])
        .build();
    command_box.append(&command);
    body.append(&section(
        &heading("Comando exacto"),
        &[command_box.upcast()],
    ));

    if !request.packages.is_empty() {
        let names: Vec<String> = request.packages.iter().map(|p| one_line(p)).collect();
        let list = text(&names.join("\n"), &["monospace"]);
        list.set_selectable(true);
        list.set_wrap(true);
        list.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        // Muchos paquetes no deben empujar los botones fuera de la pantalla.
        let list_box = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .max_content_height(120)
            .propagate_natural_height(true)
            .build();
        let note = text(&packages_note(names.len()), &["caption", "dim-label"]);
        body.append(&section(
            &heading(packages_heading(&one_line(&request.argv))),
            &[list_box.upcast(), note.upcast()],
        ));
    }

    // La explicación la escribe el modelo: se dice, y no se le da más peso que al comando.
    let why_heading = row(8);
    why_heading.append(&heading("Explicación de Dayana"));
    why_heading.append(&text("escrita por la IA", &["caption-heading", "accent"]));
    let why = strip_controls(&request.why);
    let why = if why.trim().is_empty() {
        text("Dayana no dio ninguna explicación.", &["dim-label"])
    } else {
        text(&why, &[])
    };
    why.set_wrap(true);
    why.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    why.set_max_width_chars(WRAP_CHARS);
    pad(&why);
    let why_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .css_classes(["card"])
        .build();
    why_box.append(&why);
    body.append(&section(&why_heading, &[why_box.upcast()]));

    let polkit = row(10);
    polkit.append(&icon("system-lock-screen-symbolic", 16, &[]));
    let polkit_text = text(
        "Después, el sistema te pedirá tu contraseña. Dayana no la ve.",
        &[],
    );
    polkit_text.set_wrap(true);
    polkit.append(&polkit_text);
    body.append(&polkit);

    let cancel = gtk::Button::builder()
        .label("Cancelar")
        .hexpand(true)
        .build();
    let run = gtk::Button::builder()
        .label("Ejecutar")
        .hexpand(true)
        .sensitive(false)
        .css_classes(["destructive-action"])
        .build();
    let buttons = row(12);
    buttons.set_homogeneous(true);
    buttons.append(&cancel);
    buttons.append(&run);
    body.append(&buttons);

    let expiry = text(
        &expiry_text(request.expires_at, now_unix()),
        &["caption", "dim-label", "numeric"],
    );
    let footer = row(6);
    footer.set_halign(gtk::Align::Center);
    footer.append(&icon("alarm-symbolic", 13, &["dim-label"]));
    footer.append(&expiry);
    body.append(&footer);

    let window = adw::Window::builder()
        .title("Aprobación de administrador")
        .default_width(520)
        .content(&body)
        .build();
    // Un Intro sin mirar, o tecleado para otra ventana, cancela: nunca ejecuta.
    window.set_default_widget(Some(&cancel));
    GtkWindowExt::set_focus(&window, Some(&cancel));
    Ui {
        window,
        run,
        cancel,
        close,
        expiry,
    }
}

/// Etiqueta de texto plano alineada a la izquierda; `use_markup` y `use_underline` a `false` a
/// propósito, aunque sean los valores por defecto: el texto puede venir del modelo.
fn text(label: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(label)
        .use_markup(false)
        .use_underline(false)
        .xalign(0.0)
        .css_classes(classes.to_vec())
        .build()
}

fn heading(label: &str) -> gtk::Label {
    text(label, &["caption-heading", "dim-label"])
}

fn icon(name: &str, size: i32, classes: &[&str]) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(name)
        .pixel_size(size)
        .css_classes(classes.to_vec())
        .build()
}

fn row(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

/// Un título y su contenido, en columna.
fn section(title: &impl IsA<gtk::Widget>, content: &[gtk::Widget]) -> gtk::Box {
    let section = gtk::Box::new(gtk::Orientation::Vertical, 6);
    section.append(title);
    for widget in content {
        section.append(widget);
    }
    section
}

/// Margen interior de una etiqueta dentro de su tarjeta.
fn pad(label: &gtk::Label) {
    label.set_margin_top(10);
    label.set_margin_bottom(10);
    label.set_margin_start(12);
    label.set_margin_end(12);
}

/// Segundos Unix de ahora. Un reloj anterior a 1970 da 0, y uno que no cabe en `i64`, el máximo:
/// los dos son valores por defecto a propósito, porque la cuenta atrás solo informa (el plazo real
/// lo lleva el demonio) y un error aquí no puede aprobar ni rechazar nada.
fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Hilo de D-Bus: arranca la sesión, da la petición a GTK, vigila la aprobación y envía la
/// decisión.
fn dbus_thread(
    id: NonZeroU64,
    ready: oneshot::Sender<Result<Request, ClientError>>,
    decision: oneshot::Receiver<bool>,
    end: oneshot::Sender<End>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            give(
                ready,
                Err(ClientError::Dbus(format!("no se pudo iniciar tokio: {e}"))),
            );
            return;
        }
    };
    rt.block_on(async move {
        let session = match tokio::time::timeout(OPEN_TIMEOUT, open(id)).await {
            Ok(Ok((session, request))) => {
                give(ready, Ok(request));
                session
            }
            Ok(Err(e)) => {
                give(ready, Err(e));
                return;
            }
            Err(_) => {
                give(
                    ready,
                    Err(ClientError::Dbus(format!(
                        "Dayana no dio la petición en {} s",
                        OPEN_TIMEOUT.as_secs()
                    ))),
                );
                return;
            }
        };
        give(end, watch(session, id, decision).await);
    });
}

/// Envía `value` al hilo principal. Si ya no espera, el proceso está terminando y no queda nadie
/// a quien avisar salvo stderr.
fn give<T>(tx: oneshot::Sender<T>, value: T) {
    if tx.send(value).is_err() {
        warn("el hilo principal ya no esperaba al de D-Bus");
    }
}

/// Conecta, comprueba que el dueño del nombre es el `dayana` hermano y lee la petición `id`, solo
/// si es la aprobación `sudo` pendiente.
async fn open(id: NonZeroU64) -> Result<(Session, Request), ClientError> {
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| ClientError::Dbus(format!("no se pudo conectar al bus de sesión: {e}")))?;
    let owner = verified_owner(&conn).await?;
    // Destino = nombre único verificado: ni las respuestas ni los cambios pueden venir de otro
    // proceso aunque el nombre conocido cambie de dueño.
    let proxy = DayanaProxy::builder(&conn)
        .destination(owner)
        .build()
        .await
        .map_err(dbus_error)?;
    // Las dos suscripciones, antes de leer: un cambio o una desconexión entre medias no se pierde.
    let owner = proxy
        .inner()
        .receive_owner_changed()
        .await
        .map_err(dbus_error)?;
    let changes = proxy.receive_approval_changed().await;
    let view = proxy.approval().await.map_err(dbus_error)?;
    if !is_own_sudo(view.id, &view.kind, id) {
        return Err(ClientError::Dbus(format!(
            "la aprobación {id} ya no está pendiente o no es de administrador"
        )));
    }
    let (argv, why, packages) = proxy.get_sudo_request(id.get()).await.map_err(dbus_error)?;
    let request = Request {
        argv,
        why,
        packages,
        expires_at: view.expires_at,
    };
    Ok((
        Session {
            proxy,
            changes,
            owner,
        },
        request,
    ))
}

/// Espera la decisión de GTK y la envía, salvo que antes la aprobación deje de ser la suya o el
/// demonio se vaya.
async fn watch(session: Session, id: NonZeroU64, mut decision: oneshot::Receiver<bool>) -> End {
    let Session {
        proxy,
        mut changes,
        mut owner,
    } = session;
    loop {
        tokio::select! {
            // La decisión, primero: si llega a la vez que un cambio, se envía y decide el demonio.
            biased;
            answer = &mut decision => {
                // Sin decisión, GTK soltó el canal porque ya está saliendo: no se envía nada y el
                // demonio rechaza al ver terminar la ventana.
                let Ok(approve) = answer else {
                    return End::Gone;
                };
                return End::Sent(respond_in_time(&proxy, id, approve).await);
            }
            change = next(&mut changes) => {
                // El primero es el valor actual, que ya se comprobó al abrir. zbus no cierra este
                // flujo mientras siga la conexión: si termina, ya no hay a quién contestar.
                let Some(change) = change else {
                    return End::DaemonGone;
                };
                match tokio::time::timeout(READ_TIMEOUT, change.get()).await {
                    Ok(Ok(view)) if is_own_sudo(view.id, &view.kind, id) => {}
                    Ok(Ok(_)) => return End::Gone,
                    // Un valor ilegible o lento no cierra la ventana: el siguiente puede leerse.
                    Ok(Err(e)) => warn(&format!(
                        "no se pudo leer un cambio de la aprobación pendiente ({})",
                        dbus_error(e)
                    )),
                    Err(_) => warn(&format!(
                        "un cambio de la aprobación pendiente no se pudo leer en {} s",
                        READ_TIMEOUT.as_secs()
                    )),
                }
            }
            // Con un nombre único de destino, cualquier aviso es que el demonio se desconectó.
            _ = next(&mut owner) => return End::DaemonGone,
        }
    }
}

/// `Approve` o `Reject` con [`RESPOND_TIMEOUT`]: un demonio colgado no deja la ventana abierta.
async fn respond_in_time(
    proxy: &DayanaProxy<'_>,
    id: NonZeroU64,
    approve: bool,
) -> Result<bool, ClientError> {
    // Sin traducir el `AccessDenied`: a esta la lanza el demonio y la reconoce por su PID registrado.
    match tokio::time::timeout(RESPOND_TIMEOUT, respond(proxy, id.get(), approve)).await {
        Ok(sent) => sent.map_err(dbus_error),
        Err(_) => Err(ClientError::Dbus(format!(
            "Dayana no confirmó la respuesta en {} s",
            RESPOND_TIMEOUT.as_secs()
        ))),
    }
}

async fn next<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}
