//! W-11b (#47, RF-06.7): une la pestaña Ajustes de `ui/settings.slint` con [`crate::settings`]. Solo
//! existe en Windows.
//!
//! RF-05: como las demás pestañas, con una tarjeta de aprobación a la vista está oculta y nada de
//! aquí hace efecto. La clave tecleada solo pasa de su campo a `save`: no se copia a ningún modelo
//! ni se registra.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use dayana_common::config::{AppsOff, ProviderConfig, ProviderKind};
use dayana_common::paths::Paths;
use dayana_common::ui_settings::{
    AlertSwitches, ISLAND_POSITIONS, LENGTH_SPIN, NOISE_SPIN, NOISE_W_SPIN, SENSITIVITY_SPIN, Spin,
    add_tooltip, can_add, can_add_repo, can_remove, island_position_index, kind_edit, move_row,
    section_of, section_title, sensitivity_note,
};
use dayana_common::ui_text::provider_label;
use dayana_common::ui_views::app_label;
use dayana_win32::{KnownFolder, known_folder};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::LinkError;
use crate::record_wake::{WAKE_BUTTON_LABEL, WAKE_BUTTON_NAME, WakeRecordUi};
use crate::record_wake_proc::DayanaLauncher;
use crate::settings::{
    ALERTS_IDLE_NOTE, PendingUi, REPOS_IDLE_NOTE, ReloadKind, STT_OPTIONS, Screen, SettingsModel,
    Shown, WINDOWS_APPS, accent_labels, accent_to_index, blank_provider, closed_note,
    kind_from_index, kind_index, row_config,
};
use crate::ui::{AppRow, MainWindow, ProviderFields, Range, SettingsForm};
use crate::ui_pages::without_card;

/// Cada cuánto se mira al hijo de «Grabar "Dayana"» mientras graba.
const WAKE_POLL: Duration = Duration::from_millis(250);

/// Una fila de proveedor: sus campos y la clave tecleada.
type Row = (ProviderFields, SharedString);

/// Pide a Dayana que relea `[ui]` ([`crate::Link::reload_ui`]) o que valide y se reinicie
/// ([`crate::Link::reload_config`]), según [`ReloadKind`]; da el `id` de la llamada.
type Reload = Box<dyn Fn(ReloadKind) -> Result<u64, LinkError>>;

pub(crate) struct SettingsView {
    model: RefCell<SettingsModel>,
    /// `None` sin conexión con Dayana.
    reload: RefCell<Option<Reload>>,
    /// El `ReloadUi` o `ReloadConfig` sin contestar: su `id` y lo que se dirá.
    pending: RefCell<Option<(u64, PendingUi)>>,
    /// Dayana aceptó reiniciarse: lo que se cierre a partir de ahí no es un fallo (#117, T9b).
    restarting: Cell<bool>,
    apps: Rc<VecModel<AppRow>>,
    repos: Rc<VecModel<SharedString>>,
    /// «Grabar "Dayana"» (#110). Al soltar la vista se suelta el hijo y se corta.
    wake: Rc<RefCell<WakeRecordUi>>,
    /// Solo corre mientras graba: en reposo no hay despertares.
    wake_timer: Rc<Timer>,
}

/// Las rutas del demonio (`Paths::resolve_windows` con las tres carpetas); `None` (y la pestaña lo
/// dice) si Windows no da alguna.
pub(crate) fn default_paths() -> Option<Paths> {
    let paths = || -> std::io::Result<Paths> {
        Ok(Paths::resolve_windows(
            &known_folder(KnownFolder::Profile)?,
            &known_folder(KnownFolder::RoamingAppData)?,
            &known_folder(KnownFolder::LocalAppData)?,
        ))
    };
    match paths() {
        Ok(paths) => Some(paths),
        Err(e) => {
            crate::diag!("dayana-win-ui: no se sabe dónde está la configuración ({e})");
            None
        }
    }
}

