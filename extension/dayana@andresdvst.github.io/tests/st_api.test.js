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

// W-P8 (RF-06.12, ADR-76): la posición de la isla. island.js no se carga en la VPS (no hay St): se lee el código.
{
    const isl = read('island.js').replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '');
    const head = isl.search(/^ {4}_reposition\(\) \{$/m);
    if (head < 0) {
        fail('island.js: no se encontró _reposition()');
    } else {
        const rest = isl.slice(head + 1);
        const body = rest.slice(0, rest.search(/^ {4}\S.*\{$/m) > 0 ? rest.search(/^ {4}\S.*\{$/m) : rest.length);
        if (!/islandPlacement\(/.test(body))
            fail('island.js: _reposition() no usa islandPlacement() (la píldora anclada, el panel hacia dentro)');
        if (!/this\._position/.test(body))
            fail('island.js: _reposition() no usa this._position');
        if (!/this\._pill\.get_preferred_height\(/.test(body))
            fail('island.js: _reposition() no mide el alto de la píldora');
        if (!/Main\.layoutManager\.getWorkAreaForMonitor\(/.test(body))
            fail('island.js: _reposition() no usa getWorkAreaForMonitor (el área de trabajo, no el monitor entero)');
        if (/Main\.panel\.height/.test(body))
            fail('island.js: _reposition() sigue sumando Main.panel.height; el área de trabajo ya lo descuenta');
    }
    // Recoloca también al cambiar el alto (el panel desplegado cambia el tamaño del actor), diferido como el ancho.
    if (!/_connect\(this\._actor,\s*'notify::height'/.test(isl))
        fail("island.js: no recoloca con 'notify::height' del actor");
    if ((isl.match(/Meta\.LaterType\.BEFORE_REDRAW/g) ?? []).length !== 1)
        fail('island.js: el recolocado por ancho y alto comparte un solo BEFORE_REDRAW diferido');
    // El cambio del área de trabajo: «workareas-changed» es de MetaDisplay (global.display), no de Main.layoutManager
    // (conectarla ahí lanzaría «No signal» en enable() y la isla no aparecería: lección ISLA48).
    if (/Main\.layoutManager\.connect\('workareas-changed'/.test(isl))
        fail("island.js: 'workareas-changed' no es una señal de Main.layoutManager (es de global.display)");
    if (!/this\._workareasId\s*=\s*global\.display\.connect\('workareas-changed'/.test(isl))
        fail("island.js: no guarda en _workareasId la conexión a 'workareas-changed' de global.display");
    if (!/this\._workareasId\s*=\s*0;/.test(isl))
        fail('island.js: _workareasId no empieza en 0 (ni se pone a 0 al desconectar)');
    const destroy = isl.slice(isl.search(/^ {4}destroy\(\) \{$/m));
    if (!/if\s*\(this\._workareasId\)\s*global\.display\.disconnect\(this\._workareasId\)/.test(destroy))
        fail('island.js: destroy() no desconecta _workareasId de global.display solo si no es 0');
    if (!/nextIslandPosition\(this\._position,\s*props\.islandPosition\)/.test(isl))
        fail('island.js: _update() no decide la posición con nextIslandPosition(this._position, props.islandPosition)');
    // Abajo, el panel va encima de la píldora y se despliega desde abajo (pivote (0.5, 1)).
    const apply = isl.slice(isl.search(/^ {4}_applyPosition\(\) \{$/m));
    if (!/^ {4}_applyPosition\(\) \{$/m.test(isl))
        fail('island.js: falta _applyPosition()');
    else if (!/set_child_below_sibling\(this\._panel,\s*this\._pill\)/.test(apply) ||
        !/set_child_above_sibling\(this\._panel,\s*this\._pill\)/.test(apply) ||
        !/set_pivot_point\(0\.5,\s*bottom \? 1 : 0\)/.test(apply))
        fail('island.js: _applyPosition() no pone el panel encima de la píldora (pivote abajo) en bottom');
}

if (failures > 0) {
    console.error(`${failures} fallo(s)`);
    System.exit(1);
}
print('st_api.test.js: todo bien');
