//! Los modelos de las páginas Historial, Notas y Registro de la ventana de Windows (W-11a, W-11b,
//! RF-06.1, RF-08, ADR-63), sin Slint. Leen SQLite directo, como la ventana de GTK; los textos y las reglas puras
//! son los de [`dayana_common::ui_views`]. `ui_pages.rs` solo pinta lo que dan.

use std::path::{Path, PathBuf};

use dayana_common::db::{
    ACTIONS_SHOWN, Db, DbError, HISTORY_SHOWN, NOTES_WINDOW_SHOWN, NewNote, NoteFailure,
    NoteSource, Page, SessionRow, ShownRole, ShownTurn, StoredNote,
};
use dayana_common::paths::Paths;
use dayana_common::ui_text::{one_line, strip_unsafe};
use dayana_common::ui_views::{
    ABOUT_USER_NOTICE, CONTINUES_EARLIER, HISTORY_EMPTY, HISTORY_NO_TURNS, HISTORY_NOTHING_TO_READ,
    HISTORY_PICK, NO_PREVIEW, NOTE_ALREADY_GONE, NOTE_DELETE_BODY, NOTE_DELETE_TITLE, NOTE_DELETED,
    NOTE_DISCARD_BODY, NOTE_GONE, NOTE_NEEDS_TITLE, NOTE_SAVED, NOTE_UNTITLED, NOTES_EMPTY,
    NoteForm, Unread, action_subtitle, action_title, actions_empty_text, bubble_attachments,
    bubble_visible, channel_label, cleaned_notice, continues_from_text, editable_text,
    form_changed, more_text, note_error_text, note_subtitle, note_too_long, open_db, open_with,
    reminder_input, reminder_line, resume_offered, sendable, skipped_text, tool_line, turn_time,
};

use dayana_common::{AttachKind, attach_a11y, attach_line};

use crate::Focus;

/// La base del demonio dentro de la carpeta de datos locales.
pub fn db_path(local_app_data: &Path) -> PathBuf {
    // `db_file` solo depende de la carpeta local: la personal y la de Roaming no cuentan aquí.
    Paths::resolve_windows(local_app_data, local_app_data, local_app_data).db_file
}

/// Hoy (`AAAA-MM-DD`, hora local) para acortar la hora de los turnos. Vacío si no se puede saber:
/// entonces cada turno sale con su fecha, y la página ya dice por qué no se lee la base.
pub fn today(db_path: Option<&Path>) -> String {
    match open_db(db_path).and_then(|db| db.local_now().map_err(Unread::from)) {
        Ok(now) => now.chars().take(10).collect(),
        Err(e) => {
            if let Unread::Failed(_) = e {
                crate::diag!("dayana-win-ui: {}", e.text("la fecha de hoy"));
            }
            String::new()
        }
    }
}

/// El aviso de una lectura fallida. Un fallo de verdad (no un «aún no existe») va también al registro:
/// en pantalla se ve, pero sin consola no queda rastro de por qué (#113).
fn unread_text(e: &Unread, what: &str) -> String {
    let said = e.text(what);
    if let Unread::Failed(_) = e {
        crate::diag!("dayana-win-ui: {said}");
    }
    said
}

/// Texto de la BD en una línea y sin caracteres invisibles.
fn clean(text: &str) -> String {
    one_line(&strip_unsafe(text))
}

/// Una fila de la lista del Historial, con sus textos ya limpios.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionItem {
    pub id: i64,
    /// «fecha · canal».
    pub title: String,
    /// La vista previa, o `NO_PREVIEW`.
    pub preview: String,
    /// «continúa de…», si resume otra sesión.
    pub continues: Option<String>,
    /// Si es de un canal que se puede retomar (`resume_offered`).
    pub resumable: bool,
}

/// Un turno como se pinta: su burbuja (si la tiene) y una línea `(icono, texto)` por llamada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnView {
    pub bubble: Option<Bubble>,
    pub tools: Vec<(&'static str, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bubble {
    pub from_user: bool,
    /// «Tú · hora» o «Dayana · hora»; sin hora, solo quién.
    pub head: String,
    pub attachments: Vec<(AttachKind, String)>,
    pub text: String,
    /// La nota de las partes que no se pueden mostrar.
    pub skipped: Option<String>,
}