/// Pone los textos fijos de la pestaña y une sus avisos. Se lee al entrar en ella.
pub(crate) fn attach(window: &MainWindow, paths: Option<Paths>) -> Rc<SettingsView> {
    let view = Rc::new(SettingsView {
        model: RefCell::new(SettingsModel::new(paths)),
        reload: RefCell::default(),
        pending: RefCell::default(),
        restarting: Cell::new(false),
        apps: Rc::default(),
        repos: Rc::default(),
        wake: Rc::new(RefCell::new(WakeRecordUi::new(Box::new(DayanaLauncher)))),
        wake_timer: Rc::new(Timer::default()),
    });
    let form = window.global::<SettingsForm>();
    form.set_wake_label(WAKE_BUTTON_LABEL.into());
    form.set_wake_button_name(WAKE_BUTTON_NAME.into());
    form.set_kinds(texts(
        ProviderKind::ALL.map(|k| provider_label(k.name()).to_owned()),
    ));
    form.set_vertex_kind(kind_index(ProviderKind::Vertex));
    form.set_alerts_idle_note(ALERTS_IDLE_NOTE.into());
    form.set_repos_idle_note(REPOS_IDLE_NOTE.into());
    form.set_stt_options(texts(STT_OPTIONS.map(|(_, label)| label.to_owned())));
    form.set_positions(texts(ISLAND_POSITIONS.map(|(_, label)| label.to_owned())));
    form.set_length_range(range(LENGTH_SPIN));
    form.set_noise_range(range(NOISE_SPIN));
    form.set_noise_w_range(range(NOISE_W_SPIN));
    form.set_sensitivity_range(range(SENSITIVITY_SPIN));
    form.set_apps(ModelRc::from(view.apps.clone()));
    form.set_repos(ModelRc::from(view.repos.clone()));

    // Todos los avisos pasan por `without_card` (RF-05).
    macro_rules! on {
        ($register:ident, |$v:ident, $w:ident $(, $arg:ident)*| $body:expr) => {{
            let (v, weak) = (view.clone(), window.as_weak());
            form.$register(move |$($arg),*| {
                if let Some(window) = without_card(&weak) {
                    let ($v, $w) = (&v, &window);
                    $body;
                }
            });
        }};
    }
    on!(on_save, |v, w| v.save(w));
    on!(on_kind_changed, |v, w, i| v.kind_changed(w, i));
    on!(on_move_row, |v, w, i, up| v.edit_rows(w, |rows| {
        if let Ok(i) = usize::try_from(i) {
            // La fila entera, con su clave.
            // shortcut: el foco se queda en la tarjeta, no sigue a la fila como en GTK; seguirla si se pide con Narrador.
            let _new_position = move_row(rows, i, up);
        }
    }));
    on!(on_remove_row, |v, w, i| v.edit_rows(w, |rows| {
        if let Ok(i) = usize::try_from(i)
            && i < rows.len()
            && can_remove(rows.len())
        {
            rows.remove(i);
        }
    }));
    on!(on_add_row, |v, w| v.edit_rows(w, |rows| {
        if can_add(rows.len()) {
            rows.push((fields(&blank_provider()), SharedString::new()));
        }
    }));
    on!(on_add_repo, |v, w| {
        if can_add_repo(v.repos.row_count()) {
            v.repos.push(SharedString::new());
        }
        v.refresh(w)
    });
    on!(on_remove_repo, |v, w, i| {
        if let Ok(i) = usize::try_from(i)
            && i < v.repos.row_count()
        {
            v.repos.remove(i);
        }
        v.refresh(w)
    });
    on!(on_stt_changed, |v, w| v.refresh(w));
    on!(on_sensitivity_moved, |v, w| v.refresh(w));
    on!(on_record_wake, |v, w| v.record_wake(w));
    view
}

impl SettingsView {
    /// Al entrar en la pestaña: se relee, salvo que haya cambios que se perderían.
    pub(crate) fn enter(&self, window: &MainWindow) {
        if self.has_unsaved(window) {
            return;
        }
        let (shown, message) = self.model.borrow_mut().load();
        self.paint(window, &shown, &[]);
        window.global::<SettingsForm>().set_message(message.into());
    }

    /// `true` si hay cambios sin guardar o una clave tecleada.
    pub(crate) fn has_unsaved(&self, window: &MainWindow) -> bool {
        let typed = read_rows(&window.global()).iter().any(|r| !r.1.is_empty());
        self.model.borrow().has_unsaved(&self.screen(window), typed)
    }

    /// Lo que hay en la pantalla, sin las claves.
    fn screen(&self, window: &MainWindow) -> Screen {
        let form = window.global::<SettingsForm>();
        let model = self.model.borrow();
        let allowed: Vec<bool> = self.apps.iter().map(|a| a.allowed).collect();
        Screen {
            providers: read_rows(&form).iter().map(|r| config(&r.0)).collect(),
            stt: model.stt_from_index(form.get_stt()),
            piper_voice: model.voice_from_index(form.get_voice()),
            speech: (
                form.get_length().into(),
                form.get_noise().into(),
                form.get_noise_w().into(),
            ),
            sensitivity: form.get_sensitivity().into(),
            watch_repos: self.repos.iter().map(Into::into).collect(),
            apps_off: model.apps_off(&allowed),
            alerts: AlertSwitches {
                battery: form.get_battery(),
                disk: form.get_disk(),
                speak: form.get_speak(),
            },
            island_position: model.island_from_index(form.get_position()),
            accent: model.accent_from_index(form.get_accent()),
        }
    }

