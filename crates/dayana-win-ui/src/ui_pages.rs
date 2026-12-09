//! W-11a (#46) y W-11b (#47), RF-06.1, RF-08, ADR-63: une las pestañas Historial, Notas y Registro
//! de `ui/pages.slint` con los modelos de [`crate::pages`], conecta Ajustes ([`crate::ui_settings`])
//! y pregunta antes de cerrar con algo sin guardar. Solo existe en Windows.
//!
//! RF-05: con una tarjeta de aprobación a la vista las páginas están ocultas y, además, nada de aquí
//! hace efecto aunque algo las active por UIA.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use dayana_common::paths::Paths;
use dayana_common::ui_views::{
    ABOUT_USER_LABEL, ABOUT_USER_NOTICE, ACTIONS_ONLY_CRITICAL_LABEL, NOTE_BODY_A11Y,
    NOTE_NEW_LABEL, NOTE_REMIND_A11Y, NOTE_REMIND_PLACEHOLDER, NOTE_TITLE_A11Y,
    NOTE_TITLE_PLACEHOLDER, NoteForm, RESUME_LABEL, RESUME_TOOLTIP,
};
use dayana_win32::{KnownFolder, known_folder};
use slint::{CloseRequestResponse, ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};

use crate::pages::{self, Actions, Confirm, History, Notes, Reading, Resume, TurnBlock};
use crate::settings::DISCARD_QUESTION;
use crate::ui::{AttachRow, ListRow, MainWindow, PageText, TurnRow};
use crate::ui_settings::{self, SettingsView};

/// Las pestañas, en el orden de `MainWindow`.
const HISTORY_PAGE: i32 = 1;
const NOTES_PAGE: i32 = 2;
const ACTIONS_PAGE: i32 = 3;
const SETTINGS_PAGE: i32 = 4;

/// Lo que se dice bajo la tarjeta cuando la X no cierra porque hay algo sin guardar (#113).
const CLOSE_HELD_NOTE: &str = "La ventana no se cierra todavía: hay cambios sin guardar. \
     Contesta esta aprobación y te preguntaré qué hacer.";

/// La base del demonio; `None` (y las páginas lo dicen) si Windows no da la carpeta.
pub(crate) fn default_db_path() -> Option<PathBuf> {
    match known_folder(KnownFolder::LocalAppData) {
        Ok(local) => Some(pages::db_path(&local)),
        Err(e) => {
            crate::diag!("dayana-win-ui: no se sabe dónde está la base de datos ({e})");
            None
        }
    }
}

struct Pages {
    db_path: Option<PathBuf>,
    history: RefCell<History>,
    notes: RefCell<Notes>,
    actions: RefCell<Actions>,
    history_rows: Rc<VecModel<ListRow>>,
    turns: Rc<VecModel<TurnRow>>,
    note_rows: Rc<VecModel<ListRow>>,
    action_rows: Rc<VecModel<ListRow>>,
    settings: Rc<SettingsView>,
    /// Se quiso cerrar con cambios sin guardar en Ajustes y falta la respuesta.
    discard_asked: Cell<bool>,
}

