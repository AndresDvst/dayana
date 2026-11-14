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

if (failures > 0) {
    console.error(`${failures} fallo(s)`);
    System.exit(1);
}
print('model.test.js: todo bien');
