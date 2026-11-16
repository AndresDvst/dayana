// Punto de entrada: todo nace en enable() y muere en disable(); importar no hace nada.
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {Island} from './island.js';

export default class DayanaExtension extends Extension {
    enable() {
        try {
            this._island = new Island(this.dir);
        } catch (e) {
            this._island = null;
            console.error(`Dayana: no se pudo activar la isla: ${e.message}`);
        }
    }

    disable() {
        try {
            this._island?.destroy();
        } finally {
            this._island = null;
        }
    }
}
