//! Ventana de Windows de Dayana: conversación y tarjeta de aprobación (W-06b, ADR-63, RF-06.1).
//!
//! La tarjeta de aprobación vive en `card_host` (W-10a C2, #43), las pestañas Historial, Notas y
//! Registro, en `ui_pages` (W-11a #46, W-11b #47), y Ajustes, en `ui_settings` (W-11b); aquí queda
//! el marco de la ventana (conversación, Mica y enlace con el demonio).

use std::cell::RefCell;
use std::fmt;
use std::io;
use std::num::NonZeroIsize;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dayana_common::accent::Rgb;
use dayana_common::dbus_api::ApprovalWire;
use dayana_common::paths::Paths;
use dayana_win32::notify::MessageLoop;
use dayana_win32::{window_style, work_area};

use slint::{ComponentHandle, ModelRc, PlatformError, SharedString, Timer, VecModel, Weak};

pub(crate) use crate::card_host::hwnd_of;
use crate::card_host::{CardHost, impl_card_window};
use crate::pages::Resume;
use crate::settings::ReloadKind;
use crate::ui_settings::SettingsView;
use crate::{
    Activation, ApprovalAction, ApprovalState, ApprovalView, Event, Link, LinkError, MessageRole,
    SystemLook, look, window_ring,
};

