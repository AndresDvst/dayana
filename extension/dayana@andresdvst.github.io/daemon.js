// Conexión con el demonio por D-Bus (contrato: crates/dayana-common/src/dbus_api.rs).
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';

import {CLOSE_FAILED, closeOutcome, isId, pickApp} from './model.js';

const BUS_NAME = 'io.github.andresdvst.Dayana';
const OBJECT_PATH = '/io/github/andresdvst/Dayana';
const INTERFACE = 'io.github.andresdvst.Dayana1';

// Solo lo que usa la isla hoy.
const XML = `<node>
  <interface name="${INTERFACE}">
    <property name="State" type="s" access="read"/>
    <property name="Transcript" type="s" access="read"/>
    <property name="Providers" type="a(sss)" access="read"/>
    <property name="Approval" type="(tsssxb)" access="read"/>
    <property name="Alerts" type="a(tss)" access="read"/>
    <property name="Meet" type="(sxu)" access="read"/>
    <property name="IslandPosition" type="s" access="read"/>
    <property name="Accent" type="s" access="read"/>
    <method name="SetMuted">
      <arg name="muted" type="b" direction="in"/>
    </method>
    <method name="Cancel">
      <arg type="b" direction="out"/>
    </method>
    <method name="Approve">
      <arg name="id" type="t" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <method name="Reject">
      <arg name="id" type="t" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <method name="StartMeet"/>
    <method name="StopMeet">
      <arg type="b" direction="out"/>
    </method>
    <method name="DismissAlert">
      <arg name="id" type="t" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <signal name="Mood">
      <arg name="name" type="s"/>
    </signal>
    <signal name="CloseAppRequested">
      <arg name="req" type="t"/>
      <arg name="query" type="s"/>
    </signal>
    <method name="CloseAppDone">
      <arg name="req" type="t" direction="in"/>
      <arg name="outcome" type="u" direction="in"/>
      <arg name="names" type="as" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
  </interface>
</node>`;

const isCancelled = e => typeof e?.matches === 'function' && e.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED);

