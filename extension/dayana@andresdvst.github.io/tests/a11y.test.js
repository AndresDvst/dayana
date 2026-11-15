// Prueba aparte de la accesibilidad de la isla: importa Atk, que model.test.js no puede (es puro).
// Se ejecuta con: gjs -m extension/dayana@andresdvst.github.io/tests/a11y.test.js
import Atk from 'gi://Atk?version=1.0';
import GLib from 'gi://GLib';
import System from 'system';

let failures = 0;
function assert(cond, msg) {
    if (!cond) {
        failures++;
        console.error(`FALLO: ${msg}`);
    }
}

// Un nombre de rol que no existe da undefined y deja el rol en INVALID sin avisar.
assert(Atk.Role.STATUSBAR !== undefined, 'Atk.Role.STATUSBAR existe');

const dir = GLib.path_get_dirname(GLib.filename_from_uri(import.meta.url)[0]);
function rolesIn(file) {
    const [ok, bytes] = GLib.file_get_contents(GLib.build_filenamev([GLib.path_get_dirname(dir), file]));
    assert(ok, `se pudo leer ${file}`);
    return [...new TextDecoder().decode(bytes).matchAll(/Atk\.Role\.([A-Z_]+)/g)].map(m => m[1]);
}
const roles = {island: rolesIn('island.js'), card: rolesIn('card.js')};
assert(roles.island.includes('STATUSBAR'), 'island.js usa Atk.Role.STATUSBAR');
assert(roles.card.includes('ALERT'), 'card.js usa Atk.Role.ALERT en la tarjeta');
assert(roles.card.includes('FILLER'), 'card.js usa Atk.Role.FILLER en el icono');
for (const [file, list] of Object.entries(roles)) {
    for (const r of list)
        assert(Atk.Role[r] !== undefined, `${file}.js: Atk.Role.${r} existe`);
}

// F4-U11: el punto de «Voz no disponible» usa el mismo gris que «Silenciada» (#a1a1a6), no el verde
// de reposo ni de escucha. #5a5a5f no vale: sobre la píldora oscura queda en ≈3:1, en el límite.
const [okCss, css] = GLib.file_get_contents(GLib.build_filenamev([GLib.path_get_dirname(dir), 'stylesheet.css']));
const rule = new TextDecoder().decode(css).match(/\.dayana-voice-off \.dayana-dot \{ background-color: (#[0-9a-fA-F]{6})/);
assert(okCss && rule !== null, 'stylesheet.css tiene la regla .dayana-voice-off .dayana-dot');
assert(rule !== null && rule[1].toLowerCase() === '#a1a1a6', 'voice_off es gris');

// F5-U02: la × de cada aviso tiene nombre accesible «Descartar aviso: <texto recortado>» (el label de alertsView).
const islandSrc = new TextDecoder().decode(GLib.file_get_contents(GLib.build_filenamev([GLib.path_get_dirname(dir), 'island.js']))[1]);
assert(/accessible_name:\s*`Descartar aviso: \$\{[^}]*label[^}]*\}`/.test(islandSrc),
    'island.js: la × se llama «Descartar aviso: <label>»');
// G2 de U02 (M4): el nombre va en el mismo `new St.Button({…})` que la ×, y se puede enfocar con el teclado.
const xButton = [...islandSrc.matchAll(/new St\.Button\(\{([\s\S]*?)\}\);/g)].map(m => m[1])
    .find(b => /'dayana-button dayana-alert-x'/.test(b));
assert(xButton !== undefined, 'island.js: la × es un new St.Button({…}) con dayana-alert-x');
assert(/can_focus: true/.test(xButton ?? ''), 'island.js: la × se puede enfocar');
assert(/accessible_name: `Descartar aviso: \$\{item\.label\}`/.test(xButton ?? ''), 'island.js: el nombre accesible va en la ×');

// F5-U10: el botón de Meet es un new St.Button({…}) con dayana-meet-button, enfocable y con nombre accesible.
const meetBtn = [...islandSrc.matchAll(/new St\.Button\(\{([\s\S]*?)\}\);/g)].map(m => m[1])
    .find(b => /'dayana-button dayana-meet-button'/.test(b));
assert(meetBtn !== undefined, 'island.js: el botón de Meet es un new St.Button({…}) con dayana-meet-button');
assert(/can_focus: true/.test(meetBtn ?? ''), 'island.js: el botón de Meet se puede enfocar');
assert(/accessible_name:/.test(meetBtn ?? ''), 'island.js: el botón de Meet tiene accessible_name');

if (failures > 0) {
    console.error(`${failures} fallo(s)`);
    System.exit(1);
}
print('a11y.test.js: todo bien');