/// El código de Slint va dentro de un módulo privado para no exponer sus tipos generados.
mod view {
    slint::slint! {
        // El estilo es Fluent por defecto; se fija aquí para que `SLINT_STYLE` en el entorno de
        // compilación no lo cambie.
        #[style = "fluent"]
        #[edition = "1.19"]
        import { Button, LineEdit, ListView, Palette, TabWidget } from "std-widgets.slint";
        import { ApprovalPanel } from "ui/card.slint";
        import { AccentRing, ActionsPage, AttachRow, ConfirmPanel, HistoryPage, ListRow, NotesPage, PageText, TurnRow } from "ui/pages.slint";
        import { AppRow, ProviderFields, Range, SettingsForm, SettingsPage } from "ui/settings.slint";
        export { AccentRing, AppRow, AttachRow, ListRow, PageText, ProviderFields, Range, SettingsForm, TurnRow }

        export struct Message { from-user: bool, is-error: bool, text: string }

        export component MainWindow inherits Window {
            title: "Dayana";
            min-width: 320px;
            min-height: 360px;
            preferred-width: 440px;
            preferred-height: 640px;
            // El mínimo, para ajustar la ventana al área de trabajo sin repetirlo en Rust (#122).
            out property <length> usable-width: self.min-width;
            out property <length> usable-height: self.min-height;
            // Con Mica activo el fondo es transparente y DWM pinta el material; si no, o con un tema de
            // contraste, color sólido.
            background: root.backdrop-active && !root.high-contrast ? Colors.transparent : Palette.background;
            in property <bool> high-contrast;

            in property <[Message]> messages;
            in property <bool> card-visible;
            in property <string> card-title;
            in property <string> card-text;
            // Una tarjeta nueva sube el número: el foco vuelve a «Cancelar» y el texto, al principio.
            in property <int> card-serial;
            // Aviso bajo el texto (sin entrada comprobable, falta bajar, pulsar de verdad).
            in property <string> card-note;
            // Solo visual: «Aprobar» se ve habilitado cuando Rust lo permite; la decisión es de Rust.
            in property <bool> approve-enabled;
            // Por qué la X no cierra mientras hay tarjeta (#113): sale bajo el aviso de la tarjeta y se borra con ella.
            in-out property <string> close-note;
            changed card-visible => {
                if (!root.card-visible) { root.close-note = ""; }
            }
            // Desplazamiento del texto de la tarjeta, para `ui_text::seen_all` (la regla vive en Rust).
            in-out property <length> scroll-value;
            in-out property <length> scroll-page;
            in-out property <length> scroll-upper;
            in-out property <bool> backdrop-active;
            // Tema actual (winit lo sigue por `AppsUseLightTheme` y `WM_SETTINGCHANGE`).
            out property <bool> dark: Palette.color-scheme == ColorScheme.dark;

            callback send-text(string);
            // x, y, ancho y alto del botón en píxeles lógicos de la ventana, y si tiene el foco.
            callback approve-clicked(float, float, float, float, bool);
            callback reject-clicked();
            // «Aprobar» ganó (true) o perdió (false) el foco del teclado.
            callback approve-focus-changed(bool);

            // Pestañas (W-11a, W-11b): 0 Conversación, 1 Historial, 2 Notas, 3 Registro, 4 Ajustes.
            in-out property <int> page;
            callback page-changed(int);
            changed page => { root.page-changed(root.page); }

            in property <[ListRow]> history-rows;
            in property <string> history-notice;
            in property <string> history-more;
            in property <string> reading-notice;
            in property <string> reading-more;
            in property <[TurnRow]> reading-turns;
            in property <bool> can-resume;
            callback history-picked(int);
            // «Retomar» (T8, #117): Rust mira qué sesión está elegida y salta a la conversación.
            callback resume-requested();

            in property <[ListRow]> note-rows;
            in property <string> notes-notice;
            in property <string> notes-more;
            in property <string> notes-status;
            in property <string> next-reminder;
            in property <bool> can-delete;
            in-out property <string> note-title;
            in-out property <string> note-body;
            in-out property <string> note-remind;
            in-out property <bool> note-about;
            callback note-picked(int);
            callback note-new();
            callback note-save();
            callback note-delete();

            in property <[ListRow]> action-rows;
            in property <string> actions-notice;
            in property <string> actions-more;
            in-out property <bool> only-critical;
            callback actions-filtered(bool);

            // La pregunta abierta antes de perder algo; sin título no hay pregunta.
            in property <string> ask-title;
            in property <string> ask-body;
            in property <string> ask-cancel;
            in property <string> ask-accept;
            callback ask-answered(bool);

            function submit() {
                if (input.text != "") {
                    root.send-text(input.text);
                    input.text = "";
                }
            }

            // Con una tarjeta o una pregunta, lo de debajo se oculta, no solo se tapa: así sale del orden
            // de Tab, del ratón y de UIA (RF-05), y no pierde lo escrito.
            Rectangle {
                visible: !root.card-visible && root.ask-title == "";

                TabWidget {
                    current-index <=> root.page;

                    Tab {
                        title: "Conversación";

                        VerticalLayout {
                            padding: 12px;
                            spacing: 8px;

                            list := ListView {
                                accessible-label: "Conversación con Dayana";
                                // Al llegar un mensaje, baja hasta el final.
                                changed content-height => {
                                    self.content-y = min(0px, self.visible-height - self.content-height);
                                }

                                for m in root.messages : Rectangle {
                                    background: m.from-user ? Palette.control-background : Palette.alternate-background;
                                    border-radius: 6px;
                                    accessible-role: text;
                                    accessible-label: (m.from-user ? "Tú: " : m.is-error ? "Error: " : "Dayana: ") + m.text;

                                    VerticalLayout {
                                        padding: 8px;
                                        Text {
                                            text: (m.from-user ? "Tú: " : m.is-error ? "Error: " : "Dayana: ") + m.text;
                                            wrap: word-wrap;
                                            color: Palette.foreground;
                                            accessible-role: none;
                                        }
                                    }
                                }
                            }

                            HorizontalLayout {
                                spacing: 8px;

                                input := LineEdit {
                                    enabled: !root.card-visible;
                                    placeholder-text: "Escribe un mensaje";
                                    accessible-role: text-input;
                                    accessible-label: "Mensaje para Dayana";
                                    accepted => { root.submit(); }
                                }

                                Button {
                                    text: "Enviar";
                                    primary: true;
                                    enabled: !root.card-visible;
                                    accessible-role: button;
                                    accessible-label: "Enviar mensaje";
                                    clicked => { root.submit(); }
                                }
                            }
                        }
                    }

                    Tab {
                        title: "Historial";

                        HistoryPage {
                            rows: root.history-rows;
                            list-notice: root.history-notice;
                            more: root.history-more;
                            reading-notice: root.reading-notice;
                            reading-more: root.reading-more;
                            turns: root.reading-turns;
                            can-resume: root.can-resume;
                            picked(index) => { root.history-picked(index); }
                            resume => { root.resume-requested(); }
                        }
                    }

                    Tab {
                        title: "Notas";

                        NotesPage {
                            rows: root.note-rows;
                            list-notice: root.notes-notice;
                            more: root.notes-more;
                            status: root.notes-status;
                            next-reminder: root.next-reminder;
                            can-delete: root.can-delete;
                            note-title <=> root.note-title;
                            note-body <=> root.note-body;
                            note-remind <=> root.note-remind;
                            note-about <=> root.note-about;
                            picked(index) => { root.note-picked(index); }
                            new-note => { root.note-new(); }
                            save => { root.note-save(); }
                            delete-note => { root.note-delete(); }
                        }
                    }

                    Tab {
                        title: "Registro";

                        ActionsPage {
                            rows: root.action-rows;
                            notice: root.actions-notice;
                            more: root.actions-more;
                            only-critical <=> root.only-critical;
                            filtered(on) => { root.actions-filtered(on); }
                        }
                    }

                    Tab {
                        title: "Ajustes";

                        // Con tarjeta no basta ocultarla: un desplegable abierto quedaría encima (RF-05).
                        // Lo escrito vive en `SettingsForm`.
                        if !root.card-visible : SettingsPage { }
                    }
                }
            }

            // Solo existe sin tarjeta: nunca queda encima de ella ni le quita el foco a «Cancelar».
            if root.ask-title != "" && !root.card-visible : ConfirmPanel {
                title: root.ask-title;
                body: root.ask-body;
                cancel-text: root.ask-cancel;
                accept-text: root.ask-accept;
                answered(accept) => { root.ask-answered(accept); }
            }

            // Tarjeta de aprobación: tapa la conversación y no deja pulsar nada de debajo.
            if root.card-visible : ApprovalPanel {
                card-title: root.card-title;
                card-text: root.card-text;
                card-serial: root.card-serial;
                card-note: root.close-note == "" ? root.card-note : root.card-note == "" ? root.close-note : root.card-note + "\n" + root.close-note;
                approve-enabled: root.approve-enabled;
                scroll-value <=> root.scroll-value;
                scroll-page <=> root.scroll-page;
                scroll-upper <=> root.scroll-upper;
                reject-clicked => { root.reject-clicked(); }
                approve-focus-changed(focused) => { root.approve-focus-changed(focused); }
                approve-clicked(x, y, w, h, focused) => { root.approve-clicked(x, y, w, h, focused); }
            }
        }
    }
}

