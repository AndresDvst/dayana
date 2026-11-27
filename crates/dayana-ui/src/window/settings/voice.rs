//! Pestaña Voz de Ajustes (MB-05, MB-06, ADR-42, RF-06.7): el Whisper de `[voice].stt`, la voz
//! de Piper (de las instaladas), su velocidad, expresividad y variación, y el umbral de «Dayana».
//! MB-09: «Buscar voces» y «Descargar» del catálogo, y «Eliminar» con confirmación.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use dayana_common::config::{SttChoice, VoiceConfig};
use dayana_ui::{
    CatalogVoice, LENGTH_SPIN, NOISE_SPIN, NOISE_W_SPIN, SENSITIVITY_SPIN, SPEECH_DEFAULT,
    SPIN_DIGITS, Spin, VoiceEffect, VoiceEvent, VoiceOps, VoiceScan, catalog_error_text,
    catalog_notice, catalog_rows, clamp_threshold, delete_enabled, delete_error_text,
    download_error_text, is_preview_error, one_line, preview_args, preview_error_text,
    response_event, scan_voices, sensitivity_note, sensitivity_shown, size_text, speech_to_save,
    strip_unsafe, stt_provider, stt_warning, threshold_to_save,
};

use super::{Settings, combo, icon_button, text};
use crate::warn;
use crate::window::dbus::Order;

/// Las opciones de `[voice].stt`, en el orden del desplegable.
const STT: [(SttChoice, &str); 4] = [
    (SttChoice::Groq, "Groq (remoto, con el local de respaldo)"),
    (SttChoice::Local, "Local (en el PC)"),
    (
        SttChoice::Nvidia,
        "Nvidia (remoto, con el local de respaldo)",
    ),
    (
        SttChoice::OpenRouter,
        "OpenRouter (remoto, con el local de respaldo)",
    ),
];

/// La voz de Piper y sus parámetros, y el umbral de «Dayana».
pub(super) struct Piper {
    voice: adw::ComboRow,
    /// Los nombres del desplegable `voice`, en su orden (sin «(no instalada)»).
    voices: RefCell<Vec<String>>,
    length: adw::SpinRow,
    noise: adw::SpinRow,
    noise_w: adw::SpinRow,
    /// Enseña la sensibilidad (1 − umbral, AR-15v); `config.toml` guarda el umbral.
    threshold: adw::SpinRow,
    /// El aviso de sensibilidad baja, bajo `threshold`.
    threshold_note: gtk::Label,
    /// ▶ Escuchar: desactivado mientras hay una muestra pedida (MB-07c).
    preview: gtk::Button,
    /// Lo que no se pudo leer de la carpeta de voces o del umbral.
    note: gtk::Label,
    /// Las voces instaladas de verdad (sin la configurada que falte), del último escaneo.
    installed: RefCell<Vec<String>>,
    /// Eliminar la voz elegida (MB-09), junto a ▶.
    delete: gtk::Button,
    /// La confirmación del borrado: la orden de borrar solo sale de `VoiceOps::step`.
    ops: RefCell<VoiceOps>,
    /// «Buscar voces» (MB-09).
    search: gtk::Button,
    /// El último catálogo, mientras la ventana está abierta (sin caché en disco).
    catalog: RefCell<Vec<CatalogVoice>>,
    /// Las filas del catálogo, cada una con su «Descargar».
    catalog_list: gtk::ListBox,
    /// Los avisos de buscar, descargar y borrar; no los de Guardar.
    catalog_note: gtk::Label,
    /// Una búsqueda o una descarga en curso.
    busy: Cell<bool>,
}

