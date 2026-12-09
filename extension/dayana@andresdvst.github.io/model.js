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
// Los estados que conoce la isla; las pruebas comprueban que cada uno tiene su postura.
export const STATES = Object.freeze(Object.keys(LABELS));

// `busError`: no se pudo crear el proxy D-Bus. `state` null: hay dueño pero aún no llegó `State`.
export function viewFor({state, owner, busError}) {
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

// Saneado de texto del bus: control, formato (bidi, ancho cero), separadores de línea y lo demás que
// `is_unsafe_char` (crates/dayana-common/src/lib.rs) no deja pasar. Lo que es espacio en blanco (White_Space) pasa
// a un espacio normal, para no pegar palabras; el resto (rellenos invisibles, selectores de variación…) se quita
// solo con `drop` (como `strip_unsafe` de Rust: transcripción, título y detalle de la aprobación) y, sin él, también
// va a espacio (como `field` y `alerts_view` de Rust). Recorta primero: un texto de MB no se recorre.
const UNSAFE = /[\p{Cc}\p{Cf}\u2028\u2029\u034F\u115F\u1160\u17B4\u17B5\u3164\uFFA0\u2800\u180B-\u180D\u180F\uFE00-\uFE0F\u{E0000}-\u{E007F}\u{E0100}-\u{E01EF}\u00A0\u1680\u2000-\u200A\u202F\u205F\u3000]/gu;
// \s no: también coge U+FEFF y no es `char::is_whitespace`.
const SPACE = /\p{White_Space}/u;
const sanitize = (text, drop) => text.replace(UNSAFE, c => !drop || SPACE.test(c) ? ' ' : '');

// Los primeros `n` caracteres (unidades UTF-16); si el corte deja un sustituto alto final sin su par, se quita para
// no pintar un sustituto suelto.
function head(text, n) {
    const part = text.slice(0, n);
    const last = part.charCodeAt(part.length - 1);
    return last >= 0xD800 && last <= 0xDBFF ? part.slice(0, -1) : part;
}

// El tope previo (2 * max) se mira sobre el original: si queda texto detrás, la elipsis sale aunque lo de delante
// fueran invisibles que `drop` quita.
// shortcut: el tope previo 2*max pone la elipsis aunque lo saneado quepa (Rust no); quitarlo si sanear el texto
// entero no pesa en gnome-shell.
function clean(text, max, drop = false) {
    const cut = text.length > 2 * max;
    const chars = [...sanitize(head(text, 2 * max), drop)];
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
// El nombre visible de cada proveedor; la misma tabla que provider_label de la ventana.
const PROVIDER_LABELS = {
    nvidia: 'NVIDIA', openrouter: 'OpenRouter', ai_studio: 'Google AI Studio', aistudio: 'Google AI Studio',
    vertex: 'Vertex AI', openai: 'OpenAI', anthropic: 'Anthropic', groq: 'Groq',
};
const providerLabel = name => Object.hasOwn(PROVIDER_LABELS, name) ? PROVIDER_LABELS[name] : name;

export function providerText(rows) {
    if (rows === null)
        return '';
    if (!Array.isArray(rows))
        return 'Proveedores: estado ilegible';
    const valid = rows.filter(isRow).map(r => r.map(x => clean(x, FIELD_MAX)));
    const active = valid.find(r => r[2] === 'ok');
    if (active)
        return `Usando ${providerLabel(active[0])}`;
    if (valid.length > 0)
        return `${providerLabel(valid[0][0])}: ${valid[0][2]}`;
    return rows.length === 0 ? 'Sin proveedores' : 'Proveedores: estado ilegible';
}

const BUS_ERROR = 'org.freedesktop.DBus.Error.';
// El mismo texto que UNVERIFIED_CALLER en crates/dayana-common/src/dbus_api.rs: el demonio lo da en un
// Failed cuando no pudo comprobar quién llama.
const UNVERIFIED_CALLER = 'Dayana no pudo comprobar quién llama; inténtalo de nuevo';
const NO_REPLY = new Set(['NoReply', 'ServiceUnknown', 'NameHasNoOwner', 'Timeout', 'TimedOut'].map(n => BUS_ERROR + n));
const isNoReply = name => typeof name !== 'string' || name === '' || NO_REPLY.has(name);

// `name`: el nombre del error remoto, o null si no hubo respuesta (plazo, error local, sin conexión).
// `message`: el mensaje del error, sin el prefijo de GLib (daemon.js); aquí solo se compara.
export function errorText(name, message) {
    if (isNoReply(name))
        return 'Dayana no respondió';
    if (name === `${BUS_ERROR}AccessDenied`)
        return 'No autorizado';
    if (name === `${BUS_ERROR}LimitsExceeded`)
        return 'Dayana está ocupada';
    if (name === `${BUS_ERROR}Failed` && typeof message === 'string' && message.endsWith(UNVERIFIED_CALLER))
        return 'No pude comprobar quién eres; inténtalo de nuevo';
    return 'Dayana devolvió un error';
}

// Solo estos estados se mueven; en reposo, CPU cero (F4.2).
export function animates(state) {
    return state === 'listening' || state === 'thinking' || state === 'speaking';
}

const TRANSCRIPT_MAX = 500;

export function transcriptText(text) {
    return typeof text === 'string' ? clean(text, TRANSCRIPT_MAX, true) : '';
}

// #139 (ADR-73): el demonio publica este aviso como Transcript cuando el Whisper local no tiene RAM. Es copia
// de `NO_MEMORY` de crates/dayana-common/src/ui_text.rs.
export const NO_MEMORY = 'No hay memoria para entenderte ahora';

// ¿Es el aviso de falta de memoria? Entonces la isla despliega el panel un momento: con el ratón fuera no se vería.
export const isNoMemory = transcript => transcriptText(transcript) === NO_MEMORY;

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
const COMMAND_MAX = 200;
// PN3 (ADR-60): el detalle se muestra entero con desplazamiento; por encima de 16 KiB no se aprueba
// y va el aviso. detailText recorta a este tamaño con elipsis para no cargar la tarjeta.
const DETAIL_MAX = 16 * 1024;
const ANSWER_DELAY_MS = 1000;

export const isId = id => Number.isSafeInteger(id) && id > 0;

// --- Avisos del demonio (F5-U02, RF-08.11) ---

// El mismo tope que el demonio (300): la lista enseña el aviso entero, con ajuste de línea.
const ALERT_MAX = 300;
// Los nombres de `Level::as_str` en crates/dayana/src/alerts/mod.rs; los compara crates/dayana/tests/alerts.rs.
export const ALERT_INFO = 'info';
export const ALERT_WARN = 'warn';
const isAlert = a => Array.isArray(a) && a.length === 3 && isId(a[0]) && typeof a[1] === 'string' && typeof a[2] === 'string';

// `alerts` es la propiedad Alerts a(tss): [[id, 'info'|'warn', texto], …], del más viejo al más nuevo; null =
// aún sin leer. Todo o nada: una sola fila rara (o un id repetido) deja la lista vacía y `malformed`. Un
// nivel desconocido es info.
export function alertsView(alerts) {
    if (alerts !== null && (!Array.isArray(alerts) || !alerts.every(isAlert) ||
        new Set(alerts.map(a => a[0])).size !== alerts.length))
        return {badge: null, warn: false, items: [], malformed: true};
    const items = (alerts ?? []).map(([id, level, text]) =>
        ({id, label: clean(text, ALERT_MAX), cls: `dayana-alert-${level === ALERT_WARN ? ALERT_WARN : ALERT_INFO}`}));
    return {badge: items.length > 0 ? items.length : null, warn: items.some(i => i.cls === `dayana-alert-${ALERT_WARN}`), items};
}

// --- Meet (F5-U10, RF-06.5) ---

const MEET_ERROR_MAX = 200;
const MEET_START = 'Transcribir Meet';
const MEET_STOP = 'Detener transcripción';
// Lo que tarda en asentarse el botón: un clic justo después de cambiar de acción no cuenta (RF-06.5).
const MEET_SETTLE_MS = 300;
const isCount = n => Number.isSafeInteger(n) && n >= 0;
const pad2 = n => String(n).padStart(2, '0');

// `meet` es la propiedad Meet (sxu): [estado, started_at en s unix, partes pendientes]. Sin contador:
// la hora de inicio no cambia, así que no hace falta ningún temporizador. Lo desconocido o mal formado
// no tiene botón: no se arranca ni se para a ciegas. null (con dueño) es «aún no publicada», como tras un
// re-exec: nada que ver, sin botón y sin aviso, hasta la primera propiedad válida (GS M1). Estados:
// off, recording, finishing y disabled (la app `meet` apagada en Ajustes → Apps, ADR-43: sin botón).
export function meetView(meet, DateClass = Date) {
    if (meet === null)
        return {dot: false, label: '', button: null, hint: ''};
    const bad = {dot: false, label: 'Meet: estado desconocido', button: null, hint: '', malformed: true};
    if (!Array.isArray(meet) || meet.length !== 3)
        return bad;
    const [state, startedAt, pending] = meet;
    if (!isCount(startedAt) || !isCount(pending))
        return bad;
    // La app `meet` apagada en Ajustes → Apps (ADR-43): sin botón ni etiqueta.
    if (state === 'disabled')
        return {dot: false, label: '', button: null, hint: ''};
    if (state === 'off')
        return {dot: false, label: '', button: MEET_START, hint: ''};
    // El demonio publica started_at > 0 al grabar; 0 sería «desde 1970».
    if (state === 'recording' && startedAt > 0) {
        const d = new DateClass(startedAt * 1000);
        const [h, m] = [d.getHours(), d.getMinutes()];
        // Una hora fuera del rango de Date da NaN («Invalid Date»).
        if (!Number.isInteger(h) || !Number.isInteger(m))
            return bad;
        return {
            dot: true, label: `Meet · desde ${pad2(h)}:${pad2(m)}`,
            button: MEET_STOP, hint: 'Recuerda avisar a los participantes',
        };
    }
    if (state === 'finishing')
        return {dot: false, label: `Terminando · ${pending} ${pending === 1 ? 'parte' : 'partes'}`, button: null, hint: ''};
    return bad;
}

// Qué hace el clic en el botón de Meet: 'start', 'stop' o null. `view` es el de meetView (null sin
// dueño); changedAtMs, cuándo cambió por última vez la acción del botón, y nowMs, ahora, en el mismo
// reloj. Si cambió hace menos de 300 ms, null: quien iba a detener no arranca por un cambio bajo el cursor.
export function meetAction(view, changedAtMs, nowMs) {
    if (!view || view.malformed || ![changedAtMs, nowMs].every(Number.isFinite))
        return null;
    const action = view.button === MEET_START ? 'start' : view.button === MEET_STOP ? 'stop' : null;
    return action !== null && nowMs - changedAtMs >= MEET_SETTLE_MS ? action : null;
}

// Como errorText, pero con Failed se enseña el texto del demonio (p. ej. «No encuentro el audio de
// Microsoft Edge…»); daemon.js ya le quitó el prefijo «GDBus.Error:<nombre>: » de GLib. Sin respuesta
// no se sabe si Meet cambió: lo dice la isla.
export function meetErrorText(name, message) {
    if (name === `${BUS_ERROR}Failed` && typeof message === 'string') {
        const text = clean(message, MEET_ERROR_MAX).trim();
        return text === '' ? 'Dayana devolvió un error' : text;
    }
    if (isNoReply(name))
        return 'Sin respuesta; mira si Meet cambió';
    return errorText(name, message);
}

// clean sin tope: solo sanea, sin recortar ni elipsis, y quita lo invisible como `strip_unsafe` de Rust. Para cada
// línea del detalle.
const cleanNoMax = text => [...sanitize(text, true)].join('');

// detailText (PN3, ADR-60): el detalle entero, cada línea saneada con cleanNoMax (sin tope por línea).
// El total se recorta a DETAIL_MAX con elipsis para no cargar la tarjeta. DETAIL_MAX cuenta unidades
// UTF-16 (no code points): si el corte deja un sustituto alto final (0xD800-0xDBFF) sin su par, se
// quita para no pintar un sustituto solitario. Por encima de DETAIL_MAX no se aprueba y va el aviso
// (approvable), pero el texto sigue mostrándose (con elipsis) en el ScrollView. La elipsis sale siempre que el
// original no cabe entero, aunque al quitar lo invisible lo que queda sí quepa.
// Diferencias conocidas con Rust (`diff_lines`, view.rs: `.lines()` y `strip_unsafe`), anteriores a #65 y que no se
// cambian: Rust conserva `\t` y parte solo por `\n` y `\r\n`; la isla pasa `\t` a espacio y parte también por `\r`,
// U+2028 y U+2029.
function detailText(detail) {
    const scan = head(detail, DETAIL_MAX + 1);
    const lines = scan.split(/\r\n|[\r\n\u2028\u2029]/).map(l => cleanNoMax(l));
    let text = lines.join('\n');
    if (text.length > DETAIL_MAX || detail.length > DETAIL_MAX)
        text = `${[...text].slice(0, DETAIL_MAX - 1).join('')}…`;
    return text;
}

// Copia de UNTYPED_RECIPIENT_NOTICE del demonio (policy/approval.rs) y de dayana-ui (RF-05.12, A12b);
// tests/shared.test.js y untyped_notice.tsv comprueban que son iguales.
export const UNTYPED_RECIPIENT_NOTICE = 'ATENCIÓN: esta dirección no la escribiste tú:';

// A12b: separa las líneas de aviso del PRINCIPIO del detalle (las pone ahí el demonio, delante de su
// parte). El `why` del modelo va siempre detrás, tras «Dayana dice:», así que un prefijo copiado en él
// nunca está al principio y se queda en `rest`, sin destacar. Igual que diff_lines de dayana-ui.
export function splitNotices(text) {
    const lines = text.split('\n');
    let n = 0;
    while (n < lines.length && lines[n].startsWith(UNTYPED_RECIPIENT_NOTICE))
        n++;
    return {notices: lines.slice(0, n), rest: lines.slice(n).join('\n')};
}

// A12b MEDIO 1: la isla enseña como mucho `max` avisos y una línea con el resto; así, con hasta 10
// destinatarios, Aprobar y Rechazar siguen en pantalla (la ventana los muestra todos).
export const NOTICES_MAX = 3;
export function noticeLines(notices, max = NOTICES_MAX) {
    if (notices.length <= max)
        return notices.slice();
    return [...notices.slice(0, max), `y ${notices.length - max} más: ábrela en la ventana`];
}

// A12b MEDIO 3: el nombre accesible de la tarjeta; el título y, si hay, los avisos que se ven.
export function accessibleNameFor(view) {
    const lines = view.warnLines ?? [];
    return lines.length > 0 ? `${view.title}. ${lines.join('. ')}` : view.title;
}

// `approval` es la propiedad Approval (tsssxb): [id, kind, title, detail, expires_at en s, voice_ok].
// voice_ok (MB-15v) dice si la voz puede contestarla; un demonio viejo sin él es mal formada (sin pista).
// now, seenAt y barFrom en ms. seenAt cuenta el segundo de espera (se reinicia si la tarjeta vuelve a
// verse); barFrom, el inicio de la barra (la primera vez que se vio esa clave). null si no hay ninguna o
// no tiene la forma esperada.
export function approvalView(approval, now, seenAt, barFrom = seenAt) {
    if (!Array.isArray(approval) || approval.length !== 6)
        return null;
    const [id, kind, title, detail, expiresAt, voiceOk] = approval;
    if (!isId(id) || typeof kind !== 'string' || typeof title !== 'string' ||
        typeof detail !== 'string' || typeof expiresAt !== 'number' || !Number.isFinite(expiresAt) ||
        typeof voiceOk !== 'boolean')
        return null;
    const common = {id, title: clean(title, TITLE_MAX, true), seenAt, expiresAt, voiceOk};
    // Título y detalle: `one_line(strip_unsafe(..))` y `strip_unsafe` de Rust (approval_card). El comando de abajo y el
    // error de Meet no tienen equivalente en Rust y siguen pasando todo a espacio.
    // Falla cerrado: solo 'normal' exacto tiene botones; sudo y lo desconocido, nunca.
    if (kind !== 'normal') {
        return {
            ...common, kind: kind === 'sudo' ? 'sudo' : 'unknown', buttons: false,
            command: clean(detail, COMMAND_MAX), text: 'Te abrí una ventana para que lo revises',
        };
    }
    const span = expiresAt * 1000 - barFrom;
    const raw = (expiresAt * 1000 - now) / span;
    const fraction = span > 0 && Number.isFinite(raw) ? Math.min(1, Math.max(0, raw)) : 0;
    // MEDIO ronda 1: el plan dice «por encima de 16 KiB» (16 KiB + 1), es decir `> DETAIL_MAX`, no `>=`.
    // Un detalle vacío o de solo espacios no se aprueba y lleva el aviso fijo de «sin detalle».
    const tooLong = detail.length > DETAIL_MAX;
    // A12b MEDIO 2: «vacío» mira lo que queda tras los avisos; solo avisos no es nada que revisar.
    const {notices, rest: text} = splitNotices(detailText(detail));
    const empty = text.trim() === '';
    const notice = tooLong ? 'Detalle demasiado largo: revísalo en la ventana'
        : empty ? 'Sin detalle que revisar: ábrela en la ventana' : null;
    return {
        ...common, kind: 'normal', detailText: text, notices, warnLines: noticeLines(notices), tooLong, notice,
        approvable: !empty && !tooLong, fraction, buttons: true,
    };
}

// La pista de voz de la tarjeta: el mismo texto y la misma regla que la ventana (`VOICE_HINT`,
// `heard_state` y `voice_hint_visible` de crates/dayana-common/src/ui_text.rs; ADR-47 §6).
export const VOICE_HINT = 'Si Dayana te lo pregunta en voz alta, también vale «sí» / «no»';
// PN3 (ADR-60): la pista de desplazamiento. El mismo texto que crates/dayana-common/src/ui_text.rs (SCROLL_HINT).
export const SCROLL_HINT = 'Hay más abajo: baja hasta el final para poder aprobar';
const HEARS = ['idle', 'listening', 'thinking', 'approval', 'speaking'];

// El último estado que dice algo de la voz: `thinking` y `approval` tapan a la voz en State y se
// quedan con el anterior. Uno desconocido o ninguno: null (no se sabe).
// shortcut: silenciar durante una aprobación no se ve (State sigue en `approval`) y la pista queda
// hasta que acabe, como en la ventana; se cierra cuando el demonio publique el estado de la voz aparte.
export function heardState(previous, state) {
    if (state === 'thinking' || state === 'approval')
        return previous;
    return typeof state === 'string' && Object.hasOwn(LABELS, state) ? state : null;
}

// VOICE_HINT solo con la voz oyendo, Meet leído y quieto (off o disabled), una tarjeta 'normal' y
// voiceOk === true (un correo no se contesta por voz, CC-11.10). Lo que no se sabe la oculta: así nunca
// promete una aprobación por voz que no existe.
export function voiceHint(heard, meet, kind, voiceOk) {
    const meetQuiet = !meetView(meet).malformed && (meet?.[0] === 'off' || meet?.[0] === 'disabled');
    return voiceOk === true && kind === 'normal' && meetQuiet && HEARS.includes(heard) ? VOICE_HINT : '';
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

// Identidad de lo que se muestra: si cambia el texto con el mismo id, o el dueño del nombre (el
// demonio se reinició, U10), cuenta como otra aprobación. null si no hay ninguna o no tiene la forma esperada.
export function approvalKey(approval, owner) {
    return approvalView(approval, 0, 0) ? JSON.stringify([owner, ...approval.slice(0, 4)]) : null;
}

// Una forma rara en Approval (no el id 0 legítimo ni null, que es «aún sin leer»): la isla avisa.
export function approvalMalformed(approval) {
    if (approval === null)
        return false;
    if (!Array.isArray(approval) || approval.length !== 6)
        return true;
    const [id, kind, title, detail, expiresAt, voiceOk] = approval;
    if (typeof id !== 'number' || typeof kind !== 'string' || typeof title !== 'string' ||
        typeof detail !== 'string' || typeof expiresAt !== 'number' || typeof voiceOk !== 'boolean')
        return true;
    return id !== 0 && approvalView(approval, 0, 0) === null;
}

// seenAll (PN3, ADR-60): ¿se ha visto el final del detalle? page > 0 (hay desplazamiento medido) y
// value + page >= upper - 1 (a 1 px del final cuenta). Sin medir (page 0) no; igual que `seen_all` de
// crates/dayana-ui/src/view.rs.
export function seenAll(value, page, upper) {
    return page > 0 && value + page >= upper - 1;
}

// measured (PN3, ALTO ronda 2): ¿ya se midió el detalle? page > 0 (el layout dio page_size) Y el
// ScrollView está mapeado. Se saca a model.js para probarla sin St y para que card.js no decida solo:
// si page_size === 0 (layout no listo o isla plegada) no se da por medido, y seenEnd no miente con
// el ajuste de la tarjeta anterior (RF-05.4). mapped es estricto (true, no truthy): false/undefined/1.
export function measured(page, mapped) {
    return page > 0 && mapped === true;
}

// La única decisión de responder (F4.7, capa 2; PN3: séptimo argumento `seenEnd`). El «sí» exige
// view.approvable y seenEnd === true (el final del detalle se vio); el «no» no mira seenEnd.
export function answerFor(approval, yes, now, seenAt, shownKey, owner, seenEnd) {
    const view = approvalView(approval, now, seenAt);
    if (!canAnswer(view, now) || shownKey === null || shownKey !== approvalKey(approval, owner))
        return null;
    if (yes === true)
        return view.approvable === true && seenEnd === true ? {method: 'approve', id: view.id} : null;
    return {method: 'reject', id: view.id};
}

// yesArmed (PN3, ALTO 1 de la G2 ronda 1): la decisión del temporizador _armYes al pasar el segundo.
// Solo tiempo (canAnswer), approvable y dueño; seenEnd se pasa fijo a `true` (no el real), porque el
// final se comprueba en vivo en card._apply. Sin esto, con un detalle largo _yesWanted se queda en
// false (al segundo aún no se vio el final) y al llegar al final nadie lo levanta. La última puerta
// sigue siendo _answer con answerFor y el seenEnd real.
export function yesArmed(approval, now, seenAt, shownKey, owner) {
    return answerFor(approval, true, now, seenAt, shownKey, owner, true) !== null;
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

// --- Personaje (MB-13, RF-06.8, ADR-46) ---
// 13 capas apiladas de character/ (lienzo 100x100); cada una es un SVG o null (oculta). Las capas de color
// de estado son `*-symbolic.svg` (St las recolorea) y solo usan relleno: St no recolorea `stroke`.

const CHARACTER_LAYERS = ['arcL', 'arcR', 'body', 'blush', 'eyeL', 'eyeR', 'mouth', 'dot1', 'dot2', 'dot3', 'sparks', 'badge', 'z'];
const eyes = kind => ({eyeL: `eye-l-${kind}.svg`, eyeR: `eye-r-${kind}.svg`});
const ARCS = {arcL: 'arc-left-symbolic.svg', arcR: 'arc-right-symbolic.svg'};
const BODY = {body: 'body.svg'};

// Por clase de viewFor. Al hablar no hay boca (CC-11.2): solo laten los arcos.
const POSES = {
    'dayana-idle': ['rest', {...BODY, ...eyes('open')}],
    'dayana-listening': ['listen', {...ARCS, ...BODY, ...eyes('wide')}],
    'dayana-thinking': ['think', {...BODY, ...eyes('up'), dot1: 'dot-1-symbolic.svg', dot2: 'dot-2-symbolic.svg', dot3: 'dot-3-symbolic.svg'}],
    'dayana-speaking': ['speak', {...ARCS, ...BODY, ...eyes('open')}],
    'dayana-approval': ['alert', {...BODY, ...eyes('open'), badge: 'badge-bang-symbolic.svg'}],
    'dayana-muted': ['muted', {...BODY, ...eyes('closed'), badge: 'badge-cross-symbolic.svg'}],
    'dayana-paused-locked': ['pause', {...BODY, ...eyes('closed'), badge: 'badge-z-symbolic.svg', z: 'z-symbolic.svg'}],
    'dayana-deaf': ['dizzy', {...BODY, ...eyes('cross'), badge: 'badge-bang-symbolic.svg'}],
    'dayana-voice-off': ['no_voice', {body: 'body-dim.svg', ...eyes('closed-dim')}],
};
// Sin conexión, conectando o estado desconocido: todo igual.
const DISCONNECTED = ['disconnected', {body: 'body-outline.svg', ...eyes('dot')}];

const allLayers = partial => Object.fromEntries(CHARACTER_LAYERS.map(l => [l, partial[l] ?? null]));
// hasOwn: una clase como «dayana-toString» no sale del prototipo.
export const lookup = (table, key) => typeof key === 'string' && Object.hasOwn(table, key) ? table[key] : null;
// Copia: quien la reciba puede tocarla sin cambiar las tablas.
const copy = x => x === null ? null : JSON.parse(JSON.stringify(x));

// `view` es lo que devuelve viewFor. Nunca lanza: lo que no conoce es «desconectada».
export function poseFor(view) {
    const [pose, layers] = lookup(POSES, view?.cssClass) ?? DISCONNECTED;
    return {pose, layers: allLayers(layers)};
}

// loopFor y entranceFor reciben la postura de poseFor, no el estado: así nunca animan una capa oculta.
// Bucles mientras dura la postura (delay en ms); null si no se mueve (CPU cero en reposo, F4.2).
const LOOPS = {
    listen: [{layer: 'arcL', kind: 'pulse', delay: 0}, {layer: 'arcR', kind: 'pulse', delay: 0}],
    // AR-17 (P8): `hop` (salto, fracción del lado), `scale`/`from` (pulso y opacidad inicial) y `ms` (medio
    // ciclo); sin ellos, los de escuchar. Al hablar, cada arco con su periodo (430 y 610 ms): juntos suenan a
    // voz irregular sin un temporizador más.
    think: [{layer: 'dot1', kind: 'bounce', delay: 0, hop: 0.25}, {layer: 'dot2', kind: 'bounce', delay: 150, hop: 0.25}, {layer: 'dot3', kind: 'bounce', delay: 300, hop: 0.25}],
    speak: [{layer: 'arcL', kind: 'pulse', delay: 0, scale: 1.3, from: 120, ms: 430}, {layer: 'arcR', kind: 'pulse', delay: 350, scale: 1.3, from: 120, ms: 610}],
};

export function loopFor(pose) {
    return copy(lookup(LOOPS, pose));
}

// Un golpe al entrar en la postura; después, quieta. 'root' es el personaje entero. `from`: el SVG con el
// que la capa empieza el golpe (la postura ya trae los ojos cerrados; sin él, el cierre no se vería).
const ENTRANCES = {
    alert: [{layer: 'root', kind: 'jump'}, {layer: 'badge', kind: 'beat', delay: 360, repeat: 3}],
    muted: [
        {layer: 'eyeL', kind: 'close', from: 'eye-l-open.svg'}, {layer: 'eyeR', kind: 'close', from: 'eye-r-open.svg'},
        {layer: 'badge', kind: 'pop', delay: 360},
    ],
    pause: [{layer: 'z', kind: 'float'}],
    dizzy: [{layer: 'root', kind: 'sway', repeat: 2}],
};

export function entranceFor(pose) {
    return copy(lookup(ENTRANCES, pose));
}

// Emociones de un golpe: `layers` cambia solo esas capas sobre la postura del estado, que vuelve al terminar.
const CHEER = {...eyes('arc'), mouth: 'mouth-smile.svg', blush: 'blush.svg'};
// Una prueba de Rust (`the_island_moods_are_exactly_the_wire_moods`, en `dayana-ui/tests/window_view.rs`) lee estas
// claves y las compara con `WireMood::ALL`: mantén `const MOODS = {`, una clave por línea con 4 espacios y el cierre `};`.
// `ms`: lo que dura (ADR-46); después vuelve la postura del estado.
const MOODS = {
    happy: {ms: 600, layers: CHEER, steps: [{layer: 'root', kind: 'jump'}]},
    celebrate: {
        ms: 1000,
        layers: {...CHEER, mouth: 'mouth-open.svg', sparks: 'sparks-symbolic.svg'},
        steps: [{layer: 'root', kind: 'jump'}, {layer: 'sparks', kind: 'spin'}],
    },
    wink: {ms: 300, layers: {eyeR: 'eye-r-arc.svg', mouth: 'mouth-smile.svg', blush: 'blush.svg'}, steps: [{layer: 'eyeR', kind: 'wink'}]},
};

export function moodFor(name) {
    return copy(lookup(MOODS, name));
}

// --- El personaje en la isla (MB-14, ADR-46, R-64 plan B) ---

// Parpadeo del reposo: un disparo cada 12-20 s (AR-17, P7: menos CPU en reposo, CC-01). El azar lo pone quien llama (`rand` de [0, 1)): model.js es puro.
export const blinkDelayMs = rand => Math.round(12000 + rand() * 8000);

// Las posturas de fallo que duran: nunca se mueven.
const STILL_POSES = ['disconnected', 'no_voice'];
const MOVING_POSES = Object.values(POSES).map(([pose]) => pose).filter(p => !STILL_POSES.includes(p));

// Qué hacer con la postura `pose` (de poseFor). Sin `mapped` no se carga nada (error 14); sin animaciones
// del sistema, en un fallo o con una postura desconocida, la postura queda fija. Solo `true` cuenta.
export function animationPlan(pose, opts) {
    const load = opts?.mapped === true;
    if (!load || opts.animationsEnabled !== true || !MOVING_POSES.includes(pose))
        return {load, loop: null, entrance: null, blink: false, glow: false};
    // glow: brillo fijo (una clase CSS, sin ease ni temporizador) que distingue pensar de un vistazo (P8).
    return {load, loop: loopFor(pose), entrance: entranceFor(pose), blink: pose === 'rest', glow: pose === 'think'};
}

// Las de fallo para las emociones: además de las quietas, la de sin audio (ADR-46: «Mareada (micrófono
// sin audio)»). Nunca una emoción alegre sobre un fallo.
const NO_MOOD_POSES = [...STILL_POSES, 'dizzy'];

// La emoción `name` (moodFor, con `ms`) si se ve sobre la postura `pose`; null sin mapped, sin animaciones,
// en un fallo, con una postura desconocida o con un nombre que no es de MOODS.
export function moodPlan(pose, opts, name) {
    const mood = moodFor(name);
    if (mood === null || opts?.mapped !== true || opts.animationsEnabled !== true)
        return null;
    return MOVING_POSES.includes(pose) && !NO_MOOD_POSES.includes(pose) ? mood : null;
}

// Los colores de las capas de estado: los mismos que la ventana (`STATE_COLORS` de
// dayana-common/src/ui_text.rs): violeta (activa), ámbar (aprobación), rojo (sin audio) y gris (callada o sin conexión).
const ACCENT = '#A78BFA';
const GRAY = '#A1A1AA';
const POSE_COLORS = {rest: ACCENT, listen: ACCENT, think: ACCENT, speak: ACCENT, alert: '#F5B547', dizzy: '#F87171'};

const isHexColor = c => typeof c === 'string' && /^#[0-9a-fA-F]{6}$/.test(c);

// W-P5 (RF-06.9, RF-06.4, ADR-74): copia de accent_for de dayana-common, comprobada con tests/accent_cases.tsv.
const rgbOf = hex => [1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16));
const hexOf = rgb => `#${rgb.map(c => c.toString(16).padStart(2, '0')).join('').toUpperCase()}`;
const luminance = rgb => {
    const [r, g, b] = rgb.map(c => {
        const x = c / 255;
        return x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a, b) => {
    const [la, lb] = [luminance(a), luminance(b)];
    return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
};
const MIN_CONTRAST = 4.5;

// El acento que se usa de verdad sobre `bg`: el pedido si llega a 4,5:1 y, si no, el primer paso del 5 %
// hacia el blanco o el negro (el que más contrasta con el fondo) que llega. Los dos son #RRGGBB válidos.
export function accentFor(bg, accent) {
    const [b, a] = [rgbOf(bg), rgbOf(accent)];
    if (contrast(a, b) >= MIN_CONTRAST)
        return hexOf(a);
    const target = contrast([255, 255, 255], b) >= contrast([0, 0, 0], b) ? 255 : 0;
    let best = a;
    for (let k = 1; k <= 20; k++) {
        best = a.map(c => Math.floor((c * (20 - k) + target * k + 10) / 20));
        if (contrast(best, b) >= MIN_CONTRAST)
            break;
    }
    return hexOf(best);
}

// accent-color de org.gnome.desktop.interface -> la paleta de libadwaita.
export const GNOME_ACCENTS = Object.freeze({
    blue: '#3584E4', teal: '#2190A4', green: '#3A944A', yellow: '#C88800', orange: '#ED5B00',
    red: '#E62D42', pink: '#D56199', purple: '#9141AC', slate: '#6F8396',
});

// Lo que llega en Accent: 'system' o #RRGGBB. Sin texto (el demonio aún no está), no cambia; lo demás es
// `unknown` y se queda el actual.
export function nextAccent(current, raw) {
    if (raw === null || raw === undefined)
        return {accent: current, unknown: false};
    if (raw === 'system')
        return {accent: raw, unknown: false};
    if (isHexColor(raw))
        return {accent: raw.toUpperCase(), unknown: false};
    return {accent: current, unknown: true};
}

// El color que hay que poner encima del violeta de serie, o null: sin acento, con alto contraste (D-60) o
// si el resuelto ya es el violeta. `systemHex` es el acento de GNOME ya en #RRGGBB (o null: cae al violeta).
// Como accent_to_apply de view/accent.rs, comprobada con tests/accent_apply_cases.tsv.
export function accentToApply(accent, highContrast, systemHex) {
    if (typeof accent !== 'string' || highContrast)
        return null;
    const resolved = accent === 'system' ? (isHexColor(systemHex) ? systemHex : ACCENT) : accent;
    return resolved === ACCENT ? null : resolved;
}

// El halo del personaje con el acento; null deja el de stylesheet.css. Solo sale de un #RRGGBB validado.
export function glowStyle(accent) {
    if (!isHexColor(accent))
        return null;
    const [r, g, b] = rgbOf(accent);
    return `background-color: rgba(${r}, ${g}, ${b}, 0.18); box-shadow: 0 0 6px 2px rgba(${r}, ${g}, ${b}, 0.45);`;
}

// El color con el que se tiñe la capa `layer` en la postura `pose`. Los destellos siempre en el acento, que
// (como el de las posturas activas) se aclara u oscurece hasta 4,5:1 sobre el #000 de la isla.
export function poseColor(pose, layer, accent = null) {
    const active = isHexColor(accent) ? accentFor('#000000', accent) : ACCENT;
    const color = lookup(POSE_COLORS, pose);
    if (layer === 'sparks')
        return active;
    return color === ACCENT ? active : color ?? GRAY;
}

// Plan B de R-64: la isla tiñe el SVG en memoria en vez de fiarse de que St recoloree un simbólico. Los
// `*-symbolic.svg` usan el #bebebe de GTK; `currentColor` por si alguno lo trae. Solo entra un #RRGGBB.
export function tintSvg(svg, color) {
    if (typeof svg !== 'string' || !isHexColor(color))
        return null;
    return svg.replace(/currentColor|#bebebe/gi, color);
}

// Clave de la caché de iconos teñidos: (capa o archivo, color en minúsculas).
export function tintKey(layer, color) {
    if (typeof layer !== 'string' || layer === '' || !isHexColor(color))
        return null;
    return `${layer}|${color.toLowerCase()}`;
}

// Error 14: cada actor del personaje lleva su `name`, para que un aviso de Clutter diga cuál es.
const ACTOR_LAYERS = ['root', ...CHARACTER_LAYERS];
export const CHARACTER_ACTOR_NAMES = Object.freeze(ACTOR_LAYERS.map(l => `dayana-char-${l.toLowerCase()}`));

export function characterActorName(layer) {
    const i = typeof layer === 'string' ? ACTOR_LAYERS.indexOf(layer) : -1;
    return i < 0 ? null : CHARACTER_ACTOR_NAMES[i];
}

// W-P8 (RF-06.12, ADR-76): junto a qué borde va la isla. La copia en Rust es dayana_common::island;
// las dos se comprueban con tests/island_origin_cases.tsv y tests/island_position_names.tsv.
export const ISLAND_POSITIONS = Object.freeze(['top', 'right', 'bottom', 'left']);
const ISLAND_MARGIN = 8;

// Lo desconocido (o sin demonio) es 'top': la isla siempre tiene dónde ponerse.
export function islandPositionFor(raw) {
    return ISLAND_POSITIONS.includes(raw) ? raw : 'top';
}

// Esquina superior izquierda de la isla en el área de trabajo: a 8 px del borde elegido y centrada
// (hacia abajo) en el otro eje; si no cabe con margen a los dos lados, al principio con el margen.
export function islandOrigin(workArea, size, position) {
    const fits = (room, len) => len + 2 * ISLAND_MARGIN <= room;
    const center = (start, room, len) => fits(room, len) ? start + Math.floor((room - len) / 2) : start + ISLAND_MARGIN;
    const {x, y, width, height} = workArea;
    const cx = center(x, width, size.width);
    const cy = center(y, height, size.height);
    switch (position) {
    case 'bottom':
        return {x: cx, y: fits(height, size.height) ? y + height - size.height - ISLAND_MARGIN : y + ISLAND_MARGIN};
    case 'left':
        return {x: x + ISLAND_MARGIN, y: cy};
    case 'right':
        return {x: fits(width, size.width) ? x + width - size.width - ISLAND_MARGIN : x + ISLAND_MARGIN, y: cy};
    default:
        return {x: cx, y: y + ISLAND_MARGIN};
    }
}

// Lo que llega en IslandPosition. Sin texto (null o undefined: el demonio aún no está o se está
// reiniciando tras Ajustes → Aplicar), la isla no se mueve; un texto desconocido es 'top' y `unknown`.
export function nextIslandPosition(current, raw) {
    if (typeof raw !== 'string')
        return {position: current, unknown: false};
    return {position: islandPositionFor(raw), unknown: !ISLAND_POSITIONS.includes(raw)};
}

// Solo de la isla de GNOME: la píldora queda anclada donde la pone islandOrigin y el panel crece
// hacia dentro de la pantalla (encima de la píldora en 'bottom'). El actor entero solo se desplaza
// si no cabe en el área de trabajo, para que la tarjeta de aprobación (RF-05) nunca se salga.
export function islandPlacement(workArea, pillSize, actorSize, position) {
    const anchor = islandOrigin(workArea, {width: actorSize.width, height: pillSize.height}, position);
    let y = position === 'bottom' ? anchor.y + pillSize.height - actorSize.height : anchor.y;
    if (actorSize.height + 2 * ISLAND_MARGIN <= workArea.height) {
        const top = workArea.y + ISLAND_MARGIN;
        y = Math.min(Math.max(y, top), workArea.y + workArea.height - actorSize.height - ISLAND_MARGIN);
    } else {
        y = workArea.y + ISLAND_MARGIN;
    }
    return {x: anchor.x, y};
}