    /// Pinta `shown`; `keys` son las claves tecleadas que se quedan en sus campos.
    fn paint(&self, window: &MainWindow, shown: &Shown, keys: &[SharedString]) {
        let form = window.global::<SettingsForm>();
        let s = &shown.screen;
        let rows: Vec<Row> = s
            .providers
            .iter()
            .enumerate()
            .map(|(i, p)| (fields(p), keys.get(i).cloned().unwrap_or_default()))
            .collect();
        write_rows(&form, rows);
        form.set_stt(position(STT_OPTIONS.iter().map(|(c, _)| *c == s.stt)));
        form.set_voices(texts(shown.voice_labels.clone()));
        form.set_voice(position(shown.voices.iter().map(|v| *v == s.piper_voice)));
        // Los controles son `float` (f32) y van acotados a rangos de 2 decimales.
        form.set_length(s.speech.0 as f32);
        form.set_noise(s.speech.1 as f32);
        form.set_noise_w(s.speech.2 as f32);
        form.set_sensitivity(s.sensitivity as f32);
        form.set_sections_read(shown.sections_read);
        self.apps.set_vec(app_rows(s.apps_off));
        form.set_battery(s.alerts.battery);
        form.set_disk(s.alerts.disk);
        form.set_speak(s.alerts.speak);
        let repos: Vec<SharedString> = s.watch_repos.iter().map(Into::into).collect();
        self.repos.set_vec(repos);
        // Como mucho 3.
        form.set_position(island_position_index(s.island_position) as i32);
        form.set_accents(texts(accent_labels(s.accent)));
        form.set_accent(accent_to_index(s.accent));
        self.refresh(window);
    }

    /// Lo que depende de lo elegido: de quién hay clave, el aviso del Whisper y el de la
    /// sensibilidad, y si cabe otro repositorio.
    fn refresh(&self, window: &MainWindow) {
        let form = window.global::<SettingsForm>();
        let model = self.model.borrow();
        let mut rows = read_rows(&form);
        for row in &mut rows {
            row.0.key_label = model.key_label(config(&row.0).kind).into();
        }
        write_rows(&form, rows);
        form.set_stt_note(model.stt_note(model.stt_from_index(form.get_stt())).into());
        let note = sensitivity_note(form.get_sensitivity().into());
        form.set_sensitivity_note(note.unwrap_or_default().into());
        form.set_can_add_repo(can_add_repo(self.repos.row_count()));
    }

    fn edit_rows(&self, window: &MainWindow, edit: impl FnOnce(&mut Vec<Row>)) {
        let form = window.global::<SettingsForm>();
        let mut rows = read_rows(&form);
        edit(&mut rows);
        write_rows(&form, rows);
        self.refresh(window);
    }

    /// El desplegable del tipo cambió: lo de un tipo no vale para otro, tampoco la clave tecleada.
    fn kind_changed(&self, window: &MainWindow, index: i32) {
        self.edit_rows(window, |rows| {
            // `.ok()`: un índice negativo no es ninguna fila (las tarjetas solo mandan 0 a 2).
            let Some(row) = usize::try_from(index).ok().and_then(|i| rows.get_mut(i)) else {
                return;
            };
            let shown = kind_from_index(row.0.shown_kind, ProviderKind::ALL[0]);
            let new = kind_from_index(row.0.kind, shown);
            let edit = kind_edit(&config(&row.0), shown, new);
            if edit.clear_key {
                *row = (fields(&edit.config), SharedString::new());
            }
        });
    }

    fn save(&self, window: &MainWindow) {
        let form = window.global::<SettingsForm>();
        let screen = self.screen(window);
        let mut typed: Vec<SharedString> = read_rows(&form).into_iter().map(|r| r.1).collect();
        let keys: Vec<&str> = typed.iter().map(SharedString::as_str).collect();
        let report = self.model.borrow_mut().save(&screen, &keys);
        for i in report.saved_keys {
            if let Some(key) = typed.get_mut(i) {
                *key = SharedString::new();
            }
        }
        if let Some(shown) = report.shown {
            self.paint(window, &shown, &typed);
        }
        form.set_message(report.message.into());
        // Este Guardar sustituye al que esperaba: sin recargar, queda dicho que es al reiniciar.
        let older = self.pending.borrow_mut().take().map(|(_, pending)| pending);
        if let Some(pending) = report.reload {
            self.apply(window, pending.after(older));
        }
    }

