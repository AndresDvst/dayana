// La píldora bajo la barra superior del monitor principal (F4.4, P-24 = B) y su panel desplegable.
import Atk from 'gi://Atk';
import Clutter from 'gi://Clutter';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {Daemon} from './daemon.js';
import {errorText, panelFor, viewFor} from './model.js';

const WINDOW_APP_ID = 'io.github.andresdvst.Dayana.Window.desktop';
const UNFOLD_MS = 300;
const FOLD_DELAY_MS = 300;
const FOLD_MS = 150;
const MESSAGE_MS = 3000;
const PULSE_MS = 700;

export class Island {
    constructor() {
        this._daemon = null;
        this._monitorsId = 0;
        this._signals = [];
        this._inChrome = false;
        this._inCtrlAltTab = false;
        this._lastUnknown = null;
        this._warnedNoMonitor = false;
        this._pulsing = null;
        this._warnedProviders = false;
        this._kbd = false;
        this._actor = null;
        try {
            this._build();
            this._update({state: null, owner: null});

            // trackFullscreen: se oculta si el monitor principal tiene una ventana a pantalla completa.
            Main.layoutManager.addChrome(this._actor, {affectsInputRegion: true, trackFullscreen: true});
            this._inChrome = true;
            Main.ctrlAltTabManager.addGroup(this._actor, 'Dayana', 'audio-input-microphone-symbolic');
            this._inCtrlAltTab = true;
            this._monitorsId = Main.layoutManager.connect('monitors-changed', () => this._reposition());
            this._reposition();

            this._daemon = new Daemon(props => this._update(props), name => this._showMessage(errorText(name)));
        } catch (e) {
            try {
                this.destroy();
            } catch (e2) {
                console.warn(`Dayana: fallo al deshacer la isla: ${e2.message}`);
            }
            throw e;
        }
    }

    _build() {
        // Todo cuelga de this._actor desde el principio: destruirlo basta para no dejar actores sueltos.
        this._actor = new St.BoxLayout({
            style_class: 'dayana-island', vertical: true, visible: false, reactive: true, track_hover: true,
        });
        this._actor.accessible_role = Atk.Role.STATUSBAR;

        this._dot = new St.Widget({style_class: 'dayana-dot', y_align: Clutter.ActorAlign.CENTER});
        this._dot.set_pivot_point(0.5, 0.5);
        this._label = new St.Label({style_class: 'dayana-label', y_align: Clutter.ActorAlign.CENTER});
        const row = new St.BoxLayout({style_class: 'dayana-row'});
        row.add_child(this._dot);
        row.add_child(this._label);
        this._pill = new St.Button({style_class: 'dayana-pill', child: row, can_focus: true, x_expand: true});
        this._actor.add_child(this._pill);
        this._actor.label_actor = this._label;

        this._panel = new St.BoxLayout({style_class: 'dayana-panel', vertical: true, visible: false});
        this._panel.set_pivot_point(0.5, 0);
        this._status = new St.Label({style_class: 'dayana-status'});
        this._transcript = new St.Label({style_class: 'dayana-transcript'});
        this._provider = new St.Label({style_class: 'dayana-provider'});
        this._message = new St.Label({style_class: 'dayana-message', visible: false});
        const buttons = new St.BoxLayout({style_class: 'dayana-buttons'});
        // Los tres botones existen siempre; panelFor decide cuáles se ven.
        this._buttons = {};
        for (const id of ['stop', 'mute', 'unmute']) {
            this._buttons[id] = new St.Button({style_class: 'dayana-button', can_focus: true, visible: false});
            buttons.add_child(this._buttons[id]);
        }
        for (const a of [this._status, this._transcript, this._provider, this._message, buttons])
            this._panel.add_child(a);
        this._actor.add_child(this._panel);

        this._connect(this._actor, 'notify::width', () => this._reposition());
        this._connect(this._actor, 'notify::hover', () => this._onHover());
        this._connect(this._actor, 'key-press-event', (_a, event) => this._onKey(event));
        this._connect(this._pill, 'clicked', () => this._openWindow());
        this._connect(this._buttons.stop, 'clicked', () => this._daemon?.cancel(stopped => {
            if (!stopped)
                this._showMessage('No había nada que detener');
        }));
        this._connect(this._buttons.mute, 'clicked', () => this._daemon?.setMuted(true));
        this._connect(this._buttons.unmute, 'clicked', () => this._daemon?.setMuted(false));
        // Con el teclado (Ctrl+Alt+Tab) el panel se abre al entrar el foco y se pliega al salir.
        // Un clic también deja el foco en el botón: solo cuenta como teclado si no hay ratón encima.
        for (const a of [this._pill, ...Object.values(this._buttons)]) {
            this._connect(a, 'key-focus-in', () => {
                if (!this._actor.hover)
                    this._kbd = true;
                this._unfold();
            });
            this._connect(a, 'key-focus-out', () => {
                this._kbd = false;
                if (!this._actor.hover)
                    this._fold(FOLD_DELAY_MS);
            });
        }
    }

