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
    voice_off: 'Voz no disponible',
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
    // Sin voz no hay nada que silenciar ni detener (F4-U11).
    if (props.state === 'voice_off')
        return [];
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

// --- Tarjeta de aprobación (F4.4, F4.7) ---

const TITLE_MAX = 80;
const LINE_MAX = 120;
const LINES_MAX = 6;
const COMMAND_MAX = 200;
// Lo justo para 7 líneas de LINE_MAX: un detalle de MB no se parte entero.
const DETAIL_SCAN = (LINES_MAX + 1) * (2 * LINE_MAX + 2);
const ANSWER_DELAY_MS = 1000;

export const isId = id => Number.isSafeInteger(id) && id > 0;
const ellipsize = s => `${[...s].slice(0, LINE_MAX - 1).join('')}…`;

// truncated: algo del detalle no cabe en la tarjeta (o no hay detalle que ver).
function detailLines(detail) {
    if (detail === '')
        return {lines: [], truncated: true};
    const parts = detail.slice(0, DETAIL_SCAN).split(/\r\n|[\r\n\u2028\u2029]/);
    const shown = parts.slice(0, LINES_MAX);
    const lines = shown.map(l => clean(l, LINE_MAX));
    // El saneado cambia un punto de código por otro: contar el original basta.
    let truncated = shown.some(l => l.length > LINE_MAX && [...l].length > LINE_MAX);
    if (parts.length > LINES_MAX || detail.length > DETAIL_SCAN) {
        lines[lines.length - 1] = ellipsize(lines[lines.length - 1]);
        truncated = true;
    }
    return {lines, truncated};
}

// `approval` es la propiedad Approval (tsssx): [id, kind, title, detail, expires_at en s].
// now y seenAt en ms. null si no hay ninguna o no tiene la forma esperada.
export function approvalView(approval, now, seenAt) {
    if (!Array.isArray(approval) || approval.length !== 5)
        return null;
    const [id, kind, title, detail, expiresAt] = approval;
    if (!isId(id) || typeof kind !== 'string' || typeof title !== 'string' ||
        typeof detail !== 'string' || typeof expiresAt !== 'number' || !Number.isFinite(expiresAt))
        return null;
    const common = {id, title: clean(title, TITLE_MAX), seenAt, expiresAt};
    // Falla cerrado: solo 'normal' exacto tiene botones; sudo y lo desconocido, nunca.
    if (kind !== 'normal') {
        return {
            ...common, kind: kind === 'sudo' ? 'sudo' : 'unknown', buttons: false,
            command: clean(detail, COMMAND_MAX), text: 'Abrí una ventana para que lo revises',
        };
    }
    const span = expiresAt * 1000 - seenAt;
    const raw = (expiresAt * 1000 - now) / span;
    const fraction = span > 0 && Number.isFinite(raw) ? Math.min(1, Math.max(0, raw)) : 0;
    const {lines, truncated} = detailLines(detail);
    // ADR-25: nunca se aprueba lo que no se vio entero; Rechazar sí se puede.
    return {
        ...common, kind: 'normal', lines, truncated, approvable: !truncated, fraction,
        hint: 'o di sí / no', buttons: true,
    };
}

// Capa 2 de F4.7: no se fía de view.buttons; el kind, el id, el retardo de 1 s y la caducidad mandan.
export function canAnswer(view, now) {
    if (!view || view.kind !== 'normal' || !isId(view.id))
        return false;
    const {seenAt, expiresAt} = view;
    if (![now, seenAt, expiresAt].every(n => typeof n === 'number' && Number.isFinite(n)))
        return false;
    return now - seenAt >= ANSWER_DELAY_MS && now < expiresAt * 1000;
}

// Identidad de lo que se muestra: si cambia el texto con el mismo id, cuenta como otra aprobación.
// null si no hay ninguna o no tiene la forma esperada.
export function approvalKey(approval) {
    return approvalView(approval, 0, 0) ? JSON.stringify(approval.slice(0, 4)) : null;
}