use view::Message;
pub(crate) use view::{
    AccentRing, AppRow, AttachRow, ListRow, MainWindow, PageText, ProviderFields, Range,
    SettingsForm, TurnRow,
};

/// Quién escribe un mensaje de la conversación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sender {
    User,
    Dayana,
    /// Un fallo del turno o de la tubería, con otro rótulo.
    Error,
}

/// Fallo de la ventana (sin pantalla, sin controlador gráfico…). `Display` va a mano para no añadir
/// `thiserror` a este crate.
#[derive(Debug)]
pub struct UiError(PlatformError);

impl fmt::Display for UiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no se pudo mostrar la ventana: {}", self.0)
    }
}

impl std::error::Error for UiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl From<PlatformError> for UiError {
    fn from(error: PlatformError) -> Self {
        Self(error)
    }
}

impl_card_window!(MainWindow);

/// La ventana de Dayana. Se cierra el proceso al cerrarla (`run` vuelve).
pub struct DayanaWindow {
    window: MainWindow,
    messages: Rc<VecModel<Message>>,
    card: Rc<CardHost<MainWindow>>,
    /// La sesión que dejó «Retomar» y a la que irá lo próximo que se escriba (T8, #117).
    resume: Rc<RefCell<Resume>>,
}

impl DayanaWindow {
    pub fn new() -> Result<Self, UiError> {
        let window = MainWindow::new()?;
        let messages = Rc::new(VecModel::<Message>::default());
        window.set_messages(ModelRc::from(messages.clone()));
        let card = Rc::new(CardHost::new(window.as_weak()));
        let trust = card.clone();
        window.on_approve_focus_changed(move |gained| trust.on_approve_focus(gained));
        Ok(Self {
            window,
            messages,
            card,
            resume: Rc::default(),
        })
    }

    /// Texto enviado por el usuario. Se ignora el que solo tiene espacios.
    pub fn on_send_text(&self, mut f: impl FnMut(String) + 'static) {
        self.window.on_send_text(move |text| {
            if !text.trim().is_empty() {
                f(text.to_string());
            }
        });
    }

