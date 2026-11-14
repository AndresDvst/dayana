// Pruebas de F4-U01 (fase RED): model.js puro y metadata.json.
// Se ejecuta con: gjs -m extension/dayana@andresdvst.github.io/tests/model.test.js
//
// Contrato que fija esta prueba (el implementador debe seguirlo):
//   export function viewFor({state, owner}, now) -> {label, cssClass, unknown?}
//   cssClass = 'dayana-' + estado con guiones (paused_locked -> 'dayana-paused-locked').
//   Desconocido -> cssClass 'dayana-unknown' y unknown: true.
//   Sin dueño en el bus (owner null) -> 'Desconectada' / 'dayana-disconnected'.
import GLib from 'gi://GLib';
import System from 'system';
import {viewFor} from '../model.js';
import {buttonsFor, providerText, errorText, animates, transcriptText} from '../model.js';
import {panelFor, providersMalformed} from '../model.js';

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
const NOW = 1000;

// 1. Tabla de los 8 estados.
const table = [
    ['idle', 'Dayana', 'dayana-idle'],
    ['listening', 'Escuchando', 'dayana-listening'],
    ['thinking', 'Pensando', 'dayana-thinking'],
    ['approval', 'Esperando aprobación', 'dayana-approval'],
    ['speaking', 'Hablando', 'dayana-speaking'],
    ['muted', 'Silenciada', 'dayana-muted'],
    ['paused_locked', 'En pausa', 'dayana-paused-locked'],
    ['deaf', 'Micrófono sin audio', 'dayana-deaf'],
];
for (const [state, label, cssClass] of table) {
    const v = viewFor({state, owner: OWNER}, NOW);
    assertEq(v.label, label, `etiqueta de ${state}`);
    assertEq(v.cssClass, cssClass, `cssClass de ${state}`);
    assert(!v.unknown, `${state} no es desconocido`);
}
assertEq(new Set(table.map(([s]) => viewFor({state: s, owner: OWNER}, NOW).cssClass)).size, 8,
    'las 8 cssClass son distintas');

// 2. Estado desconocido.
const unk = viewFor({state: 'algo-nuevo', owner: OWNER}, NOW);
assertEq(unk.cssClass, 'dayana-unknown', 'cssClass de estado desconocido');
assertEq(unk.unknown, true, 'unknown: true');

// 3. Sin dueño: Desconectada, sea cual sea el estado.
for (const state of [...table.map(([s]) => s), 'algo-nuevo']) {
    const v = viewFor({state, owner: null}, NOW);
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
        return viewFor(props, NOW);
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
const conn = viewFor({state: null, owner: OWNER}, NOW);
assertEq(conn.label, 'Conectando…', 'state null: etiqueta');
assertEq(conn.cssClass, 'dayana-connecting', 'state null: cssClass');
assert(!conn.unknown, 'state null no es desconocido');

// 8. owner undefined y Desconectada no desconocida.
const undef = viewFor({state: 'idle', owner: undefined}, NOW);
assertEq(undef.label, 'Desconectada', 'owner undefined: etiqueta');
assertEq(undef.cssClass, 'dayana-disconnected', 'owner undefined: cssClass');
assert(!viewFor({state: 'algo-nuevo', owner: null}, NOW).unknown, 'Desconectada no es desconocida');

// 9. Fallo del bus: gana a todo lo demás.
for (const owner of [null, OWNER]) {
    const v = viewFor({state: 'idle', owner, busError: true}, NOW);
    assertEq(v.label, 'Sin conexión con el bus', `busError con owner ${owner}: etiqueta`);
    assertEq(v.cssClass, 'dayana-bus-error', `busError con owner ${owner}: cssClass`);
    assert(!v.unknown, 'busError no es desconocido');
}

// 10. CSS: cada cssClass posible tiene su color de punto.
const css = readText(GLib.build_filenamev([extDir, 'stylesheet.css']));
const allClasses = [
    ...table.map(([, , c]) => c),
    'dayana-unknown', 'dayana-disconnected', 'dayana-connecting', 'dayana-bus-error',
];
for (const c of allClasses)
    assert(new RegExp(`\\.${c}\\s+\\.dayana-dot\\s*\\{`).test(css), `regla .${c} .dayana-dot en stylesheet.css`);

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
    ['primero ok', [ok, ['aistudio', 'g', 'ok']], 'Usando vertex'],
    ['salta el que enfría', [cool, ok], 'Usando vertex'],
    ['ninguno ok', [cool, ['vertex', 'm', 'sin clave']], 'nvidia: enfriando (5 min)'],
    ['vacío', [], 'Sin proveedores'],
    ['no array', undefined, 'Proveedores: estado ilegible'],
    ['null', null, ''],
    ['texto', '<s>', 'Proveedores: estado ilegible'],
    ['objeto', {}, 'Proveedores: estado ilegible'],
    ['ok (lento) no es activo', [['nvidia', 'm', 'ok (lento)'], ok], 'Usando vertex'],
    ['solo ok (lento)', [['nvidia', 'm', 'ok (lento)']], 'nvidia: ok (lento)'],
    ['salto de línea saneado', [['nv\nidia', 'm', 'enfriando\n(5 min)']], 'nv idia: enfriando (5 min)'],
    ['campo largo recortado', [['p'.repeat(100), 'm', 'ok']], `Usando ${'p'.repeat(39)}…`],
    ['bidi saneado', [['a\u202Eb', 'm', 'ok']], 'Usando a b'],
    ['mal formadas ignoradas', [null, 'x', ['a', 'b'], ['a', 'b', 3], ['a', 'b', 'c', 'd'], {}, ok], 'Usando vertex'],
    ['solo mal formadas', [null, ['a'], [1, 2, 3]], 'Proveedores: estado ilegible'],
    ['mal formada antes de no-ok', [['x'], cool], 'nvidia: enfriando (5 min)'],
]) {
    try {
        assertEq(providerText(rows), exp, `providerText: ${name}`);
    } catch (e) {
        assert(false, `providerText lanzó en ${name}: ${e.message}`);
    }
}

