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
const [ok, bytes] = GLib.file_get_contents(GLib.build_filenamev([GLib.path_get_dirname(dir), 'island.js']));
assert(ok, 'se pudo leer island.js');
const src = new TextDecoder().decode(bytes);
const roles = [...src.matchAll(/Atk\.Role\.([A-Z_]+)/g)].map(m => m[1]);
assert(roles.includes('STATUSBAR'), 'island.js usa Atk.Role.STATUSBAR');
for (const r of roles)
    assert(Atk.Role[r] !== undefined, `Atk.Role.${r} existe`);

if (failures > 0) {
    console.error(`${failures} fallo(s)`);
    System.exit(1);
}
print('a11y.test.js: todo bien');