/// Un turno repartido en lo que pinta la ventana.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnBlock {
    pub from_user: bool,
    /// Quién lo dice; vacío si solo hay llamadas.
    pub head: String,
    /// `(glifo, línea)` por adjunto.
    pub attachments: Vec<(&'static str, String)>,
    /// El texto, la nota de lo omitido y las llamadas.
    pub body: String,
    /// Lo que lee el lector de pantalla: lo mismo, con el nombre accesible de cada adjunto.
    pub spoken: String,
}

/// El icono de cada adjunto en «Segoe Fluent Icons» (documento, foto y PDF). La fuente solo está
/// en Windows: los glifos se comprueban a la vista en el PC.
fn attach_glyph(kind: AttachKind) -> &'static str {
    match kind {
        AttachKind::File => "\u{E8A5}",
        AttachKind::Image => "\u{EB9F}",
        AttachKind::Pdf => "\u{EA90}",
    }
}

impl TurnView {
    pub fn block(&self) -> TurnBlock {
        let (mut from_user, mut head) = (false, String::new());
        let (mut attachments, mut spoken, mut lines) = (Vec::new(), Vec::new(), Vec::new());
        if let Some(b) = &self.bubble {
            from_user = b.from_user;
            head.clone_from(&b.head);
            for (kind, name) in &b.attachments {
                attachments.push((attach_glyph(*kind), attach_line(*kind, name)));
                spoken.push(attach_a11y(*kind, name));
            }
            lines.push(b.text.clone());
            lines.extend(b.skipped.clone());
        }
        lines.extend(self.tools.iter().map(|(_, line)| line.clone()));
        lines.retain(|line| !line.is_empty());
        let body = lines.join("\n");
        if !body.is_empty() {
            spoken.push(body.clone());
        }
        let mut spoken = spoken.join("\n");
        if !head.is_empty() {
            spoken = format!("{head}: {spoken}");
        }
        TurnBlock {
            from_user,
            head,
            attachments,
            body,
            spoken,
        }
    }
}

/// El turno tal como se pinta; `today` es `AAAA-MM-DD`.
pub fn turn_view(turn: &ShownTurn, today: &str) -> TurnView {
    TurnView {
        bubble: bubble_visible(turn).then(|| bubble(turn, today)),
        tools: turn.calls.iter().map(tool_line).collect(),
    }
}

fn bubble(turn: &ShownTurn, today: &str) -> Bubble {
    let from_user = turn.role == ShownRole::User;
    let who = if from_user { "Tú" } else { "Dayana" };
    let head = if turn.at_local.is_empty() {
        who.to_owned()
    } else {
        format!("{who} · {}", clean(&turn_time(&turn.at_local, today)))
    };
    // shortcut: las respuestas salen en texto plano, con las marcas de Markdown a la vista; pasar a
    // texto con negrita y código cuando la ventana de Windows tenga cómo pintarlo.
    let (attachments, text) = bubble_attachments(turn.role, &strip_unsafe(&turn.text));
    Bubble {
        from_user,
        head,
        attachments,
        text,
        skipped: skipped_text(turn.skipped),
    }
}

/// Lo que hay a la derecha en el Historial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    /// Un aviso en lugar de los turnos.
    Notice(String),
    Turns {
        /// Hay turnos más antiguos que no se muestran.
        more: Option<String>,
        turns: Vec<TurnView>,
    },
}

/// La página Historial. Solo lee la BD; «Retomar» (T8, #117) solo dice qué sesión se puede retomar.
pub struct History {
    db_path: Option<PathBuf>,
    rows: Vec<SessionItem>,
    list_notice: Option<String>,
    more: Option<String>,
    selected: Option<i64>,
    reading: Reading,
}

impl History {
    /// Vacía hasta el primer [`Self::reload`]. `None`: no se sabe dónde está la base.
    pub fn new(db_path: Option<PathBuf>) -> History {
        History {
            db_path,
            rows: Vec::new(),
            list_notice: None,
            more: None,
            selected: None,
            reading: Reading::Notice(HISTORY_PICK.to_owned()),
        }
    }