// Una forma rara en Approval (no el id 0 legítimo ni null, que es «aún sin leer»): la isla avisa.
export function approvalMalformed(approval) {
    if (approval === null)
        return false;
    if (!Array.isArray(approval) || approval.length !== 5)
        return true;
    const [id, kind, title, detail, expiresAt] = approval;
    if (typeof id !== 'number' || typeof kind !== 'string' || typeof title !== 'string' ||
        typeof detail !== 'string' || typeof expiresAt !== 'number')
        return true;
    return id !== 0 && approvalView(approval, 0, 0) === null;
}

// La única decisión de responder (F4.7, capa 2): qué llamar y con qué id, o null.
// shownKey es la clave de lo que la tarjeta pinta; si no coincide, se responde a otra cosa.
export function answerFor(approval, yes, now, seenAt, shownKey) {
    const view = approvalView(approval, now, seenAt);
    if (!canAnswer(view, now) || shownKey === null || shownKey !== approvalKey(approval))
        return null;
    if (yes === true)
        return view.approvable === true ? {method: 'approve', id: view.id} : null;
    return {method: 'reject', id: view.id};
}

// F4-U04 (F4.4, ADR-14): qué app en marcha pedir que se cierre. `apps` es [{name, id}]; se compara en
// minúsculas y sin tildes. Una coincidencia exacta (nombre o id) gana; si no, vale una sola que contenga
// la consulta, y solo con 3 caracteres o más. `app` es la elegida (el mismo objeto) o null con 0 o N;
// `candidates`, los nombres que coincidieron. Una consulta vacía nunca elige: no se cierra «todo». Las
// apps de Dayana no son candidatas: cerrar su ventana dejaría sin ver una aprobación.
const fold = s => s.normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLowerCase();
const DAYANA_ID = 'io.github.andresdvst.dayana';
const PARTIAL_MIN = 3;

export function pickApp(query, apps) {
    const none = {app: null, candidates: []};
    if (typeof query !== 'string' || !Array.isArray(apps))
        return none;
    const q = fold(query.trim());
    if (q === '')
        return none;
    const valid = apps.filter(a => typeof a?.name === 'string' && typeof a?.id === 'string' &&
        !fold(a.id).startsWith(DAYANA_ID));
    const keys = a => [fold(a.name), fold(a.id)];
    const exact = valid.filter(a => keys(a).includes(q));
    const partial = () => [...q].length >= PARTIAL_MIN ? valid.filter(a => keys(a).some(k => k.includes(q))) : [];
    const found = exact.length > 0 ? exact : partial();
    return {app: found.length === 1 ? found[0] : null, candidates: found.map(a => a.name)};
}

// Lo que la isla contesta en `CloseAppDone` (debe coincidir con `CloseReply` del demonio).
export const CLOSE_ASKED = 0;
export const CLOSE_NOT_FOUND = 1;
export const CLOSE_AMBIGUOUS = 2;
export const CLOSE_REFUSED = 3;
export const CLOSE_FAILED = 4;
const CANDIDATES_MAX = 10;
const CANDIDATE_NAME_MAX = 60;
const clip = n => [...String(n)].slice(0, CANDIDATE_NAME_MAX).join('');

// La única decisión de cerrar: `quitFn(app)` (el request_quit()) solo con exactamente una app elegida.
// 0 → no encontrada; N → ambigua, con hasta 10 candidatas; quit false → no aceptó; quit que lanza → fallo.
export function closeOutcome(picked, quitFn) {
    const names = Array.isArray(picked?.candidates) ? picked.candidates.slice(0, CANDIDATES_MAX).map(clip) : [];
    if (!picked?.app) {
        return names.length === 0
            ? {outcome: CLOSE_NOT_FOUND, names: []}
            : {outcome: CLOSE_AMBIGUOUS, names};
    }
    if (names.length !== 1)
        return {outcome: CLOSE_FAILED, names: []};
    try {
        return {outcome: quitFn(picked.app) === true ? CLOSE_ASKED : CLOSE_REFUSED, names};
    } catch {
        return {outcome: CLOSE_FAILED, names: []};
    }
}