    /// «Aprobar» aceptado: id, *digest* de lo mostrado y cómo se activó (para el registro, RF-08.3).
    /// La tarjeta se oculta antes de llamar a `f`.
    pub fn on_approve(&self, mut f: impl FnMut(u64, [u8; 32], Activation) + 'static) {
        let card = self.card.clone();
        self.window.on_approve_clicked(move |x, y, w, h, focused| {
            if let Some((id, digest, activation)) = card.try_approve((x, y, w, h), focused) {
                card.hide();
                f(id, digest, activation);
            }
        });
    }

    /// «Cancelar» (siempre funciona): el id de la tarjeta. Se oculta antes de llamar a `f`.
    pub fn on_reject(&self, mut f: impl FnMut(u64) + 'static) {
        let card = self.card.clone();
        self.window.on_reject_clicked(move || {
            let id = card.card_id();
            card.hide();
            if let Some(id) = id {
                f(id);
            }
        });
    }

    /// Muestra la tarjeta de una aprobación normal; una nueva sustituye a la anterior. Cierra antes un
    /// menú nativo abierto (campos de texto, desplegable) para que no quede encima (#113, #120). `false` si no
    /// tiene vista (no es `Normal` o no trae id): no se muestra nada y quien llama decide.
    #[must_use = "con `false` no se mostró nada y quien llama debe decidir qué hacer"]
    pub fn show_approval(&self, wire: &ApprovalWire) -> bool {
        let shown = self.card.show_approval(wire);
        if shown {
            window_style::end_menu();
        }
        shown
    }

    /// Vuelve a mostrar una tarjeta que el servidor no aceptó al aprobar (D9): el retardo de «Aprobar»
    /// empieza otra vez y el error se ve bajo el texto.
    #[must_use = "con `false` no se mostró nada y quien llama debe decidir qué hacer"]
    pub fn show_approval_again(&self, wire: &ApprovalWire, error: &str) -> bool {
        let shown = self.card.show_approval_again(wire, error);
        if shown {
            window_style::end_menu();
        }
        shown
    }

    pub fn hide_card(&self) {
        self.card.hide();
    }

    /// Une las pestañas Historial, Notas y Registro con la base de `db_path`, la de Ajustes con los
    /// archivos de `paths`, y la pregunta al cerrar con algo sin guardar (W-11a, W-11b). Da la de
    /// Ajustes.
    fn attach_pages(&self, db_path: Option<PathBuf>, paths: Option<Paths>) -> Rc<SettingsView> {
        crate::ui_pages::attach(&self.window, db_path, paths, self.resume.clone())
    }

    /// Pinta el acento de `[ui]` con lo que dice Windows (W-11b, RF-06.9). La tarjeta de aprobación
    /// no cambia: sus controles son los de Slint.
    fn paint_accent(&self, accent: Option<&str>, look: &SystemLook) {
        let global = self.window.global::<AccentRing>();
        let ring = window_ring(accent, look);
        global.set_custom(ring.is_some());
        if let Some(ring) = ring {
            let color = |c: Rgb| slint::Color::from_rgb_u8(c.r, c.g, c.b);
            global.set_on_dark(color(ring.on_dark));
            global.set_on_light(color(ring.on_light));
        }
        self.window.set_high_contrast(look.high_contrast.is_some());
    }

    pub fn push_message(&self, sender: Sender, text: &str) {
        self.messages.push(Message {
            from_user: sender == Sender::User,
            is_error: sender == Sender::Error,
            text: SharedString::from(text),
        });
    }

    /// Muestra la ventana y corre hasta que se cierra.
    pub fn run(&self) -> Result<(), UiError> {
        self.window.show()?;
        // winit crea la ventana de verdad cuando arranca el bucle: el HWND aún no existe aquí.
        prepare_when_ready(self.window.as_weak(), 40);
        slint::run_event_loop()?;
        self.window.hide()?;
        Ok(())
    }
}

