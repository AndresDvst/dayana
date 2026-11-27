// Casos compartidos con la ventana (crates/dayana-ui/tests/shared_cases.rs): state_color_cases.tsv y
// unsafe_char_cases.tsv. Se ejecuta con: gjs -m extension/dayana@andresdvst.github.io/tests/shared.test.js
import GLib from 'gi://GLib';
import System from 'system';
import {viewFor, poseFor, poseColor, transcriptText, UNTYPED_RECIPIENT_NOTICE} from '../model.js';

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

// Saneado: transcriptText sustituye lo inseguro por un espacio; un carácter seguro queda tal cual.
const unsafeAt = cp => transcriptText(String.fromCodePoint(cp)) !== String.fromCodePoint(cp);
const cp = t => parseInt(t.slice(2), 16);
const ranges = [];
for (const [what, kind] of cases('unsafe_char_cases.tsv')) {
    if (what.includes('-')) {
        const [a, b] = what.split('-');
        ranges.push([cp(a), cp(b)]);
    } else {
        check(unsafeAt(cp(what)), kind === 'unsafe', `${what} (${kind})`);
    }
}
const wrong = [];
for (let c = 0; c <= 0x10FFFF; c++) {
    if (c >= 0xD800 && c <= 0xDFFF)
        continue;
    const listed = ranges.some(([a, b]) => c >= a && c <= b);
    if (unsafeAt(c) !== listed)
        wrong.push(`U+${c.toString(16).toUpperCase().padStart(4, '0')} (la isla dice ${unsafeAt(c)})`);
}
check(wrong.length, 0, `la isla y unsafe_char_cases.tsv divergen: ${wrong.join(', ')}`);

// A12b: el prefijo del aviso es el mismo en la isla, la ventana y el demonio.
const untyped = cases('untyped_notice.tsv');
check(untyped.length, 1, 'untyped_notice.tsv: una línea');
check(UNTYPED_RECIPIENT_NOTICE, untyped[0][0], 'UNTYPED_RECIPIENT_NOTICE de la isla');

if (failures > 0) {
    console.error(`${failures} fallos`);
    System.exit(1);
}
print('shared.test.js: todo bien');
