//! Los modelos de las páginas Historial y Notas de la ventana de Windows (W-11a, RF-06.1, RF-08,
//! ADR-63), sin Slint. Leen SQLite directo, como la ventana de GTK; los textos y las reglas puras
//! son los de [`dayana_common::ui_views`]. `ui.rs` solo pinta lo que dan.

use std::path::PathBuf;

use dayana_common::AttachKind;
use dayana_common::db::ShownTurn;
use dayana_common::ui_views::NoteForm;

use crate::Focus;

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

/// El turno tal como se pinta; `today` es `AAAA-MM-DD`.
pub fn turn_view(_turn: &ShownTurn, _today: &str) -> TurnView {
    todo!("W-11a")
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

/// La página Historial. Solo lee la BD. «Retomar» queda fuera de W-11a.
pub struct History {}

impl History {
    /// Vacía hasta el primer [`Self::reload`]. `None`: no se sabe dónde está la base.
    pub fn new(_db_path: Option<PathBuf>) -> History {
        todo!("W-11a")
    }

    /// Relee la lista y, si sigue en ella, la sesión elegida.
    pub fn reload(&mut self, _today: &str) {
        todo!("W-11a")
    }

    /// Elige una sesión de la lista y lee sus turnos y los de las que continúa.
    pub fn select(&mut self, _id: i64, _today: &str) {
        todo!("W-11a")
    }

    pub fn rows(&self) -> &[SessionItem] {
        todo!("W-11a")
    }

    /// El aviso de la lista cuando no tiene filas.
    pub fn list_notice(&self) -> Option<&str> {
        todo!("W-11a")
    }

    /// La fila final: hay sesiones más antiguas.
    pub fn more(&self) -> Option<&str> {
        todo!("W-11a")
    }

    pub fn selected(&self) -> Option<i64> {
        todo!("W-11a")
    }

    pub fn reading(&self) -> &Reading {
        todo!("W-11a")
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

/// La página Notas: la lista, el editor (el aviso de la nota es el recordatorio) y el próximo
/// recordatorio. Si una escritura falla, lo escrito sigue en el formulario. Con una pregunta
/// abierta, solo [`Self::answer`] (y releer) hacen algo.
pub struct Notes {}

impl Notes {
    /// Vacía hasta el primer [`Self::reload`].
    pub fn new(_db_path: Option<PathBuf>) -> Notes {
        todo!("W-11a")
    }

    /// Relee la lista y el próximo recordatorio. No pisa el formulario.
    pub fn reload(&mut self) {
        todo!("W-11a")
    }

    /// Elige una nota de la lista; con cambios sin guardar, pregunta antes.
    pub fn select(&mut self, _id: i64) {
        todo!("W-11a")
    }

    /// «Nueva nota»; con cambios sin guardar, pregunta antes.
    pub fn new_note(&mut self) {
        todo!("W-11a")
    }

    /// Lo que el usuario tiene escrito ahora.
    pub fn edit(&mut self, _form: NoteForm) {
        todo!("W-11a")
    }

    pub fn save(&mut self) {
        todo!("W-11a")
    }

    /// «Borrar»: solo pregunta.
    pub fn request_delete(&mut self) {
        todo!("W-11a")
    }

    /// La respuesta a [`Self::confirm`]; `false` es Cancelar (también cerrar el diálogo).
    pub fn answer(&mut self, _accept: bool) {
        todo!("W-11a")
    }

    pub fn confirm(&self) -> Option<Confirm> {
        todo!("W-11a")
    }

    pub fn rows(&self) -> &[NoteItem] {
        todo!("W-11a")
    }

    /// El aviso de la lista cuando no tiene filas.
    pub fn list_notice(&self) -> Option<&str> {
        todo!("W-11a")
    }

    /// La fila final: hay notas más antiguas.
    pub fn more(&self) -> Option<&str> {
        todo!("W-11a")
    }

    pub fn form(&self) -> &NoteForm {
        todo!("W-11a")
    }

    /// La nota que se edita; `None` es una nueva (y no hay nada que borrar).
    pub fn editing(&self) -> Option<i64> {
        todo!("W-11a")
    }

    pub fn has_unsaved(&self) -> bool {
        todo!("W-11a")
    }

    /// El mensaje del editor; vacío si no hay.
    pub fn status(&self) -> &str {
        todo!("W-11a")
    }

    /// El aviso de CC-07.5 mientras «Sobre ti» está marcado.
    pub fn about_notice(&self) -> Option<&'static str> {
        todo!("W-11a")
    }

    /// La línea «Próximo recordatorio».
    pub fn next_reminder(&self) -> &str {
        todo!("W-11a")
    }
}