    /// Relee la lista y, si sigue en ella, la sesión elegida.
    pub fn reload(&mut self, today: &str) {
        let page =
            open_db(self.db_path.as_deref()).and_then(|db| db.history_page().map_err(Unread::from));
        match page {
            Ok(page) => {
                self.list_notice = page.rows.is_empty().then(|| HISTORY_EMPTY.to_owned());
                self.more = page.more.then(|| more_text(HISTORY_SHOWN));
                self.rows = page
                    .rows
                    .iter()
                    .map(|row| session_item(row, &page.rows))
                    .collect();
                match self.selected.filter(|id| self.listed(*id)) {
                    Some(id) => self.show(id, today),
                    None => self.unselect(HISTORY_PICK),
                }
            }
            Err(e) => {
                // Sin lista no queda ninguna elegida: tampoco a la derecha.
                self.rows.clear();
                self.more = None;
                self.list_notice = Some(unread_text(&e, "el historial"));
                self.unselect(HISTORY_NOTHING_TO_READ);
            }
        }
    }

    /// Elige una sesión de la lista y lee sus turnos y los de las que continúa.
    pub fn select(&mut self, id: i64, today: &str) {
        if self.listed(id) {
            self.selected = Some(id);
            self.show(id, today);
        }
    }

    fn listed(&self, id: i64) -> bool {
        self.rows.iter().any(|r| r.id == id)
    }

    fn unselect(&mut self, message: &str) {
        self.selected = None;
        self.reading = Reading::Notice(message.to_owned());
    }

    fn show(&mut self, id: i64, today: &str) {
        let turns = open_db(self.db_path.as_deref())
            .and_then(|db| db.conversation_chain(id).map_err(Unread::from));
        self.reading = match turns {
            Ok(page) if page.rows.is_empty() => Reading::Notice(HISTORY_NO_TURNS.to_owned()),
            Ok(page) => Reading::Turns {
                more: page.more.then(|| more_text(HISTORY_SHOWN)),
                turns: page.rows.iter().map(|t| turn_view(t, today)).collect(),
            },
            Err(e) => Reading::Notice(unread_text(&e, "la conversación")),
        };
    }

    pub fn rows(&self) -> &[SessionItem] {
        &self.rows
    }

    /// El aviso de la lista cuando no tiene filas.
    pub fn list_notice(&self) -> Option<&str> {
        self.list_notice.as_deref()
    }

    /// La fila final: hay sesiones más antiguas.
    pub fn more(&self) -> Option<&str> {
        self.more.as_deref()
    }

    pub fn selected(&self) -> Option<i64> {
        self.selected
    }

    pub fn reading(&self) -> &Reading {
        &self.reading
    }

    /// La sesión elegida si se puede retomar (canal `text` o `voice`, `resume_offered`); `None` si no
    /// hay ninguna elegida o es de otro canal (T8, #117).
    pub fn resumable(&self) -> Option<i64> {
        let id = self.selected?;
        self.rows
            .iter()
            .find(|r| r.id == id)
            .is_some_and(|r| r.resumable)
            .then_some(id)
    }
}

/// Envía lo escrito: con una sesión pendiente (`pending`, la que dejó «Retomar»), por
/// `resume_session`; si no, por `send_text`. Si el envío sale bien (`Ok` solo dice que se escribió
/// en la tubería, no que el demonio lo aceptara: eso lo vigila [`Resume`]), la pendiente se consume;
/// si el envío falla de inmediato, se conserva para el siguiente intento (T8, #117).
pub fn send_or_resume(
    link: &mut dyn crate::Link,
    pending: &mut Option<i64>,
    text: &str,
) -> Result<u64, crate::LinkError> {
    let Some(id) = *pending else {
        return link.send_text(text);
    };
    let sent = link.resume_session(id, text)?;
    *pending = None;
    Ok(sent)
}

/// La sesión que dejó «Retomar» y lo que falta para saber que el demonio la retomó (T8, #117).
/// El `Ok` de `resume_session` solo dice que se escribió en la tubería. El demonio puede rechazarla
/// de dos formas: con un `Reply` con error (ocupado, id no válido, texto demasiado largo…) o, una vez
/// aceptado el texto, con un mensaje de error del turno (la sesión ya no existe o no se puede retomar
/// es `Refused`, y llega como `Message`). En los dos casos la sesión vuelve a estar pendiente, para que
/// el siguiente texto no caiga en una conversación nueva sin aviso.
#[derive(Debug, Default)]
pub struct Resume {
    pending: Option<i64>,
    in_flight: Option<InFlight>,
}