// 13. errorText.
// Contrato: errorText(nombreDBus) -> 'No autorizado' si es AccessDenied; si no, 'Dayana no respondió'.
assertEq(errorText('org.freedesktop.DBus.Error.AccessDenied'), 'No autorizado', 'errorText AccessDenied');
for (const n of ['org.freedesktop.DBus.Error.NoReply', 'org.freedesktop.DBus.Error.ServiceUnknown', '', undefined, null, 42])
    assertEq(errorText(n), 'Dayana no respondió', `errorText de ${String(n)}`);

// 14. animates.
// Contrato: animates(state) recibe el ESTADO (string del bus), no la vista.
//   true solo con listening, thinking y speaking; false con todo lo demás.
for (const [s, exp] of [
    ['listening', true], ['thinking', true], ['speaking', true],
    ['idle', false], ['muted', false], ['deaf', false], ['paused_locked', false], ['approval', false],
    ['algo-nuevo', false], ['toString', false], [null, false], [undefined, false], ['Desconectada', false],
])
    assertEq(animates(s), exp, `animates(${String(s)})`);

// 15. transcriptText.
// Contrato: transcriptText(t) -> string saneado para la etiqueta.
//   No string -> ''. Cada carácter de control se sustituye por un espacio, para no pegar palabras.
//   Longitud <= 500 se deja igual; si no, los primeros 499 caracteres + '…' (total 500).
assertEq(transcriptText('hola mundo'), 'hola mundo', 'transcriptText normal');
assertEq(transcriptText('a\nb\u0007c\td'), 'a b c d', 'transcriptText sin control');
assertEq(transcriptText('hola\nmundo'), 'hola mundo', 'transcriptText no pega palabras');
assertEq(transcriptText('con espacio y ñ 😀'), 'con espacio y ñ 😀', 'transcriptText conserva espacios y Unicode');
for (const t of [undefined, null, 42, {}, ['a']])
    assertEq(transcriptText(t), '', `transcriptText de ${JSON.stringify(t)}`);
assertEq(transcriptText('x'.repeat(500)), 'x'.repeat(500), 'transcriptText de 500 intacto');
const long = transcriptText('y'.repeat(600));
assertEq(long.length, 500, 'transcriptText de 600: longitud 500');
assertEq(long, 'y'.repeat(499) + '…', 'transcriptText de 600: termina en …');

// 16. transcriptText: formato y separadores también van a espacio; el corte no parte un emoji.
assertEq(transcriptText('a\u202Eb'), 'a b', 'transcriptText sin U+202E');
assertEq(transcriptText('a\u200Bb'), 'a b', 'transcriptText sin U+200B');
assertEq(transcriptText('a\u2028b\u2029c'), 'a b c', 'transcriptText sin U+2028/U+2029');
const emoji = transcriptText('😀'.repeat(600));
assertEq([...emoji].length, 500, 'emoji largo: 500 puntos de código');
assertEq(emoji, '😀'.repeat(499) + '…', 'emoji largo: corta sin partir el par');
assert(!/[\uD800-\uDBFF](?![\uDC00-\uDFFF])/.test(emoji), 'emoji largo: sin sustituto suelto');
const huge = transcriptText('z'.repeat(5_000_000));
assertEq(huge, 'z'.repeat(499) + '…', 'texto de MB: recortado');
assertEq(transcriptText('😀'.repeat(500)), '😀'.repeat(500), '500 emoji: intacto');

// 17. providersMalformed: aviso de la isla.
for (const [name, rows, exp] of [
    ['null (sin leer)', null, false], ['vacío', [], false], ['bien', [ok, cool], false],
    ['undefined', undefined, true], ['texto', '<s>', true], ['objeto', {}, true],
    ['una mal formada', [ok, ['a']], true],
])
    assertEq(providersMalformed(rows), exp, `providersMalformed: ${name}`);

// 18. viewFor: solo null es «Conectando…»; undefined es desconocido.
const und = viewFor({state: undefined, owner: OWNER}, NOW);
assertEq(und.label, 'Estado desconocido', 'state undefined: etiqueta');
assertEq(und.unknown, true, 'state undefined: unknown');

// 19. panelFor.
// Contrato: panelFor({state, owner, busError, transcript, providers}) ->
//   {transcript, transcriptVisible, provider, providerVisible, providerWarn, buttons, pulse, statusText}.
const live = panelFor({state: 'thinking', owner: OWNER, transcript: 'hola\nmundo', providers: [ok]});
assertEq(live.transcript, 'hola mundo', 'panelFor: transcript saneado');
assertEq(live.transcriptVisible, true, 'panelFor: transcript visible');
assertEq(live.provider, 'Usando vertex', 'panelFor: proveedor');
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

if (failures > 0) {
    console.error(`${failures} fallo(s)`);
    System.exit(1);
}
print('model.test.js: todo bien');
