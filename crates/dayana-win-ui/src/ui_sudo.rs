//! La ventana de administrador `--sudo <id>` (W-08a, #38, RF-05, RF-05.5, ADR-66): solo la tarjeta de SU
//! petición, con el `.exe`, sus parámetros exactos, «Cancelar» y «Aprobar» (las mismas guardas que la
//! ventana, en `card_host`). Al aprobar manda el *digest* de lo mostrado. Sale cuando la petición se
//! resuelve, deja de ser la suya o se cae la tubería; salir sin aprobar la rechaza el demonio.

use std::cell::RefCell;
use std::num::{NonZeroIsize, NonZeroU64};
use std::rc::Rc;
use std::time::{Duration, Instant};

use dayana_win32::window_style;
use slint::{ComponentHandle, PlatformError, Timer, Weak};

use crate::card_host::{CardHost, hwnd_of, impl_card_window};
use crate::ui::UiError;
use crate::{ApprovalAction, ApprovalState, ApprovalView, Event, Link};

/// El código de Slint va dentro de un módulo privado para no exponer sus tipos generados.
mod view {
    slint::slint! {
        #[style = "fluent"]
        #[edition = "1.19"]
        import { Palette } from "std-widgets.slint";
        import { ApprovalPanel } from "ui/card.slint";

        export component SudoWindow inherits Window {
            title: "Dayana · Permiso de administrador";
            always-on-top: true;
            min-width: 360px;
            min-height: 360px;
            preferred-width: 480px;
            preferred-height: 480px;
            background: Palette.background;

            in property <bool> card-visible;
            in property <string> card-title;
            in property <string> card-text;
            in property <int> card-serial;
            in property <string> card-note;
            in property <bool> approve-enabled;
            in-out property <length> scroll-value;
            in-out property <length> scroll-page;
            in-out property <length> scroll-upper;

            callback reject-clicked();
            callback approve-clicked(float, float, float, float, bool);
            callback approve-focus-changed(bool);

            if root.card-visible : ApprovalPanel {
                card-title: root.card-title;
                card-text: root.card-text;
                card-serial: root.card-serial;
                card-note: root.card-note;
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

use view::SudoWindow;

impl_card_window!(SudoWindow);

/// Cuántas veces (cada 25 ms) se espera a que exista la ventana nativa para traerla al frente.
const FRONT_TRIES: u32 = 40;

struct Session {
    own: NonZeroU64,
    card: Rc<CardHost<SudoWindow>>,
    link: RefCell<Box<dyn Link>>,
    approvals: RefCell<ApprovalState>,
}

thread_local! {
    /// Quién atiende los eventos del demonio; solo se toca en el hilo de la interfaz.
    static HANDLER: RefCell<Option<Rc<Session>>> = const { RefCell::new(None) };
}

impl Session {
    /// `false`: ya no hay nada que aprobar aquí y la ventana se cierra.
    fn on_event(&self, event: Event) -> bool {
        let action = match event {
            Event::Approval(wire) => self.approvals.borrow_mut().on_approval(wire, |wire| {
                ApprovalView::sudo(wire, self.own, Instant::now()).is_some()
            }),
            Event::Reply { id, ok, error } => self.approvals.borrow_mut().on_reply(id, ok, error),
            // El texto del turno y lo de la isla no son de esta ventana.
            _ => return true,
        };
        match action {
            ApprovalAction::Show(wire) => self.card.show_approval(&wire),
            ApprovalAction::ShowAgain(wire, error) => self.card.show_approval_again(&wire, &error),
            ApprovalAction::Ignore => true,
            ApprovalAction::Hide => false,
            ApprovalAction::Error(error) => {
                crate::diag!("dayana-win-ui: Dayana no aceptó la petición ({error})");
                false
            }
        }
    }
}

/// Cierra la ventana: el proceso sale y el demonio rechaza lo que siga pendiente.
fn quit() {
    if let Err(e) = slint::quit_event_loop() {
        crate::diag!("dayana-win-ui: no se pudo cerrar la ventana ({e})");
    }
}

/// Muestra la ventana de la petición `own` y corre hasta que se resuelve o se cierra.
pub fn run(mut link: Box<dyn Link>, own: NonZeroU64) -> Result<(), UiError> {
    let initial = link.take_initial_approval();
    // Sin asa para otro hilo no llegaría la resolución: mejor salir (y que se rechace).
    let reader = link.reader().ok_or_else(|| {
        UiError::from(PlatformError::Other(
            "no se pudo esperar a Dayana en segundo plano".to_owned(),
        ))
    })?;
    let window = SudoWindow::new()?;
    let session = Rc::new(Session {
        own,
        card: Rc::new(CardHost::for_sudo(window.as_weak(), own)),
        link: RefCell::new(link),
        approvals: RefCell::new(ApprovalState::new()),
    });
    // Sin su petición no hay nada que enseñar.
    if !session.on_event(Event::Approval(initial)) {
        return Ok(());
    }

    let s = session.clone();
    window.on_approve_focus_changed(move |gained| s.card.on_approve_focus(gained));
    let s = session.clone();
    window.on_approve_clicked(move |x, y, w, h, focused| {
        if let Some((id, digest, _activation)) = s.card.try_approve((x, y, w, h), focused) {
            s.card.hide();
            let sent = s.link.borrow_mut().approve(id, digest);
            match sent {
                Ok(call) => s.approvals.borrow_mut().note_approve_sent(call, id),
                Err(e) => {
                    crate::diag!("dayana-win-ui: no se pudo aprobar ({e})");
                    quit();
                }
            }
        }
    });
    let s = session.clone();
    window.on_reject_clicked(move || {
        let id = s.card.card_id();
        s.card.hide();
        let sent = id.map(|id| s.link.borrow_mut().reject(id));
        // Se espera a que el demonio la resuelva; si no se pudo mandar, salir también la rechaza.
        if let Some(Err(e)) = sent {
            crate::diag!("dayana-win-ui: no se pudo cancelar ({e})");
            quit();
        }
    });

    HANDLER.with(|h| *h.borrow_mut() = Some(session.clone()));
    spawn_reader(reader)?;
    window.show()?;
    front_when_ready(window.as_weak(), FRONT_TRIES);
    let result = slint::run_event_loop();
    HANDLER.with(|h| *h.borrow_mut() = None);
    result.map_err(UiError::from)
}

/// El hilo que espera eventos y los pasa al de la interfaz; un fallo de la tubería cierra la ventana.
fn spawn_reader(mut reader: Box<dyn Link + Send>) -> Result<(), UiError> {
    std::thread::Builder::new()
        .name("dayana-eventos".to_owned())
        .spawn(move || {
            loop {
                let next = reader.next_event();
                let failed = next.is_err();
                let delivered = slint::invoke_from_event_loop(move || {
                    let keep = HANDLER.with(|h| {
                        let session = h.borrow().clone();
                        match (session, next) {
                            (Some(session), Ok(event)) => session.on_event(event),
                            (_, Err(error)) => {
                                crate::diag!("dayana-win-ui: {error}");
                                false
                            }
                            (None, _) => false,
                        }
                    });
                    if !keep {
                        quit();
                    }
                });
                if failed || delivered.is_err() {
                    return;
                }
            }
        })
        .map(drop)
        .map_err(|e| UiError::from(PlatformError::Other(e.to_string())))
}

/// Trae la ventana al frente en cuanto existe. Si Windows no deja, queda encima (`always-on-top`) y un
/// clic la activa.
fn front_when_ready(window: Weak<SudoWindow>, tries_left: u32) {
    let Some(strong) = window.upgrade() else {
        return;
    };
    match hwnd_of(strong.window()) {
        Some(hwnd) => front(hwnd),
        None if tries_left > 0 => {
            Timer::single_shot(Duration::from_millis(25), move || {
                front_when_ready(window, tries_left - 1);
            });
        }
        None => crate::diag!("dayana-win-ui: sin HWND, no se trae al frente"),
    }
}

fn front(hwnd: NonZeroIsize) {
    if let Err(error) = window_style::bring_to_front(hwnd) {
        crate::diag!("dayana-win-ui: no se pudo traer al frente ({error})");
    }
}