    /// El botón «Grabar "Dayana"»: lanza el hijo y lo vigila con un temporizador hasta que termina.
    fn record_wake(&self, window: &MainWindow) {
        let started = self.wake.borrow_mut().press();
        paint_wake(window, &self.wake.borrow());
        if !started {
            return;
        }
        let (wake, weak, timer) = (
            self.wake.clone(),
            window.as_weak(),
            Rc::downgrade(&self.wake_timer),
        );
        self.wake_timer
            .start(TimerMode::Repeated, WAKE_POLL, move || {
                let changed = wake.borrow_mut().poll();
                if changed && let Some(window) = weak.upgrade() {
                    paint_wake(&window, &wake.borrow());
                }
                if wake.borrow().button_enabled()
                    && let Some(timer) = timer.upgrade()
                {
                    timer.stop();
                }
            });
    }

    /// Por dónde se pide a Dayana que aplique lo guardado.
    pub(crate) fn on_reload(
        &self,
        reload: impl Fn(ReloadKind) -> Result<u64, LinkError> + 'static,
    ) {
        *self.reload.borrow_mut() = Some(Box::new(reload));
    }

    fn apply(&self, window: &MainWindow, pending: PendingUi) {
        let sent = match self.reload.borrow().as_ref() {
            Some(reload) => reload(pending.kind()).map_err(|e| e.to_string()),
            None => Err("no hay conexión con Dayana".to_owned()),
        };
        match sent {
            Ok(call) => *self.pending.borrow_mut() = Some((call, pending)),
            Err(why) => say(window, &pending.finished(Err(&why))),
        }
    }

    /// La respuesta a la llamada `id`; `false` si no era el reinicio o el `ReloadUi` que se esperaba.
    pub(crate) fn reload_answered(
        &self,
        window: &MainWindow,
        id: u64,
        ok: bool,
        error: Option<&str>,
    ) -> bool {
        let ours = self.pending.borrow_mut().take_if(|(call, _)| *call == id);
        let Some((_, pending)) = ours else {
            return false;
        };
        let result = if ok {
            Ok(())
        } else {
            Err(error.unwrap_or("Dayana no lo aceptó"))
        };
        if pending.restarts(result) {
            self.restarting.set(true);
        }
        say(window, &pending.finished(result));
        true
    }

    /// La tubería se cerró: lo que se esperaba no va a llegar. Devuelve lo que se dice (tras un
    /// reinicio aceptado, que se reinició y no un error).
    pub(crate) fn link_closed(&self, window: &MainWindow, error: &LinkError) -> String {
        // `replace`: solo el primer cierre tras el reinicio dice «se reinició»; los siguientes son normales.
        let restarting = self.restarting.replace(false);
        let note = closed_note(restarting, error);
        if restarting {
            say(window, &note);
        } else if let Some((_, pending)) = self.pending.borrow_mut().take() {
            say(window, &pending.finished(Err(&note)));
        }
        note
    }
}

fn paint_wake(window: &MainWindow, wake: &WakeRecordUi) {
    let form = window.global::<SettingsForm>();
    form.set_wake_enabled(wake.button_enabled());
    form.set_wake_status(wake.status().into());
    form.set_wake_status_name(wake.status_name().into());
}

fn say(window: &MainWindow, message: &str) {
    window.global::<SettingsForm>().set_message(message.into());
}

fn texts(items: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    let items: Vec<SharedString> = items.into_iter().map(Into::into).collect();
    ModelRc::new(VecModel::from(items))
}

fn range(spin: Spin) -> Range {
    // Rangos de 2 decimales: caben en f32 sin más que el redondeo.
    Range {
        minimum: spin.min as f32,
        maximum: spin.max as f32,
        step: spin.step as f32,
    }
}

/// La primera fila que es `true`; sin ninguna, -1 (sin elección).
fn position(mut items: impl Iterator<Item = bool>) -> i32 {
    let found = items.position(|is| is);
    // Los desplegables tienen pocas filas: el índice siempre cabe. Sin ninguna, `*_from_index` lo avisa.
    found.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1)
}

/// Las filas de `Apps`, en el orden de [`WINDOWS_APPS`], con el título de cada sección en la primera.
fn app_rows(off: AppsOff) -> Vec<AppRow> {
    let mut previous = None;
    WINDOWS_APPS
        .into_iter()
        .map(|app| {
            let section = section_of(app);
            let title = match previous.replace(section) {
                Some(before) if before == section => "",
                _ => section_title(section),
            };
            AppRow {
                section: title.into(),
                label: app_label(app).into(),
                allowed: !off.is_off(app),
            }
        })
        .collect()
}