/// `(pestaña, desplegable del Whisper, nota bajo él, voz y parámetros)`.
pub(super) fn widgets() -> (gtk::Box, adw::ComboRow, gtk::Label, Piper) {
    let stt = combo(
        "Whisper (qué transcribe lo que dices)",
        &STT.map(|(_, l)| l),
        0,
    );
    let stt_note = text("", &["caption", "warning"]);
    stt_note.set_wrap(true);
    stt_note.set_margin_top(12);
    let whisper = adw::PreferencesGroup::new();
    whisper.add(&stt);
    whisper.add(&stt_note);
    let piper = Piper {
        voice: combo("Voz", &[], 0),
        voices: RefCell::new(Vec::new()),
        length: spin_row("Velocidad", "Más alto, habla más despacio", LENGTH_SPIN),
        noise: spin_row("Expresividad", "Más alto, entonación más viva", NOISE_SPIN),
        noise_w: spin_row(
            "Variación",
            "Más alto, ritmo menos regular entre palabras",
            NOISE_W_SPIN,
        ),
        // shortcut: «0,45» a mano, cambiarlo si cambia el umbral de serie.
        threshold: spin_row(
            "Sensibilidad de «Dayana»",
            "Más alto, te oye más fácil (y se equivoca más); más bajo, hay que decirlo más claro. De serie, 0,45",
            SENSITIVITY_SPIN,
        ),
        threshold_note: text("", &["caption", "warning"]),
        preview: icon_button("media-playback-start-symbolic", "Escuchar"),
        note: text("", &["caption", "warning"]),
        installed: RefCell::new(Vec::new()),
        delete: icon_button("user-trash-symbolic", "Eliminar voz"),
        ops: RefCell::new(VoiceOps::default()),
        search: gtk::Button::builder()
            .label("Buscar voces")
            .valign(gtk::Align::Center)
            .build(),
        catalog: RefCell::new(Vec::new()),
        catalog_list: gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .visible(false)
            .build(),
        catalog_note: text("", &["caption"]),
        busy: Cell::new(false),
    };
    piper.preview.set_valign(gtk::Align::Center);
    piper.voice.add_suffix(&piper.preview);
    piper.delete.set_valign(gtk::Align::Center);
    piper.voice.add_suffix(&piper.delete);
    piper.catalog_note.set_wrap(true);
    piper.catalog_note.set_visible(false);
    let more = adw::PreferencesGroup::builder()
        .title("Más voces")
        .description("Voces en español del catálogo de Piper, para descargar al PC.")
        .header_suffix(&piper.search)
        .build();
    more.add(&piper.catalog_note);
    more.add(&piper.catalog_list);
    piper.note.set_wrap(true);
    piper.note.set_margin_top(12);
    piper.note.set_visible(false);
    let speech = adw::PreferencesGroup::builder()
        .title("Cómo habla Dayana")
        .build();
    speech.add(&piper.voice);
    speech.add(&piper.length);
    speech.add(&piper.noise);
    speech.add(&piper.noise_w);
    speech.add(&piper.note);
    let wake = adw::PreferencesGroup::builder()
        .title("Cómo te oye")
        .build();
    wake.add(&piper.threshold);
    piper.threshold_note.set_wrap(true);
    piper.threshold_note.set_visible(false);
    wake.add(&piper.threshold_note);
    let note = piper.threshold_note.clone();
    piper.threshold.connect_value_notify(move |row| {
        let text = sensitivity_note(row.value());
        note.set_text(text.unwrap_or_default());
        note.set_visible(text.is_some());
    });
    let tab = gtk::Box::new(gtk::Orientation::Vertical, 18);
    tab.append(&whisper);
    tab.append(&speech);
    tab.append(&more);
    tab.append(&wake);
    (tab, stt, stt_note, piper)
}

/// Un `SpinRow` con el rango de `dayana-common`; título y subtítulo fijos y sin markup (O-2).
fn spin_row(title: &str, subtitle: &str, spin: Spin) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(spin.min, spin.max, spin.step);
    row.set_title(title);
    row.set_subtitle(subtitle);
    row.set_use_markup(false);
    row.set_digits(SPIN_DIGITS);
    row
}