/// Pone los textos y los avisos de las páginas en `window`. Cada pestaña se relee al entrar en ella.
/// Da la de Ajustes, que necesita la conexión con Dayana para aplicar lo guardado.
pub(crate) fn attach(
    window: &MainWindow,
    db_path: Option<PathBuf>,
    paths: Option<Paths>,
    resume: Rc<RefCell<Resume>>,
) -> Rc<SettingsView> {
    let text = window.global::<PageText>();
    text.set_new_note(NOTE_NEW_LABEL.into());
    text.set_title_placeholder(NOTE_TITLE_PLACEHOLDER.into());
    text.set_title_label(NOTE_TITLE_A11Y.into());
    text.set_body_label(NOTE_BODY_A11Y.into());
    text.set_remind_placeholder(NOTE_REMIND_PLACEHOLDER.into());
    text.set_remind_label(NOTE_REMIND_A11Y.into());
    text.set_about_label(ABOUT_USER_LABEL.into());
    text.set_about_notice(ABOUT_USER_NOTICE.into());
    text.set_only_critical_label(ACTIONS_ONLY_CRITICAL_LABEL.into());
    text.set_resume_label(RESUME_LABEL.into());
    text.set_resume_hint(RESUME_TOOLTIP.into());

    let pages = Rc::new(Pages {
        history: RefCell::new(History::new(db_path.clone())),
        notes: RefCell::new(Notes::new(db_path.clone())),
        actions: RefCell::new(Actions::new(db_path.clone())),
        db_path,
        history_rows: Rc::default(),
        turns: Rc::default(),
        note_rows: Rc::default(),
        action_rows: Rc::default(),
        settings: ui_settings::attach(window, paths),
        discard_asked: Cell::new(false),
    });
    window.set_history_rows(ModelRc::from(pages.history_rows.clone()));
    window.set_reading_turns(ModelRc::from(pages.turns.clone()));
    window.set_note_rows(ModelRc::from(pages.note_rows.clone()));
    window.set_action_rows(ModelRc::from(pages.action_rows.clone()));
    pages.paint_history(window);
    pages.paint_notes(window, &pages.notes.borrow());
    let settings = pages.settings.clone();

    let (p, weak) = (pages.clone(), window.as_weak());
    window.on_page_changed(move |page| {
        let Some(window) = without_card(&weak) else {
            return;
        };
        match page {
            HISTORY_PAGE => {
                let today = pages::today(p.db_path.as_deref());
                p.history.borrow_mut().reload(&today);
                p.paint_history(&window);
            }
            NOTES_PAGE => p.on_notes(&window, Notes::reload),
            ACTIONS_PAGE => p.on_actions(&window, Actions::reload),
            SETTINGS_PAGE => p.settings.enter(&window),
            _ => {}
        }
    });

    let (p, weak) = (pages.clone(), window.as_weak());
    window.on_actions_filtered(move |on| {
        if let Some(window) = without_card(&weak) {
            p.on_actions(&window, |actions| actions.set_only_critical(on));
        }
    });

    let (p, weak) = (pages.clone(), window.as_weak());
    window.on_history_picked(move |index| {
        let Some(window) = without_card(&weak) else {
            return;
        };
        let id = row(index, p.history.borrow().rows()).map(|r| r.id);
        if let Some(id) = id {
            let today = pages::today(p.db_path.as_deref());
            p.history.borrow_mut().select(id, &today);
            p.paint_history(&window);
        }
    });

    // «Retomar»: lo que se escriba a continuación va a la sesión elegida, así que se salta a la conversación.
    let (p, weak) = (pages.clone(), window.as_weak());
    window.on_resume_requested(move || {
        let Some(window) = without_card(&weak) else {
            return;
        };
        if let Some(id) = p.history.borrow().resumable() {
            resume.borrow_mut().choose(id);
            window.set_page(0);
        }
    });

    let (p, weak) = (pages.clone(), window.as_weak());
    window.on_note_picked(move |index| {
        if let Some(window) = without_card(&weak) {
            p.on_notes(&window, |notes| {
                if let Some(id) = row(index, notes.rows()).map(|r| r.id) {
                    notes.select(id);
                }
            });
        }
    });
    let (p, weak) = (pages.clone(), window.as_weak());
    window.on_note_new(move || {
        if let Some(window) = without_card(&weak) {
            p.on_notes(&window, Notes::new_note);
        }
    });
    let (p, weak) = (pages.clone(), window.as_weak());
    window.on_note_save(move || {
        if let Some(window) = without_card(&weak) {
            p.on_notes(&window, Notes::save);
        }
    });
    let (p, weak) = (pages.clone(), window.as_weak());
    window.on_note_delete(move || {
        if let Some(window) = without_card(&weak) {
            p.on_notes(&window, Notes::request_delete);
        }
    });
    let (p, weak) = (pages.clone(), window.as_weak());
    window.on_ask_answered(move |accept| {
        let Some(window) = without_card(&weak) else {
            return;
        };
        let mut close = false;
        if p.discard_asked.replace(false) {
            close = accept;
            p.on_notes(&window, |_| {});
        } else {
            p.on_notes(&window, |notes| close = notes.answer(accept));
        }
        if close && let Err(e) = window.hide() {
            crate::diag!("dayana-win-ui: no se pudo cerrar la ventana ({e})");
        }
    });

    // También con una tarjeta a la vista: lo escrito no se pierde, y la pregunta sale al contestarla.
    let weak = window.as_weak();
    window.window().on_close_requested(move || {
        let Some(window) = weak.upgrade() else {
            return CloseRequestResponse::HideWindow;
        };
        // Como en GTK, una sola pregunta si lo que se perdería está en Ajustes (y quizá en Notas).
        if pages.settings.has_unsaved(&window) {
            pages.discard_asked.set(true);
            pages.on_notes(&window, |_| {});
            hold_note(&window);
            return CloseRequestResponse::KeepWindowShown;
        }
        let mut close = true;
        pages.on_notes(&window, |notes| close = notes.request_close());
        if close {
            CloseRequestResponse::HideWindow
        } else {
            window.set_page(NOTES_PAGE);
            hold_note(&window);
            CloseRequestResponse::KeepWindowShown
        }
    });
    settings
}

