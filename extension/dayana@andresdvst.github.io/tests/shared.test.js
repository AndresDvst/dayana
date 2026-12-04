// Casos compartidos con la ventana (crates/dayana-ui/tests/shared_cases.rs): state_color_cases.tsv y
// unsafe_char_cases.tsv. Se ejecuta con: gjs -m extension/dayana@andresdvst.github.io/tests/shared.test.js
import GLib from 'gi://GLib';
import System from 'system';
import {viewFor, poseFor, poseColor, transcriptText, UNTYPED_RECIPIENT_NOTICE} from '../model.js';
import {islandOrigin, islandPositionFor, ISLAND_POSITIONS} from '../model.js';

const dir = GLib.path_get_dirname(GLib.filename_from_uri(import.meta.url)[0]);
const decoder = new TextDecoder();
const cases = name => decoder.decode(GLib.file_get_contents(GLib.build_filenamev([dir, name]))[1]).split('\n')
    .filter(l => l !== '' && !l.startsWith('#')).map(l => l.split('\t'));

let failures = 0;
const check = (actual, expected, msg) => {
    if (actual !== expected) {
        failures++;
        console.error(`FALLO: ${msg}: ${JSON.stringify(actual)} != ${JSON.stringify(expected)}`);
    }
};

// Colores: el estado `-` es sin dueño en el bus; `bogus`, un estado que la isla no conoce.
const colorCases = cases('state_color_cases.tsv');
check(colorCases.length, 11, 'state_color_cases.tsv: los 9 estados, «-» y «bogus»');
for (const [state, color] of colorCases) {
    const view = state === '-' ? viewFor({state: null, owner: null}) : viewFor({state, owner: ':1.1'});
    check(poseColor(poseFor(view).pose, 'body'), color, `color de ${state}`);
}

// Saneado, como strip_unsafe de Rust: lo `space` de la tabla pasa a un espacio, lo `drop` se quita y lo seguro
// queda tal cual. \n y \t son `space`: Rust los conserva, pero la isla es de una sola línea y los pasa a espacio.
const unsafeAt = cp => transcriptText(String.fromCodePoint(cp)) !== String.fromCodePoint(cp);
const hex = c => `U+${c.toString(16).toUpperCase().padStart(4, '0')}`;
const spaceOrDrop = [];
const checkKind = (c, kind, what) => {
    const got = transcriptText(`a${String.fromCodePoint(c)}b`);
    if (got !== (kind === 'space' ? 'a b' : 'ab'))
        spaceOrDrop.push(`${hex(c)} ${kind} (${what}) da ${JSON.stringify(got)}`);
};
const cp = t => parseInt(t.slice(2), 16);
const ranges = [];
for (const [what, kind] of cases('unsafe_char_cases.tsv')) {
    // Como shared_cases.rs: una errata en la clase o un rango «safe» no pasan por drop.
    check(['safe', 'space', 'drop'].includes(kind), true, `${what}: clase desconocida «${kind}»`);
    if (what.includes('-')) {
        check(kind === 'safe', false, `${what}: un rango solo puede ser space o drop`);
        const [a, b] = what.split('-');
        ranges.push([cp(a), cp(b)]);
        for (let c = cp(a); c <= cp(b); c++)
            checkKind(c, kind, what);
    } else {
        check(unsafeAt(cp(what)), kind !== 'safe', `${what} (${kind})`);
        if (kind !== 'safe')
            checkKind(cp(what), kind, what);
    }
}
check(spaceOrDrop.length, 0, `espacio frente a quitar, ${spaceOrDrop.length} casos; los primeros: ${spaceOrDrop.slice(0, 8).join('; ')}`);
const wrong = [];
for (let c = 0; c <= 0x10FFFF; c++) {
    if (c >= 0xD800 && c <= 0xDFFF)
        continue;
    const listed = ranges.some(([a, b]) => c >= a && c <= b);
    if (unsafeAt(c) !== listed)
        wrong.push(`${hex(c)} (la isla dice ${unsafeAt(c)})`);
}
check(wrong.length, 0, `la isla y unsafe_char_cases.tsv divergen: ${wrong.join(', ')}`);

// A12b: el prefijo del aviso es el mismo en la isla, la ventana y el demonio.
const untyped = cases('untyped_notice.tsv');
check(untyped.length, 1, 'untyped_notice.tsv: una línea');
check(UNTYPED_RECIPIENT_NOTICE, untyped[0][0], 'UNTYPED_RECIPIENT_NOTICE de la isla');

// W-P8 (RF-06.12): la posición de la isla, la misma tabla que lee crates/dayana-common/tests/island_origin.rs.
// islandOrigin(workArea{x,y,width,height}, size{width,height}, position) -> {x, y}.
check(JSON.stringify(ISLAND_POSITIONS), JSON.stringify(cases('island_position_names.tsv').map(r => r[0])),
    'ISLAND_POSITIONS y island_position_names.tsv');
for (const raw of [undefined, null, '', 'bogus', 'TOP', 3])
    check(islandPositionFor(raw), 'top', `islandPositionFor(${JSON.stringify(raw)})`);
for (const name of ISLAND_POSITIONS)
    check(islandPositionFor(name), name, `islandPositionFor('${name}')`);
const originCases = cases('island_origin_cases.tsv');
check(originCases.length, 29, 'island_origin_cases.tsv: 29 casos');
for (const [position, wa, sz, want] of originCases) {
    const [x, y, width, height] = wa.split(' ').map(Number);
    const [w, h] = sz.split(' ').map(Number);
    const got = islandOrigin({x, y, width, height}, {width: w, height: h}, islandPositionFor(position));
    check(`${got.x} ${got.y}`, want, `islandOrigin ${position || '(vacío)'} ${wa} / ${sz}`);
}

if (failures > 0) {
    console.error(`${failures} fallos`);
    System.exit(1);
}
print('shared.test.js: todo bien');