export class Daemon {
    // onChange({state, owner, transcript, providers, approval, alerts, meet, busError}): al cambiar una propiedad, el dueño
    // o si falla el bus. onError(nombre del error D-Bus o null, mensaje o null): al fallar una llamada.
    // onMood(nombre): la señal Mood del demonio (MB-16); el nombre lo valida quien la recibe (moodFor).
    constructor(onChange, onError, onMood) {
        this._onChange = onChange;
        this._onError = onError;
        this._onMood = onMood;
        this._proxy = null;
        this._signalIds = [];
        this._badTypes = new Set();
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
            if (isCancelled(e))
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
            proxy.connect('g-signal', (_p, sender, name, params) => {
                if (name === 'CloseAppRequested')
                    this._onCloseAppRequested(sender, params);
                // Como CloseAppRequested: solo del dueño del nombre y con su tipo.
                // De otro remitente se descarta callado; del dueño con otro tipo, un aviso por tipo.
                else if (name === 'Mood' && sender === proxy.g_name_owner) {
                    const got = params?.get_type_string();
                    if (got === '(s)')
                        this._onMood?.(params.deepUnpack()[0]);
                    else
                        this._warnType('Mood', got, '(s)');
                }
            }),
        ];
        this._emit();
    }

    _emit() {
        if (!this._proxy)
            return;
        try {
            this._onChange({
                state: this._prop('State', 's'),
                owner: this._proxy.g_name_owner,
                transcript: this._prop('Transcript', 's'),
                providers: this._prop('Providers', 'a(sss)'),
                approval: this._prop('Approval', '(tsssxb)'),
                // Los avisos del arranque llegan antes que la isla: van en la caché del proxy al conectar.
                alerts: this._prop('Alerts', 'a(tss)'),
                meet: this._prop('Meet', '(sxu)'),
                islandPosition: this._prop('IslandPosition', 's'),
                accent: this._prop('Accent', 's'),
            });
        } catch (e) {
            console.warn(`Dayana: fallo al dibujar el estado: ${e.message}`);
        }
    }

    // null si aún no está en la caché; undefined (y un aviso por tipo) si llega con otro tipo.
    // model.js trata undefined como desconocido (State) o ilegible.
    _prop(name, type) {
        const v = this._proxy.get_cached_property(name);
        if (v === null)
            return null;
        const got = v.get_type_string();
        if (got === type)
            return v.deepUnpack();
        this._warnType(name, got, type);
        return undefined;
    }

    _warnType(name, got, type) {
        if (!this._badTypes.has(`${name}:${got}`))
            console.warn(`Dayana: ${name} llegó con el tipo ${got}, se esperaba ${type}`);
        this._badTypes.add(`${name}:${got}`);
    }

    setMuted(muted) {
        this._call('SetMuted', new GLib.Variant('(b)', [muted]));
    }

    // onResult(true) si había un turno que cancelar, onResult(false) si no.
    cancel(onResult) {
        this._callBool('Cancel', null, onResult);
    }

    // Solo el id: quién responde lo decide el demonio por el proceso (F4.7, capas 3 y 4).
    // onResult(true) si esta respuesta la resolvió; false si ya no estaba pendiente.
    // onFail(nombre del error remoto o null, mensaje o null): null es plazo vencido, error local o sin
    // conexión. El mensaje llega sin el prefijo de GLib; errorText solo lo compara y meetErrorText lo
    // muestra saneado. Nunca se escribe en el registro.
    approve(id, onResult, onFail) {
        this._callBool('Approve', new GLib.Variant('(t)', [id]), onResult, onFail);
    }

    reject(id, onResult, onFail) {
        this._callBool('Reject', new GLib.Variant('(t)', [id]), onResult, onFail);
    }

    // F5-U02: quita el aviso `id`. onResult(false) si ya no estaba; onFail como en approve().
    dismissAlert(id, onResult, onFail) {
        this._callBool('DismissAlert', new GLib.Variant('(t)', [id]), onResult, onFail);
    }

    // F5-U10: solo la isla puede empezar o parar Meet (el demonio lo comprueba por el proceso).
    // onResult() al empezar; onFail como en approve().
    startMeet(onResult, onFail) {
        this._call('StartMeet', null, () => onResult(), onFail);
    }

    // onResult(false) si no había ninguna en marcha.
    stopMeet(onResult, onFail) {
        this._callBool('StopMeet', null, onResult, onFail);
    }

    // F4-U04 (ADR-14): el demonio pide cerrar una app. Solo se hace caso al dueño del nombre, se elige
    // entre las apps en marcha con pickApp y closeOutcome decide si se pide request_quit(), que deja
    // guardar. La isla no ejecuta nada más. Siempre contesta, también si falla por dentro.
    _onCloseAppRequested(sender, params) {
        if (!this._proxy || sender !== this._proxy.g_name_owner || params?.get_type_string() !== '(ts)')
            return;
        const [req, query] = params.deepUnpack();
        if (!isId(req))
            return;
        let reply;
        try {
            const running = Shell.AppSystem.get_default().get_running().map(app => ({
                name: app.get_name() ?? '',
                id: (app.get_id() ?? '').replace(/\.desktop$/, ''),
                app,
            }));
            reply = closeOutcome(pickApp(query, running), entry => entry.app.request_quit());
        } catch (e) {
            console.warn(`Dayana: close_app falló en la isla: ${e?.name ?? 'error desconocido'}`);
            reply = {outcome: CLOSE_FAILED, names: []};
        }
        const done = new GLib.Variant('(tuas)', [req, reply.outcome, reply.names]);
        // Sin respuesta, el demonio da su propio error a los 3 s: aquí basta el aviso de _call.
        this._callBool('CloseAppDone', done, () => {}, () => {});
    }

    _callBool(method, params, onResult, onFail) {
        this._call(method, params, reply => {
            if (reply?.get_type_string() === '(b)') {
                onResult(reply.deepUnpack()[0]);
                return;
            }
            console.warn(`Dayana: ${method} devolvió una respuesta inesperada`);
            onFail?.(null);
        }, onFail);
    }

    // Sin onFail, el fallo va al onError general del constructor.
    _call(method, params, onReply, onFail) {
        const fail = onFail ?? this._onError;
        if (!this._proxy) {
            console.warn(`Dayana: ${method} sin conexión con el demonio`);
            fail?.(null);
            return;
        }
        this._proxy.call(method, params, Gio.DBusCallFlags.NONE, 5000, this._cancellable, (proxy, res) => {
            let reply;
            try {
                reply = proxy.call_finish(res);
            } catch (e) {
                if (isCancelled(e))
                    return;
                const name = e instanceof GLib.Error ? Gio.DBusError.get_remote_error(e) : null;
                // Quita el «GDBus.Error:<nombre>: » de GLib: meetErrorText enseña el texto del demonio.
                if (name !== null)
                    Gio.DBusError.strip_remote_error(e);
                // Solo el nombre en el registro: el mensaje del error lo escribe el otro lado del bus.
                console.warn(`Dayana: falló la llamada ${method}: ${name ?? 'error local o plazo vencido'}`);
                fail?.(name, name === null ? null : e.message);
                return;
            }
            // Respuesta que llega tras destroy(): ya no hay a quién avisar.
            if (this._cancellable !== null)
                onReply?.(reply);
        });
    }

    destroy() {
        this._cancellable?.cancel();
        this._cancellable = null;
        for (const id of this._signalIds)
            this._proxy.disconnect(id);
        this._signalIds = [];
        this._proxy = null;
        this._onChange = null;
        this._onError = null;
        this._onMood = null;
    }
}