/// Con una tarjeta a la vista la pregunta de descartar no se ve: se dice por qué no se cerró.
fn hold_note(window: &MainWindow) {
    if window.get_card_visible() {
        window.set_close_note(CLOSE_HELD_NOTE.into());
    }
}

/// La ventana, solo si no hay una tarjeta de aprobación a la vista (RF-05).
pub(crate) fn without_card(window: &Weak<MainWindow>) -> Option<MainWindow> {
    window.upgrade().filter(|w| !w.get_card_visible())
}

/// La fila `index` de Slint; un índice negativo (`.ok()`) o de más no es ninguna.
fn row<T>(index: i32, rows: &[T]) -> Option<&T> {
    usize::try_from(index).ok().and_then(|i| rows.get(i))
}

/// Cambia solo las filas distintas: recrearlas todas le quitaría el foco a la que se acaba de elegir.
fn replace<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    if model.row_count() != rows.len() {
        model.set_vec(rows);
        return;
    }
    for (i, new) in rows.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&new) {
            model.set_row_data(i, new);
        }
    }
}

/// Un aviso que puede no estar: vacío es «sin aviso».
fn shared(text: Option<&str>) -> SharedString {
    text.map(SharedString::from).unwrap_or_default()
}

impl Pages {
    /// Pasa al modelo lo escrito, hace `action` y vuelve a pintar la página.
    fn on_notes(&self, window: &MainWindow, action: impl FnOnce(&mut Notes)) {
        let mut notes = self.notes.borrow_mut();
        notes.edit(NoteForm {
            title: window.get_note_title().into(),
            body: window.get_note_body().into(),
            remind: window.get_note_remind().into(),
            about_user: window.get_note_about(),
        });
        action(&mut notes);
        self.paint_notes(window, &notes);
    }

    /// Hace `action` en el Registro y lo vuelve a pintar.
    fn on_actions(&self, window: &MainWindow, action: impl FnOnce(&mut Actions)) {
        let mut actions = self.actions.borrow_mut();
        action(&mut actions);
        let rows = actions.rows().iter().map(|a| ListRow {
            title: a.title.as_str().into(),
            detail: a.detail.as_str().into(),
            selected: false,
        });
        replace(&self.action_rows, rows.collect());
        window.set_actions_notice(shared(actions.notice()));
        window.set_actions_more(shared(actions.more()));
        window.set_only_critical(actions.only_critical());
    }

