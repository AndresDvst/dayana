// W-P5 tanda 3 (RF-06.9, RF-06.4, RF-05, D-60, ADR-74): el color de acento en la isla.
// Se ejecuta con: gjs -m extension/dayana@andresdvst.github.io/tests/accent.test.js
//
// Contrato que fija esta prueba para model.js (todo con #RRGGBB, el acento de salida en mayúsculas):
//   accentFor(bg, accent) -> '#RRGGBB'   como accent_for de dayana-common (tests/accent_cases.tsv)
//   GNOME_ACCENTS                         los 9 nombres de accent-color -> paleta de libadwaita
//   nextAccent(current, raw) -> {accent, unknown}   como nextIslandPosition
//   accentToApply(accent, highContrast, systemHex) -> '#RRGGBB' | null   como accent_to_apply de Rust
//   lookup(table, key)                    búsqueda propia de la tabla (sin __proto__ ni constructor)
//   poseColor(pose, layer, accent)        tercer argumento nuevo ('#RRGGBB' | null)
//   glowStyle(accent) -> string | null    el halo del personaje
// No se prueba aquí (no hay St en la VPS): island.js (accent-color / high-contrast de Gio.Settings y su
// desconexión en disable()) ni character.js (repintar al cambiar el acento): `needs real test`.
import GLib from 'gi://GLib';
import System from 'system';
import * as model from '../model.js';

let failures = 0;
const fail = msg => {
    failures++;
    console.error(`FALLO: ${msg}`);
};
const check = (actual, expected, msg) => {
    if (JSON.stringify(actual) !== JSON.stringify(expected))
        fail(`${msg}: esperado ${JSON.stringify(expected)}, obtenido ${JSON.stringify(actual)}`);
};

// Una función que aún no existe es un fallo claro, no un error de importación que tapa las demás.
const call = (name, ...args) => {
    if (typeof model[name] !== 'function') {
        fail(`model.js no exporta la función ${name}`);
        return undefined;
    }
    return model[name](...args);
};

const dir = GLib.path_get_dirname(GLib.filename_from_uri(import.meta.url)[0]);
const readText = path => new TextDecoder().decode(GLib.file_get_contents(path)[1]);
const VIOLET = '#A78BFA';

// 1. accentFor: la misma tabla que lee crates/dayana-common (accent_for). Aquí los comentarios son «# ».
{
    const rows = readText(GLib.build_filenamev([dir, 'accent_cases.tsv'])).split('\n')
        .filter(l => l !== '' && !l.startsWith('# ')).map(l => l.split('\t'));
    check(rows.length, 13, 'accent_cases.tsv: 13 filas de datos');
    for (const [bg, accent, want] of rows)
        check(call('accentFor', bg, accent), want, `accentFor(${bg}, ${accent})`);
}

// 2. La paleta de libadwaita para los 9 nombres de org.gnome.desktop.interface accent-color: la misma tabla
// que lee la ventana (crates/dayana-ui/tests/accent_view.rs contra adw::AccentColor).
{
    const rows = readText(GLib.build_filenamev([dir, 'gnome_accents.tsv'])).split('\n')
        .filter(l => l !== '' && !l.startsWith('# ')).map(l => l.split('\t'));
    check(rows.length, 9, 'gnome_accents.tsv: 9 filas de datos');
    check(Object.fromEntries(Object.entries(model.GNOME_ACCENTS ?? {})), Object.fromEntries(rows), 'GNOME_ACCENTS');
}

// 3. nextAccent: sin texto se queda; «system» y #RRGGBB válidos entran (en mayúsculas); lo demás, no.
for (const current of [null, 'system', '#3584E4']) {
    for (const raw of [null, undefined])
        check(call('nextAccent', current, raw), {accent: current, unknown: false}, `nextAccent(${current}, ${raw}) se queda`);
    check(call('nextAccent', current, 'system'), {accent: 'system', unknown: false}, `nextAccent(${current}, 'system')`);
    check(call('nextAccent', current, '#E62D42'), {accent: '#E62D42', unknown: false}, `nextAccent(${current}, '#E62D42')`);
    check(call('nextAccent', current, '#e62d42'), {accent: '#E62D42', unknown: false}, `nextAccent(${current}, '#e62d42') en mayúsculas`);
    for (const raw of ['red', '#FFF', 'System', '#A78BFA;', 'url(x)', '', '#GGGGGG', ' #A78BFA', '#A78BFA\n', 3, {}])
        check(call('nextAccent', current, raw), {accent: current, unknown: true}, `nextAccent(${current}, ${JSON.stringify(raw)}) se queda y es desconocido`);
}

// 4. accentToApply: la misma tabla que lee view/accent.rs (accent_to_apply). "-" es null.
{
    const rows = readText(GLib.build_filenamev([dir, 'accent_apply_cases.tsv'])).split('\n')
        .filter(l => l !== '' && !l.startsWith('# ')).map(l => l.split('\t'));
    check(rows.length, 12, 'accent_apply_cases.tsv: 12 filas de datos');
    const orNull = v => v === '-' ? null : v;
    for (const [accent, hc, system, want] of rows)
        check(call('accentToApply', orNull(accent), hc === '1', orNull(system)), orNull(want),
            `accentToApply(${accent}, ${hc}, ${system})`);
}
check(call('accentToApply', undefined, false, '#3584E4'), null, 'accentToApply: acento undefined');
// Un nombre de GNOME que no conocemos no llega a hex: la búsqueda da null y cae al violeta (nada que aplicar).
for (const name of ['nope', '', null, undefined, 'BLUE', 'constructor', '__proto__', 'toString', 'hasOwnProperty'])
    check(call('accentToApply', 'system', false, call('lookup', model.GNOME_ACCENTS, name)), null,
        `lookup + accentToApply: system con nombre ${JSON.stringify(name)} cae al violeta`);
