// Lógica pura de la isla: sin GNOME, para poder probarla con `gjs -m` (tests/model.test.js).

const LABELS = {
    idle: 'Dayana',
    listening: 'Escuchando',
    thinking: 'Pensando',
    approval: 'Esperando aprobación',
    speaking: 'Hablando',
    muted: 'Silenciada',
    paused_locked: 'En pausa',
    deaf: 'Micrófono sin audio',
};

// `now` forma parte del contrato de F4.4; U03 lo usa para la caducidad de la aprobación.
// `busError`: no se pudo crear el proxy D-Bus. `state` null: hay dueño pero aún no llegó `State`.
export function viewFor({state, owner, busError}, _now) {
    if (busError)
        return {label: 'Sin conexión con el bus', cssClass: 'dayana-bus-error'};
    if (owner === null || owner === undefined)
        return {label: 'Desconectada', cssClass: 'dayana-disconnected'};
    if (state === null)
        return {label: 'Conectando…', cssClass: 'dayana-connecting'};
    // hasOwn: un estado como «toString» no debe salir del prototipo; el valor viene del bus.
    if (typeof state !== 'string' || !Object.hasOwn(LABELS, state))
        return {label: 'Estado desconocido', cssClass: 'dayana-unknown', unknown: true};
    return {label: LABELS[state], cssClass: `dayana-${state.replaceAll('_', '-')}`};
}

const isLive = ({state, owner, busError}) =>
    !busError && owner !== null && owner !== undefined && typeof state === 'string' && Object.hasOwn(LABELS, state);

// Botones del panel; sin botones si no hay un estado conocido con el que hablar.
export function buttonsFor(props) {
    if (!isLive(props))
        return [];
    if (props.state === 'muted')
        return [{id: 'unmute', label: 'Activar escucha'}];
    const mute = {id: 'mute', label: 'Silenciar'};
    if (props.state === 'thinking' || props.state === 'speaking')
        return [{id: 'stop', label: 'Detener'}, mute];
    return [mute];
}

// Saneado de texto del bus: control, formato (bidi, ancho cero) y separadores de línea van a
// espacio, para no pegar palabras ni invertir el texto. Recorta primero: un texto de MB no se recorre.
function clean(text, max) {
    const cut = text.length > 2 * max;
    const chars = [...text.slice(0, 2 * max).replace(/[\p{Cc}\p{Cf}\u2028\u2029]/gu, ' ')];
    if (!cut && chars.length <= max)
        return chars.join('');
    return `${chars.slice(0, max - 1).join('')}…`;
}

const FIELD_MAX = 40;
const isRow = r => Array.isArray(r) && r.length === 3 && r.every(x => typeof x === 'string');

// Algo del bus no tenía la forma a(sss): la isla lo avisa una vez.
export function providersMalformed(rows) {
    if (rows === null)
        return false;
    return !Array.isArray(rows) || !rows.every(isRow);
}

// `rows` es la propiedad Providers, a(sss): [proveedor, modelo, estado legible]; null = aún sin leer.
export function providerText(rows) {
    if (rows === null)
        return '';
    if (!Array.isArray(rows))
        return 'Proveedores: estado ilegible';
    const valid = rows.filter(isRow).map(r => r.map(x => clean(x, FIELD_MAX)));
    const active = valid.find(r => r[2] === 'ok');
    if (active)
        return `Usando ${active[0]}`;
    if (valid.length > 0)
        return `${valid[0][0]}: ${valid[0][2]}`;
    return rows.length === 0 ? 'Sin proveedores' : 'Proveedores: estado ilegible';
}

export function errorText(dbusErrorName) {
    return dbusErrorName === 'org.freedesktop.DBus.Error.AccessDenied' ? 'No autorizado' : 'Dayana no respondió';
}

// Solo estos estados se mueven; en reposo, CPU cero (F4.2).
export function animates(state) {
    return state === 'listening' || state === 'thinking' || state === 'speaking';
}

const TRANSCRIPT_MAX = 500;

export function transcriptText(text) {
    return typeof text === 'string' ? clean(text, TRANSCRIPT_MAX) : '';
}

// Todo lo que muestra el panel; island.js solo lo aplica.
export function panelFor(props) {
    const connected = !props.busError && props.owner !== null && props.owner !== undefined;
    const transcript = connected ? transcriptText(props.transcript) : '';
    const provider = connected ? providerText(props.providers) : '';
    let statusText = '';
    if (props.busError)
        statusText = 'La isla no puede hablar con el bus de sesión';
    else if (!connected)
        statusText = 'Dayana no está en marcha';
    return {
        transcript,
        transcriptVisible: transcript !== '',
        provider,
        providerVisible: provider !== '',
        providerWarn: connected && providersMalformed(props.providers),
        buttons: buttonsFor(props),
        pulse: connected && animates(props.state) ? props.state : null,
        statusText,
    };
}