    fn paint_history(&self, window: &MainWindow) {
        let history = self.history.borrow();
        let rows = history.rows().iter().map(|r| ListRow {
            title: r.title.as_str().into(),
            detail: match &r.continues {
                Some(from) => format!("{} · {from}", r.preview).into(),
                None => r.preview.as_str().into(),
            },
            selected: history.selected() == Some(r.id),
        });
        replace(&self.history_rows, rows.collect());
        window.set_history_notice(shared(history.list_notice()));
        window.set_history_more(shared(history.more()));
        window.set_can_resume(history.resumable().is_some());
        let (notice, more, turns) = match history.reading() {
            Reading::Notice(notice) => (Some(notice.as_str()), None, &[][..]),
            Reading::Turns { more, turns } => (None, more.as_deref(), turns.as_slice()),
        };
        window.set_reading_notice(shared(notice));
        window.set_reading_more(shared(more));
        let turns = turns.iter().map(|turn| {
            let TurnBlock {
                from_user,
                head,
                attachments,
                body,
                spoken,
            } = turn.block();
            let attachments: Vec<AttachRow> = attachments
                .into_iter()
                .map(|(glyph, line)| AttachRow {
                    glyph: glyph.into(),
                    line: line.into(),
                })
                .collect();
            TurnRow {
                from_user,
                head: head.into(),
                attachments: ModelRc::new(VecModel::from(attachments)),
                body: body.into(),
                spoken: spoken.into(),
            }
        });
        replace(&self.turns, turns.collect());
    }