fn fields(p: &ProviderConfig) -> ProviderFields {
    ProviderFields {
        kind: kind_index(p.kind),
        shown_kind: kind_index(p.kind),
        model: p.model.as_str().into(),
        images: p.images,
        project: p.project.as_deref().unwrap_or_default().into(),
        location: p.location.as_deref().unwrap_or_default().into(),
        key_label: SharedString::new(),
    }
}

/// Lo que pide una fila.
fn config(f: &ProviderFields) -> ProviderConfig {
    let shown = kind_from_index(f.shown_kind, ProviderKind::ALL[0]);
    let kind = kind_from_index(f.kind, shown);
    row_config(kind, &f.model, f.images, &f.project, &f.location)
}

/// Las filas a la vista (como mucho 3).
fn read_rows(form: &SettingsForm<'_>) -> Vec<Row> {
    let all = [
        (form.get_row0(), form.get_key0()),
        (form.get_row1(), form.get_key1()),
        (form.get_row2(), form.get_key2()),
    ];
    // `count` solo lo pone `write_rows`: nunca es negativo.
    let count = usize::try_from(form.get_count()).unwrap_or_default();
    all.into_iter().take(count).collect()
}

/// Pone las filas; los huecos que sobran quedan vacíos, también sus claves.
fn write_rows(form: &SettingsForm<'_>, rows: Vec<Row>) {
    let count = rows.len();
    let mut rows = rows.into_iter();
    let mut next = || rows.next().unwrap_or_default();
    let (row, key) = next();
    form.set_row0(row);
    form.set_key0(key);
    let (row, key) = next();
    form.set_row1(row);
    form.set_key1(key);
    let (row, key) = next();
    form.set_row2(row);
    form.set_key2(key);
    // Como mucho 3 (`can_add`; `Config` no admite más).
    form.set_count(count as i32);
    form.set_can_add(can_add(count));
    form.set_add_hint(add_tooltip(count).unwrap_or_default().into());
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use crate::LinkError;

    use dayana_common::config::{App, Config, ProviderKind};
    use dayana_common::island::IslandPosition;
    use dayana_common::paths::Paths;
    use dayana_common::secrets::Secrets;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
    use slint::{
        ComponentHandle, LogicalPosition, Model, PhysicalSize, PlatformError, Rgb8Pixel,
        SharedString,
    };

    use dayana_common::ui_views::{RESTARTED_NOTE, RESTARTING_NOTE};

    use crate::settings::{
        ALERTS_IDLE_NOTE, APPLIED_NOTE, APPLYING_NOTE, DISCARD_QUESTION, NOT_APPLIED_NOTE,
        REPOS_IDLE_NOTE, ReloadKind, SAVED_NOTE, WINDOWS_APPS,
    };
    use crate::ui::{MainWindow, SettingsForm};

    const SETTINGS_PAGE: i32 = 4;

    const CONFIG: &str = r##"[[providers]]
kind = 'groq'
model = 'llama'

[[providers]]
kind = 'vertex'
model = 'gemini'
project = 'mi-proyecto'
location = 'global'

[voice]
stt = 'local'
piper_voice = 'es_AR-daniela-high'
wake_threshold = 0.62
length_scale = 1.17
noise_scale = 0.333

[alerts]
battery = false

[apps]
off = ['calendar']

[ui]
island_position = "left"
accent = "#112233"
"##;

    struct Headless(Rc<MinimalSoftwareWindow>);

    impl Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(self.0.clone())
        }
    }

    /// Todo lo que la pestaña tiene en pantalla, claves incluidas.
    fn seen(form: &SettingsForm<'_>) -> String {
        format!(
            "{:?} {:?} {:?} {} [{}|{}|{}] {} {} {} {} {} {:?} {} {}",
            form.get_row0(),
            form.get_row1(),
            form.get_row2(),
            form.get_count(),
            form.get_key0(),
            form.get_key1(),
            form.get_key2(),
            form.get_stt(),
            form.get_sensitivity(),
            form.get_position(),
            form.get_battery(),
            form.get_message(),
            form.get_repos().iter().collect::<Vec<_>>(),
            form.get_apps().row_count(),
            form.get_stt_note(),
        )
    }

    /// RF-05, RF-06.7 (#47): sin pantalla. Se carga al entrar, se escribe con el teclado y se guarda
    /// con el botón; la clave no vuelve a nada que se vea; cerrar con cambios pregunta; con una
    /// tarjeta, nada de la pestaña hace efecto.
    #[test]
    #[ignore = "necesita una fuente: en Wine, SLINT_DEFAULT_FONT=<archivo .ttf>"]
    fn settings_wiring() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let paths = Paths::resolve_windows(
            dir.path(),
            &dir.path().join("Roaming"),
            &dir.path().join("Local"),
        );
        std::fs::create_dir_all(&paths.config_dir)?;
        std::fs::create_dir_all(&paths.data_dir)?;
        std::fs::write(&paths.config_file, CONFIG)?;

        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen.clone())))?;
        let window = MainWindow::new()?;
        let view = crate::ui_pages::attach(&window, None, Some(paths.clone()), Rc::default());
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
        let click = |x: f32, y: f32| {
            let position = LogicalPosition::new(x, y);
            let button = PointerEventButton::Left;
            let w = window.window();
            w.dispatch_event(WindowEvent::PointerPressed { position, button });
            w.dispatch_event(WindowEvent::PointerReleased { position, button });
        };
        let close = || window.window().dispatch_event(WindowEvent::CloseRequested);
        window
            .window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        frame();
        let form = window.global::<SettingsForm>();

        window.set_page(SETTINGS_PAGE);
        frame();
        assert_eq!(form.get_count(), 2);
        assert_eq!(form.get_row0().model, "llama");
        assert_eq!(form.get_row1().project, "mi-proyecto");
        assert_eq!(form.get_apps().row_count(), WINDOWS_APPS.len());
        assert!(form.get_key0().is_empty() && form.get_key1().is_empty());
        assert_eq!(form.get_accent(), 6, "el personalizado, en su fila");
        // Cargar y pintar no cuenta como cambio (ningún control retoca lo leído): cerrar no pregunta.
        close();
        frame();
        assert_eq!(window.get_ask_title(), "");
        assert!(!window.window().is_visible());
        window.show()?;
        frame();

        // Con el teclado se llega al modelo y a la clave del primer proveedor.
        for _ in 0..30 {
            press(Key::Tab);
            frame();
            send("z".into());
            frame();
            if !form.get_key0().is_empty() {
                break;
            }
        }
        assert!(form.get_row0().model.contains('z'), "{}", seen(&form));
        assert_eq!(form.get_key0(), "z", "con Tab se llega a la clave");
        send("SECRETA".into());
        frame();
        let key = form.get_key0();
        assert_eq!(key, "zSECRETA");
        let model = form.get_row0().model;

        // Cambiar de pestaña no pierde la clave tecleada (como en GTK).
        for page in [0, SETTINGS_PAGE] {
            window.set_page(page);
            frame();
        }
        assert_eq!(form.get_key0(), key);

        // Cerrar con cambios pregunta; Intro y Escape cancelan.
        for cancel in [Key::Return, Key::Escape] {
            close();
            frame();
            assert_eq!(window.get_ask_title(), DISCARD_QUESTION.title);
            assert_eq!(window.get_ask_body(), DISCARD_QUESTION.body);
            press(cancel);
            frame();
            assert_eq!(window.get_ask_title(), "");
            assert!(window.window().is_visible());
        }
        assert_eq!(form.get_key0(), key);

        // El botón «Guardar», abajo a la derecha: escribe los dos archivos.
        click(405.0, 615.0);
        frame();
        assert!(
            form.get_message().starts_with(SAVED_NOTE),
            "{}",
            form.get_message()
        );
        let config = Config::load(&paths.config_file)?;
        assert_eq!(config.providers()[0].model, model.as_str());
        assert!(
            config.apps_off().is_off(App::Calendar),
            "oculta: se conserva"
        );
        assert_eq!(config.island_position(), IslandPosition::Left);
        assert_eq!(config.accent().as_config_str(), "#112233");
        assert_eq!(config.voice().wake_threshold(), Some(0.62));
        assert_eq!(config.voice().length_scale(), Some(1.17));
        assert_eq!(config.voice().noise_scale(), Some(0.333));
        assert_eq!(config.voice().noise_w(), None);
        assert_eq!(config.voice().piper_voice(), "es_AR-daniela-high");
        let secrets = Secrets::load(&paths.secrets_file)?;
        assert_eq!(
            secrets.get(ProviderKind::Groq).map(|k| k.expose()),
            Some(key.as_str())
        );
        assert_eq!(form.get_key0(), "", "el campo se vacía");
        assert!(form.get_row0().key_label.contains("configurada"));
        assert!(!seen(&form).contains("SECRETA"), "{}", seen(&form));
        assert!(!std::fs::read_to_string(&paths.config_file)?.contains("SECRETA"));
        let stored = std::fs::read(&paths.secrets_file)?;
        assert!(!stored.windows(7).any(|w| w == b"SECRETA"), "va con DPAPI");
        close();
        frame();
        assert!(!window.window().is_visible(), "guardado: no pregunta");
        window.show()?;
        frame();

        // Filas: la clave viaja con la suya, y cambiar de tipo la vacía junto con el modelo.
        form.invoke_add_row();
        assert_eq!(form.get_count(), 3);
        assert!(!form.get_can_add());
        form.set_key2("OTRA".into());
        form.invoke_move_row(2, true);
        assert_eq!(
            (form.get_key1(), form.get_key2()),
            ("OTRA".into(), "".into())
        );
        assert_eq!(form.get_row2().project, "mi-proyecto");
        form.invoke_remove_row(0);
        assert_eq!(form.get_count(), 2);
        assert_eq!(
            (form.get_key0(), form.get_key1()),
            ("OTRA".into(), "".into())
        );
        let mut row = form.get_row1();
        form.set_key1("MAS".into());
        row.kind = 1;
        form.set_row1(row);
        form.invoke_kind_changed(1);
        assert_eq!(form.get_row1().model, "");
        assert_eq!(form.get_row1().project, "");
        assert_eq!(form.get_key1(), "");
        form.invoke_remove_row(1);
        form.invoke_remove_row(0);
        assert_eq!(form.get_count(), 1, "queda al menos una");
        let mut row = form.get_row0();
        row.model = "otro".into();
        form.set_row0(row);
        form.set_key0("".into());

        // La posición de la isla, un repositorio y el Whisper se guardan.
        form.set_position(2);
        form.set_stt(0);
        form.invoke_stt_changed();
        form.invoke_add_repo();
        let repos = form.get_repos();
        repos.set_row_data(repos.row_count() - 1, "github:a/b".into());
        form.invoke_save();
        frame();
        let config = Config::load(&paths.config_file)?;
        assert_eq!(config.island_position(), IslandPosition::Bottom);
        assert_eq!(
            config.alerts().watch_repos.len(),
            1,
            "{}",
            form.get_message()
        );
        assert_eq!(config.voice().stt.name(), "groq");
        // W-11b: sin conexión con Dayana no se finge que la posición ya está aplicada.
        let message = form.get_message();
        assert!(message.starts_with(SAVED_NOTE), "{message}");
        // Cambió más que `[ui]`: lo que se pide es el reinicio, y sin conexión se dice.
        assert!(message.contains("No se pudo reiniciar"), "{message}");
        assert!(!message.contains("se aplicará al reiniciar"), "{message}");
        // Con conexión: se pide, se espera y solo la respuesta a ESA llamada cierra el mensaje.
        let asked = Rc::new(std::cell::Cell::new(0_u64));
        let count = asked.clone();
        view.on_reload(move |kind| {
            // Solo cambia la posición: se relee `[ui]`, no se reinicia.
            assert_eq!(kind, ReloadKind::Ui);
            count.set(count.get() + 1);
            Ok(40 + count.get())
        });
        let save_position = |position: i32| {
            form.set_position(position);
            form.invoke_save();
        };
        save_position(1);
        assert_eq!(asked.get(), 1);
        assert!(form.get_message().starts_with(APPLYING_NOTE));
        assert!(
            !view.reload_answered(&window, 7, true, None),
            "no es la suya"
        );
        assert!(form.get_message().starts_with(APPLYING_NOTE));
        assert!(view.reload_answered(&window, 41, true, None));
        assert!(form.get_message().starts_with(APPLIED_NOTE));
        assert!(!form.get_message().contains("reiniciar"));
        assert!(!view.reload_answered(&window, 41, true, None), "una vez");
        save_position(2);
        assert!(view.reload_answered(&window, 42, false, Some("no permitido")));
        assert!(form.get_message().contains("no permitido"));
        assert!(form.get_message().starts_with(NOT_APPLIED_NOTE));
        save_position(3);
        view.link_closed(&window, &LinkError::Closed);
        assert!(form.get_message().contains("se cerró"));
        // Sin cambios no se pide nada.
        form.invoke_save();
        assert_eq!(asked.get(), 3);
        assert!(form.get_message().starts_with(SAVED_NOTE));

        // #117 T9: un reinicio aceptado hace que el PRIMER cierre de la tubería diga que Dayana se
        // reinició; un cierre posterior ya es un cierre normal (la bandera se consume).
        let restarts = Rc::new(std::cell::Cell::new(0_u64));
        let count = restarts.clone();
        view.on_reload(move |kind| {
            assert_eq!(kind, ReloadKind::Config, "cambió algo más que [ui]");
            count.set(count.get() + 1);
            Ok(100 + count.get())
        });
        let mut row = form.get_row0();
        row.model = "reiniciar".into();
        form.set_row0(row);
        form.invoke_save();
        assert_eq!(restarts.get(), 1, "{}", form.get_message());
        assert!(view.reload_answered(&window, 101, true, None));
        assert!(form.get_message().starts_with(RESTARTING_NOTE));
        let closed = view.link_closed(&window, &LinkError::Closed);
        assert_eq!(closed, RESTARTED_NOTE, "el primer cierre: se reinició");
        let closed = view.link_closed(&window, &LinkError::Closed);
        assert_eq!(closed, LinkError::Closed.to_string(), "el segundo: normal");
        assert_ne!(closed, RESTARTED_NOTE);

        // Al volver a entrar sin cambios se relee el archivo.
        std::fs::write(&paths.config_file, CONFIG)?;
        for page in [0, SETTINGS_PAGE] {
            window.set_page(page);
            frame();
        }
        assert_eq!(form.get_row0().model, "llama");

        // RF-05: un desplegable abierto cuando llega la tarjeta no se queda encima de ella.
        let picture = || {
            let mut pixels = vec![Rgb8Pixel::default(); 440 * 640];
            for _ in 0..20 {
                slint::platform::update_timers_and_animations();
                screen.request_redraw();
                screen.draw_if_needed(|r| {
                    r.render(&mut pixels, 440);
                });
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            // Sin la fila de botones: «Aprobar» cambia con el tiempo.
            pixels.truncate(440 * 560);
            pixels
        };
        let show_card = || {
            window.set_card_text("corto".into());
            window.set_card_serial(window.get_card_serial() + 1);
            window.set_card_visible(true);
        };
        // Las notas de lo que Windows todavía no aplica están puestas y se pintan en su parte.
        assert_eq!(form.get_alerts_idle_note(), ALERTS_IDLE_NOTE);
        assert_eq!(form.get_repos_idle_note(), REPOS_IDLE_NOTE);
        type Note = fn(&SettingsForm<'_>, SharedString);
        let notes: [(i32, Note, &str); 2] = [
            (3, |f, t| f.set_alerts_idle_note(t), ALERTS_IDLE_NOTE),
            (3, |f, t| f.set_repos_idle_note(t), REPOS_IDLE_NOTE),
        ];
        for (section, set, note) in notes {
            form.set_section(section);
            let with = picture();
            set(&form, "".into());
            assert!(picture() != with, "no se ve la nota: {note}");
            set(&form, note.into());
        }
        form.set_section(0);
        picture();

        click(190.0, 48.0); // La parte «Voz».
        let page = picture();
        show_card();
        let card = picture();
        window.set_card_visible(false);
        frame();
        assert_eq!(
            form.get_section(),
            1,
            "al irse la tarjeta, sigue en su parte"
        );
        click(220.0, 104.0); // Abre el desplegable de Whisper.
        assert!(picture() != page, "el desplegable no se abrió");
        show_card();
        assert!(
            picture() == card,
            "el desplegable quedó encima de la tarjeta"
        );
        window.set_card_visible(false);
        frame();

        // Con cambios sin guardar y una tarjeta: ni teclado, ni ratón, ni UIA tocan la pestaña.
        form.set_key0("SECRETA".into());
        window.set_card_text("corto".into());
        window.set_card_serial(window.get_card_serial() + 1);
        window.set_card_visible(true);
        frame();
        let before = seen(&form);
        for _ in 0..25 {
            press(Key::Tab);
            frame();
            send(" ".into());
            press(Key::RightArrow);
            press(Key::Escape);
            frame();
        }
        for x in (10_u16..440).step_by(30) {
            for y in (10_u16..640).step_by(20) {
                click(x.into(), y.into());
            }
        }
        form.invoke_save();
        form.invoke_add_row();
        form.invoke_remove_row(0);
        form.invoke_move_row(1, true);
        form.invoke_kind_changed(0);
        form.invoke_add_repo();
        form.invoke_remove_repo(0);
        form.invoke_stt_changed();
        form.invoke_sensitivity_moved();
        window.invoke_page_changed(SETTINGS_PAGE);
        frame();
        assert_eq!(seen(&form), before);
        assert_eq!(std::fs::read_to_string(&paths.config_file)?, CONFIG);

        // Cerrar con la tarjeta: la pregunta espera, y después aceptar cierra sin guardar.
        close();
        frame();
        window.invoke_ask_answered(true);
        assert!(window.window().is_visible(), "con tarjeta no se acepta");
        window.set_card_visible(false);
        frame();
        assert_eq!(seen(&form), before, "volver a crear la página no toca nada");
        press(Key::Tab);
        frame();
        press(Key::Return);
        frame();
        assert!(!window.window().is_visible());
        assert_eq!(std::fs::read_to_string(&paths.config_file)?, CONFIG);
        Ok(())
    }
}