/// Un `resume_session` escrito y sin resolver.
#[derive(Debug, Clone, Copy)]
struct InFlight {
    /// El `id` de la llamada.
    call: u64,
    session: i64,
    /// El demonio contestó `ok`: falta el resultado del turno.
    accepted: bool,
}

impl Resume {
    /// «Retomar» sobre la sesión `id`: lo próximo que se escriba va a ella.
    pub fn choose(&mut self, id: i64) {
        self.pending = Some(id);
    }

    pub fn pending(&self) -> Option<i64> {
        self.pending
    }

    /// Como [`send_or_resume`]; si salió por `resume_session`, queda en vuelo hasta que se sepa si
    /// el demonio la retomó.
    pub fn send(
        &mut self,
        link: &mut dyn crate::Link,
        text: &str,
    ) -> Result<u64, crate::LinkError> {
        let session = self.pending;
        let call = send_or_resume(link, &mut self.pending, text)?;
        // shortcut: una sola llamada de retomar en vuelo, y el mensaje del turno no lleva el `id` de
        // la llamada: se da por suyo el siguiente. Si el turno se cancela (no llega mensaje), sigue en
        // vuelo hasta el próximo envío; mejorar si el cable llevara el `id` en el mensaje.
        self.in_flight = session.map(|session| InFlight {
            call,
            session,
            accepted: false,
        });
        Ok(call)
    }

    /// Llega el `Reply` de la llamada `call`: el de otra no cambia nada; un rechazo devuelve la sesión
    /// a pendiente (salvo que ya se haya elegido otra); una aceptación espera al resultado del turno.
    pub fn on_reply(&mut self, call: u64, ok: bool) {
        match self.in_flight {
            Some(flight) if flight.call == call && ok => {
                self.in_flight = Some(InFlight {
                    accepted: true,
                    ..flight
                });
            }
            Some(flight) if flight.call == call => self.restore(flight.session),
            _ => {}
        }
    }

    /// Llega el resultado del turno (`error`: salió como error, p. ej. `Refused`). Con un retomar
    /// aceptado y sin resolver: una respuesta lo libera; un error devuelve la sesión a pendiente.
    pub fn on_turn_result(&mut self, error: bool) {
        match self.in_flight {
            Some(flight) if flight.accepted => {
                if error {
                    self.restore(flight.session);
                } else {
                    self.in_flight = None;
                }
            }
            _ => {}
        }
    }

    fn restore(&mut self, session: i64) {
        self.in_flight = None;
        self.pending.get_or_insert(session);
    }
}

fn session_item(row: &SessionRow, all: &[SessionRow]) -> SessionItem {
    let preview = clean(&row.preview);
    SessionItem {
        resumable: resume_offered(&row.channel),
        id: row.id,
        title: format!(
            "{} · {}",
            clean(&row.started_local),
            channel_label(&row.channel)
        ),
        preview: if preview.is_empty() {
            NO_PREVIEW.to_owned()
        } else {
            preview
        },
        continues: row.compacted_from.map(|from| {
            all.iter().find(|r| r.id == from).map_or_else(
                || CONTINUES_EARLIER.to_owned(),
                |r| continues_from_text(&clean(&r.started_local)),
            )
        }),
    }
}

/// Una fila de la lista de Notas, con sus textos ya limpios.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteItem {
    pub id: i64,
    pub title: String,
    pub subtitle: String,
}

/// La pregunta abierta antes de perder algo. Intro o Escape sin mirar cancelan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Confirm {
    pub title: &'static str,
    pub body: &'static str,
    pub cancel: &'static str,
    pub accept: &'static str,
    /// El botón por defecto.
    pub focus: Focus,
}

/// Lo que se hará si se acepta la pregunta abierta.
enum Pending {
    Load(StoredNote),
    New,
    Delete(i64),
    /// Cerrar la ventana.
    Close,
}

/// La página Notas: la lista, el editor (el aviso de la nota es el recordatorio) y el próximo
/// recordatorio. Si una escritura falla, lo escrito sigue en el formulario. Con una pregunta
/// abierta, solo [`Self::answer`] (y releer) hacen algo.
pub struct Notes {
    db_path: Option<PathBuf>,
    /// Las notas de la lista, en su orden, tal como están en la BD.
    notes: Vec<StoredNote>,
    rows: Vec<NoteItem>,
    list_notice: Option<String>,
    more: Option<String>,
    form: NoteForm,
    /// Lo que se cargó en el formulario (o se guardó), para saber si hay cambios sin guardar.
    loaded: NoteForm,
    /// La nota que se edita; `None` es una nueva.
    editing: Option<i64>,
    pending: Option<Pending>,
    status: String,
    next_reminder: String,
}

