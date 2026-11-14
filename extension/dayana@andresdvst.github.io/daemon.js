// Conexión con el demonio por D-Bus (contrato: crates/dayana-common/src/dbus_api.rs).
import Gio from 'gi://Gio';

const BUS_NAME = 'io.github.andresdvst.Dayana';
const OBJECT_PATH = '/io/github/andresdvst/Dayana';
const INTERFACE = 'io.github.andresdvst.Dayana1';

// Solo lo que usa la isla hoy.
const XML = `<node>
  <interface name="${INTERFACE}">
    <property name="State" type="s" access="read"/>
  </interface>
</node>`;

export class Daemon {
    // onChange({state, owner, busError}) se llama al cambiar el estado, el dueño o si falla el bus.
    constructor(onChange) {
        this._onChange = onChange;
        this._proxy = null;
        this._signalIds = [];
        this._cancellable = new Gio.Cancellable();
        const info = Gio.DBusNodeInfo.new_for_xml(XML).lookup_interface(INTERFACE);
        // Creado el proxy, ya sigue al dueño del nombre y relee las propiedades al volver el
        // demonio: no hacen falta reintentos propios. Si falla al crearse, ver el shortcut de _onProxy.
        Gio.DBusProxy.new_for_bus(Gio.BusType.SESSION, Gio.DBusProxyFlags.DO_NOT_AUTO_START,
            info, BUS_NAME, OBJECT_PATH, INTERFACE, this._cancellable,
            (_src, res) => this._onProxy(res));
    }

    _onProxy(res) {
        let proxy;
        try {
            proxy = Gio.DBusProxy.new_for_bus_finish(res);
        } catch (e) {
            if (e.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                return;
            console.warn(`Dayana: no se pudo crear el proxy D-Bus: ${e.message}`);
            // shortcut: sin reintento si falla el bus de sesión; añadir un reintento acotado si se ve en el PC
            this._onChange?.({state: null, owner: null, busError: true});
            return;
        }
        // Llegó después de destroy(): se descarta.
        if (this._cancellable === null)
            return;
        this._proxy = proxy;
        this._signalIds = [
            proxy.connect('g-properties-changed', () => this._emit()),
            proxy.connect('notify::g-name-owner', () => this._emit()),
        ];
        this._emit();
    }

    _emit() {
        if (!this._proxy)
            return;
        const owner = this._proxy.g_name_owner;
        const v = this._proxy.get_cached_property('State');
        let state = null;
        if (v !== null)
            // Un tipo que no es `s` se pasa como texto que no está en la tabla: cuenta como desconocido.
            state = v.get_type_string() === 's' ? v.unpack() : `<${v.get_type_string()}>`;
        try {
            this._onChange({state, owner});
        } catch (e) {
            console.warn(`Dayana: fallo al dibujar el estado: ${e.message}`);
        }
    }

    destroy() {
        this._cancellable?.cancel();
        this._cancellable = null;
        for (const id of this._signalIds)
            this._proxy.disconnect(id);
        this._signalIds = [];
        this._proxy = null;
        this._onChange = null;
    }
}
