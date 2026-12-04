// Pruebas de F4-U01 (fase RED): model.js puro y metadata.json.
// Se ejecuta con: gjs -m extension/dayana@andresdvst.github.io/tests/model.test.js
//
// Contrato que fija esta prueba (el implementador debe seguirlo):
//   export function viewFor({state, owner}) -> {label, cssClass, unknown?}
//   cssClass = 'dayana-' + estado con guiones (paused_locked -> 'dayana-paused-locked').
//   Desconocido -> cssClass 'dayana-unknown' y unknown: true.
//   Sin dueño en el bus (owner null) -> 'Desconectada' / 'dayana-disconnected'.
import GLib from 'gi://GLib';
import GdkPixbuf from 'gi://GdkPixbuf';
import System from 'system';
import {viewFor} from '../model.js';
import {buttonsFor, providerText, errorText, animates, transcriptText} from '../model.js';
import {panelFor, providersMalformed} from '../model.js';
import {approvalView, canAnswer, splitNotices, UNTYPED_RECIPIENT_NOTICE,
    noticeLines, accessibleNameFor} from '../model.js';
import {answerFor, approvalKey, approvalMalformed, seenAll, yesArmed, measured} from '../model.js';
import {pickApp, closeOutcome, isId} from '../model.js';
import {alertsView, ALERT_INFO, ALERT_WARN} from '../model.js';
import {meetView, meetErrorText, meetAction} from '../model.js';
import {poseColor, poseFor} from '../model.js';
import {islandPlacement, nextIslandPosition} from '../model.js';
import {CLOSE_ASKED, CLOSE_NOT_FOUND, CLOSE_AMBIGUOUS, CLOSE_REFUSED, CLOSE_FAILED} from '../model.js';

let failures = 0;
function assert(cond, msg) {
    if (!cond) {
        failures++;
        console.error(`FALLO: ${msg}`);
    }
}
function assertEq(actual, expected, msg) {
    assert(actual === expected, `${msg}: esperado ${JSON.stringify(expected)}, obtenido ${JSON.stringify(actual)}`);
}

const OWNER = ':1.42';

// 1. Tabla de los 9 estados (F4-U11 añade voice_off).
const table = [
    ['idle', 'Dayana', 'dayana-idle'],
    ['listening', 'Escuchando', 'dayana-listening'],
    ['thinking', 'Pensando', 'dayana-thinking'],
    ['approval', 'Esperando aprobación', 'dayana-approval'],
    ['speaking', 'Hablando', 'dayana-speaking'],
    ['muted', 'Silenciada', 'dayana-muted'],
    ['paused_locked', 'En pausa', 'dayana-paused-locked'],
    ['deaf', 'Micrófono sin audio', 'dayana-deaf'],
    ['voice_off', 'Voz no disponible', 'dayana-voice-off'],
];
for (const [state, label, cssClass] of table) {
    const v = viewFor({state, owner: OWNER});
    assertEq(v.label, label, `etiqueta de ${state}`);
    assertEq(v.cssClass, cssClass, `cssClass de ${state}`);
    assert(!v.unknown, `${state} no es desconocido`);
}
assertEq(new Set(table.map(([s]) => viewFor({state: s, owner: OWNER}).cssClass)).size, 9,
    'las 9 cssClass son distintas');

// 2. Estado desconocido.
const unk = viewFor({state: 'algo-nuevo', owner: OWNER});
assertEq(unk.cssClass, 'dayana-unknown', 'cssClass de estado desconocido');
assertEq(unk.unknown, true, 'unknown: true');

// 3. Sin dueño: Desconectada, sea cual sea el estado.
for (const state of [...table.map(([s]) => s), 'algo-nuevo']) {
    const v = viewFor({state, owner: null});
    assertEq(v.label, 'Desconectada', `owner null con ${state}: etiqueta`);
    assertEq(v.cssClass, 'dayana-disconnected', `owner null con ${state}: cssClass`);
}

// Rutas relativas a este archivo, no al directorio actual.
const dir = GLib.path_get_dirname(GLib.filename_from_uri(import.meta.url)[0]);
const extDir = GLib.path_get_dirname(dir);
function readText(path) {
    const [ok, bytes] = GLib.file_get_contents(path);
    assert(ok, `se pudo leer ${path}`);
    return new TextDecoder().decode(bytes);
}

// 4. metadata.json.
const meta = JSON.parse(readText(GLib.build_filenamev([extDir, 'metadata.json'])));
assertEq(JSON.stringify(meta['shell-version']), '["48"]', 'shell-version');
assert(!('session-modes' in meta), 'sin session-modes');
assert(!('settings-schema' in meta), 'sin settings-schema');
assertEq(meta.uuid, 'dayana@andresdvst.github.io', 'uuid');
assertEq(meta.uuid, GLib.path_get_basename(extDir), 'uuid igual al nombre de la carpeta');
assert(typeof meta.name === 'string' && meta.name.length > 0, 'name presente');
assert(typeof meta.description === 'string' && meta.description.length > 0, 'description presente');

// 5. model.js puro: sin imports de GNOME.
const src = readText(GLib.build_filenamev([extDir, 'model.js']));
assert(!src.includes('gi://'), 'model.js no contiene gi://');
assert(!src.includes('resource://'), 'model.js no contiene resource://');

// 6. Valores raros con dueño: desconocidos, sin excepción (el valor viene del bus).
function safeView(props) {
    try {
        return viewFor(props);
    } catch (e) {
        assert(false, `viewFor lanzó con ${String(props.state)}: ${e.message}`);
        return {};
    }
}
for (const state of ['toString', 'constructor', '__proto__', '', ['idle'], 42, {}]) {
    const v = safeView({state, owner: OWNER});
    assertEq(v.cssClass, 'dayana-unknown', `cssClass de ${JSON.stringify(state)}`);
    assertEq(v.unknown, true, `unknown de ${JSON.stringify(state)}`);
}
assertEq(unk.label, 'Estado desconocido', 'etiqueta de estado desconocido');

// 7. Dueño presente pero State aún sin llegar.
const conn = viewFor({state: null, owner: OWNER});
assertEq(conn.label, 'Conectando…', 'state null: etiqueta');
assertEq(conn.cssClass, 'dayana-connecting', 'state null: cssClass');
assert(!conn.unknown, 'state null no es desconocido');

// 8. owner undefined y Desconectada no desconocida.
const undef = viewFor({state: 'idle', owner: undefined});
assertEq(undef.label, 'Desconectada', 'owner undefined: etiqueta');
assertEq(undef.cssClass, 'dayana-disconnected', 'owner undefined: cssClass');
assert(!viewFor({state: 'algo-nuevo', owner: null}).unknown, 'Desconectada no es desconocida');

// 9. Fallo del bus: gana a todo lo demás.
for (const owner of [null, OWNER]) {
    const v = viewFor({state: 'idle', owner, busError: true});
    assertEq(v.label, 'Sin conexión con el bus', `busError con owner ${owner}: etiqueta`);
    assertEq(v.cssClass, 'dayana-bus-error', `busError con owner ${owner}: cssClass`);
    assert(!v.unknown, 'busError no es desconocido');
}

