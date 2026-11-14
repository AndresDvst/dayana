// La píldora bajo la barra superior del monitor principal (F4.4, P-24 = B).
import Atk from 'gi://Atk';
import Clutter from 'gi://Clutter';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {Daemon} from './daemon.js';
import {viewFor} from './model.js';

export class Island {
    constructor() {
        this._daemon = null;
        this._monitorsId = 0;
        this._widthId = 0;
        this._inChrome = false;
        this._lastUnknown = null;
        this._warnedNoMonitor = false;
        this._actor = null;
        this._label = null;
        this._dot = null;
        try {
            this._dot = new St.Widget({style_class: 'dayana-dot', y_align: Clutter.ActorAlign.CENTER});
            this._label = new St.Label({style_class: 'dayana-label', y_align: Clutter.ActorAlign.CENTER});
            this._actor = new St.BoxLayout({style_class: 'dayana-island', visible: false});
            this._actor.add_child(this._dot);
            this._actor.add_child(this._label);
            this._actor.label_actor = this._label;
            this._actor.accessible_role = Atk.Role.STATUSBAR;
            this._update({state: null, owner: null});

            // trackFullscreen: se oculta si el monitor principal tiene una ventana a pantalla completa.
            Main.layoutManager.addChrome(this._actor, {affectsInputRegion: true, trackFullscreen: true});
            this._inChrome = true;
            this._monitorsId = Main.layoutManager.connect('monitors-changed', () => this._reposition());
            this._widthId = this._actor.connect('notify::width', () => this._reposition());
            this._reposition();

            this._daemon = new Daemon(props => this._update(props));
        } catch (e) {
            try {
                this.destroy();
            } catch (e2) {
                console.warn(`Dayana: fallo al deshacer la isla: ${e2.message}`);
            }
            throw e;
        }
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
            if (this._widthId)
                this._actor.disconnect(this._widthId);
            this._widthId = 0;
            if (this._inChrome)
                Main.layoutManager.removeChrome(this._actor);
            this._inChrome = false;
            // El actor destruye a sus hijos; sueltos solo quedan si falló antes de crearlo.
            if (this._actor)
                this._actor.destroy();
            else
                [this._label, this._dot].forEach(a => a?.destroy());
            this._actor = null;
            this._label = null;
            this._dot = null;
        }
    }
}