impl Settings {
    pub(super) fn stt_choice(&self) -> SttChoice {
        let choice = usize::try_from(self.stt.selected())
            .ok()
            .and_then(|i| STT.get(i));
        choice.map_or_else(
            || {
                warn("Ajustes: el desplegable del Whisper no tiene elección; se toma el de serie");
                SttChoice::default()
            },
            |(c, _)| *c,
        )
    }

    pub(super) fn set_stt(&self, choice: SttChoice) {
        // `STT` tiene las 4 opciones de `SttChoice` y cabe en `u32`: no debería darse.
        let index = STT
            .iter()
            .position(|(c, _)| *c == choice)
            .and_then(|i| u32::try_from(i).ok());
        self.stt.set_selected(index.unwrap_or_else(|| {
            warn("Ajustes: el Whisper cargado no está en el desplegable; se muestra el primero");
            0
        }));
    }

    /// El aviso del Whisper y, si `secrets.toml` no se pudo leer, el porqué.
    pub(super) fn refresh_stt(&self) {
        let mut note = stt_provider(self.stt_choice())
            .and_then(|(kind, _)| stt_warning(self.stt_choice(), self.has_key(kind)))
            .unwrap_or_default();
        if let Some(keys) = self.keys_note() {
            if !note.is_empty() {
                note.push('\n');
            }
            note.push_str(&keys);
        }
        self.stt_note.set_text(&note);
        self.stt_note.set_visible(!note.is_empty());
    }
}

impl Settings {
    /// Muestra la voz y los parámetros de `voice`. La voz configurada sale aunque no esté
    /// instalada, marcada, para no perderla al guardar. Un umbral fuera de su rango se enseña en
    /// el más cercano (`clamp_threshold`). Da el aviso de la pestaña, que también se pone en ella.
    pub(super) fn set_voice(&self, voice: &VoiceConfig) -> Option<String> {
        let configured = voice.piper_voice();
        let mut notes = self.fill_voices(self.scan(), configured, configured);
        let p = &self.piper;
        let (l, n, w) = SPEECH_DEFAULT;
        p.length
            .set_value(voice.length_scale().map_or(l, f64::from));
        p.noise.set_value(voice.noise_scale().map_or(n, f64::from));
        p.noise_w.set_value(voice.noise_w().map_or(w, f64::from));
        let (threshold, note) = clamp_threshold(voice.wake_threshold());
        p.threshold.set_value(sensitivity_shown(threshold));
        // Sin cambio de valor no hay aviso de GTK: la nota se pone igual.
        p.threshold.notify("value");
        notes.extend(note);
        self.voice_note(&notes)
    }

    /// La carpeta de voces; sin `paths` ya se avisa de que falta HOME: solo queda la configurada.
    fn scan(&self) -> VoiceScan {
        self.paths
            .as_ref()
            .map_or_else(VoiceScan::default, |p| scan_voices(&p.models_dir))
    }

    /// Llena el desplegable con las voces de `scan` y `configured` (marcada si no está instalada,
    /// para no perderla al guardar) y elige `keep` si sigue, o si no `configured`. No toca los
    /// `SpinRow`: refrescar tras descargar o borrar no pierde lo que no se ha guardado. Da el aviso
    /// de la carpeta, si lo hay.
    fn fill_voices(&self, scan: VoiceScan, configured: &str, keep: &str) -> Vec<String> {
        let notes: Vec<String> = scan.note().into_iter().collect();
        let mut names = scan.voices;
        *self.piper.installed.borrow_mut() = names.clone();
        let mut labels = names.clone();
        if !names.iter().any(|n| n == configured) {
            labels.push(format!("{configured} (no instalada)"));
            names.push(configured.to_owned());
        }
        let index = names
            .iter()
            .position(|n| n == keep)
            .or_else(|| names.iter().position(|n| n == configured))
            // `names` siempre lleva `configured`: no se da.
            .unwrap_or(0);
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        let p = &self.piper;
        // Lo elegido se guarda antes del modelo: el aviso de `selected` lo lee al cambiarlo.
        *p.voices.borrow_mut() = names;
        p.voice.set_model(Some(&gtk::StringList::new(&labels)));
        match u32::try_from(index) {
            Ok(index) => p.voice.set_selected(index),
            // Más de 4 000 millones de voces: se queda sin elección y se guarda la cargada.
            Err(_) => {
                warn("Ajustes: demasiadas voces en la carpeta; se conserva la configurada");
                p.voice.set_selected(gtk::INVALID_LIST_POSITION);
            }
        }
        self.refresh_voice_ops();
        notes
    }