/// En cuanto la ventana nativa existe (ya con su tamaño y visible), la mete en el área de trabajo y pide
/// Mica. Cada fallo deja una línea a stderr; sin Mica queda el color sólido.
fn prepare_when_ready(window: Weak<MainWindow>, tries_left: u32) {
    let Some(strong) = window.upgrade() else {
        return;
    };
    match hwnd_of(strong.window()) {
        Some(hwnd) => {
            if let Err(error) = fit_on_screen(&strong, hwnd) {
                crate::diag!(
                    "dayana-win-ui: no se pudo ajustar la ventana a la pantalla ({error})"
                );
            }
            match window_style::set_backdrop(hwnd, strong.get_dark()) {
                Ok(()) => strong.set_backdrop_active(true),
                Err(error) => {
                    crate::diag!("dayana-win-ui: sin Mica, queda el color sólido ({error})")
                }
            }
        }
        None if tries_left > 0 => {
            Timer::single_shot(Duration::from_millis(25), move || {
                prepare_when_ready(window, tries_left - 1);
            });
        }
        None => crate::diag!("dayana-win-ui: sin HWND, queda sin ajustar y con el color sólido"),
    }
}

/// Si la ventana no cabe en el área de trabajo, la encoge (hasta su mínimo) y la recoloca (#122).
fn fit_on_screen(window: &MainWindow, hwnd: NonZeroIsize) -> io::Result<()> {
    let (left, top, right, bottom) = window_style::window_rect(hwnd)?;
    let client = window.window().size();
    let scale = window.window().scale_factor();
    // El mínimo exterior: el del área cliente a esta escala, más el marco y la barra de título.
    let outer = |min: f32, outer: i32, client: u32| {
        (min * scale).ceil() as i32 + outer - client.cast_signed()
    };
    let min = (
        outer(window.get_usable_width(), right - left, client.width),
        outer(window.get_usable_height(), bottom - top, client.height),
    );
    window_style::fit_to_work_area(hwnd, min)
}

/// Todo lo de la sesión con el demonio que vive en el hilo de la interfaz.
struct Session {
    window: DayanaWindow,
    link: RefCell<Box<dyn Link>>,
    /// La aprobación que está en pantalla y los `approve` en vuelo (W-10a C1: lógica pura en
    /// `approval_state`).
    approvals: RefCell<ApprovalState>,
    settings: Rc<SettingsView>,
    /// El último `[ui] accent` que mandó Dayana, para repintar cuando Windows cambia.
    accent: RefCell<Option<String>>,
}

thread_local! {
    /// Quién atiende los eventos del demonio; solo se toca en el hilo de la interfaz.
    static HANDLER: RefCell<Option<Rc<Session>>> = const { RefCell::new(None) };
}

impl Session {
    fn error(&self, text: &str) {
        self.window.push_message(Sender::Error, text);
    }

    fn repaint(&self) {
        let accent = self.accent.borrow();
        self.window.paint_accent(accent.as_deref(), &look::read());
    }

    fn on_event(&self, event: Event) {
        match event {
            Event::Approval(wire) => {
                let action = self.approvals.borrow_mut().on_approval(wire, |wire| {
                    // Sin vista (no es una aprobación normal, D10): no se pinta nada ni se puede aprobar.
                    ApprovalView::new(wire, Instant::now()).is_some()
                });
                match action {
                    ApprovalAction::Show(wire) => {
                        if !self.window.show_approval(&wire) {
                            self.window.hide_card();
                            self.approvals.borrow_mut().clear();
                        }
                    }
                    ApprovalAction::Hide => self.window.hide_card(),
                    // La misma tarjeta otra vez: no reinicia el retardo.
                    ApprovalAction::Ignore => {}
                    // `on_approval` nunca vuelve a mostrar ni da error suelto; eso es del `Reply`.
                    ApprovalAction::ShowAgain(_, _) | ApprovalAction::Error(_) => {}
                }
            }
            Event::Message { role, text } => {
                let sender = match role {
                    MessageRole::Assistant => Sender::Dayana,
                    MessageRole::Error => Sender::Error,
                };
                // El resultado del turno dice si «Retomar» prosperó (`Refused` llega como error).
                self.window
                    .resume
                    .borrow_mut()
                    .on_turn_result(matches!(role, MessageRole::Error));
                self.window.push_message(sender, &text);
            }
            Event::Reply { id, ok, error } => {
                // Un rechazo de `resume_session` deja la sesión pendiente (el error sale abajo).
                self.window.resume.borrow_mut().on_reply(id, ok);
                if self
                    .settings
                    .reload_answered(&self.window.window, id, ok, error.as_deref())
                {
                    return;
                }
                let action = self.approvals.borrow_mut().on_reply(id, ok, error);
                match action {
                    // Un `approve` rechazado deja la aprobación pendiente: vuelve con el error.
                    ApprovalAction::ShowAgain(wire, error) => {
                        if !self.window.show_approval_again(&wire, &error) {
                            self.approvals.borrow_mut().clear();
                            self.error(&error);
                        }
                    }
                    // Un `Reply` con error que no era de un `approve` nuestro: error suelto.
                    ApprovalAction::Error(error) => self.error(&error),
                    ApprovalAction::Ignore => {}
                    ApprovalAction::Show(_) | ApprovalAction::Hide => {}
                }
            }
            Event::Accent(accent) => {
                *self.accent.borrow_mut() = Some(accent);
                self.repaint();
            }
            // El estado, la posición y Meet son de la isla: la ventana no los pinta y sigue abierta.
            Event::State(_) | Event::IslandPosition(_) | Event::Meet(_) => {}
        }
    }