    _connect(obj, signal, cb) {
        this._signals.push([obj, obj.connect(signal, cb)]);
    }

    _update(props) {
        const view = viewFor(props, Date.now() / 1000);
        if (view.unknown) {
            const shown = String(props.state).slice(0, 64);
            if (shown !== this._lastUnknown)
                console.warn(`Dayana: estado desconocido ${JSON.stringify(shown)}`);
            this._lastUnknown = shown;
        } else {
            this._lastUnknown = null;
        }
        this._label.text = view.label;
        this._actor.style_class = `dayana-island ${view.cssClass}`;
        this._pill.accessible_name = `${view.label}. Abrir la ventana de Dayana`;

        const panel = panelFor(props);
        this._status.text = panel.statusText;
        this._status.visible = panel.statusText !== '';
        this._transcript.text = panel.transcript;
        this._transcript.visible = panel.transcriptVisible;
        this._provider.text = panel.provider;
        this._provider.visible = panel.providerVisible;
        if (panel.providerWarn && !this._warnedProviders)
            console.warn('Dayana: la propiedad Providers llegó mal formada');
        this._warnedProviders ||= panel.providerWarn;

        for (const [id, button] of Object.entries(this._buttons)) {
            const b = panel.buttons.find(x => x.id === id);
            button.visible = b !== undefined;
            if (b) {
                button.label = b.label;
                button.accessible_name = b.label;
            }
        }

        this._setPulse(panel.pulse);
    }

    // Una transición de Clutter que se repite solo mientras dura el estado; nada en reposo.
    _setPulse(state) {
        if (state === this._pulsing)
            return;
        this._pulsing = state;
        this._dot.remove_all_transitions();
        this._dot.set_scale(1, 1);
        this._dot.opacity = 255;
        // Sin animaciones del sistema, ni la empieza: una repetición infinita no tendría fin.
        if (state === null || !St.Settings.get().enable_animations)
            return;
        const target = state === 'thinking' ? {opacity: 90} : {scale_x: 1.6, scale_y: 1.6};
        this._dot.ease({
            ...target, duration: PULSE_MS, mode: Clutter.AnimationMode.EASE_IN_OUT_SINE,
            repeatCount: -1, autoReverse: true,
        });
    }

    _focusInside() {
        const focus = global.stage.key_focus;
        return Boolean(focus && this._actor.contains(focus));
    }

    _onHover() {
        if (this._actor.hover) {
            this._unfold();
            return;
        }
        // Con el teclado no se pliega: dejaría el foco en un botón oculto. Tras un clic, el foco
        // se suelta y se pliega como siempre.
        if (this._kbd && this._focusInside())
            return;
        if (this._focusInside())
            global.stage.set_key_focus(null);
        this._fold(FOLD_DELAY_MS);
    }

    _onKey(event) {
        if (event.get_key_symbol() !== Clutter.KEY_Escape)
            return Clutter.EVENT_PROPAGATE;
        global.stage.set_key_focus(null);
        this._fold(0);
        return Clutter.EVENT_STOP;
    }