impl Notes {
    /// Vacía hasta el primer [`Self::reload`].
    pub fn new(db_path: Option<PathBuf>) -> Notes {
        Notes {
            db_path,
            notes: Vec::new(),
            rows: Vec::new(),
            list_notice: None,
            more: None,
            form: NoteForm::default(),
            loaded: NoteForm::default(),
            editing: None,
            pending: None,
            status: String::new(),
            next_reminder: String::new(),
        }
    }

    /// Relee la lista y el próximo recordatorio. No pisa el formulario.
    pub fn reload(&mut self) {
        self.read_next_reminder();
        let page =
            open_db(self.db_path.as_deref()).and_then(|db| db.window_notes().map_err(Unread::from));
        match page {
            Ok(page) => self.show_list(page),
            Err(e) => {
                self.notes.clear();
                self.rows.clear();
                self.more = None;
                self.list_notice = Some(unread_text(&e, "las notas"));
            }
        }
    }

    fn show_list(&mut self, page: Page<StoredNote>) {
        self.list_notice = page.rows.is_empty().then(|| NOTES_EMPTY.to_owned());
        self.more = page.more.then(|| more_text(NOTES_WINDOW_SHOWN));
        self.rows = page.rows.iter().map(note_item).collect();
        // Otro la borró: solo se sabe si la lista está entera.
        if let Some(id) = self.editing
            && !page.more
            && !page.rows.iter().any(|n| n.id == id)
        {
            self.lost();
        }
        self.notes = page.rows;
    }

    fn read_next_reminder(&mut self) {
        let next = open_db(self.db_path.as_deref()).and_then(|db| {
            let now = db.utc_now()?;
            Ok(db.next_reminder(&now)?)
        });
        self.next_reminder = match next {
            Ok(next) => reminder_line(
                next.as_ref()
                    .map(|r| (r.remind_local.as_str(), r.title.as_str())),
            ),
            // Sin BD todavía no es un fallo: la página ya lo dice y `unread_text` no lo registra.
            Err(e) => unread_text(&e, "el próximo recordatorio"),
        };
    }

    /// Elige una nota de la lista; con cambios sin guardar, pregunta antes.
    pub fn select(&mut self, id: i64) {
        if self.pending.is_some() || self.editing == Some(id) {
            return;
        }
        if let Some(note) = self.notes.iter().find(|n| n.id == id).cloned() {
            if self.has_unsaved() {
                self.pending = Some(Pending::Load(note));
            } else {
                self.load(&note);
            }
        }
    }

    /// «Nueva nota»; con cambios sin guardar, pregunta antes.
    pub fn new_note(&mut self) {
        if self.pending.is_some() {
            return;
        }
        if self.has_unsaved() {
            self.pending = Some(Pending::New);
        } else {
            self.clear_form();
        }
    }

    /// Lo que el usuario tiene escrito ahora.
    pub fn edit(&mut self, form: NoteForm) {
        if self.pending.is_none() {
            self.form = form;
        }
    }

    /// Guarda lo del formulario: crea una nota nueva o cambia la que se edita. Si falla, lo
    /// escrito no se borra.
    pub fn save(&mut self) {
        if self.pending.is_some() {
            return;
        }
        let form = self.form.clone();
        let Some(title) = sendable(&form.title) else {
            self.status = NOTE_NEEDS_TITLE.to_owned();
            return;
        };
        if let Some(why) = note_too_long(title, &form.body) {
            self.status = why;
            return;
        }
        let remind = match reminder_input(&form.remind) {
            Ok(remind) => remind,
            Err(why) => {
                self.status = why.to_owned();
                return;
            }
        };
        let (body, about_user) = (form.body.as_str(), form.about_user);
        let Some(db) = self.writer("guardar") else {
            return;
        };
        let saved = db.local_now().and_then(|now| match self.editing {
            Some(id) => db
                .update_note(id, title, body, remind, about_user, &now)
                .map(|found| found.then_some(id)),
            None => db
                .insert_note(&NewNote {
                    created_at: &now,
                    title,
                    body,
                    remind_local: remind,
                    source: NoteSource::Window,
                    about_user,
                })
                .map(Some),
        });
        match saved {
            Ok(Some(id)) => {
                self.editing = Some(id);
                self.loaded = form;
                self.reload();
                self.status = NOTE_SAVED.to_owned();
            }
            // Otro la borró: lo escrito se queda y, si se guarda, será una nota nueva.
            Ok(None) => {
                self.lost();
                self.reload();
            }
            Err(e) => self.failed(&e, "guardar"),
        }
    }