// 10. Cada cssClass posible tiene su postura y su color en el personaje (MB-15: el punto ya no existe).
const css = readText(GLib.build_filenamev([extDir, 'stylesheet.css']));
const allClasses = [
    ...table.map(([, , c]) => c),
    'dayana-unknown', 'dayana-disconnected', 'dayana-connecting', 'dayana-bus-error',
];
assert(!/\.dayana-dot\b/.test(css), 'stylesheet.css: sin reglas .dayana-dot (las sustituye el personaje)');
for (const c of allClasses)
    assert(/^#[0-9a-fA-F]{6}$/.test(poseColor(poseFor({cssClass: c}).pose, 'badge')), `.${c}: postura con color en el personaje`);
// G2 de MB-15 (PT MEDIO-2): cada estado tiene postura propia (no cae a la de sin conexión) y distinta de
// las demás; sin conexión, conectando, fallo del bus y desconocido comparten la de sin conexión.
const ownPoses = table.map(([, , c]) => poseFor({cssClass: c}).pose);
ownPoses.forEach((p, i) => assert(p !== 'disconnected', `.${table[i][2]}: postura propia (hoy ${p})`));
assertEq(new Set(ownPoses).size, table.length, 'cada estado con una postura distinta');
for (const c of ['dayana-unknown', 'dayana-disconnected', 'dayana-connecting', 'dayana-bus-error'])
    assertEq(poseFor({cssClass: c}).pose, 'disconnected', `.${c}: postura de sin conexión`);

// ---- F4-U02 (fase RED): panel desplegado ----

// 11. buttonsFor.
// Contrato: buttonsFor({state, owner, busError}) -> [{id, label}] (mismos props que viewFor).
//   thinking/speaking: [{id:'stop', label:'Detener'}, {id:'mute', label:'Silenciar'}]
//   muted:             [{id:'unmute', label:'Activar escucha'}]
//   resto de estados conocidos: [{id:'mute', label:'Silenciar'}]
//   Sin dueño, state null, busError o estado desconocido: [] (sin botones).
const ids = (props) => buttonsFor(props).map(b => b.id).join(',');
const labels = (props) => buttonsFor(props).map(b => b.label).join(',');
for (const [state, expIds, expLabels] of [
    ['thinking', 'stop,mute', 'Detener,Silenciar'],
    ['speaking', 'stop,mute', 'Detener,Silenciar'],
    ['muted', 'unmute', 'Activar escucha'],
    ['idle', 'mute', 'Silenciar'],
    ['listening', 'mute', 'Silenciar'],
    ['approval', 'mute', 'Silenciar'],
    ['paused_locked', 'mute', 'Silenciar'],
    ['deaf', 'mute', 'Silenciar'],
    // F4-U11: sin voz no hay nada que silenciar ni detener.
    ['voice_off', '', ''],
]) {
    assertEq(ids({state, owner: OWNER}), expIds, `botones (ids) de ${state}`);
    assertEq(labels({state, owner: OWNER}), expLabels, `botones (etiquetas) de ${state}`);
}
for (const [name, props] of [
    ['Desconectada', {state: 'thinking', owner: null}],
    ['owner undefined', {state: 'speaking', owner: undefined}],
    ['Conectando…', {state: null, owner: OWNER}],
    ['Sin conexión con el bus', {state: 'thinking', owner: OWNER, busError: true}],
    ['estado desconocido', {state: 'algo-nuevo', owner: OWNER}],
    ['estado toString', {state: 'toString', owner: OWNER}],
])
    assertEq(buttonsFor(props).length, 0, `sin botones con ${name}`);

// 12. providerText.
// Contrato: providerText(rows) con rows = propiedad Providers a(sss): [proveedor, modelo, estado legible].
//   Primer proveedor con estado 'ok' -> 'Usando <proveedor>'.
//   Ninguno en 'ok' -> '<proveedor>: <estado>' del primero, tal cual llega.
//   [] -> 'Sin proveedores'. null (aún sin leer) -> ''. No array -> 'Proveedores: estado ilegible'.
//   Entradas que no son array de 3 strings se ignoran sin lanzar; si no queda ninguna, 'estado ilegible'.
//   (Ronda de G2 de U02: null, no array y «solo mal formadas» cambian por decisión del orquestador.)
const ok = ['vertex', 'gemini-2.5-flash', 'ok'];
const cool = ['nvidia', 'minimax', 'enfriando (5 min)'];
for (const [name, rows, exp] of [
    ['primero ok', [ok, ['aistudio', 'g', 'ok']], 'Usando Vertex AI'],
    ['salta el que enfría', [cool, ok], 'Usando Vertex AI'],
    ['ninguno ok', [cool, ['vertex', 'm', 'sin clave']], 'NVIDIA: enfriando (5 min)'],
    ['vacío', [], 'Sin proveedores'],
    ['no array', undefined, 'Proveedores: estado ilegible'],
    ['null', null, ''],
    ['texto', '<s>', 'Proveedores: estado ilegible'],
    ['objeto', {}, 'Proveedores: estado ilegible'],
    ['ok (lento) no es activo', [['nvidia', 'm', 'ok (lento)'], ok], 'Usando Vertex AI'],
    ['solo ok (lento)', [['nvidia', 'm', 'ok (lento)']], 'NVIDIA: ok (lento)'],
    ['salto de línea saneado', [['nv\nidia', 'm', 'enfriando\n(5 min)']], 'nv idia: enfriando (5 min)'],
    ['campo largo recortado', [['p'.repeat(100), 'm', 'ok']], `Usando ${'p'.repeat(39)}…`],
    ['bidi saneado', [['a\u202Eb', 'm', 'ok']], 'Usando a b'],
    ['mal formadas ignoradas', [null, 'x', ['a', 'b'], ['a', 'b', 3], ['a', 'b', 'c', 'd'], {}, ok], 'Usando Vertex AI'],
    ['solo mal formadas', [null, ['a'], [1, 2, 3]], 'Proveedores: estado ilegible'],
    ['ai_studio con nombre', [['ai_studio', 'g', 'ok']], 'Usando Google AI Studio'],
    ['desconocido tal cual', [['raro', 'g', 'ok']], 'Usando raro'],
    ['mal formada antes de no-ok', [['x'], cool], 'NVIDIA: enfriando (5 min)'],
]) {
    try {
        assertEq(providerText(rows), exp, `providerText: ${name}`);
    } catch (e) {
        assert(false, `providerText lanzó en ${name}: ${e.message}`);
    }
}

// 13. errorText.
// Contrato (M4 de la G2 de cierre): errorText(nombreDBus, mensaje) ->
//   AccessDenied -> 'No autorizado'; LimitsExceeded -> 'Dayana está ocupada';
//   Failed con el texto UNVERIFIED_CALLER del demonio -> 'No pude comprobar quién eres; inténtalo de nuevo';
//   sin nombre (plazo, error local), NoReply, ServiceUnknown, NameHasNoOwner, Timeout, TimedOut -> 'Dayana no respondió';
//   cualquier otro error remoto -> 'Dayana devolvió un error'.
const E = n => `org.freedesktop.DBus.Error.${n}`;
const UNVERIFIED = 'Dayana no pudo comprobar quién llama; inténtalo de nuevo';
{
    const rust = readText(GLib.build_filenamev([GLib.path_get_dirname(extDir), '..', 'crates', 'dayana-common', 'src', 'dbus_api.rs']));
    assert(rust.includes(`pub const UNVERIFIED_CALLER: &str = "${UNVERIFIED}";`), 'errorText: UNVERIFIED_CALLER es el de dbus_api.rs');
}
assertEq(errorText(E('AccessDenied')), 'No autorizado', 'errorText AccessDenied');
assertEq(errorText(E('AccessDenied'), `GDBus.Error:${E('AccessDenied')}: x`), 'No autorizado', 'errorText AccessDenied con mensaje');
assertEq(errorText(E('LimitsExceeded'), `GDBus.Error:${E('LimitsExceeded')}: Dayana está ocupada`), 'Dayana está ocupada',
    'errorText LimitsExceeded');
assertEq(errorText(E('Failed'), `GDBus.Error:${E('Failed')}: ${UNVERIFIED}`), 'No pude comprobar quién eres; inténtalo de nuevo',
    'errorText Failed UNVERIFIED_CALLER');
assertEq(errorText(E('Failed'), UNVERIFIED), 'No pude comprobar quién eres; inténtalo de nuevo', 'errorText Failed UNVERIFIED_CALLER sin prefijo');
for (const [name, msg] of [[E('Failed'), 'GDBus.Error:x: otro fallo'], [E('Failed'), null], [E('Failed'), undefined],
    [E('AccessDenied').replace('AccessDenied', 'InvalidArgs'), UNVERIFIED], [E('UnknownMethod'), null], ['com.otro.Error', UNVERIFIED]])
    assertEq(errorText(name, msg), 'Dayana devolvió un error', `errorText de ${name} con ${String(msg)}`);
for (const n of [E('NoReply'), E('ServiceUnknown'), E('NameHasNoOwner'), E('Timeout'), E('TimedOut'), '', undefined, null, 42])
    assertEq(errorText(n, UNVERIFIED), 'Dayana no respondió', `errorText de ${String(n)}`);

// 14. animates.
// Contrato: animates(state) recibe el ESTADO (string del bus), no la vista.
//   true solo con listening, thinking y speaking; false con todo lo demás.
for (const [s, exp] of [
    ['listening', true], ['thinking', true], ['speaking', true],
    ['idle', false], ['muted', false], ['deaf', false], ['voice_off', false], ['paused_locked', false], ['approval', false],
    ['algo-nuevo', false], ['toString', false], [null, false], [undefined, false], ['Desconectada', false],
])
    assertEq(animates(s), exp, `animates(${String(s)})`);

// 15. transcriptText.
// Contrato: transcriptText(t) -> string saneado para la etiqueta.
//   No string -> ''. Los saltos y espacios raros pasan a un espacio, para no pegar palabras; el resto de lo inseguro
//   (control, formato, rellenos invisibles) se quita, como strip_unsafe de Rust.
//   Longitud <= 500 se deja igual; si no, los primeros 499 caracteres + '…' (total 500).
assertEq(transcriptText('hola mundo'), 'hola mundo', 'transcriptText normal');
assertEq(transcriptText('a\nb\u0007c\td'), 'a bc d', 'transcriptText: el salto y el tab a espacio, U+0007 se quita');
assertEq(transcriptText('hola\nmundo'), 'hola mundo', 'transcriptText no pega palabras');
assertEq(transcriptText('con espacio y ñ 😀'), 'con espacio y ñ 😀', 'transcriptText conserva espacios y Unicode');
for (const t of [undefined, null, 42, {}, ['a']])
    assertEq(transcriptText(t), '', `transcriptText de ${JSON.stringify(t)}`);
assertEq(transcriptText('x'.repeat(500)), 'x'.repeat(500), 'transcriptText de 500 intacto');
const long = transcriptText('y'.repeat(600));
assertEq(long.length, 500, 'transcriptText de 600: longitud 500');
assertEq(long, 'y'.repeat(499) + '…', 'transcriptText de 600: termina en …');

// 16. transcriptText: el formato invisible se quita, los separadores van a espacio; el corte no parte un emoji.
assertEq(transcriptText('a\u202Eb'), 'ab', 'transcriptText sin U+202E');
assertEq(transcriptText('a\u200Bb'), 'ab', 'transcriptText sin U+200B');
assertEq(transcriptText('a\u2028b\u2029c'), 'a b c', 'transcriptText sin U+2028/U+2029');
const emoji = transcriptText('😀'.repeat(600));
assertEq([...emoji].length, 500, 'emoji largo: 500 puntos de código');
assertEq(emoji, '😀'.repeat(499) + '…', 'emoji largo: corta sin partir el par');
assert(!/[\uD800-\uDBFF](?![\uDC00-\uDFFF])/.test(emoji), 'emoji largo: sin sustituto suelto');
// B1 de SEC (#65): lo mismo que `strip_unsafe` de Rust; los espacios raros pasan a espacio normal y los rellenos
// invisibles se quitan.
for (const c of ['\u3164', '\u115F', '\u1160', '\u2800', '\u034F', '\uFE00', '\uFE0F', '\u{E0100}', '\u{E01EF}',
    '\u17B4', '\uFFA0', '\u{E0041}', '\u00AD', '\uFEFF'])
    assertEq(transcriptText(`a${c}b`), 'ab', `transcriptText: U+${c.codePointAt(0).toString(16).toUpperCase()} se quita`);
for (const c of ['\u00A0', '\u202F', '\u2000', '\u2005', '\u200A', '\u205F', '\u3000', '\u1680'])
    assertEq(transcriptText(`a${c}b`), 'a b', `transcriptText: U+${c.codePointAt(0).toString(16).toUpperCase()} a espacio`);
assertEq(transcriptText('a\u{E0100}'.repeat(300)), 'a'.repeat(300), 'transcriptText: un selector astral se quita');
assertEq(transcriptText('niño ñandú ü'), 'niño ñandú ü', 'transcriptText: las letras normales no cambian');
const huge = transcriptText('z'.repeat(5_000_000));
assertEq(huge, 'z'.repeat(499) + '…', 'texto de MB: recortado');
assertEq(transcriptText('😀'.repeat(500)), '😀'.repeat(500), '500 emoji: intacto');
// #65: «quitar» no deja un texto largo sin su elipsis; el tope previo se mira sobre el original, no sobre lo que queda.
assertEq(transcriptText('\u200B'.repeat(1000) + 'texto'), '…', '1000 invisibles y texto detrás: termina en …');
assertEq(transcriptText('a' + '\u200B'.repeat(1000) + 'texto'), 'a…', 'invisibles en medio y texto detrás: con …');
assertEq(transcriptText('\u200B'.repeat(999) + 'a'), 'a', 'justo en el tope previo y cabe entero: sin …');
// #65 G: los bordes del tope previo (2 * 500): 1000 invisibles exactos caben (vacío); con uno más queda texto detrás.
assertEq(transcriptText('\u200B'.repeat(1000)), '', '1000 invisibles exactos: vacío, sin …');
assertEq(transcriptText('\u200B'.repeat(1000) + 'a'), '…', '1000 invisibles y una «a» detrás: …');
// #65 A: el tope previo no deja un sustituto alto suelto antes de la elipsis.
const loneHigh = transcriptText('\u200B'.repeat(995) + 'aaaa' + '😀' + 'b'.repeat(100));
assertEq(loneHigh, 'aaaa…', 'transcriptText: el corte en mitad de un emoji no deja un sustituto suelto');
assert(!/[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/.test(loneHigh), 'sin suelto');

// 17. providersMalformed: aviso de la isla.
for (const [name, rows, exp] of [
    ['null (sin leer)', null, false], ['vacío', [], false], ['bien', [ok, cool], false],
    ['undefined', undefined, true], ['texto', '<s>', true], ['objeto', {}, true],
    ['una mal formada', [ok, ['a']], true],
])
    assertEq(providersMalformed(rows), exp, `providersMalformed: ${name}`);

// 18. viewFor: solo null es «Conectando…»; undefined es desconocido.
const und = viewFor({state: undefined, owner: OWNER});
assertEq(und.label, 'Estado desconocido', 'state undefined: etiqueta');
assertEq(und.unknown, true, 'state undefined: unknown');

// 19. panelFor.
// Contrato: panelFor({state, owner, busError, transcript, providers}) ->
//   {transcript, transcriptVisible, provider, providerVisible, providerWarn, buttons, pulse, statusText}.
const live = panelFor({state: 'thinking', owner: OWNER, transcript: 'hola\nmundo', providers: [ok]});
assertEq(live.transcript, 'hola mundo', 'panelFor: transcript saneado');
assertEq(live.transcriptVisible, true, 'panelFor: transcript visible');
assertEq(live.provider, 'Usando Vertex AI', 'panelFor: proveedor');
assertEq(live.providerVisible, true, 'panelFor: proveedor visible');
assertEq(live.providerWarn, false, 'panelFor: sin aviso de proveedores');
assertEq(live.buttons.map(b => b.id).join(','), 'stop,mute', 'panelFor: botones');
assertEq(live.pulse, 'thinking', 'panelFor: pulso en thinking');
assertEq(live.statusText, '', 'panelFor: sin statusText conectada');
for (const [name, props, status] of [
    ['caído', {state: 'thinking', owner: null, transcript: 'hola', providers: [ok]}, 'Dayana no está en marcha'],
    ['owner undefined', {state: 'speaking', owner: undefined, transcript: 'hola', providers: [ok]}, 'Dayana no está en marcha'],
    ['bus', {state: 'thinking', owner: OWNER, busError: true, transcript: 'hola', providers: [ok]},
        'La isla no puede hablar con el bus de sesión'],
]) {
    const p = panelFor(props);
    assertEq(p.transcriptVisible, false, `panelFor ${name}: sin transcript`);
    assertEq(p.transcript, '', `panelFor ${name}: transcript vacío`);
    assertEq(p.providerVisible, false, `panelFor ${name}: sin proveedor`);
    assertEq(p.pulse, null, `panelFor ${name}: sin pulso`);
    assertEq(p.buttons.length, 0, `panelFor ${name}: sin botones`);
    assertEq(p.statusText, status, `panelFor ${name}: statusText`);
    assertEq(p.providerWarn, false, `panelFor ${name}: sin aviso`);
}
const quiet = panelFor({state: 'idle', owner: OWNER, transcript: '', providers: null});
assertEq(quiet.transcriptVisible, false, 'panelFor: transcript vacío oculto');
assertEq(quiet.providerVisible, false, 'panelFor: providers sin leer oculto');
assertEq(quiet.pulse, null, 'panelFor: idle sin pulso');
assertEq(panelFor({state: 'idle', owner: OWNER, providers: '<s>'}).providerWarn, true, 'panelFor: aviso con tipo raro');
assertEq(panelFor({state: 'algo-nuevo', owner: OWNER}).pulse, null, 'panelFor: desconocido sin pulso');

// ---- F4-U03 (fase RED): tarjeta de aprobación (RF-05.4, RF-05.5, R-33, R-38) ----
// Pruebas de seguridad obligatorias (CC-03.3): un `sudo` nunca tiene botones en la isla.
//
// Contrato fijado:
//   approvalView(approval, now, seenAt, barFrom = seenAt) -> vista | null
//     (M2 de la G2 de cierre: la barra cuenta desde barFrom y el segundo de espera desde seenAt.)
//     approval = array (tsssxb): [id, kind, title, detail, expires_at, voice_ok]; expires_at en SEGUNDOS Unix.
//     MB-15v: voice_ok (boolean) = si la voz puede contestarla; la vista lo lleva como `voiceOk`. Un demonio
//     viejo (5 campos) o un 6.º campo que no sea boolean -> null / mal formada (falla cerrado: sin pista).
//     now y seenAt en ms (seenAt = ms en que la isla vio ese id por primera vez).
//     null (sin tarjeta, sin lanzar) si: no es array, longitud != 6, tipos que no sean
//     [number, string, string, string, number, boolean], expires_at no finito, o id que no sea entero seguro > 0
//     (id 0 = ninguna aprobación).
//     kind === 'normal' -> {id, kind:'normal', title, lines, fraction, buttons:true, seenAt, expiresAt}
//       (MB-15: sin `hint`; la pista honesta la decide voiceHint con State y Meet, tests/a11y.test.js)
//       title <= 80 caracteres; lines = detail partido por saltos de línea y saneado por línea
//       (control/Cf -> espacio, <= 120 caracteres c/u); hasta 6 líneas, y si hay más la 6.ª acaba en '…';
//       fraction = (expiresAt*1000 - now) / (expiresAt*1000 - barFrom), recortada a [0, 1]
//       (0 si el denominador no es positivo o algo no es finito).
//     kind === 'sudo' -> {id, kind:'sudo', title, command, buttons:false, text:'Te abrí una ventana para que lo revises', ...}
//       command = detail en UNA línea (sin saltos ni control), <= 200 caracteres.
//     cualquier otro kind (incluidos '', 'Normal', 'SUDO') se trata como sudo: buttons:false y
//       kind:'unknown' (nunca 'normal'). Falla cerrado.
//   canAnswer(view, now) -> boolean (capa 2 de F4.7). true SOLO si a la vez:
//     view.kind === 'normal', Number.isSafeInteger(view.id) && view.id > 0,
//     now - view.seenAt >= 1000 y now < view.expiresAt * 1000. Cualquier otra cosa (view null, campos
//     que faltan o no son números) -> false. No confía en view.buttons.
//   (nextSeenAt se borró en la ronda corta de U03: seenAt lo fija solo island.js _armYes, que cubre
//    la regla del apartado 29; R-38 lo prueban los casos de seenAt de answerFor, apartado 30.)
const T0 = 1_700_000_000_000; // ms
const ap = (over = {}) => {
    const a = [7, 'normal', 'Escribir archivo', 'linea 1\nlinea 2', T0 / 1000 + 60, true];
    for (const [i, v] of Object.entries(over))
        a[Number(i)] = v;
    return a;
};
const tryView = (a, now, seen, name) => {
    try {
        return approvalView(a, now, seen);
    } catch (e) {
        assert(false, `approvalView lanzó en ${name}: ${e.message}`);
        return undefined;
    }
};

// 20. approvalView: id 0 y entradas mal formadas -> null, sin lanzar.
assertEq(tryView(ap({0: 0}), T0, T0, 'id 0'), null, 'approvalView: id 0 = ninguna');
for (const [name, a] of [
    ['undefined', undefined], ['null', null], ['texto', 'x'], ['objeto', {}], ['vacío', []],
    ['4 campos', [7, 'normal', 't', 'd']], ['5 campos (demonio viejo)', [7, 'normal', 't', 'd', T0 / 1000]], ['7 campos', [7, 'normal', 't', 'd', T0 / 1000, true, 1]],
    ['voice_ok número', ap({5: 1})], ['voice_ok texto', ap({5: 'true'})], ['voice_ok null', ap({5: null})],
    ['kind no string', ap({1: 2})], ['title null', ap({2: null})], ['detail objeto', ap({3: {}})],
    ['expires string', ap({4: '1700000060'})], ['id string', ap({0: '7'})],
    ['expires NaN', ap({4: NaN})], ['expires Infinity', ap({4: Infinity})],
    ['id negativo', ap({0: -1})], ['id NaN', ap({0: NaN})], ['id 2**53', ap({0: 2 ** 53})], ['id 1.5', ap({0: 1.5})],
])
    assertEq(tryView(a, T0, T0, name), null, `approvalView: ${name} -> null`);

// MB-15v: voiceOk viaja en la vista (normal y no normal).
assertEq(approvalView(ap({5: true}), T0, T0)?.voiceOk, true, 'approvalView: voiceOk true');
assertEq(approvalView(ap({5: false}), T0, T0)?.voiceOk, false, 'approvalView: voiceOk false');
assertEq(approvalView(ap({1: 'sudo', 5: true}), T0, T0)?.voiceOk, true, 'approvalView: voiceOk en sudo');

// 21. approvalView normal.
const nv = tryView(ap(), T0, T0, 'normal');
assertEq(nv?.id, 7, 'normal: id');
assertEq(nv?.kind, 'normal', 'normal: kind');
assertEq(nv?.title, 'Escribir archivo', 'normal: title');
assertEq(JSON.stringify(nv?.detailText), '"linea 1\\nlinea 2"', 'normal: detailText');
// MB-15 (ADR-47 §6): la vista no trae pista fija; la honesta sale de voiceHint (tests/a11y.test.js).
assertEq(nv?.hint, undefined, 'normal: sin pista fija');
assertEq(nv?.buttons, true, 'normal: buttons');
assertEq(nv?.fraction, 1, 'normal: fracción 1 al verla');
assertEq(nv?.seenAt, T0, 'normal: seenAt');
assertEq(nv?.expiresAt, T0 / 1000 + 60, 'normal: expiresAt (s)');

// 22. Detalle (PN3, ADR-60): detailText es el detalle entero saneado, sin tope por línea; el total
//     se recorta a DETAIL_MAX (16 KiB) con elipsis. Ya no hay `lines` ni elipsis por línea.
const DETAIL_MAX = 16 * 1024;
const nLines = n => Array.from({length: n}, (_, i) => `l${i + 1}`).join('\n');
const l6 = tryView(ap({3: nLines(6)}), T0, T0, '6 líneas');
assertEq(l6?.detailText, nLines(6), '6 líneas: detailText entero');
const l10 = tryView(ap({3: nLines(10)}), T0, T0, '10 líneas');
assertEq(l10?.detailText, nLines(10), '10 líneas: detailText entero (cabe en 16 KiB, sin elipsis)');
assertEq(tryView(ap({3: ''}), T0, T0, 'detail vacío')?.detailText, '', 'detalle vacío: detailText ""');
assertEq(tryView(ap({3: 'a\r\nb'}), T0, T0, 'CRLF')?.detailText, 'a\nb', 'CRLF parte líneas');
// Manda `strip_unsafe` de Rust (approval_card, diff_lines): control y formato invisibles se quitan.
assertEq(tryView(ap({3: 'a‮b\u0007c'}), T0, T0, 'bidi')?.detailText, 'abc', 'detalle: control/Cf se quitan');
assertEq(tryView(ap({3: 'a\u00A0b\u2000c\u3000d'}), T0, T0, 'espacios')?.detailText, 'a b c d',
    'detalle: un espacio raro pasa a espacio, no pega palabras');
// Manda `one_line(strip_unsafe(..))` de Rust: lo invisible se quita y el salto pasa a espacio.
assertEq(tryView(ap({2: 't‮x\ny'}), T0, T0, 'título')?.title, 'tx y', 'título: Cf se quita, el salto va a espacio');
const longT = tryView(ap({2: 'T'.repeat(200)}), T0, T0, 'título largo');
assertEq([...longT.title].length, 80, 'título largo: 80 caracteres');
assert(longT.title.endsWith('…'), 'título largo: termina en «…»');
const longL = tryView(ap({3: 'L'.repeat(500)}), T0, T0, 'línea larga');
assertEq(longL?.detailText, 'L'.repeat(500), 'línea larga: 500 caracteres sin elipsis (cabe en 16 KiB)');
const hugeD = tryView(ap({3: 'z'.repeat(5_000_000)}), T0, T0, 'detalle de MB');
assertEq([...hugeD?.detailText].length, DETAIL_MAX, 'detalle de MB: recortado a DETAIL_MAX con elipsis');
// #65 F: la elipsis sale siempre que el original no cabe entero, aunque lo que queda sin invisibles sí quepa.
const invTooLong = tryView(ap({3: 'a' + '\u200B'.repeat(DETAIL_MAX)}), T0, T0, 'invisibles largos');
assertEq(invTooLong?.detailText, 'a…', 'detalle de más de 16 KiB que sin invisibles cabe: con …');
assertEq(invTooLong?.tooLong, true, 'detalle de más de 16 KiB que sin invisibles cabe: tooLong');
// #65 G: solo invisibles no es nada que revisar, ni en el detalle ni en el título.
const onlyInv = tryView(ap({2: '\u200B\u2060', 3: '\u200B\u202E\u2060'}), T0, T0, 'solo invisibles');
assertEq(onlyInv?.detailText, '', 'detalle de solo invisibles: vacío');
assertEq(onlyInv?.approvable, false, 'detalle de solo invisibles: no se aprueba');
assertEq(onlyInv?.notice, 'Sin detalle que revisar: ábrela en la ventana', 'detalle de solo invisibles: aviso fijo');
assertEq(onlyInv?.title, '', 'título de solo invisibles: vacío');
// #65 G: un aviso del demonio con un invisible dentro del prefijo se sigue reconociendo (Rust: strip_unsafe antes).
const N10 = UNTYPED_RECIPIENT_NOTICE;
const noticeInv = `${N10.slice(0, 10)}\u200B${N10.slice(10)} x@y.z\nresto`;
assertEq(tryView(ap({3: noticeInv}), T0, T0, 'aviso')?.notices.length, 1, 'aviso con invisible: se reconoce');
// #65 E: diferencias conocidas con Rust, anteriores a #65 y que no se cambian. Rust (`diff_lines`, `.lines()`) conserva
// `\t` y no parte por U+2028; la isla pasa `\t` a espacio y parte por U+2028.
assertEq(tryView(ap({3: 'a\tb'}), T0, T0, 'tab')?.detailText, 'a b',
    'detalle: \t a espacio (difiere de Rust, conocido)');
assertEq(tryView(ap({3: 'a\u2028b'}), T0, T0, 'U+2028')?.detailText, 'a\nb',
    'detalle: U+2028 es línea nueva (difiere de Rust, conocido)');

// 23. Fracción: [0,1], recortada.
const SEC = T0 / 1000 + 60;
for (const [name, now, seen, exp] of [
    ['al inicio', T0, T0, 1], ['a la mitad', T0 + 30_000, T0, 0.5],
    ['justo al caducar', SEC * 1000, T0, 0], ['ya caducada', SEC * 1000 + 30_000, T0, 0],
    ['reloj atrasado (>1)', T0 - 5000, T0, 1], ['expires <= seenAt', T0, SEC * 1000 + 1, 0],
])
    assertEq(tryView(ap(), now, seen, name)?.fraction, exp, `fracción ${name}`);

// 24. sudo y kinds desconocidos: sin botones, comando en una línea.
for (const kind of ['sudo', '', 'Normal', 'SUDO', ' normal', 'normal\n', 'x']) {
    const v = tryView(ap({1: kind, 2: 'Ejecutar con sudo', 3: 'sudo apt\ninstall x\r\n--yes'}), T0, T0, `kind ${JSON.stringify(kind)}`);
    assertEq(v?.buttons, false, `kind ${JSON.stringify(kind)}: sin botones`);
    assert(v?.kind !== 'normal', `kind ${JSON.stringify(kind)}: la vista no es normal`);
    assertEq(v?.text, 'Te abrí una ventana para que lo revises', `kind ${JSON.stringify(kind)}: texto`);
    assert(typeof v?.command === 'string' && !/[\p{Cc}\p{Cf}\u2028\u2029]/u.test(v.command),
        `kind ${JSON.stringify(kind)}: comando sin saltos ni control`);
    assertEq(v?.command, 'sudo apt install x  --yes', `kind ${JSON.stringify(kind)}: comando en una línea`);
    assertEq(v?.hint, undefined, `kind ${JSON.stringify(kind)}: sin pista de voz`);
}
assertEq(tryView(ap({1: 'sudo'}), T0, T0, 'sudo')?.kind, 'sudo', 'sudo conserva kind sudo');
assertEq(tryView(ap({1: 'Normal'}), T0, T0, 'Normal')?.kind, 'unknown', 'kind desconocido -> unknown');
assertEq([...tryView(ap({1: 'sudo', 3: 'c'.repeat(1000)}), T0, T0, 'comando largo').command].length, 200,
    'comando largo: 200 caracteres');

// 25. canAnswer: sudo y desconocidos, siempre false (capa 2 de F4.7).
const EXP = T0 / 1000 + 120;
for (const secs of [0, 1, 10, 119]) {
    const now = T0 + secs * 1000;
    for (const kind of ['sudo', '', 'Normal', 'SUDO', undefined]) {
        const v = tryView(ap({1: kind, 4: EXP}), now, T0, `sudo ${secs}s`);
        assertEq(canAnswer(v, now), false, `canAnswer ${JSON.stringify(kind)} a ${secs} s`);
        // Vista fabricada a mano: aunque diga buttons:true, el kind manda.
        assertEq(canAnswer({id: 7, kind, buttons: true, seenAt: T0, expiresAt: EXP}, now), false,
            `canAnswer fabricada ${String(kind)} a ${secs} s`);
    }
}

// 26. canAnswer: ids no válidos (vistas fabricadas).
for (const id of [0, -1, NaN, 2 ** 53, 1.5, '7', null, undefined, Infinity, 7n])
    assertEq(canAnswer({id, kind: 'normal', seenAt: T0, expiresAt: EXP}, T0 + 5000), false, `canAnswer id ${String(id)}`);

// 27. canAnswer: normal, 999/1000 ms y caducidad.
const nvw = (seen = T0) => approvalView(ap({4: EXP}), seen, seen);
const nrm = nvw();
assertEq(canAnswer(nrm, T0 + 999), false, 'canAnswer normal a 999 ms');
assertEq(canAnswer(nrm, T0 + 1000), true, 'canAnswer normal a 1000 ms');
assertEq(canAnswer(nrm, T0 + 1001), true, 'canAnswer normal a 1001 ms');
assertEq(canAnswer(nrm, T0), false, 'canAnswer normal a 0 ms');
assertEq(canAnswer(nrm, EXP * 1000 - 1), true, 'canAnswer normal 1 ms antes de caducar');
assertEq(canAnswer(nrm, EXP * 1000), false, 'canAnswer normal al caducar');
assertEq(canAnswer(nrm, EXP * 1000 + 1), false, 'canAnswer normal caducada');
assertEq(canAnswer(nrm, T0 - 5000), false, 'canAnswer con reloj anterior a seenAt');
assertEq(canAnswer(null, T0 + 5000), false, 'canAnswer null');
assertEq(canAnswer(undefined, T0 + 5000), false, 'canAnswer undefined');
assertEq(canAnswer({}, T0 + 5000), false, 'canAnswer {}');
for (const [name, v] of [
    ['sin seenAt', {id: 7, kind: 'normal', expiresAt: EXP}],
    ['seenAt NaN', {id: 7, kind: 'normal', seenAt: NaN, expiresAt: EXP}],
    ['sin expiresAt', {id: 7, kind: 'normal', seenAt: T0}],
    ['expiresAt string', {id: 7, kind: 'normal', seenAt: T0, expiresAt: String(EXP)}],
    ['expiresAt NaN', {id: 7, kind: 'normal', seenAt: T0, expiresAt: NaN}],
])
    assertEq(canAnswer(v, T0 + 5000), false, `canAnswer ${name}`);
for (const now of [NaN, undefined, null, '1700000005000'])
    assertEq(canAnswer(nrm, now), false, `canAnswer con now ${String(now)}`);
assertEq(approvalView(ap(), T0 + 5000, undefined) !== null && canAnswer(approvalView(ap(), T0 + 5000, undefined), T0 + 5000),
    false, 'normal sin seenAt: no se puede responder');

// 29. Regla estática (capas 1 y 2 de F4.7): no hay camino que apruebe sin answerFor (que usa canAnswer).
//   daemon.js: solo expone approve(id) y reject(id); nada con «sudo» en un método; los textos
//     'Approve'/'Reject' solo en el XML (uno cada uno) y dentro de esos dos métodos.
//   island.js (ronda 1 de G2 de U03): SOLO _answer contiene this._daemon[ o .approve(/.reject(, y la
//     llamada es this._daemon?.[a.method](a.id, …) con el `a` que devolvió answerFor con los campos
//     de la isla. La decisión se prueba en answerFor (apartado 30), no por texto.
//     Se trocea por cabeceras de método (4 espacios + nombre + paréntesis + «{»); es una heurística:
//     si island.js cambia de estilo, ajustar la regex, no la regla.
//   card.js: _makeAnswers solo se llama bajo `view.buttons === true`.
//   Fuera de daemon.js e island.js no puede haber llamadas approve/reject ni «Approve»/«Reject» de D-Bus.
//   Además debe existir al menos una llamada en island.js (la prueba no puede pasar en vacío).
const jsFiles = [];
{
    const d = GLib.Dir.open(extDir, 0);
    let n;
    while ((n = d.read_name()) !== null) {
        if (n.endsWith('.js'))
            jsFiles.push(n);
    }
    d.close();
}
const srcOf = Object.fromEntries(jsFiles.map(n => [n, readText(GLib.build_filenamev([extDir, n]))]));
const stripComments = t => t.replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '').replace(/\s\/\/ .*$/gm, '');
for (const n of jsFiles) {
    if (n === 'daemon.js' || n === 'island.js')
        continue;
    const code = stripComments(srcOf[n]);
    assert(!/\b(approve|reject)\s*\(/i.test(code), `${n}: sin llamadas approve/reject`);
    assert(!/Approve|Reject/.test(code), `${n}: sin nombres D-Bus Approve/Reject`);
}
const methodChunks = code => {
    const heads = [...code.matchAll(/^ {4}(?:async |static |get )?([_A-Za-z]\w*)\s*\([^)]*\)\s*\{$/gm)]
        .map(m => ({name: m[1], index: m.index}));
    return pos => {
        const before = heads.filter(h => h.index <= pos);
        const head = before[before.length - 1];
        const next = heads.find(h => h.index > pos);
        return {name: head?.name ?? null, start: head?.index ?? 0, end: next?.index ?? code.length};
    };
};
{
    const d = stripComments(srcOf['daemon.js']);
    const defs = [...d.matchAll(/^ {4}(\w*(?:approve|reject|sudo)\w*)\s*\(([^)]*)\)\s*\{/gim)].map(m => [m[1], m[2].trim()]);
    assertEq(JSON.stringify(defs.map(x => x[0]).sort()), '["approve","reject"]', 'daemon.js: solo approve y reject');
    for (const [name, params] of defs)
        assert(/^id\b/.test(params), `daemon.js: ${name} recibe el id`);
    assertEq((d.match(/<method name="Approve"/g) ?? []).length, 1, 'daemon.js: un solo método Approve en el XML');
    assertEq((d.match(/<method name="Reject"/g) ?? []).length, 1, 'daemon.js: un solo método Reject en el XML');
    assert(!/<method name="\w*Sudo\w*"/i.test(d), 'daemon.js: sin métodos de sudo en el XML');
    // PT D1: fuera del XML, los nombres D-Bus solo aparecen en approve() y reject().
    const chunkOf = methodChunks(d);
    const xmlEnd = d.indexOf('</node>');
    assert(xmlEnd > 0, 'daemon.js: XML encontrado');
    const names = [...d.matchAll(/Approve|Reject/g)].filter(m => m.index > xmlEnd);
    assertEq(names.length, 2, 'daemon.js: Approve y Reject una vez cada uno fuera del XML');
    for (const m of names) {
        const where = chunkOf(m.index).name;
        assertEq(where, m[0].toLowerCase(), `daemon.js: '${m[0]}' solo dentro de ${m[0].toLowerCase()}()`);
    }
}
{
    const isl = stripComments(srcOf['island.js']);
    const chunkOf = methodChunks(isl);
    const sinks = [...isl.matchAll(/this\._daemon\s*(?:\?\.)?\s*\[|\.(?:approve|reject)\b|\[\s*['"`](?:approve|reject)['"`]\s*\]/g)];
    assert(sinks.length > 0, 'island.js: hay una llamada de respuesta (la regla no pasa en vacío)');
    for (const m of sinks)
        assertEq(chunkOf(m.index).name, '_answer', `island.js: «${m[0]}» solo dentro de _answer`);
    const ans = (() => {
        const head = isl.search(/^ {4}_answer\(yes\) \{$/m);
        assert(head >= 0, 'island.js: existe _answer(yes)');
        const c = chunkOf(head + 1);
        return isl.slice(c.start, c.end);
    })();
    const decide = ans.search(/const a = answerFor\(this\._approvalRaw, yes, Date\.now\(\), this\._seenAt, this\._shownKey, this\._owner, this\._card\?\.seenEnd === true\);/);
    const guard = ans.search(/if \(!a\) \{[^}]*return;/);
    const call = ans.search(/this\._daemon\?\.\[a\.method\]\(a\.id,/);
    assert(decide >= 0, 'island.js: _answer decide con answerFor y los campos de la isla');
    assert(guard > decide, 'island.js: _answer sale si answerFor da null');
    assert(call > guard, 'island.js: la llamada usa a.method y a.id, después de la guarda');
    assertEq((ans.match(/this\._daemon/g) ?? []).length, 1, 'island.js: una sola llamada al demonio en _answer');
    assert(!/\ba\s*=[^=]/.test(ans.slice(decide + 10)), 'island.js: `a` no se reasigna');
    assert(/\banswerFor\b/.test(isl) && /from '\.\/model\.js'/.test(isl), 'island.js importa answerFor de model.js');

    // R-38 en la isla (ronda corta de U03): un solo sitio fija seenAt, con la hora de ahora, y se
    // llama con cada clave nueva y cada vez que la tarjeta vuelve a verse.
    const bodyOf = name => {
        const head = isl.search(new RegExp(`^ {4}${name}\\([^)]*\\) \\{$`, 'm'));
        assert(head >= 0, `island.js: existe ${name}`);
        const c = chunkOf(head + 1);
        return isl.slice(c.start, c.end);
    };
    const seenSets = [...isl.matchAll(/this\._seenAt\s*=[^=]/g)];
    assertEq(seenSets.length, 1, 'island.js: this._seenAt se asigna en un solo sitio');
    for (const m of seenSets)
        assertEq(chunkOf(m.index).name, '_armYes', 'island.js: this._seenAt solo se asigna en _armYes');
    assert(/this\._seenAt = Date\.now\(\);/.test(bodyOf('_armYes')), 'island.js: _armYes pone seenAt = Date.now()');
    assert(/this\._armYes\(\)/.test(bodyOf('_updateApproval')), 'island.js: _updateApproval llama a _armYes');
    // ALTO 1 + ALTO 4 (ronda 1 de arreglos): la decisión de ARMAR (no contestar) es _armYes con
    // yesArmed, que pasa seenEnd=true fijo (no el real). Sin esto, un detalle largo deja _yesWanted
    // en false y al llegar al final nadie lo levanta. La decisión de CONTESTAR sigue siendo _answer
    // con answerFor y seenEnd real (última puerta). Cubre las dos: quitar una u otra no sobrevive.
    const arm = bodyOf('_armYes');
    assert(/yesArmed\(this\._approvalRaw, Date\.now\(\), this\._seenAt, this\._shownKey, this\._owner\)/.test(arm),
        'island.js: _armYes decide con yesArmed (sin seenEnd; ALTO 1)');
    assert(!/answerFor\(this\._approvalRaw/.test(arm), 'island.js: _armYes no llama a answerFor (va con yesArmed)');
    assert(/import\s*\{[^}]*\byesArmed\b[^}]*\}\s*from\s*'\.\/model\.js'/.test(isl), 'island.js importa yesArmed de model.js');
    assertEq((isl.match(/answerFor\(this\._approvalRaw/g) ?? []).length, 1, 'island.js: una sola llamada a answerFor (en _answer)');
    assertEq((isl.match(/yesArmed\(this\._approvalRaw/g) ?? []).length, 1, 'island.js: una sola llamada a yesArmed (en _armYes)');
    const mapped = isl.match(/'notify::mapped',[\s\S]*?\n {8}\}\);/);
    assert(mapped && /this\._armYes\(\)/.test(mapped[0]), 'island.js: notify::mapped llama a _armYes');
    assert(/this\._answering = false;/.test(bodyOf('_updateApproval')),
        'island.js: _updateApproval suelta _answering al cambiar de clave');

    // M1 de la G2 de cierre: la clave lleva el dueño; con otro dueño, _answer no contesta y vuelve a mostrar.
    assert(/approvalKey\(raw, this\._owner\)/.test(bodyOf('_updateApproval')), 'island.js: la clave lleva this._owner');
    assert(/this\._owner = props\.owner/.test(bodyOf('_update')), 'island.js: _update guarda el dueño');
    assert(/this\._updateApproval\(this\._approvalRaw\)/.test(ans.slice(guard)), 'island.js: _answer vuelve a mostrar si cambió el dueño');
    // M2 de la G2 de cierre: la barra cuenta desde la primera vez que se vio la clave, no desde _armYes.
    const barSets = [...isl.matchAll(/this\._barFrom\s*=[^=]/g)];
    assertEq(barSets.length, 1, 'island.js: this._barFrom se asigna en un solo sitio');
    for (const m of barSets)
        assertEq(chunkOf(m.index).name, '_updateApproval', 'island.js: this._barFrom solo en _updateApproval');
    assert(/approvalView\(this\._approvalRaw, Date\.now\(\), this\._seenAt, this\._barFrom\)/.test(bodyOf('_tick')),
        'island.js: _tick dibuja la barra desde this._barFrom');
}
{
    const card = stripComments(srcOf['card.js']);
    const calls = [...card.matchAll(/this\._makeAnswers\(/g)];
    assertEq(calls.length, 1, 'card.js: una sola llamada a _makeAnswers');
    for (const m of calls) {
        const line = card.slice(card.lastIndexOf('if (', m.index), m.index);
        assert(/^if \(view\.buttons === true\)\s*$/.test(line), 'card.js: _makeAnswers bajo `if (view.buttons === true)`');
    }
}

// 30. answerFor: la única decisión de responder (PN3: séptimo argumento `seenEnd`).
// Contrato: answerFor(approval, yes, now, seenAt, shownKey, owner, seenEnd) -> {method, id} | null.
//   approvalView + canAnswer, shownKey === approvalKey(approval, owner) (no null) y, si yes,
//   view.approvable && seenEnd === true. El «no» no mira seenEnd. Con PN3, `approvable` ya no
//   viene de `truncated` (que ya no existe): vale si el detalle no es vacío y mide < DETAIL_MAX.
//   Por eso los casos de «10 líneas» y «línea de 121» ahora son aprobables (caben en 16 KiB).
{
    const A = ap({4: EXP});
    const K = approvalKey(A);
    const ok1 = T0 + 1000;
    // 8ª columna: seenEnd. En los «sí» que hoy daban approve va `true`; en los «no», `false`
    // (prueba que el «no» no mira seenEnd). Los «sí» que dan null por otra causa llevan `true`
    // (la causa del null es la original, no el seenEnd).
    for (const [name, raw, yes, now, seen, key, seenEnd, exp] of [
        ['normal sí a 1000 ms', A, true, ok1, T0, K, true, 'approve:7'],
        ['normal no a 1000 ms', A, false, ok1, T0, K, false, 'reject:7'],
        ['normal sí a 999 ms', A, true, T0 + 999, T0, K, true, null],
        ['normal no a 999 ms', A, false, T0 + 999, T0, K, false, null],
        ['caducada sí', A, true, EXP * 1000, T0, K, true, null],
        ['caducada no', A, false, EXP * 1000 + 5, T0, K, false, null],
        ['sudo sí', ap({1: 'sudo', 4: EXP}), true, ok1, T0, approvalKey(ap({1: 'sudo', 4: EXP})), true, null],
        ['sudo no', ap({1: 'sudo', 4: EXP}), false, ok1, T0, approvalKey(ap({1: 'sudo', 4: EXP})), false, null],
        ['kind raro sí', ap({1: 'Normal', 4: EXP}), true, ok1, T0, approvalKey(ap({1: 'Normal', 4: EXP})), true, null],
        ['kind raro no', ap({1: '', 4: EXP}), false, ok1, T0, approvalKey(ap({1: '', 4: EXP})), false, null],
        ['id 0', ap({0: 0, 4: EXP}), false, ok1, T0, K, false, null],
        ['id 2**53', ap({0: 2 ** 53, 4: EXP}), true, ok1, T0, K, true, null],
        ['id 1.5', ap({0: 1.5, 4: EXP}), false, ok1, T0, K, false, null],
        ['shownKey distinto', A, true, ok1, T0, approvalKey(ap({2: 'Otro título', 4: EXP})), true, null],
        ['shownKey distinto (no)', A, false, ok1, T0, approvalKey(ap({3: 'otro detalle', 4: EXP})), false, null],
        ['shownKey null', A, false, ok1, T0, null, false, null],
        ['shownKey undefined', A, true, ok1, T0, undefined, true, null],
        ['seenAt undefined', A, false, ok1, undefined, K, false, null],
        ['seenAt 0 no salta el retardo de un id recién visto', A, true, T0 + 5, T0 + 5, K, true, null],
        ['now NaN', A, true, NaN, T0, K, true, null],
        ['detalle vacío sí', ap({3: '', 4: EXP}), true, ok1, T0, approvalKey(ap({3: '', 4: EXP})), true, null],
        ['detalle vacío no', ap({3: '', 4: EXP}), false, ok1, T0, approvalKey(ap({3: '', 4: EXP})), false, 'reject:7'],
        ['10 líneas sí (cabe en 16 KiB, PN3)', ap({3: nLines(10), 4: EXP}), true, ok1, T0, approvalKey(ap({3: nLines(10), 4: EXP})), true, 'approve:7'],
        ['10 líneas no', ap({3: nLines(10), 4: EXP}), false, ok1, T0, approvalKey(ap({3: nLines(10), 4: EXP})), false, 'reject:7'],
        ['línea larga sí (121 < 16 KiB, PN3)', ap({3: 'L'.repeat(121), 4: EXP}), true, ok1, T0, approvalKey(ap({3: 'L'.repeat(121), 4: EXP})), true, 'approve:7'],
        ['línea de 120 sí', ap({3: 'L'.repeat(120), 4: EXP}), true, ok1, T0, approvalKey(ap({3: 'L'.repeat(120), 4: EXP})), true, 'approve:7'],
        ['6 líneas sí', ap({3: nLines(6), 4: EXP}), true, ok1, T0, approvalKey(ap({3: nLines(6), 4: EXP})), true, 'approve:7'],
        ['yes no booleano', A, 'sí', ok1, T0, K, false, 'reject:7'],
        ['mal formada', undefined, true, ok1, T0, K, true, null],
    ]) {
        let got;
        try {
            const a = answerFor(raw, yes, now, seen, key, undefined, seenEnd);
            got = a === null ? null : `${a.method}:${a.id}`;
            if (a !== null)
                assertEq(JSON.stringify(Object.keys(a).sort()), '["id","method"]', `answerFor ${name}: solo method e id`);
        } catch (e) {
            assert(false, `answerFor lanzó en ${name}: ${e.message}`);
        }
        assertEq(got, exp, `answerFor ${name}`);
    }
    // R-38 por la ruta de la isla: con una clave nueva, _armYes pone seenAt = ahora (apartado 29).
    const B = ap({0: 8, 4: EXP});
    const tNew = T0 + 1000;
    const seen = tNew;
    assertEq(answerFor(B, true, tNew + 300, seen, approvalKey(B), undefined, true), null, 'answerFor: id nuevo a 0,3 s -> null');
    assertEq(answerFor(B, false, tNew + 300, seen, approvalKey(B), undefined, false), null, 'answerFor: id nuevo a 0,3 s (no) -> null');
    // Control: con el seenAt viejo sí dejaría; por eso la isla lo reinicia siempre en _armYes.
    assertEq(JSON.stringify(answerFor(B, true, tNew + 300, T0, approvalKey(B), undefined, true)), '{"method":"approve","id":8}',
        'answerFor: el seenAt viejo dejaría responder (control de la prueba anterior)');
    // Mismo id con otro texto: otra clave, así que _updateApproval vuelve a llamar a _armYes.
    const C = ap({3: 'otro detalle', 4: EXP});
    assert(approvalKey(C) !== K, 'approvalKey: mismo id con otro detalle es otra clave');
    assertEq(answerFor(C, true, tNew + 300, tNew, approvalKey(C), undefined, true), null,
        'answerFor: mismo id con texto nuevo a 0,3 s -> null');

    // M1 de la G2 de cierre: la tarjeta de un dueño no responde a otro (re-exec del demonio, U10).
    const KO = approvalKey(A, OWNER);
    assert(KO !== approvalKey(A, ':1.43'), 'approvalKey: otro dueño es otra clave');
    assert(KO !== K, 'approvalKey: con dueño no es la clave sin dueño');
    assertEq(JSON.stringify(answerFor(A, true, ok1, T0, KO, OWNER, true)), '{"method":"approve","id":7}', 'answerFor: mismo dueño');
    for (const [name, owner] of [['otro dueño', ':1.43'], ['sin dueño', null], ['dueño undefined', undefined]]) {
        assertEq(answerFor(A, true, ok1, T0, KO, owner, true), null, `answerFor sí: ${name}`);
        assertEq(answerFor(A, false, ok1, T0, KO, owner, false), null, `answerFor no: ${name}`);
    }

    // PN3: el «sí» exige seenEnd === true (exacto). false, undefined, 1 y 'true' -> null. El «no»
    // no lo mira: con seenEnd false da reject.
    for (const [name, seenEnd, exp] of [
        ['seenEnd false', false, null],
        ['seenEnd undefined', undefined, null],
        ['seenEnd 1', 1, null],
        ['seenEnd "true"', 'true', null],
        ['seenEnd true', true, 'approve:7'],
    ]) {
        const a = answerFor(A, true, ok1, T0, K, undefined, seenEnd);
        const got = a === null ? null : `${a.method}:${a.id}`;
        assertEq(got, exp, `answerFor sí ${name}`);
    }
    assertEq(answerFor(A, false, ok1, T0, K, undefined, false)?.method, 'reject', 'answerFor no con seenEnd false: reject');

    // M2 de la G2 de cierre: al volver a verse, seenAt se reinicia (1 s) pero la barra sigue desde barFrom.
    const half = T0 + 60_000;
    const again = approvalView(A, half, half, T0);
    assertEq(again?.fraction, 0.5, 'approvalView: la barra sigue desde barFrom al volver a verse');
    assertEq(again?.seenAt, half, 'approvalView: seenAt es el de la vuelta');
    assertEq(canAnswer(again, half + 999), false, 'canAnswer: el segundo de espera cuenta desde la vuelta');
    assertEq(approvalView(A, half, half)?.fraction, 1, 'approvalView: sin barFrom cuenta desde seenAt (control)');
    assertEq(approvalView(A, half, half, undefined)?.fraction, 1, 'approvalView: barFrom undefined -> seenAt');
}

// 30b. yesArmed (PN3, ALTO 1 de la G2 ronda 1): la decisión del temporizador _armYes, SIN seenEnd.
//   yesArmed(approval, now, seenAt, shownKey, owner) -> bool. Al pasar el segundo, ¿puede armarse
//   Aprobar? Solo tiempo (canAnswer), approvable y dueño; seenEnd se comprueba en vivo en card._apply
//   (ALTO 1: sin esto, con un detalle largo _yesWanted se queda en false y al llegar al final nadie lo
//   levanta). Internamente es answerFor(..., true) con seenEnd=true fijo. La última puerta sigue siendo
//   _answer con seenEnd real (apartado 30). La combinación final `yesArmed && seenEnd` (en card._apply)
//   necesita St y queda para la G3 del PC; aquí probamos solo la parte pura de model.js.
{
    const A = ap({4: EXP});
    const K = approvalKey(A);
    const ok1 = T0 + 1000;
    // Detalle que cabe en 16 KiB (approvable): se arma al segundo aunque no se haya visto el final.
    assertEq(yesArmed(A, ok1, T0, K, undefined), true, 'yesArmed: al segundo con detalle aprobable -> true (aunque seenEnd no se haya visto)');
    // Antes del segundo: no se arma.
    assertEq(yesArmed(A, T0 + 999, T0, K, undefined), false, 'yesArmed: antes de 1 s -> false');
    // Caducada: no.
    assertEq(yesArmed(A, EXP * 1000, T0, K, undefined), false, 'yesArmed: caducada -> false');
    // Detalle tooLong (> 16 KiB): no es aprobable, no se arma.
    const tooLong = ap({3: 'y'.repeat(DETAIL_MAX + 1), 4: EXP});
    assertEq(yesArmed(tooLong, ok1, T0, approvalKey(tooLong), undefined), false, 'yesArmed: tooLong -> false');
    // Detalle vacío: no aprobable, no se arma.
    assertEq(yesArmed(ap({3: '', 4: EXP}), ok1, T0, approvalKey(ap({3: '', 4: EXP})), undefined), false, 'yesArmed: vacío -> false');
    // Dueño distinto: no (la clave no casa).
    const KO = approvalKey(A, OWNER);
    assertEq(yesArmed(A, ok1, T0, KO, ':1.43'), false, 'yesArmed: dueño distinto -> false');
    assertEq(yesArmed(A, ok1, T0, KO, OWNER), true, 'yesArmed: mismo dueño -> true');
    // shownKey null/undefined: no.
    assertEq(yesArmed(A, ok1, T0, null, undefined), false, 'yesArmed: shownKey null -> false');
    assertEq(yesArmed(A, ok1, T0, undefined, undefined), false, 'yesArmed: shownKey undefined -> false');
    // sudo: sin botones, no se arma.
    const sudo = ap({1: 'sudo', 4: EXP});
    assertEq(yesArmed(sudo, ok1, T0, approvalKey(sudo), undefined), false, 'yesArmed: sudo -> false');
    // Mal formada: no.
    assertEq(yesArmed(undefined, ok1, T0, K, undefined), false, 'yesArmed: mal formada -> false');
}

// 30c. measured (PN3, ALTO ronda 2): la decisión pura «ya se midió el detalle» = page > 0 Y mapeado.
//   measured(page, mapped) -> bool. Se saca a model.js para probarla sin St y para que card.js no
//   decida solo: si page_size === 0 (layout no listo o ScrollView sin mapear) no se da por medido,
//   y así seenEnd no miente con el ajuste viejo (RF-05.4). mapped false -> false aunque page > 0.
{
    assert(typeof measured === 'function', 'model.js exporta measured');
    assertEq(measured(100, true), true, 'measured: page > 0 y mapeado -> true');
    assertEq(measured(1, true), true, 'measured: page 1 y mapeado -> true');
    assertEq(measured(0, true), false, 'measured: page 0 (sin medir) -> false aunque mapeado');
    assertEq(measured(100, false), false, 'measured: page > 0 pero no mapeado -> false');
    assertEq(measured(0, false), false, 'measured: page 0 y no mapeado -> false');
    //mapped truthy-distinto-de-true (undefined, 1, 'true') -> false (estricto, como seenEnd).
    assertEq(measured(100, undefined), false, 'measured: mapped undefined -> false');
    assertEq(measured(100, 1), false, 'measured: mapped 1 -> false');
    assertEq(measured(100, 'true'), false, 'measured: mapped "true" -> false');
}

// 31. approvalView: detailText entero y approvable (PN3, ADR-60: el detalle se ve entero con
//     desplazamiento; Aprobar exige ver el final, no que quepa. Ya no hay `lines` ni `truncated`).
//     DESVÍO del plan: este decía «200 líneas de 300 caracteres» con `approvable === true`, pero
//     200 × 300 = 60 000 > 16 KiB (DETAIL_MAX), lo que el ADR-60 deja como `approvable === false`.
//     Se usan 200 líneas de 80 caracteres (16 200 < 16 KiB) para el caso `true`.
{
    // 200 líneas de 80 caracteres: cabe en 16 KiB, sale entero en `detailText` y es aprobable.
    const fits = Array.from({length: 200}, () => 'x'.repeat(80)).join('\n');
    assert(fits.length < DETAIL_MAX, 'control: el detalle cabe en 16 KiB');
    const v200 = approvalView(ap({3: fits}), T0, T0);
    assertEq(v200?.detailText, fits, 'detailText: 200 líneas de 80 salen enteras');
    assertEq(v200?.approvable, true, 'approvable: el detalle que cabe es aprobable (se ve con desplazamiento)');
    assertEq(v200?.buttons, true, 'buttons: Rechazar sigue');
    // Borde de DETAIL_MAX (MEDIO, plan: por encima de 16 KiB, es decir `> DETAIL_MAX`, no aprobable).
    // DETAIL_MAX - 1 y DETAIL_MAX son aprobables; DETAIL_MAX + 1, no (con el aviso fijo).
    assertEq(approvalView(ap({3: 'a'.repeat(DETAIL_MAX - 1)}), T0, T0)?.approvable, true, 'approvable: DETAIL_MAX - 1 -> true');
    assertEq(approvalView(ap({3: 'a'.repeat(DETAIL_MAX - 1)}), T0, T0)?.tooLong, false, 'tooLong: DETAIL_MAX - 1 -> false');
    assertEq(approvalView(ap({3: 'a'.repeat(DETAIL_MAX)}), T0, T0)?.approvable, true, 'approvable: DETAIL_MAX (justo el límite) -> true');
    assertEq(approvalView(ap({3: 'a'.repeat(DETAIL_MAX)}), T0, T0)?.tooLong, false, 'tooLong: DETAIL_MAX -> false');
    // 16 KiB + 1: demasiado largo, no aprobable, con el aviso fijo.
    const tooLong = 'y'.repeat(DETAIL_MAX + 1);
    const vToo = approvalView(ap({3: tooLong}), T0, T0);
    assertEq(vToo?.approvable, false, 'approvable: 16 KiB + 1 no es aprobable');
    assertEq(vToo?.tooLong, true, 'tooLong: marca el aviso');
    assertEq(vToo?.notice, 'Detalle demasiado largo: revísalo en la ventana', 'tooLong: aviso fijo');
    assertEq(vToo?.buttons, true, 'buttons: 16 KiB + 1 sigue con Rechazar');
    // Detalle vacío: no aprobable, con el aviso fijo de «sin detalle».
    const vEmpty = approvalView(ap({3: ''}), T0, T0);
    assertEq(vEmpty?.approvable, false, 'approvable: detalle vacío no es aprobable');
    assertEq(vEmpty?.tooLong, false, 'tooLong: vacío no es «demasiado largo»');
    assertEq(vEmpty?.notice, 'Sin detalle que revisar: ábrela en la ventana', 'vacío: aviso fijo de «sin detalle»');
    assertEq(vEmpty?.detailText, '', 'detailText: vacío');
    // Detalle de solo espacios (MEDIO): tampoco aprobable, con el mismo aviso.
    const vSpaces = approvalView(ap({3: '   \n\t  \r\n '}), T0, T0);
    assertEq(vSpaces?.approvable, false, 'approvable: solo espacios no es aprobable');
    assertEq(vSpaces?.tooLong, false, 'tooLong: solo espacios no es «demasiado largo»');
    assertEq(vSpaces?.notice, 'Sin detalle que revisar: ábrela en la ventana', 'solo espacios: aviso de «sin detalle»');
}

// 31c. answerFor con tooLong y seenEnd === true (MEDIO): aunque se haya visto el final, lo que no es
//   aprobable no se aprueba.
{
    const tooLong = ap({3: 'y'.repeat(DETAIL_MAX + 1), 4: EXP});
    const K = approvalKey(tooLong);
    assertEq(answerFor(tooLong, true, T0 + 1000, T0, K, undefined, true), null, 'answerFor: tooLong con seenEnd true -> null (no aprobable)');
    assertEq(answerFor(tooLong, false, T0 + 1000, T0, K, undefined, true)?.method, 'reject', 'answerFor: tooLong «no» -> reject (el «no» no necesita aprobable)');
    assertEq(yesArmed(tooLong, T0 + 1000, T0, K, undefined), false, 'yesArmed: tooLong -> false (no se arma)');
}
// sudo nunca es approvable (se queda como está: sin botones).
assert(approvalView(ap({1: 'sudo'}), T0, T0)?.approvable !== true, 'sudo nunca approvable');

// 31b. seenAll (PN3, ADR-60): el final del detalle se ve si la página es > 0 y value + page >= upper - 1.
//     Sin medir (page 0) no se da por visto; a 1 px del final sí; a 2 px no.
assert(typeof seenAll === 'function', 'model.js exporta seenAll');
assertEq(seenAll(0, 0, 100), false, 'seenAll: page 0 (sin medir) -> false');
assertEq(seenAll(90, 10, 100), true, 'seenAll: justo al final (90 + 10 = 100) -> true');
assertEq(seenAll(89, 10, 100), true, 'seenAll: a 1 px del final (89 + 10 = 99 >= 100 - 1) -> true');
assertEq(seenAll(88, 10, 100), false, 'seenAll: a 2 px del final (88 + 10 = 98 < 99) -> false');
assertEq(seenAll(0, 100, 100), true, 'seenAll: cabe sin desplazarse (0 + 100 = 100) -> true');
assertEq(seenAll(50, 0, 100), false, 'seenAll: page 0 con value > 0 -> false');
// ALTO 4 (pr-test-analyzer): sin medir (page 0) nunca se da por visto, incluso con value alto o upper pequeño.
assertEq(seenAll(0, 0, 0), false, 'seenAll: page 0, upper 0 (nada que medir) -> false');
assertEq(seenAll(100, 0, 100), false, 'seenAll: page 0 con value == upper -> false (antes de medir)');
assertEq(seenAll(0, 0, 1), false, 'seenAll: page 0, upper 1 (una línea sin medir) -> false');

// 32. approvalKey y approvalMalformed.
assertEq(approvalKey([0, '', '', '', 0, false]), null, 'approvalKey id 0 -> null');
assertEq(approvalKey(null), null, 'approvalKey null -> null');
assertEq(approvalKey(ap()), approvalKey(ap({4: T0 / 1000 + 999})), 'approvalKey no depende de expires_at');
assert(approvalKey(ap()) !== approvalKey(ap({1: 'sudo'})), 'approvalKey cambia con el kind');
assert(approvalKey(ap()) !== approvalKey(ap({2: 'x'})), 'approvalKey cambia con el título');
for (const [name, raw, exp] of [
    ['null (sin leer)', null, false], ['id 0 legítimo', [0, '', '', '', 0, false], false], ['válida', ap(), false],
    ['undefined', undefined, true], ['texto', '<(tsssxb)>', true], ['4 campos', [7, 'normal', 't', 'd'], true],
    ['5 campos (demonio viejo)', [7, 'normal', 't', 'd', 1], true], ['voice_ok número', ap({5: 1}), true], ['voice_ok false', ap({5: false}), false],
    ['id NaN', ap({0: NaN}), true], ['id 1.5', ap({0: 1.5}), true], ['id negativo', ap({0: -1}), true],
    ['expires NaN', ap({4: NaN}), true], ['kind número', ap({1: 3}), true], ['id string', ap({0: '7'}), true],
])
    assertEq(approvalMalformed(raw), exp, `approvalMalformed ${name}`);

// 33. F4-U04 (RF-07.9, ADR-14): pickApp(consulta, apps) -> {app, candidates}. Contrato fijado por la prueba:
//   apps: [{name, id}] (las apps en marcha de Shell.AppSystem.get_running()).
//   app: el MISMO objeto de la lista si hay una sola elegida; null con 0 o con N.
//   candidates: los `name` (en el orden de la lista) de lo que coincidió; [] con 0; con N sirve para preguntar.
//   Se compara en minúsculas, sin tildes (NFD) y sin espacios en los extremos de la consulta.
//   Una coincidencia EXACTA con name o id gana a las que solo contienen; si hay dos exactas, son N.
//   Consulta vacía, en blanco o que no es texto -> 0 (nunca cierra todo); lista vacía o con datos rotos -> sin lanzar.
{
    const edit = {name: 'Editor de Texto', id: 'org.gnome.TextEditor'};
    const ff = {name: 'Firefox', id: 'firefox'};
    const cam = {name: 'Cámara', id: 'org.gnome.Snapshot'};
    const apps = [edit, ff, cam];
    const pick = (q, list = apps) => pickApp(q, list);
    const none = (r, msg) => {
        assertEq(r.app, null, `${msg}: app null`);
        assertEq(JSON.stringify(r.candidates), '[]', `${msg}: sin candidatas`);
    };

    none(pick('calculadora'), 'pickApp 0 coincidencias');
    assertEq(pick('firefox').app, ff, 'pickApp 1 coincidencia: el mismo objeto');
    assertEq(JSON.stringify(pick('firefox').candidates), '["Firefox"]', 'pickApp 1: candidates');

    const two = [{name: 'Terminal', id: 'org.gnome.Terminal'}, {name: 'Terminator', id: 'terminator'}];
    const r2 = pick('termin', two);
    assertEq(r2.app, null, 'pickApp N: app null');
    assertEq(JSON.stringify(r2.candidates), '["Terminal","Terminator"]', 'pickApp N: candidates en orden');

    const exact = [{name: 'Texto', id: 'texto-app'}, {name: 'Editor de Texto', id: 'org.gnome.TextEditor'}];
    assertEq(pick('texto', exact).app, exact[0], 'pickApp: la exacta gana a la que contiene');
    assertEq(JSON.stringify(pick('texto', exact).candidates), '["Texto"]', 'pickApp: la exacta es la única candidata');
    assertEq(pick('terminator', two).app, two[1], 'pickApp: exacta por id');
    const dup = [{name: 'Editor', id: 'a.desktop'}, {name: 'Editor', id: 'b.desktop'}];
    assertEq(pick('editor', dup).app, null, 'pickApp: dos exactas -> ninguna elegida');
    assertEq(pick('editor', dup).candidates.length, 2, 'pickApp: dos exactas -> dos candidatas');

    for (const q of ['Editor de Texto', 'editor de texto', 'EDITOR DE TEXTO', 'Edítor dé Téxto', '  editor de texto  '])
        assertEq(pick(q).app, edit, `pickApp «${q}»`);
    assertEq(pick('camara').app, cam, 'pickApp: consulta sin tilde, nombre con tilde');
    assertEq(pick('CÁMARA').app, cam, 'pickApp: consulta con tilde y mayúsculas');
    const noAccent = [{name: 'Camara', id: 'cam'}];
    assertEq(pick('cámara', noAccent).app, noAccent[0], 'pickApp: consulta con tilde, nombre sin tilde');

    assertEq(pick('org.gnome.TextEditor').app, edit, 'pickApp: el id exacto');
    assertEq(pick('org.gnome.texteditor').app, edit, 'pickApp: el id en minúsculas');
    assertEq(pick('texteditor').app, edit, 'pickApp: el id contiene la consulta');

    for (const q of ['', '  ', '\t\n', '\u0301', null, undefined, 42, {}])
        none(pick(q), `pickApp con consulta ${JSON.stringify(q)}`);

    none(pick('firefox', []), 'pickApp lista vacía');
    none(pick('firefox', null), 'pickApp lista null');
    const broken = [{name: null, id: 'x'}, {id: 'firefox'}, {name: 'Firefox'}, null, 7];
    let threw = false;
    try {
        pickApp('firefox', broken);
    } catch (e) {
        threw = true;
    }
    assert(!threw, 'pickApp: datos rotos en la lista no lanzan');
    const frozen = Object.freeze([Object.freeze({name: 'Firefox', id: 'firefox'})]);
    assertEq(pickApp('fire', frozen).app, frozen[0], 'pickApp no modifica la lista');

    // M4 (G2 de U04): la coincidencia parcial pide 3 caracteres; la exacta vale con menos.
    for (const q of ['f', 'fi', 'Fí', ' e '])
        none(pick(q), `pickApp parcial corta «${q}»`);
    assertEq(pick('fir').app, ff, 'pickApp parcial de 3 caracteres');
    const short = [{name: 'Qt', id: 'qt-demo'}, ff];
    assertEq(pick('qt', short).app, short[0], 'pickApp: la exacta de 2 caracteres vale');
    // Las apps de Dayana nunca son candidatas: ni por nombre, ni por id, ni por parte.
    const dayana = {name: 'Dayana', id: 'io.github.andresdvst.Dayana.Window'};
    const withDayana = [dayana, ff];
    for (const q of ['Dayana', 'dayana', 'io.github.andresdvst.Dayana.Window', 'andresdvst', 'daya'])
        none(pick(q, withDayana), `pickApp no elige a Dayana con «${q}»`);
    assertEq(pick('firefox', withDayana).app, ff, 'pickApp: las demás siguen valiendo');
    assertEq(pick('dayana', [{name: 'Dayana', id: 'IO.GITHUB.ANDRESDVST.DAYANA'}]).app, null,
        'pickApp: el id de Dayana en mayúsculas tampoco');

    // M3: closeOutcome decide si se llama a request_quit, con un quitFn falso.
    const quitter = result => {
        const calls = [];
        const fn = app => {
            calls.push(app);
            if (result instanceof Error)
                throw result;
            return result;
        };
        return {fn, calls};
    };
    {
        const q = quitter(true);
        const r = closeOutcome(pick('firefox'), q.fn);
        assertEq(r.outcome, CLOSE_ASKED, 'closeOutcome 1 app -> pedido');
        assertEq(JSON.stringify(r.names), '["Firefox"]', 'closeOutcome 1 app -> su nombre');
        assertEq(q.calls.length, 1, 'closeOutcome: request_quit una vez');
        assertEq(q.calls[0], ff, 'closeOutcome: request_quit con la app elegida');
    }
    {
        const q = quitter(true);
        const r = closeOutcome(pick('calculadora'), q.fn);
        assertEq(r.outcome, CLOSE_NOT_FOUND, 'closeOutcome 0 -> no encontrada');
        assertEq(JSON.stringify(r.names), '[]', 'closeOutcome 0 -> sin nombres');
        assertEq(q.calls.length, 0, 'closeOutcome 0: no llama a request_quit');
    }
    {
        const q = quitter(true);
        const r = closeOutcome(pick('termin', two), q.fn);
        assertEq(r.outcome, CLOSE_AMBIGUOUS, 'closeOutcome N -> ambigua');
        assertEq(JSON.stringify(r.names), '["Terminal","Terminator"]', 'closeOutcome N -> candidatas');
        assertEq(q.calls.length, 0, 'closeOutcome N: no llama a request_quit');
    }
    {
        const q = quitter(false);
        const r = closeOutcome(pick('firefox'), q.fn);
        assertEq(r.outcome, CLOSE_REFUSED, 'closeOutcome quit false -> no aceptó');
        assertEq(JSON.stringify(r.names), '["Firefox"]', 'closeOutcome quit false -> su nombre');
    }
    for (const weird of [undefined, null, 1])
        assertEq(closeOutcome(pick('firefox'), quitter(weird).fn).outcome, CLOSE_REFUSED,
            `closeOutcome quit ${String(weird)} -> no aceptó (solo true es pedido)`);
    {
        const r = closeOutcome(pick('firefox'), quitter(new Error('roto')).fn);
        assertEq(r.outcome, CLOSE_FAILED, 'closeOutcome quit que lanza -> fallo');
        assertEq(JSON.stringify(r.names), '[]', 'closeOutcome fallo -> sin nombres');
    }
    {
        const many = Array.from({length: 25}, (_, i) => ({name: `Editor ${i} ${'x'.repeat(100)}`, id: `ed${i}`}));
        const q = quitter(true);
        const r = closeOutcome(pickApp('editor', many), q.fn);
        assertEq(r.outcome, CLOSE_AMBIGUOUS, 'closeOutcome 25 -> ambigua');
        assertEq(r.names.length, 10, 'closeOutcome: 10 candidatas como mucho');
        assert(r.names.every(n => [...n].length === 60), 'closeOutcome: cada nombre a 60 caracteres');
        assertEq(q.calls.length, 0, 'closeOutcome 25: no llama a request_quit');
    }
    // Datos que no tienen la forma de pickApp: nunca cierran.
    for (const bad of [null, undefined, {}, {app: {}, candidates: []}, {app: {}, candidates: ['a', 'b']}]) {
        const q = quitter(true);
        const r = closeOutcome(bad, q.fn);
        assert(r.outcome !== CLOSE_ASKED, `closeOutcome ${JSON.stringify(bad)} no pide cerrar`);
        assertEq(q.calls.length, 0, `closeOutcome ${JSON.stringify(bad)} no llama a request_quit`);
    }
    // M2: los req que la isla acepta.
    for (const [req, ok] of [[1, true], [2 ** 53 - 1, true], [0, false], [-1, false], [1.5, false], [2 ** 53, false], [NaN, false], ['1', false]])
        assertEq(isId(req), ok, `isId(${String(req)})`);
}

// 34. F4-U04, regla estática (ADR-14, F4.3): la isla solo pide cerrar con pickApp + request_quit, y nada más.
//   daemon.js: XML con <signal name="CloseAppRequested"> (t req, s query) y
//     <method name="CloseAppDone"> (t req, u outcome, as names) -> b.
//   Fuera del XML, el literal 'CloseAppDone' aparece UNA vez, dentro del método _onCloseAppRequested (el manejador
//   de la señal), y ese manejador compara el emisor con g_name_owner, usa get_running() y llama a pickApp(.
//   request_quit( aparece una vez en toda la extensión, en ese manejador y después de pickApp(.
//   Ningún .js lanza procesos ni evalúa texto; la isla no busca fuera de get_running().
{
    const d = stripComments(srcOf['daemon.js']);
    const xmlEnd = d.indexOf('</node>');
    assert(xmlEnd > 0, 'daemon.js (U04): XML encontrado');
    const xml = d.slice(0, xmlEnd);
    assertEq((xml.match(/<signal name="CloseAppRequested">[\s\S]*?<\/signal>/g) ?? []).length, 1,
        'daemon.js: una señal CloseAppRequested en el XML');
    assertEq((xml.match(/<method name="CloseAppDone">[\s\S]*?<\/method>/g) ?? []).length, 1,
        'daemon.js: un método CloseAppDone en el XML');
    const sig = xml.match(/<signal name="CloseAppRequested">([\s\S]*?)<\/signal>/)?.[1] ?? '';
    const met = xml.match(/<method name="CloseAppDone">([\s\S]*?)<\/method>/)?.[1] ?? '';
    const types = x => [...x.matchAll(/<arg [^>]*type="([^"]+)"/g)].map(m => m[1]).join('');
    assertEq(types(sig), 'ts', 'daemon.js: CloseAppRequested lleva (t req, s consulta)');
    // A1 de la G2: (t req, u outcome, as nombres) y el `b` final de salida (`true` si la resolvió).
    assertEq(types(met), 'tuasb', 'daemon.js: CloseAppDone lleva (t req, u outcome, as nombres) -> b');

    const chunkOf = methodChunks(d);
    const lits = [...d.matchAll(/['"`]CloseAppDone['"`]/g)].filter(m => m.index > xmlEnd);
    assertEq(lits.length, 1, "daemon.js: el literal 'CloseAppDone' una sola vez fuera del XML");
    for (const m of lits)
        assertEq(chunkOf(m.index).name, '_onCloseAppRequested', "daemon.js: 'CloseAppDone' solo en el manejador de la señal");
    const head = d.search(/^ {4}_onCloseAppRequested\([^)]*\) \{$/m);
    assert(head >= 0, 'daemon.js: existe _onCloseAppRequested');
    const c = chunkOf(head + 1);
    const handler = d.slice(c.start, c.end);
    assert(/g_name_owner/.test(handler), 'daemon.js: el manejador solo hace caso al dueño del nombre');
    const pick = handler.search(/\bpickApp\(/);
    const quit = handler.search(/\.request_quit\(/);
    assert(pick >= 0, 'daemon.js: el manejador usa pickApp(');
    assert(quit > pick, 'daemon.js: request_quit() va después de pickApp()');
    assert(/get_running\(\)/.test(handler), 'daemon.js: las apps salen de get_running()');
    assert(handler.search(/g_name_owner/) < handler.search(/get_running\(/),
        'daemon.js: se comprueba el dueño antes de mirar las apps');
    assert(/\bisId\(req\)/.test(handler), 'daemon.js: se descarta un req que no es un id');
    assert(/\bcloseOutcome\(/.test(handler), 'daemon.js: la decisión es la de closeOutcome');
    assert(/g-signal/.test(d), 'daemon.js: se suscribe a g-signal');

    let quits = 0;
    for (const n of jsFiles) {
        const code = stripComments(srcOf[n]);
        quits += (code.match(/\.request_quit\(/g) ?? []).length;
        // `sp[a]wn`, `Sub[p]rocess` y `new\s+`: la misma regex, sin que la G1 de `grep` la confunda con
        // código. `Sub[p]rocess` sin `\b` final atrapa también el lanzador de procesos de Gio.
        assert(!/\bsp[a]wn\w*\s*\(|\bSub[p]rocess|\bGLib\.sp[a]wn|\bUtil\.sp[a]wn|\beval\s*\(|new\s+Function\b|\bFunction\s*\(|\blaunch_uris/.test(code),
            `${n}: no lanza procesos ni evalúa texto`);
        // Lo único más que la isla hace con una app es abrir la ventana de Dayana (U02): solo en
        // island.js, dentro de _openWindow y solo con WINDOW_APP_ID. El resto de la regla sigue igual.
        let rest = code;
        if (n === 'island.js') {
            const chunkOf = methodChunks(code);
            const head = code.search(/^ {4}_openWindow\(\) \{$/m);
            assert(head >= 0, 'island.js: existe _openWindow()');
            const c = chunkOf(head + 1);
            const open = code.slice(c.start, c.end);
            assertEq((open.match(/lookup_app\(/g) ?? []).length, 1, 'island.js: _openWindow busca una sola app');
            assert(/lookup_app\(WINDOW_APP_ID\)/.test(open), 'island.js: _openWindow solo busca la ventana de Dayana');
            assert(!/request_quit|CloseApp/.test(open), 'island.js: _openWindow no cierra nada');
            rest = code.slice(0, c.start) + code.slice(c.end);
        }
        assert(!/\.(force_exit|kill|activate|open_new_window|launch)\s*\(|\bget_installed\b|\blookup_app\b|\blookup_desktop_wmclass\b/.test(rest),
            `${n}: de una app solo request_quit(); no busca fuera de get_running()`);
        if (n !== 'daemon.js')
            assert(!/CloseAppDone|CloseAppRequested/.test(code), `${n}: sin nombres D-Bus de close_app`);
    }
    assertEq(quits, 1, 'request_quit() una sola vez en toda la extensión');
}

// 35. F5-U02 (fase RED): avisos del demonio (RF-08.11) en la isla.
// CONTRATO para el implementador:
//   model.js: export function alertsView(alerts) -> {badge, warn, items, malformed?}
//     alerts = la propiedad Alerts a(tss) desempaquetada: [[id, 'info'|'warn', texto], ...], del más viejo
//     al más nuevo. null (aún sin leer) y [] -> {badge: null, warn: false, items: []}, sin `malformed`.
//     items conserva el orden; cada uno es {id, label, cls}: label = texto limpio (como clean()) y recortado
//     a 300 caracteres con «…» (el tope del demonio; SF M5 del cierre de F5); cls = 'dayana-alert-warn' o 'dayana-alert-info' (nivel desconocido -> info).
//     badge = número de avisos; warn = hay algún warn (la insignia es ámbar).
//     Mal formado (no es lista; elemento que no es [id, string, string]; id que no cumple isId, es decir 0,
//     NaN, negativo o no seguro) -> {badge: null, warn: false, items: [], malformed: true}, todo o nada.
//   daemon.js: XML con <property name="Alerts" type="a(tss)" access="read"/> y
//     <method name="DismissAlert"> (t id) -> b. _emit() añade `alerts: this._prop('Alerts', 'a(tss)')` (el
//     proxy ya la trae en la caché al conectar, así que la isla la lee al conectar). Método
//     `dismissAlert(id, onResult, onFail)` -> this._callBool('DismissAlert', Variant '(t)', ...) (5 000 ms y
//     Cancellable de _call). El literal 'DismissAlert' sale una vez fuera del XML.
//   island.js: usa alertsView( en un método _updateAlerts y llama a this._daemon?.dismissAlert( desde
//     _dismissAlert(id), cuyo onFail pasa por errorText(. Ningún método cuyo nombre contenga «Alert» crea
//     temporizadores ni llama a _unfold(: un aviso nunca despliega la isla. El nombre accesible de la ×
//     se prueba en a11y.test.js.
{
    const none = {badge: null, warn: false, items: []};
    for (const empty of [null, []]) {
        const v = alertsView(empty);
        assertEq(v.badge, null, `alertsView(${JSON.stringify(empty)}): sin insignia`);
        assertEq(v.warn, false, `alertsView(${JSON.stringify(empty)}): sin ámbar`);
        assertEq(v.items.length, 0, `alertsView(${JSON.stringify(empty)}): sin filas`);
        assert(!v.malformed, `alertsView(${JSON.stringify(empty)}): no es mal formado`);
    }

    const one = alertsView([[7, 'info', 'Recordatorio: pan']]);
    assertEq(one.badge, 1, 'alertsView: una insignia con 1');
    assertEq(one.warn, false, 'alertsView: info no es ámbar');
    assertEq(JSON.stringify(one.items), JSON.stringify([{id: 7, label: 'Recordatorio: pan', cls: 'dayana-alert-info'}]),
        'alertsView: la fila de un aviso info');
    assert(!one.malformed, 'alertsView: 1 aviso bien hecho no es mal formado');

    const five = alertsView([1, 2, 3, 4, 5].map(i => [i, i === 4 ? 'warn' : 'info', `a${i}`]));
    assertEq(five.badge, 5, 'alertsView: insignia 5');
    assertEq(five.warn, true, 'alertsView: un warn pone la insignia ámbar');
    assertEq(five.items.map(i => i.id).join(','), '1,2,3,4,5', 'alertsView: conserva el orden');
    assertEq(five.items.map(i => i.cls).join(','),
        'dayana-alert-info,dayana-alert-info,dayana-alert-info,dayana-alert-warn,dayana-alert-info',
        'alertsView: la clase sigue al nivel');

    assertEq(alertsView([[1, 'grave', 'x']]).items[0]?.cls, 'dayana-alert-info', 'alertsView: nivel desconocido -> info');
    assertEq(alertsView([[1, 'grave', 'x']]).warn, false, 'alertsView: nivel desconocido no es ámbar');
    assertEq(alertsView([[1, '', 'x']]).items[0]?.cls, 'dayana-alert-info', 'alertsView: nivel vacío -> info');

    const long = alertsView([[1, 'warn', 'á'.repeat(400)]]).items[0]?.label ?? '';
    assertEq([...long].length, 300, 'alertsView: texto largo recortado a 300 caracteres');
    assert(long.endsWith('…'), 'alertsView: el recorte termina en elipsis');
    // SF M5: lo que permite el demonio (300) se ve entero, también el nombre de la × (usa label).
    assertEq(alertsView([[1, 'info', 'a'.repeat(300)]]).items[0]?.label, 'a'.repeat(300), 'alertsView: 300 exactos no se recortan');
    assertEq(alertsView([[1, 'info', 'b'.repeat(200)]]).items[0]?.label, 'b'.repeat(200), 'alertsView: 200 se ven enteros');
    assertEq(alertsView([[1, 'info', 'a‮b\nc']]).items[0]?.label, 'a b c', 'alertsView: limpia controles y bidi');

    const bad = [
        ['no es lista', 'x'], ['objeto', {}], ['número', 3],
        ['elemento no lista', [5]], ['tupla corta', [[1, 'info']]], ['tupla larga', [[1, 'info', 'x', 'y']]],
        ['id 0', [[0, 'info', 'x']]], ['id NaN', [[NaN, 'info', 'x']]], ['id negativo', [[-1, 'info', 'x']]],
        ['id decimal', [[1.5, 'info', 'x']]], ['id 2^53', [[2 ** 53, 'info', 'x']]],
        ['id cadena', [['1', 'info', 'x']]], ['nivel no cadena', [[1, 2, 'x']]], ['texto no cadena', [[1, 'info', null]]],
        ['una buena y una mala', [[1, 'info', 'x'], [0, 'info', 'y']]],
        ['id repetido', [[3, 'info', 'x'], [3, 'warn', 'y']]],
    ];
    for (const [name, value] of bad) {
        const v = alertsView(value);
        assertEq(v.malformed, true, `alertsView mal formado (${name}): malformed`);
        assertEq(JSON.stringify({badge: v.badge, warn: v.warn, items: v.items}), JSON.stringify(none),
            `alertsView mal formado (${name}): vacío`);
    }
    assertEq(alertsView([[2 ** 53 - 1, 'info', 'x']]).badge, 1, 'alertsView: el mayor id seguro vale');

    // Reglas estáticas.
    const d = stripComments(srcOf['daemon.js']);
    const xmlEnd = d.indexOf('</node>');
    const xml = d.slice(0, xmlEnd);
    assert(/<property name="Alerts" type="a\(tss\)" access="read"\/>/.test(xml), 'daemon.js: XML declara Alerts a(tss)');
    const met = xml.match(/<method name="DismissAlert">([\s\S]*?)<\/method>/)?.[1] ?? '';
    assertEq([...met.matchAll(/<arg [^>]*type="([^"]+)"[^>]*direction="(\w+)"|<arg [^>]*direction="(\w+)"[^>]*type="([^"]+)"/g)]
        .map(m => `${m[2] ?? m[3]}:${m[1] ?? m[4]}`).join(','), 'in:t,out:b', 'daemon.js: DismissAlert (t) -> b');
    assert(/alerts:\s*this\._prop\('Alerts',\s*'a\(tss\)'\)/.test(d), "daemon.js: _emit lee Alerts al conectar");
    assert(/^ {4}dismissAlert\(id, onResult, onFail\) \{$/m.test(d), 'daemon.js: existe dismissAlert(id, onResult, onFail)');
    assert(/_callBool\('DismissAlert',\s*new GLib\.Variant\('\(t\)',\s*\[id\]\),\s*onResult,\s*onFail\)/.test(d),
        'daemon.js: DismissAlert va por _callBool (5 000 ms, Cancellable)');
    assertEq([...d.matchAll(/['"`]DismissAlert['"`]/g)].filter(m => m.index > xmlEnd).length, 1,
        "daemon.js: el literal 'DismissAlert' una vez fuera del XML");
    assert(/5000,\s*this\._cancellable/.test(d), 'daemon.js: _call mantiene plazo de 5 000 ms y Cancellable');

    const i = stripComments(srcOf['island.js']);
    const chunkOf = methodChunks(i);
    const alertChunks = [...i.matchAll(/^ {4}(_\w*Alert\w*)\([^)]*\) \{$/gm)].map(m => ({name: m[1], ...chunkOf(m.index + 1)}));
    assert(alertChunks.some(c => c.name === '_updateAlerts'), 'island.js: existe _updateAlerts');
    assert(alertChunks.some(c => c.name === '_dismissAlert'), 'island.js: existe _dismissAlert');
    for (const c of alertChunks) {
        const body = i.slice(c.start, c.end);
        assert(!/timeout_add|idle_add|setTimeout|setInterval|Clutter\.Timeline|\.ease\(/.test(body),
            `island.js: ${c.name} sin temporizadores`);
        assert(!/_unfold\(|\.show\(\)|_panel\.visible\s*=/.test(body), `island.js: ${c.name} no despliega la isla`);
    }
    const upd = alertChunks.find(c => c.name === '_updateAlerts');
    assert(upd && /\balertsView\(/.test(i.slice(upd.start, upd.end)), 'island.js: _updateAlerts usa alertsView(');
    const dis = alertChunks.find(c => c.name === '_dismissAlert');
    const disBody = dis ? i.slice(dis.start, dis.end) : '';
    assert(/this\._daemon\?\.dismissAlert\(/.test(disBody), 'island.js: _dismissAlert llama a dismissAlert(');
    assert(/errorText\(/.test(disBody), 'island.js: los errores de DismissAlert pasan por errorText');
    assertEq((i.match(/\.dismissAlert\(/g) ?? []).length, 1, 'island.js: dismissAlert( se llama una sola vez');
    assert(/alerts/.test(i.slice(i.search(/^ {4}_update\(props\) \{$/m), i.search(/^ {4}_updateApproval\(/m))),
        'island.js: _update pasa props.alerts a la lista');
    for (const n of jsFiles) {
        if (n !== 'daemon.js' && n !== 'island.js')
            assert(!/DismissAlert|dismissAlert/.test(stripComments(srcOf[n])), `${n}: sin DismissAlert`);
    }

    // G2 de U02. A1: los niveles (el lado Rust lo compara crates/dayana/tests/alerts.rs).
    assertEq(ALERT_INFO, 'info', 'model.js: ALERT_INFO');
    assertEq(ALERT_WARN, 'warn', 'model.js: ALERT_WARN');
    // A2: sin dueño o sin bus, los avisos viejos de la caché no se muestran.
    const updBody = i.slice(i.search(/^ {4}_update\(props\) \{$/m), i.search(/^ {4}_updateApproval\(/m));
    assert(/const live = !props\.busError && props\.owner !== null && props\.owner !== undefined;/.test(updBody),
        'island.js: _update calcula live con el bus y el dueño');
    assert(/this\._updateAlerts\(live \? props\.alerts : null\)/.test(updBody),
        'island.js: _update pasa los avisos solo si live');
    // M4: la insignia, el CSS, la ×, la limpieza y la comparación de la clave.
    const updA = i.slice(upd?.start ?? 0, upd?.end ?? 0);
    assert(/this\._badge\.visible = view\.malformed === true \|\| n > 0;/.test(updA), 'island.js: la insignia se ve según el número (o «?»)');
    assert(/view\.warn \? 'dayana-badge dayana-badge-warn' : 'dayana-badge'/.test(updA), 'island.js: la insignia es ámbar con un warn');
    assert(/view\.malformed \? '\?'/.test(updA) && /'Avisos ilegibles'/.test(updA), 'island.js: ilegible -> «?» y «Avisos ilegibles»');
    assert(/if \(key === this\._alertsKey\)\s*return;/.test(updA), 'island.js: _updateAlerts no rehace si no cambió');
    assert(/\.grab_key_focus\(\)/.test(updA) && /this\._panel\.visible/.test(updA), 'island.js: el foco sigue a la × solo con el panel visible');
    const destroyHead = i.search(/^ {4}destroy\(\) \{$/m);
    const destroyBody = destroyHead >= 0 ? i.slice(destroyHead, chunkOf(destroyHead + 1).end) : '';
    assert(/this\._clearAlertRows\(\);/.test(destroyBody), 'island.js: destroy() llama a _clearAlertRows()');
    assert(/this\._island\?\.destroy\(\)/.test(stripComments(srcOf['extension.js']).match(/disable\(\) \{[\s\S]*?\n {4}\}/)?.[0] ?? ''),
        'extension.js: disable() destruye la isla (y con ella las filas de avisos)');
    const clr = alertChunks.find(c => c.name === '_clearAlertRows');
    const clrBody = clr ? i.slice(clr.start, clr.end) : '';
    assert(/obj\.disconnect\(id\)/.test(clrBody) && /destroy_all_children\(\)/.test(clrBody),
        'island.js: _clearAlertRows desconecta las × y destruye las filas');
    const cssText = readText(GLib.build_filenamev([extDir, 'stylesheet.css']));
    for (const cls of ['dayana-badge', 'dayana-badge-warn', 'dayana-alert-warn', 'dayana-alert-info'])
        assert(new RegExp(`\\.${cls} \\{`).test(cssText), `stylesheet.css: .${cls}`);
}

// F5-U10 (RED). Contrato de model.js (puro):
//   meetView(meet, DateClass = Date) -> {dot, label, button, hint, malformed?}
//     meet = [estado, startedAt (s unix), pending] de la propiedad Meet (sxu); DateClass se inyecta para la hora local.
//     off       -> dot false, label '', button 'Transcribir Meet', hint ''
//     recording -> dot true, label 'Meet · desde HH:MM' (getHours/getMinutes de new DateClass(startedAt * 1000)),
//                  button 'Detener transcripción', hint 'Recuerda avisar a los participantes'
//     finishing -> dot false, label 'Terminando · N partes', button null, hint ''
//     desconocido o tupla mal formada -> button null, dot false, malformed: true
//   meetErrorText(name, message) -> string. name es el nombre completo del error D-Bus (como en errorText).
//     ...DBus.Error.Failed -> el mensaje del demonio saneado y de 200 caracteres como máximo;
//     ...DBus.Error.AccessDenied -> 'No autorizado'; sin respuesta (NoReply… o null) -> 'Sin respuesta; mira si
//     Meet cambió' (ronda de G2, M3: el demonio pudo hacerlo); el resto, lo que diga errorText.
{
    const mv = meetView(['off', 0, 0]);
    assertEq(mv.button, 'Transcribir Meet', 'meet off: botón');
    assertEq(mv.dot, false, 'meet off: sin punto');
    assert(!mv.malformed, 'meet off: bien formado');

    class FakeDate {
        constructor(ms) { FakeDate.last = ms; }
        getHours() { return 9; }
        getMinutes() { return 5; }
    }
    const rec = meetView(['recording', 1700000000, 0], FakeDate);
    assertEq(FakeDate.last, 1700000000 * 1000, 'meet recording: el Date recibe los ms');
    assertEq(rec.dot, true, 'meet recording: punto rojo');
    assertEq(rec.label, 'Meet · desde 09:05', 'meet recording: hora con el Date inyectado');
    assertEq(rec.button, 'Detener transcripción', 'meet recording: botón');
    assertEq(rec.hint, 'Recuerda avisar a los participantes', 'meet recording: aviso fijo');

    const d = new Date(1700000000 * 1000);
    const hhmm = `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
    assertEq(meetView(['recording', 1700000000, 0]).label, `Meet · desde ${hhmm}`, 'meet recording: Date local real');

    const fin = meetView(['finishing', 0, 3]);
    assertEq(fin.label, 'Terminando · 3 partes', 'meet finishing 3: texto');
    assertEq(fin.button, null, 'meet finishing: sin botón');
    assertEq(fin.dot, false, 'meet finishing: sin punto');

    for (const bad of [['paused', 0, 0], ['recording'], ['recording', 'x', 0], ['finishing', 0, -1], undefined, 'off', []]) {
        const v = meetView(bad);
        assertEq(v.button, null, `meet mal formado ${JSON.stringify(bad)}: sin botón`);
        assertEq(v.malformed, true, `meet mal formado ${JSON.stringify(bad)}: malformed`);
    }

    const BUS = 'org.freedesktop.DBus.Error.';
    assertEq(meetErrorText(`${BUS}Failed`, 'Ya estoy transcribiendo'), 'Ya estoy transcribiendo', 'meetErrorText Failed');
    assertEq(meetErrorText(`${BUS}Failed`, 'a\u202Eb\nc'), 'a b c', 'meetErrorText Failed: saneado');
    const big = meetErrorText(`${BUS}Failed`, 'x'.repeat(10 * 1024));
    assert([...big].length <= 200 && big.startsWith('xxx'), 'meetErrorText Failed: 10 KB se recorta a 200');
    assertEq(meetErrorText(`${BUS}AccessDenied`, 'no'), 'No autorizado', 'meetErrorText AccessDenied');
    assertEq(meetErrorText(`${BUS}NoReply`, ''), 'Sin respuesta; mira si Meet cambió', 'meetErrorText NoReply');
    assertEq(meetErrorText(null, null), 'Sin respuesta; mira si Meet cambió', 'meetErrorText sin nombre');
}

// MB-03 (ADR-43): con la app `meet` apagada el demonio publica ('disabled', 0, 0): ni botón, ni punto,
// ni etiqueta, y no es un estado mal formado (no hay aviso de «estado desconocido»).
{
    const dis = meetView(['disabled', 0, 0]);
    assertEq(dis.button, null, 'meet disabled: sin botón');
    assertEq(dis.dot, false, 'meet disabled: sin punto');
    assertEq(dis.label, '', 'meet disabled: sin etiqueta');
    assertEq(dis.hint, '', 'meet disabled: sin pista');
    assert(!dis.malformed, 'meet disabled: no es mal formado');
    assertEq(meetAction(dis, 0, 10000), null, 'meetAction disabled -> null');
    assertEq(meetView(['disabled', 0]).malformed, true, 'meet disabled con tupla corta: malformed');
    assertEq(meetView(['disabled', 5, 0]).button, null, 'meet disabled con contador: sin botón');
}

// F5-U10 (GREEN), decisiones del orquestador: singular, bordes y reglas estáticas.
{
    assertEq(meetView(['finishing', 0, 1]).label, 'Terminando · 1 parte', 'meet finishing 1: singular');
    assertEq(meetView(['finishing', 0, 0]).label, 'Terminando · 0 partes', 'meet finishing 0: plural');
    assertEq(meetView(['recording', 0, 0]).malformed, true, 'meet recording sin hora de inicio: malformed');
    assertEq(meetView(['recording', 1.5, 0]).malformed, true, 'meet recording con hora no entera: malformed');
    assertEq(meetView(['off', 0, 0, 'x']).malformed, true, 'meet tupla larga: malformed');
    assertEq(meetView(['toString', 0, 0]).button, null, 'meet estado del prototipo: sin botón');
    // GS M1 del cierre: null con dueño = aún no publicada (tras un re-exec): sin botón, sin texto y sin aviso.
    const unpublished = meetView(null);
    assert(!unpublished.malformed && unpublished.button === null && unpublished.label === '' &&
        unpublished.hint === '' && unpublished.dot === false, 'meet null: aún no publicada, nada que ver');
    assertEq(meetAction(unpublished, 0, 10000), null, 'meetAction meet null -> null');
    const BUS = 'org.freedesktop.DBus.Error.';
    assertEq(meetErrorText(`${BUS}Failed`, ' \u0007 '), 'Dayana devolvió un error', 'meetErrorText Failed vacío tras sanear');
    assertEq(meetErrorText(`${BUS}Failed`, null), 'Dayana devolvió un error', 'meetErrorText Failed sin mensaje');
    assertEq(meetErrorText(`${BUS}LimitsExceeded`, 'x'), 'Dayana está ocupada', 'meetErrorText LimitsExceeded -> errorText');
    assertEq(meetErrorText(`${BUS}TimedOut`, 'x'), 'Sin respuesta; mira si Meet cambió', 'meetErrorText TimedOut');
    assertEq(meetErrorText('', 'x'), 'Sin respuesta; mira si Meet cambió', 'meetErrorText nombre vacío');
    assertEq(meetErrorText(`${BUS}UnknownMethod`, 'x'), 'Dayana devolvió un error', 'meetErrorText otro -> errorText');

    // PT (ronda de G2): más bordes de la tupla y la hora fuera del rango de Date.
    for (const bad of [['recording', -5, 0], ['recording', NaN, 0], ['finishing', 0, 1.5], ['off', 0, NaN],
        ['recording', 1e13, 0], ['recording', 2 ** 53 - 1, 0]]) {
        const v = meetView(bad);
        assertEq(v.malformed, true, `meet mal formado ${String(bad)}: malformed`);
        assertEq(v.button, null, `meet mal formado ${String(bad)}: sin botón`);
    }
    const busyRec = meetView(['recording', 1700000000, 2]);
    assert(!busyRec.malformed && busyRec.dot && busyRec.button === 'Detener transcripción',
        'meet recording con partes pendientes: sigue grabando');

    // M1 de la G2 (RF-06.5): el clic solo cuenta si la acción del botón lleva 300 ms sin cambiar.
    const off = meetView(['off', 0, 0]);
    const rec = meetView(['recording', 1700000000, 0]);
    assertEq(meetAction(off, 1000, 1300), 'start', 'meetAction off asentado -> start');
    assertEq(meetAction(rec, 1000, 1300), 'stop', 'meetAction recording asentado -> stop');
    assertEq(meetAction(off, 1000, 1299), null, 'meetAction recién cambiado (299 ms) -> null');
    assertEq(meetAction(rec, 1000, 1000), null, 'meetAction en el mismo instante -> null');
    assertEq(meetAction(rec, 1000, 900), null, 'meetAction con el reloj hacia atrás -> null');
    assertEq(meetAction(meetView(['finishing', 0, 3]), 0, 10000), null, 'meetAction finishing -> null');
    assertEq(meetAction(meetView(['raro', 0, 0]), 0, 10000), null, 'meetAction mal formado -> null');
    assertEq(meetAction(null, 0, 10000), null, 'meetAction sin vista (sin dueño) -> null');
    assertEq(meetAction(off, NaN, 10000), null, 'meetAction con changedAt NaN -> null');
    assertEq(meetAction(off, 0, undefined), null, 'meetAction sin now -> null');
    // Una vista fabricada con un texto de botón ajeno no arranca nada.
    assertEq(meetAction({dot: false, label: '', button: 'Otra cosa', hint: ''}, 0, 10000), null, 'meetAction botón ajeno -> null');

    const d = stripComments(srcOf['daemon.js']);
    const xmlEnd = d.indexOf('</node>');
    const xml = d.slice(0, xmlEnd);
    assert(/<property name="Meet" type="\(sxu\)" access="read"\/>/.test(xml), 'daemon.js: XML declara Meet (sxu)');
    assert(/<method name="StartMeet"\/>/.test(xml), 'daemon.js: StartMeet () -> ()');
    const stop = xml.match(/<method name="StopMeet">([\s\S]*?)<\/method>/)?.[1] ?? '';
    assertEq([...stop.matchAll(/<arg [^>]*type="([^"]+)"[^>]*direction="(\w+)"/g)].map(m => `${m[2]}:${m[1]}`).join(','),
        'out:b', 'daemon.js: StopMeet () -> b');
    assert(/meet:\s*this\._prop\('Meet',\s*'\(sxu\)'\)/.test(d), 'daemon.js: _emit lee Meet');
    // Asíncronas por _call / _callBool, que ponen los 5 000 ms y el Cancellable.
    assert(/this\._call\('StartMeet',\s*null,/.test(d), 'daemon.js: StartMeet va por _call');
    assert(/this\._callBool\('StopMeet',\s*null,\s*onResult,\s*onFail\)/.test(d), 'daemon.js: StopMeet va por _callBool');
    assert(!/call_sync/.test(d), 'daemon.js: ninguna llamada síncrona');
    assertEq([...d.matchAll(/['"`](?:StartMeet|StopMeet)['"`]/g)].filter(m => m.index > xmlEnd).length, 2,
        'daemon.js: StartMeet y StopMeet una vez cada uno fuera del XML');
    // Decisión 1: el prefijo de GLib se quita en _call, antes de pasar el mensaje.
    const callChunk = methodChunks(d)(d.search(/^ {4}_call\(method, params, onReply, onFail\) \{$/m) + 1);
    const callBody = d.slice(callChunk.start, callChunk.end);
    assert(callBody.search(/Gio\.DBusError\.strip_remote_error\(e\)/) >= 0 &&
        callBody.search(/Gio\.DBusError\.strip_remote_error\(e\)/) < callBody.search(/fail\?\.\(name/),
    'daemon.js: _call quita el prefijo remoto antes de avisar');

    const i = stripComments(srcOf['island.js']);
    const chunkOf = methodChunks(i);
    const meetChunks = [...i.matchAll(/^ {4}(_\w*Meet\w*)\([^)]*\) \{$/gm)].map(m => ({name: m[1], ...chunkOf(m.index + 1)}));
    for (const n of ['_updateMeet', '_toggleMeet', '_setMeetBusy'])
        assert(meetChunks.some(c => c.name === n), `island.js: existe ${n}`);
    for (const c of meetChunks) {
        assert(!/timeout_add|idle_add|setTimeout|setInterval|Clutter\.Timeline|\.ease\(/.test(i.slice(c.start, c.end)),
            `island.js: ${c.name} sin temporizadores`);
    }
    const upd = meetChunks.find(c => c.name === '_updateMeet');
    assert(upd && /\bmeetView\(/.test(i.slice(upd.start, upd.end)), 'island.js: _updateMeet usa meetView(');
    const tog = meetChunks.find(c => c.name === '_toggleMeet');
    const togBody = tog ? i.slice(tog.start, tog.end) : '';
    assert(/\.startMeet\(/.test(togBody) && /\.stopMeet\(/.test(togBody), 'island.js: _toggleMeet llama a startMeet y stopMeet');
    assert(/meetErrorText\(/.test(togBody), 'island.js: los errores de Meet pasan por meetErrorText');
    const decideAt = togBody.search(/const action = meetAction\(this\._meetView, this\._meetChangedAt, GLib\.get_monotonic_time\(\) \/ 1000\);/);
    assert(decideAt >= 0, 'island.js: _toggleMeet decide con meetAction (M1)');
    assert(togBody.search(/if \(action === null\) \{[^}]*return;/) > decideAt, 'island.js: _toggleMeet sale si meetAction da null');
    assert(/if \(action === 'stop'\)/.test(togBody) && !/_meetStop/.test(i), "island.js: parar solo con action === 'stop'");
    const updBody = upd ? i.slice(upd.start, upd.end) : '';
    assertEq((i.match(/this\._meetChangedAt\s*=[^=]/g) ?? []).length, 2, 'island.js: _meetChangedAt se asigna al construir y en _updateMeet');
    assert(/this\._meetChangedAt = GLib\.get_monotonic_time\(\) \/ 1000;/.test(updBody), 'island.js: _updateMeet anota cuándo cambió la acción');
    // M2 de la G2: antes de ocultar el botón enfocado, el foco pasa a la píldora.
    const grab = updBody.search(/if \(!visible && this\._meetButton\.has_key_focus\(\)\)\s*this\._pill\.grab_key_focus\(\);/);
    assert(grab >= 0 && grab < updBody.search(/this\._meetButton\.visible = visible;/),
        'island.js: _updateMeet devuelve el foco a la píldora antes de ocultar el botón');
    assertEq((i.match(/\.(?:startMeet|stopMeet)\(/g) ?? []).length, 2, 'island.js: startMeet/stopMeet solo en _toggleMeet');
    assert(/this\._connect\(this\._meetButton, 'clicked'/.test(i), 'island.js: el clic va por _connect (se desconecta en destroy)');
    assert(/this\._updateMeet\(props\.meet, live\)/.test(i), 'island.js: _update pasa Meet y si hay dueño');
    for (const n of jsFiles) {
        if (n !== 'daemon.js' && n !== 'island.js')
            assert(!/StartMeet|StopMeet|startMeet|stopMeet/.test(stripComments(srcOf[n])), `${n}: sin StartMeet/StopMeet`);
    }
    const cssText = readText(GLib.build_filenamev([extDir, 'stylesheet.css']));
    for (const cls of ['dayana-meet-dot', 'dayana-meet', 'dayana-meet-hint'])
        assert(new RegExp(`\\.${cls} \\{`).test(cssText), `stylesheet.css: .${cls}`);
    // GS BAJO del cierre: rojo anaranjado, distinto del rojo de deaf / bus-error.
    const meetColor = cssText.match(/\.dayana-meet-dot \{[^}]*background-color: (#[0-9a-fA-F]{6})/)?.[1]?.toLowerCase();
    assertEq(meetColor, '#ff7a1a', 'stylesheet.css: el punto de Meet es rojo anaranjado');
    // MB-15: el rojo de deaf / bus-error está ahora en el personaje (la insignia).
    for (const cls of ['dayana-deaf', 'dayana-bus-error']) {
        const other = poseColor(poseFor({cssClass: cls}).pose, 'badge')?.toLowerCase();
        assert(other !== undefined && other !== meetColor, `stylesheet.css: Meet no usa el color de .${cls}`);
    }
    // GS M2 del cierre: antes de ocultar Silenciar / Activar / Detener enfocado, el foco pasa a un hermano o a la píldora.
    const updC = chunkOf(i.search(/^ {4}_update\(props\) \{$/m) + 1);
    const updText = i.slice(updC.start, updC.end);
    const focusMove = updText.search(/if \(button\.has_key_focus\(\)\)\s*\(kept\[0\] \?\? \(this\._meetButton\.visible \? this\._meetButton : this\._pill\)\)\.grab_key_focus\(\);/);
    assert(focusMove >= 0 && focusMove < updText.search(/button\.visible = false;/),
        'island.js: _update mueve el foco antes de ocultar un botón del panel');
    // SF M5 y GS BAJO: los avisos van con ajuste de línea, y un warn se dice en el nombre de la píldora.
    const alertsC = chunkOf(i.search(/^ {4}_updateAlerts\(raw\) \{$/m) + 1);
    const alertsText = i.slice(alertsC.start, alertsC.end);
    assert(/clutter_text\.line_wrap = true;/.test(alertsText), 'island.js: los avisos se ajustan en varias líneas');
    assert(/'alguno importante'/.test(alertsText) && /this\._alertsSpoken = .*accessible_name/.test(alertsText),
        'island.js: «N avisos (alguno importante)» llega al nombre de la píldora');

}

// MB-12 (error 16): la isla, el .desktop y la ventana GTK usan el mismo id; si no, GNOME no
// asocia la ventana abierta a su lanzador y no la sube.
{
    const root = [GLib.path_get_dirname(extDir), '..'];
    const rust = readText(GLib.build_filenamev([...root, 'crates', 'dayana-ui', 'src', 'window', 'mod.rs']));
    const appId = rust.match(/^const APP_ID: &str = "([^"]+)";$/m)?.[1];
    assert(appId !== undefined, 'dayana-ui: se encuentra APP_ID en window/mod.rs');
    const windowAppId = srcOf['island.js'].match(/^const WINDOW_APP_ID = '([^']+)';$/m)?.[1];
    assertEq(windowAppId, `${appId}.desktop`, 'island.js: WINDOW_APP_ID es APP_ID + .desktop');
    const desktopPath = GLib.build_filenamev([...root, 'data', windowAppId ?? '']);
    assert(GLib.file_test(desktopPath, GLib.FileTest.IS_REGULAR), `existe data/${windowAppId}`);
    const desktop = readText(GLib.build_filenamev([...root, 'data', 'io.github.andresdvst.Dayana.Window.desktop']));
    assertEq(desktop.match(/^StartupWMClass=(.*)$/m)?.[1], appId, '.desktop: StartupWMClass es APP_ID');
    assert(/^StartupNotify=true$/m.test(desktop), '.desktop: StartupNotify=true');
}

// W-P6 (PN-6, RF-06.10, ADR-74): el icono de la app es la carita, no un micrófono. Un solo origen,
// data/icons/dayana.svg; la isla (ctrlAltTab) y el .desktop lo piden por nombre del tema, no por ruta.
{
    const root = [GLib.path_get_dirname(extDir), '..'];
    const ICON = 'io.github.andresdvst.Dayana';
    const svgPath = GLib.build_filenamev([...root, 'data', 'icons', 'dayana.svg']);
    const svgExists = GLib.file_test(svgPath, GLib.FileTest.IS_REGULAR);
    assert(svgExists, 'existe data/icons/dayana.svg');
    if (svgExists) {
        const svg = readText(svgPath);
        assert(svg.includes('viewBox="10 12 80 80"'), 'dayana.svg: viewBox recentrado en el círculo (10 12 80 80)');
        for (const n of [16, 32, 256]) {
            try {
                assertEq(GdkPixbuf.Pixbuf.new_from_file_at_size(svgPath, n, n).get_width(), n, `dayana.svg: carga a ${n} px`);
            } catch (e) {
                assert(false, `dayana.svg: no carga a ${n} px (${e.message})`);
            }
        }
        // Mismos <path> que la carita de la isla, en el mismo orden: así las dos copias no se separan.
        const paths = s => [...s.matchAll(/<path\b[^>]*>/g)].map(m => m[0]);
        const avatar = readText(GLib.build_filenamev([extDir, 'character', 'avatar.svg']));
        assert(paths(avatar).length === 3, 'character/avatar.svg: cuerpo y dos ojos');
        assertEq(JSON.stringify(paths(svg)), JSON.stringify(paths(avatar)), 'dayana.svg: mismos <path> que character/avatar.svg');
    }
    const appIcon = srcOf['island.js'].match(/^const APP_ICON = '([^']+)';$/m)?.[1];
    assertEq(appIcon, ICON, 'island.js: APP_ICON es el nombre del icono del tema');
    assert(/addGroup\(this\._actor, 'Dayana', APP_ICON\)/.test(srcOf['island.js']), 'island.js: addGroup usa APP_ICON');
    assert(!/addGroup\([^)]*audio-input-microphone-symbolic/.test(srcOf['island.js']), 'island.js: addGroup ya no usa el micrófono');
    const desktop = readText(GLib.build_filenamev([...root, 'data', 'io.github.andresdvst.Dayana.Window.desktop']));
    assertEq(desktop.match(/^Icon=(.*)$/m)?.[1], appIcon, '.desktop: Icon= es APP_ICON');
}

// MB-13 (RF-06.8, CC-11.2, ADR-46). Contrato de model.js (puro: sin import, azar ni reloj):
//   Capas (13, lienzo 100x100, carpeta character/): arcL, arcR, body, blush, eyeL, eyeR, mouth, dot1, dot2,
//   dot3, sparks, badge, z. Los arcos, puntos, destellos, insignia y «z» son `*-symbolic.svg` (St los recolorea
//   con el color del estado); el resto, SVG a color. Cada capa solo usa los SVG de su familia (eyeL → eye-l-*…).
//   Las capas simbólicas solo tienen <svg> y <path> con relleno sólido (St solo recolorea `fill`): sin
//   `stroke`, máscaras, opacidad ni estilos. El signo de la insignia es un hueco por `fill-rule="evenodd"`.
//   poseFor(view) -> {pose, layers}. `view` es lo que devuelve viewFor ({cssClass, ...}). `pose` es uno de:
//     rest, listen, think, speak, alert, muted, pause, dizzy, no_voice, disconnected.
//     `layers` tiene SIEMPRE las 13 claves; el valor es el nombre de un SVG de character/ o null (capa oculta).
//     Las 4 vistas de conexión (bus-error, disconnected, connecting, unknown), una vista rara, null o undefined
//     -> disconnected, sin lanzar. Al hablar, `mouth` es null (CC-11.2: sin boca). Cada estado de STATES
//     tiene su postura propia.
//   loopFor(pose) -> [{layer, kind: 'pulse'|'bounce', delay}] (delay en ms) solo para listen, think y speak;
//     null para lo demás (también para valores raros). Recibe la POSTURA, no el estado: nunca anima una capa
//     oculta. Nunca incluye `mouth`.
//   entranceFor(pose) -> [{layer, kind, delay?, repeat?, from?}] solo para alert, muted, pause y dizzy; null
//     para lo demás. `layer` es una de las 13 o 'root' (todo el personaje). `from`: el SVG con el que la capa
//     empieza el golpe y que se cambia por el de la postura al terminarlo (muted cierra unos ojos abiertos).
//   moodFor(name) -> {layers, steps} solo para 'happy', 'celebrate' y 'wink'; null para lo demás. `layers` son
//     cambios parciales sobre la postura del estado (la postura vuelve al terminar); `steps` como entranceFor.
//   Cada llamada devuelve objetos nuevos: quien la recibe puede cambiarla sin tocar las tablas.
//   Para MB-14 (character.js): los destellos van siempre en el color de acento; la insignia de dizzy, en rojo
//   y la de alert, en ámbar (el mismo SVG, por CSS del estado); pensar no mueve los ojos (decisión de MB-13).
//   PENDIENTE C-7 (R-64), en la sesión anidada del PC y antes de MB-14: que St recolorea un Gio.FileIcon
//   `*-symbolic.svg`, el hueco evenodd de la insignia, nitidez a 18/32/56 px y transform-origin. Si falla:
//   plan B de R-64 (un SVG por color).
//   Sorpresa: fuera de MB-13 (pasa a MB-16); sus SVG no están.
//   Todo es dato plano (serializable en JSON) y se puede llamar muchas veces con el mismo resultado.
{
    const M = await import('../model.js');
    const NEW_FNS = ['poseFor', 'loopFor', 'entranceFor', 'moodFor'];
    const missing = NEW_FNS.filter(n => typeof M[n] !== 'function');
    for (const n of missing)
        assert(false, `model.js: falta exportar ${n}`);
    if (missing.length === 0) {
        const {poseFor, loopFor, entranceFor, moodFor} = M;
        const LAYERS = ['arcL', 'arcR', 'body', 'blush', 'eyeL', 'eyeR', 'mouth', 'dot1', 'dot2', 'dot3', 'sparks', 'badge', 'z'];
        const SYMBOLIC = ['arcL', 'arcR', 'dot1', 'dot2', 'dot3', 'sparks', 'badge', 'z'];
        // La familia de SVG de cada capa.
        const FAMILY = {
            arcL: /^arc-left-/, arcR: /^arc-right-/, body: /^body[-.]/, blush: /^blush[-.]/, eyeL: /^eye-l-/, eyeR: /^eye-r-/,
            mouth: /^mouth-/, dot1: /^dot-1-/, dot2: /^dot-2-/, dot3: /^dot-3-/, sparks: /^sparks-/, badge: /^badge-/, z: /^z-/,
        };
        const charDir = GLib.build_filenamev([extDir, 'character']);
        const STATES = ['idle', 'listening', 'thinking', 'approval', 'speaking', 'muted', 'paused_locked', 'deaf', 'voice_off'];
        const POSE = {
            idle: 'rest', listening: 'listen', thinking: 'think', approval: 'alert', speaking: 'speak',
            muted: 'muted', paused_locked: 'pause', deaf: 'dizzy', voice_off: 'no_voice',
        };
        const POSES = [...Object.values(POSE), 'disconnected'];
        const json = x => JSON.stringify(x);
        const viewOf = state => viewFor({state, owner: OWNER});
        const shown = p => LAYERS.filter(l => p.layers[l] !== null);
        const isSvg = f => GLib.file_test(GLib.build_filenamev([charDir, f]), GLib.FileTest.IS_REGULAR);

        // Alineación: cada estado que conoce la isla (LABELS) tiene postura propia. Un estado nuevo sin postura falla aquí.
        assert(Array.isArray(M.STATES) && Object.isFrozen(M.STATES), 'model.js exporta STATES congelado');
        assertEq(json([...(M.STATES ?? [])].sort()), json([...STATES].sort()), 'STATES de model.js son los 9 que prueba este bloque');
        for (const s of M.STATES ?? []) {
            const v = viewFor({state: s, owner: OWNER});
            assert(!v.unknown, `${s}: viewFor lo conoce`);
            assert(poseFor(v).pose !== 'disconnected', `${s}: tiene postura propia (no disconnected)`);
        }

        // poseFor: los 9 estados.
        const poses = {};
        for (const s of STATES) {
            const p = poseFor(viewOf(s));
            poses[s] = p;
            assertEq(p.pose, POSE[s], `poseFor(${s}).pose`);
            assertEq(json(Object.keys(p.layers).sort()), json([...LAYERS].sort()), `poseFor(${s}): las 13 capas`);
            for (const l of LAYERS)
                assert(p.layers[l] === null || typeof p.layers[l] === 'string', `poseFor(${s}).${l}: nombre de SVG o null`);
            assertEq(json(poseFor(viewOf(s))), json(p), `poseFor(${s}) es estable`);
        }
        assertEq(new Set(STATES.map(s => poses[s].pose)).size, 9, 'poseFor: 9 posturas distintas');
        assertEq(new Set(STATES.map(s => json(poses[s].layers))).size, 9, 'poseFor: 9 combinaciones de capas distintas');
        // Capas que se ven en cada postura.
        assertEq(json(shown(poses.idle)), json(['body', 'eyeL', 'eyeR']), 'rest: cuerpo y ojos');
        assertEq(json(shown(poses.listening)), json(['arcL', 'arcR', 'body', 'eyeL', 'eyeR']), 'listen: arcos, cuerpo y ojos');
        assertEq(json(shown(poses.thinking)), json(['body', 'eyeL', 'eyeR', 'dot1', 'dot2', 'dot3']), 'think: tres puntos');
        assertEq(json(shown(poses.speaking)), json(['arcL', 'arcR', 'body', 'eyeL', 'eyeR']), 'speak: arcos, sin boca');
        assertEq(poses.speaking.layers.mouth, null, 'speak: mouth null (CC-11.2)');
        for (const s of STATES)
            assertEq(poses[s].layers.mouth, null, `${s}: ninguna postura de estado lleva boca`);
        for (const [s, l] of [['approval', 'badge'], ['muted', 'badge'], ['paused_locked', 'badge'], ['paused_locked', 'z'], ['deaf', 'badge']])
            assert(poses[s].layers[l] !== null, `${s}: lleva la capa ${l}`);
        assert(poses.voice_off.layers.body !== poses.idle.layers.body, 'no_voice: cuerpo atenuado');
        assert(poses.approval.layers.badge !== poses.muted.layers.badge, 'alert y muted: insignias distintas (! y ×)');
        // Las 4 vistas de conexión, y lo raro: todo desconectada.
        const conn = [
            viewFor({state: 'idle', owner: OWNER, busError: true}),
            viewFor({state: 'idle', owner: null}),
            viewFor({state: null, owner: OWNER}),
            viewFor({state: 'algo-nuevo', owner: OWNER}),
        ];
        assertEq(new Set(conn.map(v => v.cssClass)).size, 4, 'hay 4 vistas de conexión distintas');
        for (const v of conn) {
            assertEq(poseFor(v).pose, 'disconnected', `poseFor(${v.cssClass}) es disconnected`);
            assertEq(json(poseFor(v).layers), json(poseFor(conn[0]).layers), `${v.cssClass}: mismas capas`);
        }
        for (const v of [null, undefined, {}, {cssClass: 'dayana-toString'}, {cssClass: 42}, 'idle'])
            assertEq(poseFor(v).pose, 'disconnected', `poseFor(${json(v)}) no lanza y es disconnected`);
        assertEq(json(shown(poseFor(conn[0]))), json(['body', 'eyeL', 'eyeR']), 'disconnected: cuerpo de contorno y ojos');
        const layersOfPose = Object.fromEntries([...STATES.map(s => [POSE[s], poses[s].layers]), ['disconnected', poseFor(conn[0]).layers]]);
        // Los ojos de cada postura.
        const EYES = {
            rest: 'open', listen: 'wide', think: 'up', speak: 'open', alert: 'open',
            muted: 'closed', pause: 'closed', dizzy: 'cross', no_voice: 'closed-dim', disconnected: 'dot',
        };
        for (const p of POSES) {
            assertEq(layersOfPose[p].eyeL, `eye-l-${EYES[p]}.svg`, `${p}: ojo izquierdo`);
            assertEq(layersOfPose[p].eyeR, `eye-r-${EYES[p]}.svg`, `${p}: ojo derecho`);
        }

        // loopFor y entranceFor: por postura; solo animan capas que se ven en ella.
        const LOOPING = ['listen', 'think', 'speak'];
        const ENTER = ['alert', 'muted', 'pause', 'dizzy'];
        for (const p of POSES) {
            const l = loopFor(p);
            if (LOOPING.includes(p)) {
                assert(Array.isArray(l) && l.length > 0, `loopFor(${p}) tiene pasos`);
                for (const step of l ?? []) {
                    assert(LAYERS.includes(step.layer), `loopFor(${p}): capa conocida ${step.layer}`);
                    assert(['pulse', 'bounce'].includes(step.kind), `loopFor(${p}): kind ${step.kind}`);
                    assert(Number.isFinite(step.delay) && step.delay >= 0, `loopFor(${p}): delay en ms`);
                    assert(step.layer !== 'mouth', `loopFor(${p}): nunca la boca`);
                    assert(layersOfPose[p][step.layer] !== null, `loopFor(${p}): ${step.layer} se ve en esa postura`);
                }
            } else {
                assertEq(l, null, `loopFor(${p}) es null`);
            }
            const e = entranceFor(p);
            if (!ENTER.includes(p)) {
                assertEq(e, null, `entranceFor(${p}) es null`);
                continue;
            }
            assert(Array.isArray(e) && e.length > 0, `entranceFor(${p}) tiene pasos`);
            for (const step of e ?? []) {
                assert(step.layer === 'root' || LAYERS.includes(step.layer), `entranceFor(${p}): capa ${step.layer}`);
                assertEq(typeof step.kind, 'string', `entranceFor(${p}): kind`);
                assert(step.delay === undefined || (Number.isFinite(step.delay) && step.delay >= 0), `entranceFor(${p}): delay`);
                assert(step.repeat === undefined || (Number.isInteger(step.repeat) && step.repeat >= 1), `entranceFor(${p}): repeat`);
                if (step.layer !== 'root')
                    assert(layersOfPose[p][step.layer] !== null, `entranceFor(${p}): ${step.layer} se ve en esa postura`);
                if (step.from !== undefined) {
                    assert(step.layer !== 'root' && FAMILY[step.layer]?.test(step.from), `entranceFor(${p}): from ${step.from} es de la familia de ${step.layer}`);
                    assert(isSvg(step.from), `entranceFor(${p}): from character/${step.from} existe`);
                    assert(step.from !== layersOfPose[p][step.layer], `entranceFor(${p}): from distinto del SVG de la postura`);
                }
            }
        }
        assertEq(loopFor('disconnected'), null, 'disconnected: sin bucle');
        assertEq(entranceFor('disconnected'), null, 'disconnected: sin golpe de entrada');
        // Con el estado en vez de la postura no hay nada: una sola clave.
        for (const s of STATES.filter(s => s !== 'muted'))
            assert(loopFor(s) === null && entranceFor(s) === null, `loopFor/entranceFor(${s}): reciben la postura, no el estado`);
        const layersOf = p => loopFor(p).map(x => x.layer);
        assertEq(json(layersOf('listen').sort()), json(['arcL', 'arcR']), 'listen: laten los dos arcos');
        assertEq(json(layersOf('speak').sort()), json(['arcL', 'arcR']), 'speak: laten solo los arcos');
        assertEq(json(loopFor('think').map(x => [x.layer, x.kind, x.delay])),
            json([['dot1', 'bounce', 0], ['dot2', 'bounce', 150], ['dot3', 'bounce', 300]]), 'think: puntos desfasados 150 ms');
        assert(loopFor('speak').find(x => x.layer === 'arcR').delay > 0, 'speak: los arcos van alternados');
        assert(loopFor('listen').every(x => x.delay === 0), 'listen: los arcos laten a la vez');
        // AR-17 (P8): pensar y hablar, el doble de visibles; escuchar, sin cambios.
        assert(loopFor('think').every(x => x.hop === 0.25), 'think: salto de 0,25 del lado');
        assert(loopFor('speak').every(x => x.scale === 1.3 && x.from === 120), 'speak: pulso a 1,3 desde opacidad 120');
        const ms = loopFor('speak').map(x => x.ms);
        assert(ms.every(Number.isFinite) && ms[0] !== ms[1] && ms[0] % ms[1] !== 0 && ms[1] % ms[0] !== 0,
            'speak: cada arco a su ritmo (ritmo de voz irregular, sin temporizador)');
        assert(loopFor('listen').every(x => x.scale === undefined && x.from === undefined && x.ms === undefined && x.hop === undefined),
            'listen: el pulso de siempre (1,12, 102, 700 ms)');
        const step = (p, layer) => entranceFor(p).find(x => x.layer === layer);
        assertEq(step('alert', 'root')?.kind, 'jump', 'alert: salto');
        assertEq(step('alert', 'badge')?.kind, 'beat', 'alert: la insignia late');
        assertEq(step('alert', 'badge')?.repeat, 3, 'alert: late 3 veces y se queda quieta');
        assertEq(step('muted', 'badge')?.kind, 'pop', 'muted: rebote de la «×»');
        assertEq(step('muted', 'eyeL')?.from, 'eye-l-open.svg', 'muted: el ojo izquierdo se cierra desde abierto');
        assertEq(step('muted', 'eyeR')?.from, 'eye-r-open.svg', 'muted: el ojo derecho se cierra desde abierto');
        assertEq(step('pause', 'z')?.kind, 'float', 'pause: la «z» sube');
        assertEq(step('dizzy', 'root')?.kind, 'sway', 'dizzy: balanceo');
        assertEq(step('dizzy', 'root')?.repeat, 2, 'dizzy: 2 ciclos');
        for (const v of [null, undefined, 'toString', 'constructor', '__proto__', '', 42, {}, ['listen'], ['alert'], 'algo-nuevo']) {
            assertEq(loopFor(v), null, `loopFor(${json(v)}) es null`);
            assertEq(entranceFor(v), null, `entranceFor(${json(v)}) es null`);
        }
        for (const p of LOOPING)
            assert(entranceFor(p) === null, `${p}: bucle sí, golpe no`);
        assertEq(json(loopFor('listen')), json(loopFor('listen')), 'loopFor es estable');

        // moodFor: solo happy, celebrate y wink.
        const MOODS = ['happy', 'celebrate', 'wink'];
        const moodFiles = [];
        for (const n of MOODS) {
            const m = moodFor(n);
            assert(m !== null && typeof m === 'object', `moodFor(${n}) existe`);
            assert(Array.isArray(m.steps) && m.steps.length > 0, `moodFor(${n}): pasos`);
            for (const [layer, file] of Object.entries(m.layers)) {
                assert(LAYERS.includes(layer), `moodFor(${n}): capa conocida ${layer}`);
                assert(file === null || typeof file === 'string', `moodFor(${n}).${layer}: nombre de SVG o null`);
                if (file) moodFiles.push(file);
            }
            for (const st of m.steps)
                assert(st.layer === 'root' || LAYERS.includes(st.layer), `moodFor(${n}): paso en ${st.layer}`);
            assertEq(json(moodFor(n)), json(m), `moodFor(${n}) es estable`);
        }
        assert(moodFor('happy').layers.eyeL && moodFor('happy').layers.eyeR, 'happy: ojos en arco');
        assert(moodFor('happy').layers.blush, 'happy: rubor');
        assertEq(moodFor('happy').steps.find(x => x.layer === 'root')?.kind, 'jump', 'happy: salto');
        assert(moodFor('celebrate').layers.sparks, 'celebrate: destellos');
        assert(moodFor('celebrate').steps.some(x => x.layer === 'sparks'), 'celebrate: los destellos giran');
        assertEq(moodFor('celebrate').steps.find(x => x.layer === 'root')?.kind, 'jump', 'celebrate: salto');
        assertEq(moodFor('wink').layers.eyeL, undefined, 'wink: el ojo izquierdo no cambia');
        assert(moodFor('wink').layers.eyeR, 'wink: el ojo derecho cambia');
        assertEq(moodFor('wink').steps.find(x => x.layer === 'eyeR')?.kind, 'wink', 'wink: el ojo derecho guiña');
        for (const v of ['surprise', 'sorpresa', 'idle', 'listening', 'toString', 'constructor', '__proto__', '', null, undefined, 42, {}, ['happy']])
            assertEq(moodFor(v), null, `moodFor(${json(v)}) es null`);

        // Nadie cambia las tablas desde fuera: cada llamada da objetos nuevos (también los anidados).
        const fresh = (name, call, mutate) => {
            const before = json(call());
            const [a, b] = [call(), call()];
            assert(a !== b, `${name}: dos llamadas dan objetos distintos`);
            mutate(a);
            assertEq(json(call()), before, `${name}: cambiar el resultado no cambia la tabla`);
        };
        fresh('poseFor', () => poseFor(viewOf('speaking')), r => { r.pose = 'x'; r.layers.mouth = 'x'; r.layers.arcL = null; });
        fresh('poseFor(disconnected)', () => poseFor(null), r => { r.layers.body = 'x'; });
        for (const p of LOOPING)
            fresh(`loopFor(${p})`, () => loopFor(p), r => { r[0].delay = 999; r[0].layer = 'mouth'; r.push({layer: 'mouth', kind: 'pulse', delay: 0}); });
        for (const p of ENTER)
            fresh(`entranceFor(${p})`, () => entranceFor(p), r => { r[0].kind = 'x'; r[0].from = 'x'; r.push({layer: 'root', kind: 'x'}); });
        for (const n of MOODS) {
            fresh(`moodFor(${n})`, () => moodFor(n), r => {
                r.layers.mouth = 'x'; r.layers.eyeL = 'x'; r.steps[0].kind = 'x'; r.steps.push({layer: 'root', kind: 'x'});
            });
            assert(moodFor(n).layers !== moodFor(n).layers && moodFor(n).steps[0] !== moodFor(n).steps[0], `moodFor(${n}): anidados nuevos`);
        }
        assert(loopFor('think')[0] !== loopFor('think')[0], 'loopFor: pasos nuevos en cada llamada');
        assert(poseFor(viewOf('idle')).layers !== poseFor(viewOf('idle')).layers, 'poseFor: capas nuevas en cada llamada');

        // Los SVG: cada capa usa su familia, existen, son de 100x100 y los de color de estado son simbólicos.
        const files = new Set(moodFiles);
        const symbolicOf = new Map();
        const use = (where, l, f) => {
            files.add(f);
            symbolicOf.set(f, SYMBOLIC.includes(l));
            assert(FAMILY[l].test(f), `${where}: ${l} usa ${f}, de otra familia`);
        };
        for (const p of POSES) {
            for (const l of LAYERS) {
                if (layersOfPose[p][l] !== null)
                    use(p, l, layersOfPose[p][l]);
            }
        }
        for (const p of ENTER) {
            for (const st of entranceFor(p)) {
                if (st.from !== undefined && st.layer !== 'root') use(`entranceFor(${p})`, st.layer, st.from);
            }
        }
        for (const n of MOODS) {
            for (const [l, f] of Object.entries(moodFor(n).layers)) {
                if (f) use(n, l, f);
            }
        }
        assertEq(files.size, 32, 'se usan 32 SVG distintos');
        for (const f of files) {
            const path = GLib.build_filenamev([charDir, f]);
            assert(/^[a-z0-9-]+\.svg$/.test(f), `${f}: nombre sin rutas ni mayúsculas`);
            assert(isSvg(f), `character/${f} existe`);
            if (!isSvg(f)) continue;
            const svg = readText(path);
            assert(svg.includes('viewBox="0 0 100 100"'), `character/${f}: lienzo de 100x100`);
            assert(!/<script|<image|href=|<text/.test(svg), `character/${f}: sin script, imágenes ni texto`);
            // XML bien formado: GLib.MarkupParser no se puede crear desde GJS; librsvg (el que usa St) sí parsea.
            try {
                GdkPixbuf.Pixbuf.new_from_file_at_size(path, 32, 32);
            } catch (e) {
                assert(false, `character/${f}: SVG mal formado o ilegible (${e.message})`);
            }
            assertEq(f.endsWith('-symbolic.svg'), symbolicOf.get(f), `character/${f}: simbólico solo si es capa de color de estado`);
            if (!symbolicOf.get(f)) continue;
            // Lista blanca: St solo recolorea `fill`; un trazo, una máscara o un estilo se quedarían sin color.
            const tags = [...svg.matchAll(/<\/?([A-Za-z][\w:-]*)/g)].map(m => m[1]);
            assert(tags.every(t => t === 'svg' || t === 'path'), `character/${f}: solo <svg> y <path> (hay ${[...new Set(tags)]})`);
            assert(!/stroke|mask|opacity|url\(|filter|style|<use|clip-path|gradient|class=/i.test(svg), `character/${f}: sin stroke, mask, opacity, url(, filter, style, use, clip-path, gradient ni class`);
            const fills = [...svg.matchAll(/fill="([^"]*)"/g)].map(m => m[1]);
            assert(fills.length > 0 && fills.every(c => /^#[0-9a-fA-F]{6}$/.test(c)), `character/${f}: relleno sólido #rrggbb (hay ${fills})`);
            if (f.startsWith('badge-'))
                assert(/fill-rule="evenodd"/.test(svg), `character/${f}: el signo es un hueco evenodd`);
        }
        // No sobra ninguno sin usar.
        const onDisk = [];
        const cdir = GLib.Dir.open(charDir, 0);
        // avatar.svg y avatar-alert.svg son los compuestos de la ventana (MB-17a): no son capas de la isla, pero
        // tienen que estar y pasan la misma regla que cualquier SVG de character/.
        const COMPOSED = new Set(['avatar.svg', 'avatar-alert.svg']);
        for (let n = cdir.read_name(); n !== null; n = cdir.read_name()) {
            if (!COMPOSED.has(n))
                onDisk.push(n);
        }
        for (const f of COMPOSED) {
            assert(isSvg(f), `character/${f} existe`);
            if (!isSvg(f)) continue;
            const path = GLib.build_filenamev([charDir, f]);
            const svg = readText(path);
            assert(svg.includes('viewBox="0 0 100 100"'), `character/${f}: lienzo de 100x100`);
            assert(!/<script|<image|href=|<text/.test(svg), `character/${f}: sin script, imágenes ni texto`);
            try {
                GdkPixbuf.Pixbuf.new_from_file_at_size(path, 32, 32);
            } catch (e) {
                assert(false, `character/${f}: SVG mal formado o ilegible (${e.message})`);
            }
        }
        cdir.close();
        assertEq(onDisk.length, files.size, 'character/: tantos SVG como se usan');
        for (const f of onDisk)
            assert(files.has(f), `character/${f}: nadie lo nombra`);

        // model.js sigue puro: ni un import, ni GNOME, ni azar, ni reloj.
        const code = stripComments(readText(GLib.build_filenamev([extDir, 'model.js'])));
        assert(!/\bimport\b/.test(code), 'model.js: sin import');
        assert(!/imports\.gi|\bGio\b|\bGLib\b|\bSt\.|\bClutter\b|Math\.random|Date\.now|new Date\(|performance\.now|setTimeout/.test(code),
            'model.js: sin Gio, GLib, St, Clutter, azar ni reloj');
        for (const fn of NEW_FNS)
            assert(new RegExp(`export function ${fn}\\(`).test(code), `model.js: ${fn} es una función exportada`);
    }
}

// MB-17a: los mismos casos que la ventana (crates/dayana-ui/tests/window_view.rs), para que no diverjan.
{
    const {poseFor} = await import('../model.js');
    const unescape = t => t.replace(/\\u([0-9A-Fa-f]{4})/g, (_, h) => String.fromCharCode(parseInt(h, 16)));
    const cases = name => readText(GLib.build_filenamev([dir, name])).split('\n')
        .filter(l => l !== '' && !l.startsWith('#')).map(l => l.split('\t'));
    const providerCases = cases('provider_cases.tsv');
    assert(providerCases.length >= 10, 'provider_cases.tsv: al menos 10 casos');
    for (const [rows, exp] of providerCases) {
        const parsed = rows === 'null' ? null : rows === '[]' ? [] : rows.split(';').map(r => r.split('|').map(unescape));
        assertEq(providerText(parsed), exp === '""' ? '' : exp, `provider_cases.tsv: ${rows}`);
    }
    const LAYERS = ['arcL', 'arcR', 'body', 'blush', 'eyeL', 'eyeR', 'mouth', 'dot1', 'dot2', 'dot3', 'sparks', 'badge', 'z'];
    const poseCases = cases('pose_cases.tsv');
    assertEq(poseCases.length, 10, 'pose_cases.tsv: los 9 estados y sin conexión');
    for (const [state, layers] of poseCases) {
        const view = state === '-' ? viewFor({state: 'idle', owner: null}) : viewFor({state, owner: OWNER});
        const {layers: shown} = poseFor(view);
        assertEq(LAYERS.filter(l => shown[l] !== null).map(l => shown[l]).join(' '), layers, `pose_cases.tsv: ${state}`);
    }
    // MB-17b: los avisos, con los mismos casos que alerts_view de la ventana.
    const alertCases = cases('alerts_cases.tsv');
    assertEq(alertCases.length, 20, 'alerts_cases.tsv: los mismos casos que lee la ventana');
    for (const [rows, raw] of alertCases) {
        const parsed = rows === 'null' ? null : rows === '[]' ? []
            : rows.split(';').map(r => r.split('|').map(unescape)).map(([id, level, text]) => [Number(id), level, text]);
        const v = alertsView(parsed);
        const exp = unescape(raw);
        const what = `alerts_cases.tsv: ${rows.slice(0, 60)}`;
        if (exp === 'sin leer') {
            // La isla, sin la propiedad, no muestra nada (ni contador ni filas) y no es mal formado.
            assert(!v.malformed && v.items.length === 0 && v.badge === null && !v.warn, `${what}: sin leer`);
        } else if (exp === 'ilegible') {
            assert(v.malformed === true && v.items.length === 0 && v.badge === null && !v.warn, `${what}: ilegible`);
        } else if (exp === 'vacío') {
            assert(!v.malformed && v.items.length === 0 && v.badge === null && !v.warn, `${what}: vacío`);
        } else {
            const shown = v.items.map(i => `${i.id}|${i.cls.replace('dayana-alert-', '')}|${i.label}`).join(';');
            assertEq(shown, exp, what);
            assert(!v.malformed, `${what}: no es mal formado`);
            assertEq(v.badge, v.items.length, `${what}: el contador`);
            assertEq(v.warn, exp.includes('|warn|'), `${what}: el ámbar`);
        }
    }
}


// A12b (RF-05.12): las líneas de aviso del demonio salen aparte, arriba y en rojo.
{
    const N = UNTYPED_RECIPIENT_NOTICE;
    let r = splitNotices(`${N} a@x.com\nCompartir doc`);
    assertEq(JSON.stringify(r), JSON.stringify({notices: [`${N} a@x.com`], rest: 'Compartir doc'}), 'A12b: un aviso');
    r = splitNotices(`${N} a@x.com\n${N} b@y.com\nCompartir doc`);
    assertEq(r.notices.length, 2, 'A12b: dos avisos');
    assertEq(r.rest, 'Compartir doc', 'A12b: resto tras dos avisos');
    r = splitNotices('Compartir doc\ncon a@x.com');
    assertEq(r.notices.length, 0, 'A12b: sin aviso');
    assertEq(r.rest, 'Compartir doc\ncon a@x.com', 'A12b: sin aviso, el texto igual');
    // Falso: en el `why` (tras «Dayana dice:») o en medio de la parte del demonio, nunca se destaca.
    const fake = `Compartir doc\n\nDayana dice: hola\n${N} eve@x.com`;
    r = splitNotices(fake);
    assertEq(r.notices.length, 0, 'A12b: aviso falso en el why');
    assertEq(r.rest, fake, 'A12b: el aviso falso queda en el detalle');
    r = splitNotices(`Dayana dice: x\n${N} eve@x.com`);
    assertEq(r.notices.length, 0, 'A12b: why sin parte del demonio');
    const v = approvalView([7, 'normal', 'Compartir', `${N} a@x.com\nCompartir doc`, 100, false], 0, 0);
    assertEq(JSON.stringify(v.notices), JSON.stringify([`${N} a@x.com`]), 'A12b: approvalView lleva los avisos');
    assertEq(v.detailText, 'Compartir doc', 'A12b: approvalView, detalle sin el aviso');
    assert(v.approvable, 'A12b: sigue aprobable');
    const w = approvalView([7, 'normal', 'Compartir', 'Compartir doc', 100, false], 0, 0);
    assertEq(w.notices.length, 0, 'A12b: sin aviso, lista vacía');
    // BAJO: el prefijo a mitad de una línea no se destaca.
    r = splitNotices(`Compartir con ${N} eve@x.com`);
    assertEq(r.notices.length, 0, 'A12b: prefijo a mitad de línea');
    // MEDIO 1: como mucho 3 avisos y una línea con el resto.
    const ten = Array.from({length: 10}, (_, i) => `${N} u${i}@x.com`);
    let l = noticeLines(ten);
    assertEq(l.length, 4, 'A12b: 10 avisos, 3 y el resto');
    assertEq(l[3], 'y 7 más: ábrela en la ventana', 'A12b: la línea del resto');
    assertEq(JSON.stringify(l.slice(0, 3)), JSON.stringify(ten.slice(0, 3)), 'A12b: los 3 primeros');
    assertEq(JSON.stringify(noticeLines(ten.slice(0, 3))), JSON.stringify(ten.slice(0, 3)), 'A12b: 3 avisos, sin resto');
    assertEq(noticeLines([]).length, 0, 'A12b: sin avisos');
    const many = approvalView([7, 'normal', 'Compartir', `${ten.join('\n')}\nCompartir doc`, 100, false], 0, 0);
    assertEq(many.warnLines.length, 4, 'A12b: approvalView recorta');
    assertEq(many.notices.length, 10, 'A12b: approvalView guarda todos');
    // MEDIO 2: solo avisos es «sin detalle», no aprobable.
    const only = approvalView([7, 'normal', 'Compartir', `${N} a@x.com\n${N} b@y.com`, 100, false], 0, 0);
    assertEq(only.detailText, '', 'A12b: solo avisos, sin resto');
    assert(!only.approvable, 'A12b: solo avisos no se aprueba');
    assertEq(only.notice, 'Sin detalle que revisar: ábrela en la ventana', 'A12b: solo avisos, aviso fijo');
    // MEDIO 3: el nombre accesible, y sin restos de la tarjeta anterior.
    assertEq(accessibleNameFor(v), `Compartir. ${N} a@x.com`, 'A12b: nombre con aviso');
    assertEq(accessibleNameFor(w), 'Compartir', 'A12b: nombre sin aviso tras uno con aviso');
    assertEq(accessibleNameFor(many), `Compartir. ${many.warnLines.join('. ')}`, 'A12b: nombre con el recorte');
}

// W-P8 (RF-06.12): daemon.js lee la propiedad IslandPosition (s) y la entrega a la isla.
{
    const d = stripComments(srcOf['daemon.js']);
    assertEq((d.match(/<property name="IslandPosition" type="s" access="read"\/>/g) ?? []).length, 1,
        'daemon.js (W-P8): una propiedad IslandPosition (s, read) en el XML');
    assert(/islandPosition:\s*this\._prop\('IslandPosition',\s*'s'\)/.test(d),
        "daemon.js (W-P8): _emit() entrega islandPosition con this._prop('IslandPosition', 's')");
}

// W-P8 (G2): un reinicio del demonio (null/undefined) no mueve la isla; un texto desconocido es 'top'.
for (const current of ['top', 'right', 'bottom', 'left']) {
    for (const raw of [null, undefined, 3])
        assertEq(JSON.stringify(nextIslandPosition(current, raw)), JSON.stringify({position: current, unknown: false}),
            `nextIslandPosition(${current}, ${raw}) se queda`);
    assertEq(JSON.stringify(nextIslandPosition(current, 'left')), JSON.stringify({position: 'left', unknown: false}),
        `nextIslandPosition(${current}, 'left')`);
    for (const raw of ['', 'bogus', 'TOP'])
        assertEq(JSON.stringify(nextIslandPosition(current, raw)), JSON.stringify({position: 'top', unknown: true}),
            `nextIslandPosition(${current}, ${JSON.stringify(raw)}) es top y desconocido`);
}

// W-P8 (G2): la píldora queda anclada y el panel crece hacia dentro; el actor solo se mueve si no cabe.
{
    const wa = {x: 0, y: 32, width: 1920, height: 1048};
    const pill = {width: 400, height: 40};
    const at = (position, height) => {
        const p = islandPlacement(wa, pill, {width: 400, height}, position);
        return `${p.x} ${p.y}`;
    };
    // Arriba: el panel crece hacia abajo y la y no cambia.
    assertEq(at('top', 40), '760 40', 'top plegada');
    assertEq(at('top', 300), '760 40', 'top desplegada: misma y');
    // Abajo: el borde inferior del actor sigue a 8 px del área (1080 - 8) al crecer: la píldora no se mueve.
    assertEq(at('bottom', 40), '760 1032', 'bottom plegada');
    assertEq(at('bottom', 300), '760 772', 'bottom desplegada: el panel crece hacia arriba');
    // A un lado, con un panel que cabe: la y es la de la píldora centrada.
    assertEq(at('left', 40), '8 536', 'left plegada');
    assertEq(at('left', 300), '8 536', 'left desplegada: misma y');
    assertEq(at('right', 300), '1512 536', 'right desplegada: misma y');
    // A un lado, con un panel que no cabe por abajo: sube lo justo (1080 - 8 - 600 = 472).
    assertEq(at('right', 600), '1512 472', 'right: sube lo justo');
    assertEq(at('left', 600), '8 472', 'left: sube lo justo');
    // Más alto que el área: arriba del todo con el margen, en cualquier posición.
    for (const position of ['top', 'right', 'bottom', 'left'])
        assertEq(at(position, 1100).split(' ')[1], '40', `${position}: más alto que el área`);
}

if (failures > 0) {
    console.error(`${failures} fallo(s)`);
    System.exit(1);
}
print('model.test.js: todo bien');