check(call('lookup', model.GNOME_ACCENTS, 'blue'), '#3584E4', 'lookup(GNOME_ACCENTS, blue)');
// La caché de iconos teñidos depende de que la clave cambie con el color.
check(model.tintKey('arcL', '#3584E4') !== model.tintKey('arcL', '#A78BFA'), true, 'tintKey cambia con el color');

// 5. poseColor con acento: las posturas activas y los destellos lo siguen (a 4,5:1 sobre el #000 de la isla).
{
    const fixed = call('accentFor', '#000000', '#1E3A8A');
    if (fixed === '#1E3A8A')
        fail('accentFor(#000000, #1E3A8A) debería aclarar el acento para llegar a 4,5:1');
    for (const accent of ['#3584E4', '#1E3A8A', '#FFFFFF']) {
        const want = call('accentFor', '#000000', accent);
        for (const pose of ['rest', 'listen', 'think', 'speak']) {
            for (const layer of ['body', 'arcL', 'badge', 'sparks'])
                check(model.poseColor(pose, layer, accent), want, `poseColor(${pose}, ${layer}, ${accent})`);
        }
        check(model.poseColor('alert', 'body', accent), '#F5B547', `poseColor alert con ${accent}: ámbar`);
        check(model.poseColor('dizzy', 'body', accent), '#F87171', `poseColor dizzy con ${accent}: rojo`);
        check(model.poseColor('alert', 'sparks', accent), want, `poseColor alert/sparks con ${accent}: destellos en el acento`);
        for (const bad of ['inventada', 'toString', undefined, null])
            check(model.poseColor(bad, 'body', accent), '#A1A1AA', `poseColor ${bad} con ${accent}: gris`);
    }
    // Sin acento (null o sin tercer argumento) es el resultado de hoy.
    for (const args of [[], [null]]) {
        check(model.poseColor('rest', 'body', ...args), VIOLET, `poseColor rest sin acento (${args.length} extra)`);
        check(model.poseColor('speak', 'sparks', ...args), VIOLET, 'poseColor destellos sin acento');
        check(model.poseColor('alert', 'body', ...args), '#F5B547', 'poseColor alert sin acento');
        check(model.poseColor('nada', 'body', ...args), '#A1A1AA', 'poseColor desconocida sin acento');
    }
}

// 6. glowStyle: el halo del personaje; null deja el de stylesheet.css (violeta).
for (const bad of [null, undefined, '', '#FFF', 'red', 'system', '#A78BFA;', '#A78BFA}', 'url(x)', '#GGGGGG', 3, {}])
    check(call('glowStyle', bad), null, `glowStyle(${JSON.stringify(bad)}) es null`);
check(call('glowStyle', '#A78BFA'),
    'background-color: rgba(167, 139, 250, 0.18); box-shadow: 0 0 6px 2px rgba(167, 139, 250, 0.45);', 'glowStyle(violeta)');
check(call('glowStyle', '#3584E4'),
    'background-color: rgba(53, 132, 228, 0.18); box-shadow: 0 0 6px 2px rgba(53, 132, 228, 0.45);', 'glowStyle(#3584E4)');
{
    const s = call('glowStyle', '#000000') ?? '';
    check((s.match(/;/g) ?? []).length, 2, 'glowStyle: solo dos «;»');
    if (s === '' || /[}{]|url\(|#/.test(s))
        fail(`glowStyle(#000000): salida insegura o vacía: ${JSON.stringify(s)}`);
}

// 7. «Aprobar» (RF-05) no sigue el acento: su fondo es #A78BFA en stylesheet.css (lo fija a11y.test.js,
// con el 7:1) y la isla solo cambia el halo con glowStyle, que nunca nombra el botón.
{
    const css = readText(GLib.build_filenamev([dir, '..', 'stylesheet.css']));
    const yes = css.match(/\.dayana-button-yes \{([^}]*)\}/)?.[1] ?? '';
    check(yes.match(/background-color:\s*(#[0-9a-fA-F]{6})/)?.[1]?.toUpperCase(), VIOLET, 'Aprobar: fondo fijo #A78BFA');
    if (/glow|var\(--accent/i.test(yes))
        fail('Aprobar: no puede seguir el acento');
}

// 8. Contrato D-Bus: daemon.js lee la propiedad Accent (s) y la entrega a la isla.
{
    const d = readText(GLib.build_filenamev([dir, '..', 'daemon.js'])).replace(/\/\*[\s\S]*?\*\/|^\s*\/\/.*$/gm, '');
    check((d.match(/<property name="Accent" type="s" access="read"\/>/g) ?? []).length, 1,
        'daemon.js: una propiedad Accent (s, read) en el XML');
    if (!/accent:\s*this\._prop\('Accent',\s*'s'\)/.test(d))
        fail("daemon.js: _emit() no entrega accent con this._prop('Accent', 's')");
}

if (failures > 0) {
    console.error(`${failures} fallo(s)`);
    System.exit(1);
}
print('accent.test.js: todo bien');
