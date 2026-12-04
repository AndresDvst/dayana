//! Ventana de Windows de Dayana: conversación y tarjeta de aprobación (W-06b, ADR-63, RF-06.1).
//!
//! Solo la vista. La lógica de aprobación (retardo de 1,5 s, entrada real, *digest*) la pone quien
//! la usa: aquí «Aprobar» solo se habilita desde fuera (`set_approve_enabled`).

use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, ModelRc, PlatformError, SharedString, Timer, VecModel, Weak};

/// El código de Slint va dentro de un módulo privado para no exponer sus tipos generados.
mod view {
    slint::slint! {
        // El estilo es Fluent por defecto; se fija aquí para que `SLINT_STYLE` en el entorno de
        // compilación no lo cambie.
        #[style = "fluent"]
        #[edition = "1.19"]
        import { Button, LineEdit, ListView, ScrollView, Palette } from "std-widgets.slint";

        export struct Message { from-user: bool, text: string }

        export component MainWindow inherits Window {
            title: "Dayana";
            min-width: 320px;
            min-height: 360px;
            preferred-width: 440px;
            preferred-height: 640px;
            // Con Mica activo el fondo es transparente y DWM pinta el material; si no, color sólido.
            background: root.backdrop-active ? Colors.transparent : Palette.background;

            in property <[Message]> messages;
            in property <bool> card-visible;
            in property <string> card-title;
            in property <string> card-text;
            // «Aprobar» se ve deshabilitado mientras Rust no lo permita.
            in property <bool> approve-enabled;
            in-out property <bool> backdrop-active;
            // Tema actual (winit lo sigue por `AppsUseLightTheme` y `WM_SETTINGCHANGE`).
            out property <bool> dark: Palette.color-scheme == ColorScheme.dark;

            callback send-text(string);
            callback approve-clicked();
            callback reject-clicked();

            function submit() {
                if (input.text != "") {
                    root.send-text(input.text);
                    input.text = "";
                }
            }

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
                        accessible-label: (m.from-user ? "Tú: " : "Dayana: ") + m.text;

                        VerticalLayout {
                            padding: 8px;
                            Text {
                                text: (m.from-user ? "Tú: " : "Dayana: ") + m.text;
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

            // Tarjeta de aprobación: tapa la conversación y no deja pulsar nada de debajo.
            if root.card-visible : Rectangle {
                background: #00000099;
                accessible-role: none;
                TouchArea { }

                Rectangle {
                    x: 16px;
                    y: 16px;
                    width: parent.width - 32px;
                    height: parent.height - 32px;
                    background: Palette.alternate-background;
                    border-color: Palette.border;
                    border-width: 1px;
                    border-radius: 8px;
                    accessible-role: groupbox;
                    accessible-label: "Solicitud de aprobación";

                    VerticalLayout {
                        padding: 16px;
                        spacing: 12px;

                        Text {
                            text: root.card-title;
                            font-size: 18px;
                            font-weight: 700;
                            wrap: word-wrap;
                            color: Palette.foreground;
                            accessible-role: text;
                            accessible-label: root.card-title;
                        }

                        // El texto va entero, con desplazamiento: nunca se recorta.
                        body := ScrollView {
                            accessible-role: text;
                            accessible-label: root.card-text;

                            VerticalLayout {
                                Text {
                                    text: root.card-text;
                                    wrap: word-wrap;
                                    width: body.visible-width;
                                    color: Palette.foreground;
                                    accessible-role: none;
                                }
                            }
                        }

                        HorizontalLayout {
                            spacing: 8px;
                            alignment: end;

                            cancel := Button {
                                text: "Cancelar";
                                primary: true;
                                accessible-role: button;
                                accessible-label: "Cancelar: rechazar la acción";
                                clicked => { root.reject-clicked(); }
                                // El foco empieza en «Cancelar», nunca en «Aprobar» (M10).
                                init => { self.focus(); }
                            }

                            Button {
                                text: "Aprobar";
                                enabled: root.approve-enabled;
                                accessible-role: button;
                                accessible-label: "Aprobar: permitir la acción";
                                clicked => { root.approve-clicked(); }
                            }
                        }
                    }
                }
            }
        }
    }
}

use view::{MainWindow, Message};

/// Quién escribe un mensaje de la conversación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sender {
    User,
    Dayana,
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

/// La ventana de Dayana. Se cierra el proceso al cerrarla (`run` vuelve).
pub struct DayanaWindow {
    window: MainWindow,
    messages: Rc<VecModel<Message>>,
}

impl DayanaWindow {
    pub fn new() -> Result<Self, UiError> {
        let window = MainWindow::new()?;
        let messages = Rc::new(VecModel::<Message>::default());
        window.set_messages(ModelRc::from(messages.clone()));
        Ok(Self { window, messages })
    }

    /// Texto enviado por el usuario. Se ignora el que solo tiene espacios.
    pub fn on_send_text(&self, mut f: impl FnMut(String) + 'static) {
        self.window.on_send_text(move |text| {
            if !text.trim().is_empty() {
                f(text.to_string());
            }
        });
    }

    pub fn on_approve_clicked(&self, f: impl FnMut() + 'static) {
        self.window.on_approve_clicked(f);
    }

    pub fn on_reject_clicked(&self, f: impl FnMut() + 'static) {
        self.window.on_reject_clicked(f);
    }

    /// Muestra la tarjeta con «Aprobar» deshabilitado hasta `set_approve_enabled(true)`.
    pub fn show_card(&self, title: &str, text: &str) {
        self.window.set_approve_enabled(false);
        self.window.set_card_title(SharedString::from(title));
        self.window.set_card_text(SharedString::from(text));
        self.window.set_card_visible(true);
    }

    pub fn hide_card(&self) {
        self.window.set_card_visible(false);
        self.window.set_approve_enabled(false);
    }

    pub fn set_approve_enabled(&self, enabled: bool) {
        self.window.set_approve_enabled(enabled);
    }

    pub fn push_message(&self, sender: Sender, text: &str) {
        self.messages.push(Message {
            from_user: sender == Sender::User,
            text: SharedString::from(text),
        });
    }

    /// Muestra la ventana y corre hasta que se cierra.
    pub fn run(self) -> Result<(), UiError> {
        self.window.show()?;
        // winit crea la ventana de verdad cuando arranca el bucle: el HWND aún no existe aquí.
        apply_backdrop_when_ready(self.window.as_weak(), 40);
        slint::run_event_loop()?;
        self.window.hide()?;
        Ok(())
    }
}

/// Pide Mica en cuanto la ventana nativa existe. Si falla, queda el color sólido (una línea a stderr).
fn apply_backdrop_when_ready(window: Weak<MainWindow>, tries_left: u32) {
    let Some(strong) = window.upgrade() else {
        return;
    };
    let hwnd = strong
        .window()
        .window_handle()
        .window_handle()
        .ok()
        .and_then(|handle| match handle.as_raw() {
            RawWindowHandle::Win32(win32) => Some(win32.hwnd),
            _ => None,
        });
    match hwnd {
        Some(hwnd) => match dayana_win32::window_style::set_backdrop(hwnd, strong.get_dark()) {
            Ok(()) => strong.set_backdrop_active(true),
            Err(error) => eprintln!("dayana-win-ui: sin Mica, queda el color sólido ({error})"),
        },
        None if tries_left > 0 => {
            Timer::single_shot(Duration::from_millis(25), move || {
                apply_backdrop_when_ready(window, tries_left - 1);
            });
        }
        None => eprintln!("dayana-win-ui: sin HWND, queda el color sólido"),
    }
}