    /// «Borrar»: solo pregunta.
    pub fn request_delete(&mut self) {
        if self.pending.is_none() {
            self.pending = self.editing.map(Pending::Delete);
        }
    }

    /// Se quiere cerrar la ventana: `true` si se puede ya. Con cambios sin guardar pregunta antes (o
    /// deja la pregunta que ya estuviera abierta).
    pub fn request_close(&mut self) -> bool {
        if !self.has_unsaved() {
            return true;
        }
        if self.pending.is_none() {
            self.pending = Some(Pending::Close);
        }
        false
    }

    /// La respuesta a [`Self::confirm`]; `false` es Cancelar (también cerrar el diálogo). Devuelve
    /// `true` si lo aceptado es cerrar la ventana.
    pub fn answer(&mut self, accept: bool) -> bool {
        let Some(pending) = self.pending.take() else {
            return false;
        };
        if !accept {
            return false;
        }
        match pending {
            Pending::Load(note) => self.load(&note),
            Pending::New => self.clear_form(),
            Pending::Delete(id) => self.delete(id),
            Pending::Close => {
                self.clear_form();
                return true;
            }
        }
        false
    }

    pub fn confirm(&self) -> Option<Confirm> {
        // Textos fijos: la pregunta no muestra nada de la nota.
        let (title, body, accept) = match self.pending.as_ref()? {
            Pending::Load(_) | Pending::New | Pending::Close => {
                ("¿Descartar los cambios?", NOTE_DISCARD_BODY, "Descartar")
            }
            Pending::Delete(_) => (NOTE_DELETE_TITLE, NOTE_DELETE_BODY, "Borrar"),
        };
        Some(Confirm {
            title,
            body,
            cancel: "Cancelar",
            accept,
            focus: Focus::Cancel,
        })
    }

    pub fn rows(&self) -> &[NoteItem] {
        &self.rows
    }

    /// El aviso de la lista cuando no tiene filas.
    pub fn list_notice(&self) -> Option<&str> {
        self.list_notice.as_deref()
    }

    /// La fila final: hay notas más antiguas.
    pub fn more(&self) -> Option<&str> {
        self.more.as_deref()
    }

    pub fn form(&self) -> &NoteForm {
        &self.form
    }

    /// La nota que se edita; `None` es una nueva (y no hay nada que borrar).
    pub fn editing(&self) -> Option<i64> {
        self.editing
    }

    pub fn has_unsaved(&self) -> bool {
        form_changed(&self.loaded, &self.form)
    }

    /// El mensaje del editor; vacío si no hay.
    pub fn status(&self) -> &str {
        &self.status
    }