    /// Pone `notes` bajo la voz y las da juntas, si hay alguna.
    fn voice_note(&self, notes: &[String]) -> Option<String> {
        let note = notes.join("\n");
        self.piper.note.set_text(&note);
        self.piper.note.set_visible(!note.is_empty());
        (!note.is_empty()).then_some(note)
    }

    /// La voz elegida; sin elección, la cargada.
    pub(super) fn piper_voice_shown(&self) -> String {
        let voices = self.piper.voices.borrow();
        usize::try_from(self.piper.voice.selected())
            .ok()
            .and_then(|i| voices.get(i).cloned())
            .unwrap_or_else(|| self.voice.borrow().piper_voice().to_owned())
    }

    /// Velocidad, expresividad y variación tal como se guardarían: lo cargado si no se tocaron.
    pub(super) fn speech_shown(&self) -> (Option<f32>, Option<f32>, Option<f32>) {
        let voice = self.voice.borrow();
        let p = &self.piper;
        speech_to_save(
            (voice.length_scale(), voice.noise_scale(), voice.noise_w()),
            (p.length.value(), p.noise.value(), p.noise_w.value()),
        )
    }

    /// El umbral tal como se guardaría: el cargado (llevado a su rango) si no se tocó.
    pub(super) fn threshold_shown(&self) -> Option<f32> {
        let (read, _) = clamp_threshold(self.voice.borrow().wake_threshold());
        threshold_to_save(read, self.piper.threshold.value())
    }
}

impl Settings {
    /// ▶ Escuchar: pide la muestra con lo que hay en la pestaña, esté o no guardado. Hasta que
    /// vuelva la respuesta el botón queda desactivado (una muestra a la vez).
    pub(super) fn connect_preview(self: &std::rc::Rc<Self>) {
        let weak = std::rc::Rc::downgrade(self);
        self.piper.preview.connect_clicked(move |button| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            let p = &this.piper;
            let (voice, length_scale, noise_scale, noise_w) = preview_args(
                &this.piper_voice_shown(),
                (p.length.value(), p.noise.value(), p.noise_w.value()),
            );
            let order = Order::PreviewVoice {
                voice,
                length_scale,
                noise_scale,
                noise_w,
            };
            if this.orders.send(order).is_ok() {
                button.set_sensitive(false);
            } else {
                this.say("No se pudo reproducir la muestra.");
            }
        });
    }

    /// Volvió `PreviewVoice`: se reactiva ▶ y, si falló, se dice con un texto fijo; si fue bien,
    /// se borra el aviso de una muestra anterior que falló (y solo ese).
    pub(super) fn previewed(&self, result: &zbus::Result<()>) {
        self.piper.preview.set_sensitive(true);
        if let Some(text) = preview_error_text(result) {
            self.say(text);
        } else if is_preview_error(&self.message.text()) {
            self.say("");
        }
    }
}