    fn on_closed(&self, error: &LinkError) {
        let note = self.settings.link_closed(&self.window.window, error);
        self.window.hide_card();
        self.approvals.borrow_mut().clear();
        self.error(&note);
    }
}

/// Muestra la ventana con el enlace ya comprobado y corre hasta que se cierra. La E/S es dúplex: otro
/// hilo espera los eventos en su asa (`Link::reader`) y los pinta con `invoke_from_event_loop`; las
/// llamadas salen desde aquí, sin esperar nunca a la tubería.
pub fn run_session(mut link: Box<dyn Link>) -> Result<(), UiError> {
    let initial = link.take_initial_approval();
    let reader = link.reader();
    let window = DayanaWindow::new()?;
    let settings = window.attach_pages(
        crate::ui_pages::default_db_path(),
        crate::ui_settings::default_paths(),
    );
    let session = Rc::new(Session {
        window,
        link: RefCell::new(link),
        approvals: RefCell::new(ApprovalState::new()),
        settings,
        accent: RefCell::default(),
    });
    // Débil: la sesión es dueña de la vista que guarda este aviso.
    let weak = Rc::downgrade(&session);
    session
        .settings
        .on_reload(move |kind| match weak.upgrade() {
            Some(session) => match kind {
                ReloadKind::Ui => session.link.borrow_mut().reload_ui(),
                ReloadKind::Config => session.link.borrow_mut().reload_config(),
            },
            None => Err(LinkError::Closed),
        });
    session.repaint();
    if let Some(wire) = initial {
        session.on_event(Event::Approval(Some(wire)));
    }

    let s = session.clone();
    session.window.on_send_text(move |text| {
        s.window.push_message(Sender::User, &text);
        let sent = s
            .window
            .resume
            .borrow_mut()
            .send(&mut **s.link.borrow_mut(), &text);
        if let Err(e) = sent {
            s.error(&e.to_string());
        }
    });
    let s = session.clone();
    session.window.on_approve(move |id, digest, _activation| {
        let sent = s.link.borrow_mut().approve(id, digest);
        match sent {
            Ok(call) => s.approvals.borrow_mut().note_approve_sent(call, id),
            Err(e) => s.error(&e.to_string()),
        }
    });
    let s = session.clone();
    session.window.on_reject(move |id| {
        if let Err(e) = s.link.borrow_mut().reject(id) {
            s.error(&e.to_string());
        }
    });

    HANDLER.with(|h| *h.borrow_mut() = Some(session.clone()));
    match reader {
        Some(reader) => spawn_reader(reader),
        None => session.error("No se pudo esperar a Dayana en segundo plano."),
    }
    let watcher = watch_settings();
    let result = session.window.run();
    if let Some(Err(e)) = watcher.map(MessageLoop::stop) {
        crate::diag!("dayana-win-ui: no se pudo dejar de vigilar los ajustes de Windows ({e})");
    }
    // El hilo de eventos sigue esperando en la tubería: al terminar el proceso se cierra solo.
    HANDLER.with(|h| *h.borrow_mut() = None);
    result
}