    fn paint_notes(&self, window: &MainWindow, notes: &Notes) {
        let rows = notes.rows().iter().map(|n| ListRow {
            title: n.title.as_str().into(),
            detail: n.subtitle.as_str().into(),
            selected: notes.editing() == Some(n.id),
        });
        replace(&self.note_rows, rows.collect());
        window.set_notes_notice(shared(notes.list_notice()));
        window.set_notes_more(shared(notes.more()));
        window.set_notes_status(notes.status().into());
        window.set_next_reminder(notes.next_reminder().into());
        window.set_can_delete(notes.editing().is_some());
        let form = notes.form();
        window.set_note_title(form.title.as_str().into());
        window.set_note_body(form.body.as_str().into());
        window.set_note_remind(form.remind.as_str().into());
        window.set_note_about(form.about_user);
        let ask: Option<Confirm> = if self.discard_asked.get() {
            Some(DISCARD_QUESTION)
        } else {
            notes.confirm()
        };
        window.set_ask_body(shared(ask.map(|a| a.body)));
        window.set_ask_cancel(shared(ask.map(|a| a.cancel)));
        window.set_ask_accept(shared(ask.map(|a| a.accept)));
        window.set_ask_title(shared(ask.map(|a| a.title)));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use dayana_common::db::{
        Approval, ApprovedBy, Channel, Db, NewAction, NewNote, NoteSource, Outcome,
    };
    use dayana_common::ui_views::{ACTIONS_NONE, NOTE_DELETE_TITLE};
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
    use slint::{
        ComponentHandle, LogicalPosition, Model, PhysicalSize, PlatformError, Rgb8Pixel,
        SharedString,
    };

    use super::{ACTIONS_PAGE, HISTORY_PAGE, MainWindow, NOTES_PAGE, attach};
    use crate::pages::Resume;

    struct Headless(Rc<MinimalSoftwareWindow>);

    impl Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(self.0.clone())
        }
    }

    /// Una acción de solo lectura o, con `approval`, una que la pidió.
    fn act(db: &Db, approval: Approval) -> Result<(), dayana_common::db::DbError> {
        db.insert_action(&NewAction {
            ts: "2026-11-17 10:00",
            session_id: None,
            tool: "run_command",
            summary: "ls",
            detail_json: None,
            risk: "critico",
            needs_approval: approval != Approval::NotRequired,
            approval,
            outcome: Outcome::Ok,
            exit_code: None,
            duration_ms: None,
        })
        .map(drop)
    }

    /// Lo que se ve de las páginas; no cambia mientras haya una tarjeta.
    fn seen(window: &MainWindow) -> (Vec<SharedString>, [bool; 4], [usize; 2]) {
        (
            vec![
                window.get_note_title(),
                window.get_note_body(),
                window.get_note_remind(),
                window.get_notes_status(),
                window.get_ask_title(),
                window.get_reading_notice(),
                window.get_actions_notice(),
            ],
            [
                window.get_note_about(),
                window.get_can_delete(),
                window.window().is_visible(),
                window.get_only_critical(),
            ],
            [
                window.get_reading_turns().row_count(),
                window.get_action_rows().row_count(),
            ],
        )
    }

    /// RF-05, RNF-04 (#46): sin pantalla. Con una tarjeta no se llega a las páginas ni se activa nada
    /// de ellas; borrar y cerrar preguntan con el foco en «Cancelar»; cambiar de pestaña conserva lo
    /// escrito.
    #[test]
    #[ignore = "necesita una fuente: en Wine, SLINT_DEFAULT_FONT=<archivo .ttf>"]
    fn pages_wiring() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("dayana.db");
        let db = Db::open(&path)?;
        db.insert_note(&NewNote {
            created_at: "2026-11-17 16:03",
            title: "pan",
            body: "",
            remind_local: None,
            source: NoteSource::Window,
            about_user: false,
        })?;
        let session = db.insert_session("2026-11-17 10:00", Channel::Text, "sys", "[]", None)?;
        db.insert_turn(
            session,
            1,
            "user",
            r#"[{"type":"text","data":"hola"}]"#,
            None,
            "2026-11-17 10:00",
        )?;
        act(&db, Approval::NotRequired)?;

        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen.clone())))?;
        let window = MainWindow::new()?;
        let resume = Rc::new(RefCell::new(Resume::default()));
        attach(&window, Some(path), None, resume.clone());
        let rejected = Rc::new(Cell::new(0));
        let r = rejected.clone();
        window.on_reject_clicked(move || r.set(r.get() + 1));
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
        let send = |text: SharedString| {
            let w = window.window();
            w.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            w.dispatch_event(WindowEvent::KeyReleased { text });
        };
        let press = |key: Key| send(key.into());
        let click_everywhere = || {
            let button = PointerEventButton::Left;
            for x in (10_u16..440).step_by(30) {
                for y in (10_u16..640).step_by(20) {
                    let position = LogicalPosition::new(x.into(), y.into());
                    let w = window.window();
                    w.dispatch_event(WindowEvent::PointerPressed { position, button });
                    w.dispatch_event(WindowEvent::PointerReleased { position, button });
                }
            }
        };
        window
            .window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        frame();

        window.set_page(HISTORY_PAGE);
        frame();
        assert_eq!(window.get_history_rows().row_count(), 1);
        assert!(!window.get_can_resume(), "sin elegir no hay qué retomar");
        // «Retomar»: deja la sesión pendiente y salta a la conversación (T8, #117).
        window.invoke_history_picked(0);
        frame();
        assert!(window.get_can_resume());
        window.invoke_resume_requested();
        assert_eq!(window.get_page(), 0);
        assert_eq!(resume.borrow().pending(), Some(session));
        resume.replace(Resume::default());
        window.set_page(HISTORY_PAGE);
        window.set_page(NOTES_PAGE);
        frame();
        assert_eq!(window.get_note_rows().row_count(), 1);

        // El Registro se relee al entrar, y al interruptor se llega y se cambia con el teclado.
        window.set_page(ACTIONS_PAGE);
        frame();
        assert_eq!(window.get_action_rows().row_count(), 1);
        for _ in 0..20 {
            if window.get_only_critical() {
                break;
            }
            press(Key::Tab);
            frame();
            send(" ".into());
            frame();
            window.set_page(ACTIONS_PAGE);
            frame();
        }
        assert!(window.get_only_critical(), "con Tab se llega al filtro");
        assert_eq!(window.get_action_rows().row_count(), 0);
        assert_ne!(window.get_actions_notice(), "");
        assert_ne!(window.get_actions_notice(), ACTIONS_NONE);
        window.invoke_actions_filtered(false);
        assert!(!window.get_only_critical());
        assert_eq!(window.get_action_rows().row_count(), 1);
        window.set_page(NOTES_PAGE);
        frame();

        // Sin tarjeta, el teclado llega a la lista: elige la nota con Tab e Intro.
        for _ in 0..20 {
            if window.get_can_delete() {
                break;
            }
            press(Key::Tab);
            frame();
            press(Key::Return);
            // Intro en la barra de pestañas cambia de pestaña: se vuelve a Notas.
            window.set_page(NOTES_PAGE);
            frame();
        }
        assert!(window.get_can_delete(), "con Tab se elige una nota");
        assert_eq!(window.get_note_title(), "pan");

        // Borrar pregunta, y el foco empieza en «Cancelar».
        for (keys, left) in [
            (&[Key::Return][..], 1),
            (&[Key::Escape][..], 1),
            (&[Key::Tab, Key::Tab, Key::Return][..], 1),
            (&[Key::Tab, Key::Return][..], 0),
        ] {
            window.invoke_note_delete();
            assert_eq!(window.get_ask_title(), NOTE_DELETE_TITLE);
            frame();
            for key in keys {
                press(*key);
                frame();
            }
            assert_eq!(window.get_ask_title(), "", "{keys:?}");
            assert_eq!(db.window_notes()?.rows.len(), left, "{keys:?}");
        }

        // Escribir en el editor, cambiar de pestaña y volver.
        for _ in 0..20 {
            press(Key::Tab);
            frame();
            send("z".into());
            frame();
            if window.get_note_title() == "z" {
                break;
            }
        }
        assert_eq!(window.get_note_title(), "z", "con Tab se llega al título");
        for page in [0, HISTORY_PAGE, NOTES_PAGE] {
            window.set_page(page);
            frame();
        }
        assert_eq!(window.get_note_title(), "z");

        // Guardar, con los cuatro campos distintos: cada uno llega a su columna y vuelve a su campo.
        let wrote: (SharedString, SharedString, SharedString, bool) = (
            "Compra".into(),
            "leche y azúcar\nmañana, ñandú".into(),
            "2099-03-04 05:06".into(),
            true,
        );
        let fields = || {
            (
                window.get_note_title(),
                window.get_note_body(),
                window.get_note_remind(),
                window.get_note_about(),
            )
        };
        window.set_note_title(wrote.0.clone());
        window.set_note_body(wrote.1.clone());
        window.set_note_remind(wrote.2.clone());
        window.set_note_about(wrote.3);
        window.invoke_note_save();
        let rows = db.window_notes()?.rows;
        assert_eq!(rows.len(), 1, "{}", window.get_notes_status());
        assert_eq!(rows[0].title, wrote.0.as_str());
        assert_eq!(rows[0].body, wrote.1.as_str());
        assert_eq!(rows[0].remind_local.as_deref(), Some(wrote.2.as_str()));
        assert_eq!(rows[0].about_user, wrote.3);
        window.invoke_note_new();
        assert_eq!(fields(), Default::default());
        window.invoke_note_picked(0);
        assert_eq!(fields(), wrote);

        // El botón «Guardar», abajo a la derecha, también está cableado.
        window.set_note_title("Compra 2".into());
        frame();
        let position = LogicalPosition::new(405.0, 615.0);
        let button = PointerEventButton::Left;
        let w = window.window();
        w.dispatch_event(WindowEvent::PointerPressed { position, button });
        w.dispatch_event(WindowEvent::PointerReleased { position, button });
        frame();
        assert_eq!(db.window_notes()?.rows[0].title, "Compra 2");

        // Para la tarjeta: se edita una nota guardada con cambios sin guardar y hay otra en la fila 0,
        // así elegir, nueva, guardar y borrar tendrían efecto sin su guardia.
        db.insert_note(&NewNote {
            created_at: "2026-11-18 09:00",
            title: "otra",
            body: "",
            remind_local: None,
            source: NoteSource::Window,
            about_user: false,
        })?;
        window.set_page(0);
        frame();
        window.set_page(NOTES_PAGE);
        frame();
        window.set_note_title("z".into());
        assert!(window.get_can_delete());
        assert!(
            !window
                .get_note_rows()
                .row_data(0)
                .ok_or("sin filas")?
                .selected
        );
        let kept = db.window_notes()?.rows;
        assert_eq!(kept.len(), 2);

        // Una acción nueva: releer o filtrar el Registro se notaría.
        act(&db, Approval::Approved(ApprovedBy::Window))?;

        // Con una tarjeta, en cada pestaña: ni teclado, ni ratón, ni UIA tocan las páginas.
        window.set_card_text("corto".into());
        window.set_card_serial(window.get_card_serial() + 1);
        window.set_card_visible(true);
        for page in [0, HISTORY_PAGE, NOTES_PAGE, ACTIONS_PAGE] {
            window.set_page(page);
            frame();
            let before = seen(&window);
            for approve in [false, true] {
                window.set_approve_enabled(approve);
                frame();
                for _ in 0..25 {
                    press(Key::Tab);
                    frame();
                    // Espacio escribe en un campo y activa filas, botones y pestañas.
                    send(" ".into());
                    press(Key::RightArrow);
                    press(Key::Escape);
                    frame();
                }
            }
            click_everywhere();
            window.invoke_note_picked(0);
            window.invoke_note_new();
            window.invoke_note_save();
            window.invoke_note_delete();
            window.invoke_history_picked(0);
            window.invoke_resume_requested();
            window.invoke_ask_answered(true);
            window.invoke_page_changed(ACTIONS_PAGE);
            window.invoke_actions_filtered(true);
            frame();
            assert_eq!(window.get_page(), page, "las pestañas no se alcanzan");
            assert_eq!(seen(&window), before, "pestaña {page}");
            assert_eq!(db.window_notes()?.rows, kept);
            assert_eq!(
                resume.borrow().pending(),
                None,
                "con tarjeta no se retoma nada"
            );
        }
        // Tarjeta nueva: el foco, en «Cancelar».
        window.set_approve_enabled(false);
        window.set_card_serial(window.get_card_serial() + 1);
        frame();
        rejected.set(0);
        press(Key::Return);
        frame();
        assert_eq!(rejected.get(), 1);

        // Cerrar con la nota sin guardar y la tarjeta a la vista: no se pierde ni estorba.
        assert_eq!(window.get_close_note(), "");
        window.window().dispatch_event(WindowEvent::CloseRequested);
        frame();
        assert!(window.window().is_visible());
        assert_ne!(window.get_close_note(), "", "dice por qué no cierra");
        press(Key::Return);
        frame();
        assert_eq!(rejected.get(), 2, "el foco sigue en la tarjeta");
        assert_ne!(window.get_ask_title(), "", "la pregunta espera");
        window.invoke_ask_answered(true);
        assert!(window.window().is_visible(), "con tarjeta no se acepta");
        assert_ne!(window.get_ask_title(), "");

        // Sin tarjeta sale la pregunta, con el foco en «Cancelar», y el aviso de la X se va con la tarjeta.
        window.set_card_visible(false);
        frame();
        assert_eq!(window.get_close_note(), "");
        press(Key::Return);
        frame();
        assert_eq!(rejected.get(), 2);
        assert_eq!(window.get_ask_title(), "");
        assert!(window.window().is_visible());
        assert_eq!(window.get_note_title(), "z");

        // Una tarjeta encima de la pregunta abierta le quita el foco y se lo devuelve a «Cancelar».
        window.window().dispatch_event(WindowEvent::CloseRequested);
        frame();
        press(Key::Tab);
        frame();
        window.set_card_serial(window.get_card_serial() + 1);
        window.set_card_visible(true);
        frame();
        press(Key::Return);
        frame();
        assert_eq!(rejected.get(), 3);
        assert!(window.window().is_visible());
        window.set_card_visible(false);
        frame();
        press(Key::Return);
        frame();
        assert!(window.window().is_visible(), "Intro cancela");
        assert_eq!(window.get_ask_title(), "");

        // Aceptar sí cierra.
        window.window().dispatch_event(WindowEvent::CloseRequested);
        frame();
        press(Key::Tab);
        frame();
        press(Key::Return);
        frame();
        assert!(!window.window().is_visible());
        Ok(())
    }
}
