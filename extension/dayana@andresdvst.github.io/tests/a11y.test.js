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

if (failures > 0) {
    console.error(`${failures} fallo(s)`);
    System.exit(1);
}
print('a11y.test.js: todo bien');