/// Repinta cuando cambian los ajustes de Windows (acento o tema de contraste). Sin vigilante la
/// ventana sigue: se repinta con cada acento que mande Dayana.
fn watch_settings() -> Option<MessageLoop> {
    let watched = work_area::watch(|| {
        let delivered = slint::invoke_from_event_loop(|| {
            // Se clona para no tener el préstamo tomado mientras se pinta.
            if let Some(session) = HANDLER.with(|h| h.borrow().clone()) {
                session.repaint();
            }
        });
        if let Err(e) = delivered {
            crate::diag!("dayana-win-ui: no se pudo repintar la ventana ({e})");
        }
    });
    match watched {
        Ok(watcher) => Some(watcher),
        Err(e) => {
            crate::diag!("dayana-win-ui: no se vigilan los ajustes de Windows ({e})");
            None
        }
    }
}

/// El hilo que espera eventos. Cada uno pasa al hilo de la interfaz por `invoke_from_event_loop`; un
/// fallo cierra el enlace y termina el hilo.
fn spawn_reader(mut reader: Box<dyn Link + Send>) {
    let spawned = std::thread::Builder::new()
        .name("dayana-eventos".to_owned())
        .spawn(move || {
            loop {
                let next = reader.next_event();
                let failed = next.as_ref().err().cloned();
                let delivered = slint::invoke_from_event_loop(move || {
                    HANDLER.with(|h| {
                        let Some(session) = h.borrow().clone() else {
                            return;
                        };
                        match next {
                            Ok(event) => session.on_event(event),
                            Err(error) => session.on_closed(&error),
                        }
                    });
                });
                // Sin bucle de eventos (la ventana se cerró) o con un fallo, no hay más que esperar.
                if failed.is_some() || delivered.is_err() {
                    return;
                }
            }
        });
    if let Err(e) = spawned {
        crate::diag!("dayana-win-ui: no se pudo lanzar el hilo de eventos ({e})");
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use dayana_common::ui_text::seen_all;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Key, Platform, WindowAdapter, WindowEvent};
    use slint::{ComponentHandle, PhysicalSize, PlatformError, Rgb8Pixel, SharedString};

    use super::{AccentRing, DayanaWindow, MainWindow, Session};
    use crate::{ApprovalState, Event, Link, LinkError};
    use dayana_common::dbus_api::ApprovalWire;

    struct Headless(Rc<MinimalSoftwareWindow>);

    impl Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(self.0.clone())
        }
    }

    struct NoLink;

    impl Link for NoLink {
        fn approve(&mut self, _id: u64, _digest: [u8; 32]) -> Result<u64, LinkError> {
            Err(LinkError::Closed)
        }
        fn reject(&mut self, _id: u64) -> Result<u64, LinkError> {
            Err(LinkError::Closed)
        }
        fn send_text(&mut self, _text: &str) -> Result<u64, LinkError> {
            Err(LinkError::Closed)
        }
        fn resume_session(&mut self, _id: i64, _text: &str) -> Result<u64, LinkError> {
            Err(LinkError::Closed)
        }
        fn reload_ui(&mut self) -> Result<u64, LinkError> {
            Err(LinkError::Closed)
        }
        fn reload_config(&mut self) -> Result<u64, LinkError> {
            Err(LinkError::Closed)
        }
        fn start_meet(&mut self, _pid: u32) -> Result<u64, LinkError> {
            Err(LinkError::Closed)
        }
        fn stop_meet(&mut self) -> Result<u64, LinkError> {
            Err(LinkError::Closed)
        }
        fn next_event(&mut self) -> Result<Event, LinkError> {
            Err(LinkError::Closed)
        }
        fn take_initial_approval(&mut self) -> Option<ApprovalWire> {
            None
        }
        fn reader(&self) -> Option<Box<dyn Link + Send>> {
            None
        }
    }

    /// W-11b (RF-06.9): el acento que manda Dayana llega a los marcos propios de la ventana.
    #[test]
    #[ignore = "necesita una fuente: en Wine, SLINT_DEFAULT_FONT=<archivo .ttf>"]
    fn the_accent_from_dayana_paints_our_frames() -> Result<(), Box<dyn std::error::Error>> {
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen)))?;
        let window = DayanaWindow::new()?;
        let settings = window.attach_pages(None, None);
        let session = Session {
            window,
            link: RefCell::new(Box::new(NoLink)),
            approvals: RefCell::new(ApprovalState::new()),
            settings,
            accent: RefCell::default(),
        };
        let ring = || session.window.window.global::<AccentRing>();
        assert!(!ring().get_custom(), "sin acento, el de Slint");
        session.on_event(Event::Accent("#38BDF8".to_owned()));
        assert!(ring().get_custom());
        assert_eq!(
            ring().get_on_dark(),
            slint::Color::from_rgb_u8(0x38, 0xBD, 0xF8)
        );
        session.on_event(Event::Accent("rojo".to_owned()));
        assert!(!ring().get_custom(), "uno que no se entiende no se pinta");
        Ok(())
    }

    /// RF-05, M10 (#43): el cableado de `ApprovalPanel` con `MainWindow`, sin pantalla: foco inicial
    /// en «Cancelar», desplazamiento que llega a Rust, geometría de «Aprobar» y aviso de foco.
    #[test]
    #[ignore = "necesita una fuente: en Wine, SLINT_DEFAULT_FONT=<archivo .ttf>"]
    fn approval_panel_wiring() -> Result<(), Box<dyn std::error::Error>> {
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen.clone())))?;
        let window = MainWindow::new()?;
        // El mínimo con el que se ajusta al área de trabajo (#122).
        assert_eq!(
            (window.get_usable_width(), window.get_usable_height()),
            (320.0, 360.0)
        );
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let l = log.clone();
        window.on_reject_clicked(move || l.borrow_mut().push("reject".into()));
        let l = log.clone();
        window.on_approve_focus_changed(move |f| l.borrow_mut().push(format!("focus {f}")));
        let l = log.clone();
        window.on_approve_clicked(move |x, y, w, h, f| {
            let inside = x > 0.0 && y > 0.0 && w > 0.0 && h > 0.0 && x + w < 440.0 && y + h < 640.0;
            l.borrow_mut().push(format!("approve {inside} {f}"));
        });
        screen.set_size(PhysicalSize::new(440, 640));
        window.show()?;
        let mut buffer = vec![Rgb8Pixel::default(); 440 * 640];
        let mut frame = || {
            for _ in 0..4 {
                slint::platform::update_timers_and_animations();
                screen.request_redraw();
                screen.draw_if_needed(|r| {
                    r.render(&mut buffer, 440);
                });
            }
        };
        let press = |key: Key| {
            let text = SharedString::from(key);
            let w = window.window();
            w.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            w.dispatch_event(WindowEvent::KeyReleased { text });
        };
        let seen = || {
            seen_all(
                window.get_scroll_value().into(),
                window.get_scroll_page().into(),
                window.get_scroll_upper().into(),
            )
        };
        let show = |text: &str| {
            window.set_card_text(text.into());
            window.set_card_serial(window.get_card_serial() + 1);
            window.set_card_visible(true);
        };
        window
            .window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        frame();

        show(&"línea\n".repeat(200));
        frame();
        assert!(window.get_scroll_page() > 0.0);
        assert!(window.get_scroll_upper() > window.get_scroll_page());
        assert!(!seen(), "un texto largo sin bajar no está visto");
        press(Key::Return);
        frame();
        assert_eq!(log.take(), ["reject"], "el foco empieza en «Cancelar»");

        window.set_approve_enabled(true);
        frame();
        press(Key::Tab);
        frame();
        press(Key::Return);
        frame();
        assert_eq!(log.take(), ["focus true", "approve true true"]);

        // Tarjeta nueva con la anterior a la vista: el foco vuelve a «Cancelar».
        show("corto");
        frame();
        assert!(seen(), "un texto corto se ve entero");
        press(Key::Return);
        frame();
        assert_eq!(log.take(), ["focus false", "reject"]);

        // Una tarjeta nueva tras ocultar la anterior.
        window.set_card_visible(false);
        frame();
        log.borrow_mut().clear();
        show(&"línea\n".repeat(200));
        frame();
        assert!(!seen());
        assert_eq!(window.get_scroll_value(), 0.0);
        press(Key::Return);
        frame();
        assert_eq!(log.take(), ["reject"]);
        Ok(())
    }
}
