// ISLA48 (G3 en el PC, 2026-11-27): comprobación estática de APIs de St/Clutter que rompen en GNOME 48.
// El hijo de un St.ScrollView debe ser StScrollable (St.BoxLayout o St.Viewport); un St.Label lanza
// «cannot convert to StScrollable» y la isla no arranca. En la VPS no hay St: se lee el código fuente.
// Se ejecuta con: gjs -m extension/dayana@andresdvst.github.io/tests/st_api.test.js
// Con un argumento, lee los .js de ese directorio en vez del de la extensión (para probar el RED).
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import System from 'system';

const dir = ARGV[0] ?? GLib.path_get_dirname(GLib.path_get_dirname(GLib.filename_from_uri(import.meta.url)[0]));
let failures = 0;
function fail(msg) {
    failures++;
    console.error(`FALLA: ${msg}`);
}
function read(name) {
    const [, bytes] = GLib.file_get_contents(GLib.build_filenamev([dir, name]));
    return new TextDecoder().decode(bytes);
}

const files = [];
const en = Gio.File.new_for_path(dir).enumerate_children('standard::name', Gio.FileQueryInfoFlags.NONE, null);
for (let info = en.next_file(null); info !== null; info = en.next_file(null)) {
    if (info.get_name().endsWith('.js'))
        files.push(info.get_name());
}
en.close(null);
if (!files.includes('card.js') || !files.includes('extension.js'))
    fail(`no se encontraron card.js y extension.js en ${dir}`);

let scrollCount = 0;
let checkedChildren = 0;
for (const f of files) {
    const src = read(f);
    const scrolls = [...src.matchAll(/([\w.$]+)\s*=\s*new St\.ScrollView\b/g)].map(m => m[1]);
    scrollCount += scrolls.length;
    // shortcut: sin ámbitos, se indexa por nombre de variable; mejorar si hay dos variables con el mismo nombre y distinto tipo
    const ctor = new Map([...src.matchAll(/([\w.$]+)\s*=\s*new (St\.\w+)/g)].map(m => [m[1], m[2]]));
    for (const s of scrolls) {
        const esc = s.replace(/[.$]/g, '\\$&');
        // Se captura el argumento entero hasta el `)` de cierre de la línea, para no aceptar llamadas.
        for (const m of src.matchAll(new RegExp(`${esc}\\.(set_child|add_child)\\((.*)\\);?\\s*$`, 'gm'))) {
            checkedChildren++;
            const arg = m[2].trim();
            const c = /^[\w.$]+$/.test(arg) ? ctor.get(arg) : undefined;
            if (c !== 'St.BoxLayout' && c !== 'St.Viewport')
                fail(`${f}: ${s}.${m[1]}(${arg}) con ${c ?? 'origen desconocido'}; hace falta St.BoxLayout o St.Viewport`);
        }
    }
    for (const [re, what] of [[/add_actor\(/, 'add_actor('], [/\bClutter\.Color\b/, 'Clutter.Color'], [/\bClutter\.Image\b/, 'Clutter.Image']]) {
        if (re.test(src))
            fail(`${f}: usa ${what}, retirado en GNOME 46-48`);
    }
}
if (scrollCount === 0)
    fail('no se encontró ningún new St.ScrollView (¿se movió la tarjeta?)');
if (checkedChildren === 0)
    fail('no se comprobó ningún set_child/add_child de un ScrollView');

// El catch de enable() relanza: si lo traga, GNOME deja la extensión ACTIVE sin isla (G3 2026-11-27).
const ext = read('extension.js');
const enable = ext.match(/enable\(\)\s*\{[\s\S]*?catch\s*\((\w+)\)\s*\{([\s\S]*?)\n {4}\}/);
if (enable === null)
    fail('extension.js: no se encontró el catch de enable()');
else if (!new RegExp(`\\bthrow\\s+${enable[1]}\\b`).test(enable[2]))
    fail('extension.js: el catch de enable() no vuelve a lanzar el error');

if (failures > 0) {
    console.error(`${failures} fallo(s)`);
    System.exit(1);
}
print('st_api.test.js: todo bien');