    // onDone se llama al quedar desplegado del todo (no si otra transición lo interrumpe).
    _unfold(onDone) {
        // Cancela un plegado pendiente (§0.2, punto 9: sin temporizadores de GLib).
        this._panel.remove_all_transitions();
        if (!this._panel.visible) {
            this._panel.opacity = 0;
            this._panel.scale_y = 0;
            this._panel.show();
        }
        // Las esquinas de abajo pasan de la píldora al panel.
        this._actor.add_style_pseudo_class('expanded');
        if (!St.Settings.get().enable_animations) {
            this._panel.opacity = 255;
            this._panel.scale_y = 1;
            return;
        }
        this._panel.ease({opacity: 255, duration: UNFOLD_MS, mode: Clutter.AnimationMode.EASE_OUT_QUAD});
        this._panel.ease({
            scale_y: 1, duration: UNFOLD_MS, mode: Clutter.AnimationMode.EASE_OUT_BACK, onComplete: onDone,
        });
    }

    _fold(delay) {
        if (!this._panel.visible)
            return;
        this._panel.remove_all_transitions();
        // Sin animaciones el final se aplica aquí: no depende de que llegue un onComplete.
        if (!St.Settings.get().enable_animations) {
            this._folded();
            return;
        }
        this._panel.ease({
            opacity: 0, scale_y: 0, delay, duration: FOLD_MS, mode: Clutter.AnimationMode.EASE_OUT_QUAD,
            // Solo si termina: un remove_all_transitions() al volver a entrar no lo llama.
            onComplete: () => this._folded(),
        });
    }

    _folded() {
        this._panel.hide();
        this._actor.remove_style_pseudo_class('expanded');
        this._message.visible = false;
    }

    _showMessage(text) {
        if (!this._message)
            return;
        this._message.text = text;
        this._message.visible = true;
        // shortcut: sin animaciones del sistema el mensaje no se pliega solo (se pliega al salir el
        // ratón o con Escape), porque el plegado diferido usa ease; mejorarlo si se echa de menos.
        this._unfold(() => {
            if (!this._actor.hover && !this._focusInside())
                this._fold(MESSAGE_MS);
        });
    }

    _openWindow() {
        const app = Shell.AppSystem.get_default().lookup_app(WINDOW_APP_ID);
        if (!app) {
            this._showMessage('Falta instalar la ventana de Dayana');
            return;
        }
        this._fold(0);
        app.activate();
    }

    _reposition() {
        const monitor = Main.layoutManager.primaryMonitor;
        if (!monitor) {
            this._actor.hide();
            if (!this._warnedNoMonitor)
                console.warn('Dayana: no hay monitor principal; la isla queda oculta');
            this._warnedNoMonitor = true;
            return;
        }
        this._warnedNoMonitor = false;
        const x = monitor.x + Math.floor((monitor.width - this._actor.width) / 2);
        this._actor.set_position(x, monitor.y + Main.panel.height);
        // La misma regla que aplica la Shell a trackFullscreen (layout.js): mostrarla sin más
        // la sacaría encima de una ventana a pantalla completa al cambiar de ancho.
        this._actor.visible = !(global.window_group.visible && monitor.inFullscreen);
    }

    // Idempotente y tolerante a una construcción a medias.
    destroy() {
        try {
            this._daemon?.destroy();
        } finally {
            this._daemon = null;
            if (this._monitorsId)
                Main.layoutManager.disconnect(this._monitorsId);
            this._monitorsId = 0;
            for (const [obj, id] of this._signals)
                obj.disconnect(id);
            this._signals = [];
            if (this._inCtrlAltTab)
                Main.ctrlAltTabManager.removeGroup(this._actor);
            this._inCtrlAltTab = false;
            if (this._inChrome)
                Main.layoutManager.removeChrome(this._actor);
            this._inChrome = false;
            // Sin transiciones vivas: un onComplete no puede llegar a un actor destruido.
            this._panel?.remove_all_transitions();
            this._dot?.remove_all_transitions();
            this._actor?.destroy();
            this._actor = null;
            this._pill = null;
            this._label = null;
            this._dot = null;
            this._panel = null;
            this._transcript = null;
            this._provider = null;
            this._status = null;
            this._message = null;
            this._buttons = null;
        }
    }
}