    /// El aviso de CC-07.5 mientras «Sobre ti» está marcado.
    pub fn about_notice(&self) -> Option<&'static str> {
        self.form.about_user.then_some(ABOUT_USER_NOTICE)
    }

    /// La línea «Próximo recordatorio».
    pub fn next_reminder(&self) -> &str {
        &self.next_reminder
    }

    /// Carga la nota en el editor tal cual; solo se quitan los controles C0, y se avisa.
    fn load(&mut self, note: &StoredNote) {
        let (title, in_title) = editable_text(&note.title);
        let (body, in_body) = editable_text(&note.body);
        self.form = NoteForm {
            title,
            body,
            // Sale de `strftime` en la BD: siempre `AAAA-MM-DD HH:MM` o nada.
            remind: note.remind_local.clone().unwrap_or_default(),
            about_user: note.about_user,
        };
        self.loaded = self.form.clone();
        self.editing = Some(note.id);
        self.status = cleaned_notice(in_title + in_body).unwrap_or_default();
    }

    fn clear_form(&mut self) {
        self.form = NoteForm::default();
        self.loaded = NoteForm::default();
        self.editing = None;
        self.status.clear();
    }

    /// La nota que se editaba ya no está. Lo escrito sigue en el formulario y cuenta como cambio
    /// sin guardar: cambiar de nota preguntará antes de descartarlo.
    fn lost(&mut self) {
        self.editing = None;
        self.loaded = NoteForm::default();
        self.status = NOTE_GONE.to_owned();
    }

    fn delete(&mut self, id: i64) {
        let Some(db) = self.writer("borrar") else {
            return;
        };
        match db.delete_note(id) {
            Ok(found) => {
                if self.editing == Some(id) {
                    self.clear_form();
                }
                self.reload();
                self.status = if found {
                    NOTE_DELETED
                } else {
                    NOTE_ALREADY_GONE
                }
                .to_owned();
            }
            Err(e) => self.failed(&e, "borrar"),
        }
    }

    /// Dice por qué falló `what`, y lo deja en el registro (un `Denied` no debería pasar nunca, C6).
    fn failed(&mut self, e: &DbError, what: &str) {
        let failure = NoteFailure::from(e);
        if failure == NoteFailure::Denied {
            crate::diag!(
                "dayana-win-ui: el autorizador de notas negó una sentencia al {what}: {e}"
            );
        } else {
            crate::diag!("dayana-win-ui: no se pudo {what} la nota: {e}");
        }
        self.status = note_error_text(&failure, what);
    }

    /// La conexión que escribe, abierta para `what` («guardar», «borrar»); si no se puede, lo dice.
    fn writer(&mut self, what: &str) -> Option<Db> {
        match open_with(self.db_path.as_deref(), Db::open_notes_writer) {
            Ok(db) => Some(db),
            // Falló al abrir para escribir: no es una lectura.
            Err(Unread::Failed(why)) => {
                crate::diag!("dayana-win-ui: no se pudo abrir la base para {what}: {why}");
                self.status = note_error_text(&NoteFailure::Other(why), what);
                None
            }
            Err(missing) => {
                self.status = missing.text("las notas");
                None
            }
        }
    }
}

fn note_item(note: &StoredNote) -> NoteItem {
    let title = clean(&note.title);
    NoteItem {
        id: note.id,
        title: if title.is_empty() {
            NOTE_UNTITLED.to_owned()
        } else {
            title
        },
        subtitle: note_subtitle(note),
    }
}

/// Una fila del Registro, con sus textos ya limpios.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionItem {
    pub title: String,
    /// Hora, herramienta, riesgo, quién aprobó, resultado y código.
    pub detail: String,
}

/// La página Registro (RF-08.3): las acciones más recientes, con el filtro «Solo con aprobación».
/// Solo lee la BD.
pub struct Actions {
    db_path: Option<PathBuf>,
    only_critical: bool,
    rows: Vec<ActionItem>,
    notice: Option<String>,
    more: Option<String>,
}

impl Actions {
    /// Vacía hasta el primer [`Self::reload`].
    pub fn new(db_path: Option<PathBuf>) -> Actions {
        Actions {
            db_path,
            only_critical: false,
            rows: Vec::new(),
            notice: None,
            more: None,
        }
    }

    /// Relee las acciones con el filtro de ahora.
    pub fn reload(&mut self) {
        let page = open_db(self.db_path.as_deref())
            .and_then(|db| db.actions_page(self.only_critical).map_err(Unread::from));
        match page {
            Ok(page) => {
                self.notice = page
                    .rows
                    .is_empty()
                    .then(|| actions_empty_text(self.only_critical).to_owned());
                self.more = page.more.then(|| more_text(ACTIONS_SHOWN));
                self.rows = page
                    .rows
                    .iter()
                    .map(|row| ActionItem {
                        title: action_title(row),
                        detail: action_subtitle(row),
                    })
                    .collect();
            }
            Err(e) => {
                self.rows.clear();
                self.more = None;
                self.notice = Some(unread_text(&e, "el registro"));
            }
        }
    }

    pub fn set_only_critical(&mut self, on: bool) {
        self.only_critical = on;
        self.reload();
    }

    pub fn only_critical(&self) -> bool {
        self.only_critical
    }

    pub fn rows(&self) -> &[ActionItem] {
        &self.rows
    }

    /// El aviso cuando no hay filas.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// La fila final: hay acciones más antiguas.
    pub fn more(&self) -> Option<&str> {
        self.more.as_deref()
    }
}