/// MB-09: buscar, descargar y eliminar voces. Una operación a la vez; mientras dura, «Buscar
/// voces», «Descargar» y «Eliminar» quedan desactivados.
impl Settings {
    pub(super) fn connect_voice_ops(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.piper.search.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.search_voices();
            }
        });
        let weak = Rc::downgrade(self);
        self.piper.delete.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let key = this.piper_voice_shown();
                this.voice_step(VoiceEvent::ClickDelete(key));
            }
        });
        let weak = Rc::downgrade(self);
        self.piper.voice.connect_selected_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.refresh_voice_ops();
            }
        });
    }

    /// Si hay una búsqueda, una descarga o un borrado (o su pregunta) en curso.
    fn voice_busy(&self) -> bool {
        self.piper.busy.get() || *self.piper.ops.borrow() != VoiceOps::Idle
    }

    /// Activa o desactiva los botones según lo que haya en curso y la voz elegida.
    pub(super) fn refresh_voice_ops(&self) {
        let p = &self.piper;
        let busy = self.voice_busy();
        p.search.set_sensitive(!busy);
        p.catalog_list.set_sensitive(!busy);
        let configured = self.voice.borrow().piper_voice().to_owned();
        p.delete.set_sensitive(delete_enabled(
            &self.piper_voice_shown(),
            &configured,
            &p.installed.borrow(),
            busy,
        ));
    }

    /// Un aviso de buscar, descargar o borrar; vacío lo esconde.
    fn voice_say(&self, message: &str) {
        self.piper.catalog_note.set_text(message);
        self.piper.catalog_note.set_visible(!message.is_empty());
    }

    /// Vuelve a leer la carpeta tras descargar o borrar, sin perder lo no guardado.
    fn refresh_voices(self: &Rc<Self>) {
        let keep = self.piper_voice_shown();
        let (configured, threshold) = {
            let voice = self.voice.borrow();
            (voice.piper_voice().to_owned(), voice.wake_threshold())
        };
        let mut notes = self.fill_voices(self.scan(), &configured, &keep);
        notes.extend(clamp_threshold(threshold).1);
        // El aviso queda bajo la voz; el de Guardar no se toca.
        self.voice_note(&notes);
        self.show_catalog();
    }

    fn search_voices(&self) {
        if self.voice_busy() {
            return;
        }
        if self.orders.send(Order::VoiceCatalog).is_ok() {
            self.piper.busy.set(true);
            self.voice_say("Buscando voces…");
        } else {
            self.voice_say("No se pudo consultar el catálogo.");
        }
        self.refresh_voice_ops();
    }

    /// Volvió `VoiceCatalog`.
    pub(super) fn catalog_arrived(self: &Rc<Self>, result: zbus::Result<Vec<CatalogVoice>>) {
        self.piper.busy.set(false);
        // Las voces del catálogo nuevo; `None` si falló (el aviso ya es el del fallo).
        let total = match (catalog_error_text(&result), result) {
            (Some(text), _) => {
                self.voice_say(text);
                None
            }
            (None, Ok(catalog)) => {
                let total = catalog.len();
                *self.piper.catalog.borrow_mut() = catalog;
                Some(total)
            }
            // `catalog_error_text` solo da `None` con `Ok`.
            (None, Err(_)) => {
                self.voice_say("No se pudo consultar el catálogo.");
                None
            }
        };
        let shown = self.show_catalog();
        if let Some(total) = total {
            self.voice_say(catalog_notice(total, shown).unwrap_or_default());
        }
        self.refresh_voice_ops();
    }

    /// Pinta las voces del catálogo que no están instaladas, cada una con «Descargar», y da
    /// cuántas.
    fn show_catalog(self: &Rc<Self>) -> usize {
        let p = &self.piper;
        while let Some(child) = p.catalog_list.first_child() {
            p.catalog_list.remove(&child);
        }
        let rows = catalog_rows(&p.catalog.borrow(), &p.installed.borrow());
        p.catalog_list.set_visible(!rows.is_empty());
        let shown = rows.len();
        for (key, label, bytes) in rows {
            let name = one_line(&strip_unsafe(&label));
            let row = adw::ActionRow::builder()
                .title(&name)
                .subtitle(size_text(bytes))
                .use_markup(false)
                .build();
            let button = gtk::Button::builder()
                .label("Descargar")
                .valign(gtk::Align::Center)
                .build();
            button.update_property(&[gtk::accessible::Property::Label(&format!(
                "Descargar {name}"
            ))]);
            row.add_suffix(&button);
            let weak = Rc::downgrade(self);
            // Débil: la fila tiene el botón y el botón esta closure; una fuerte no la soltaría.
            let target = row.downgrade();
            button.connect_clicked(move |button| {
                if let (Some(this), Some(row)) = (weak.upgrade(), target.upgrade()) {
                    this.download(&key, &name, &row, button);
                }
            });
            p.catalog_list.append(&row);
        }
        shown
    }

    fn download(&self, key: &str, name: &str, row: &adw::ActionRow, button: &gtk::Button) {
        if self.voice_busy() {
            return;
        }
        let order = Order::DownloadVoice {
            key: key.to_owned(),
        };
        if self.orders.send(order).is_err() {
            self.voice_say("No se pudo descargar la voz.");
            return;
        }
        self.piper.busy.set(true);
        let what = format!("Descargando {name}");
        let spinner = adw::Spinner::new();
        // `adw::Spinner` solo es `Accessible` con la feature `gtk_v4_10` de libadwaita; todo
        // `GtkWidget` lo es, así que la etiqueta se pone por ahí sin tocar Cargo.toml.
        spinner
            .upcast_ref::<gtk::Widget>()
            .update_property(&[gtk::accessible::Property::Label(&what)]);
        button.set_visible(false);
        row.add_suffix(&spinner);
        self.voice_say(&format!("{what}…"));
        self.refresh_voice_ops();
    }

    /// Volvió `DownloadVoice`.
    pub(super) fn downloaded(self: &Rc<Self>, key: &str, result: &zbus::Result<()>) {
        self.piper.busy.set(false);
        match download_error_text(result) {
            Some(text) => self.voice_say(text),
            None => self.voice_say(&format!(
                "Voz descargada: {}.",
                one_line(&strip_unsafe(key))
            )),
        }
        self.refresh_voices();
        self.refresh_voice_ops();
    }

    /// Avanza la confirmación del borrado y hace lo que toque.
    fn voice_step(self: &Rc<Self>, event: VoiceEvent) {
        let effect = self.piper.ops.borrow_mut().step(event);
        match effect {
            Some(VoiceEffect::AskConfirm(key)) => self.ask_delete(&key),
            Some(VoiceEffect::SendDelete(key)) => {
                if self.orders.send(Order::DeleteVoice { key }).is_err() {
                    self.voice_say("No se pudo borrar la voz.");
                    self.voice_step(VoiceEvent::Done);
                }
            }
            None => {}
        }
        self.refresh_voice_ops();
    }

    /// La pregunta antes de borrar, como en Notas: cancelar es lo de por defecto y lo que da
    /// cerrar; solo la respuesta «delete» confirma (`response_event`).
    fn ask_delete(self: &Rc<Self>, key: &str) {
        let name = one_line(&strip_unsafe(key));
        let dialog = adw::AlertDialog::new(
            Some("¿Borrar la voz?"),
            Some(&format!(
                "«{name}» se borrará del PC. El borrado es definitivo: para usarla otra vez \
                 habrá que descargarla de nuevo."
            )),
        );
        dialog.add_responses(&[("cancel", "Cancelar"), ("delete", "Borrar")]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        // Intro o Escape sin mirar no borran.
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            if let Some(this) = weak.upgrade() {
                this.voice_step(response_event(response));
            }
        });
        // Cerrado sin respuesta, `VoiceOps` no se queda en `Confirming`; tras una respuesta, en
        // `Idle` o `Working`, un `Cancel` no hace nada.
        let weak = Rc::downgrade(self);
        dialog.connect_closed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.voice_step(VoiceEvent::Cancel);
            }
        });
        dialog.present(Some(&self.root));
    }

    /// Volvió `DeleteVoice`.
    pub(super) fn deleted(self: &Rc<Self>, key: &str, result: &zbus::Result<()>) {
        self.voice_step(VoiceEvent::Done);
        match delete_error_text(result) {
            Some(text) => self.voice_say(text),
            None => self.voice_say(&format!("Voz borrada: {}.", one_line(&strip_unsafe(key)))),
        }
        self.refresh_voices();
    }
}
