// Prueba aparte de la accesibilidad de la isla: importa Atk, que model.test.js no puede (es puro).
// Se ejecuta con: gjs -m extension/dayana@andresdvst.github.io/tests/a11y.test.js
//
// MB-15 (fase RED): la isla como tarjeta (ADR-46) y la pista de voz honesta (ADR-47 §6). RF-06.8, RF-05.4.
// Contrato para el implementador:
//   stylesheet.css: la regla `.dayana-button-yes { ... }` (sin pseudoclase) lleva `background-color: #A78BFA`
//     y `color: #0E0E10`; el contraste entre ambos, leído del CSS real, es >= 7:1. La barra de caducidad
//     (`.dayana-card-fill`) sigue en ámbar #ffb020.
//   island.js: la × de cada aviso (el St.Button con 'dayana-alert-x') lleva `label: 'Entendido'`. Su
//     accessible_name pasa a «Entendido: <texto>», como en la ventana (MB-17b; decisión del orquestador).
//   model.js exporta, sin St ni Gio:
//     VOICE_HINT -> string, igual que `pub const VOICE_HINT` de crates/dayana-ui/src/view/conversation.rs
//       (se lee de ese archivo, no se copia).
//     heardState(previous, state) -> string | null. Como heard_state de Rust: `thinking` y `approval` tapan
//       a la voz en State y devuelven `previous`; otro estado de STATES se devuelve tal cual; un estado
//       desconocido, no string o null -> null (no se sabe).
//     voiceHint(heard, meet, kind) -> VOICE_HINT o ''. Como voice_hint_visible de Rust: VOICE_HINT solo si
//       kind === 'normal' Y meet es la propiedad Meet cruda (sxu) con meet[0] en {'off','disabled'} (null,
//       forma mala, 'recording', 'finishing' o cualquier otro -> '') Y heard en idle, listening, thinking,
//       approval o speaking (muted, paused_locked, deaf, voice_off, null o desconocido -> '').
//   island.js: la pista de la tarjeta sale de voiceHint(heardState(...), props.meet, view.kind) y se actualiza con
//     cada State/Meet (guarda el último `heard` entre actualizaciones). Ya no pinta view.hint.
//   Sin prueba aquí (para el implementador y gnome-shell-reviewer): personaje de 32 px en la cabecera de la
//     tarjeta, esquinas de 28 px, quitar .dayana-dot cuando se cierre el `shortcut:` de stylesheet.css.
//   approvalView().hint ('o di «sí» / «no» si la voz está activa') se quitó en GREEN; model.test.js (F4-U03)
//     fija ahora que no existe.
import Atk from 'gi://Atk?version=1.0';
import GLib from 'gi://GLib';
import System from 'system';
import * as model from '../model.js';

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

// F4-U11: «Voz no disponible» va en gris, como «Silenciada», no en el color de reposo ni de escucha.
// MB-15: el punto ya no existe; el gris es el del personaje (poseColor), que sustituye al punto.
const offPose = model.poseFor(model.viewFor({state: 'voice_off', owner: ':1.1'})).pose;
const offColor = model.poseColor(offPose, 'badge')?.toLowerCase();
assert(offColor === model.poseColor(model.poseFor(model.viewFor({state: 'muted', owner: ':1.1'})).pose, 'badge')?.toLowerCase(),
    'voice_off: el mismo gris que muted');
for (const s of ['idle', 'listening'])
    assert(offColor !== model.poseColor(model.poseFor(model.viewFor({state: s, owner: ':1.1'})).pose, 'badge')?.toLowerCase(),
        `voice_off: no usa el color de ${s}`);
assert(offColor === '#a1a1aa', 'voice_off es gris');

// F5-U02: el botón de cada aviso tiene nombre accesible «Entendido: <texto recortado>» (el label de
// alertsView). MB-15: antes «Descartar aviso: …»; ahora como en la ventana (MB-17b).
const islandSrc = new TextDecoder().decode(GLib.file_get_contents(GLib.build_filenamev([GLib.path_get_dirname(dir), 'island.js']))[1]);
assert(/accessible_name:\s*`Entendido: \$\{[^}]*label[^}]*\}`/.test(islandSrc),
    'island.js: el botón del aviso se llama «Entendido: <label>»');
// G2 de U02 (M4): el nombre va en el mismo `new St.Button({…})` que la ×, y se puede enfocar con el teclado.
const xButton = [...islandSrc.matchAll(/new St\.Button\(\{([\s\S]*?)\}\);/g)].map(m => m[1])
    .find(b => /'dayana-button dayana-alert-x'/.test(b));
assert(xButton !== undefined, 'island.js: la × es un new St.Button({…}) con dayana-alert-x');
assert(/can_focus: true/.test(xButton ?? ''), 'island.js: la × se puede enfocar');
assert(/accessible_name: `Entendido: \$\{item\.label\}`/.test(xButton ?? ''), 'island.js: el nombre accesible va en el botón del aviso');

// F5-U10: el botón de Meet es un new St.Button({…}) con dayana-meet-button, enfocable y con nombre accesible.
const meetBtn = [...islandSrc.matchAll(/new St\.Button\(\{([\s\S]*?)\}\);/g)].map(m => m[1])
    .find(b => /'dayana-button dayana-meet-button'/.test(b));
assert(meetBtn !== undefined, 'island.js: el botón de Meet es un new St.Button({…}) con dayana-meet-button');
assert(/can_focus: true/.test(meetBtn ?? ''), 'island.js: el botón de Meet se puede enfocar');
assert(/accessible_name:/.test(meetBtn ?? ''), 'island.js: el botón de Meet tiene accessible_name');

// ---- MB-15 ----
const text = file => new TextDecoder().decode(GLib.file_get_contents(GLib.build_filenamev([GLib.path_get_dirname(dir), file]))[1]);
const cssSrc = text('stylesheet.css');
const cardSrc = text('card.js');

// Contraste WCAG 2.x de #RRGGBB.
const lum = hex => {
    const [r, g, b] = [1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16) / 255)
        .map(c => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a, b) => (Math.max(lum(a), lum(b)) + 0.05) / (Math.min(lum(a), lum(b)) + 0.05);

// Aprobar: acento con texto oscuro, >= 7:1, del CSS real.
const yes = cssSrc.match(/\.dayana-button-yes \{([^}]*)\}/)?.[1] ?? '';
const yesBg = yes.match(/background-color:\s*(#[0-9a-fA-F]{6})/)?.[1];
const yesFg = yes.match(/(?<![-\w])color:\s*(#[0-9a-fA-F]{6})/)?.[1];
assert(yesBg?.toLowerCase() === '#a78bfa', `Aprobar: fondo #A78BFA (hoy ${yesBg})`);
assert(yesFg?.toLowerCase() === '#0e0e10', `Aprobar: texto #0E0E10 (hoy ${yesFg})`);
assert(yesBg && yesFg && contrast(yesBg, yesFg) >= 7, `Aprobar: contraste >= 7:1 (hoy ${yesBg && yesFg ? contrast(yesBg, yesFg).toFixed(2) : 'sin colores'})`);

// La barra de caducidad sigue ámbar (es el color del estado).
assertEqCss(cssSrc.match(/\.dayana-card-fill \{[^}]*background-color:\s*(#[0-9a-fA-F]{6})/)?.[1], '#ffb020', 'la barra de caducidad es ámbar');
function assertEqCss(a, e, m) { assert(a?.toLowerCase() === e, `${m}: esperado ${e}, obtenido ${a}`); }

// Todos los botones de la isla y de la tarjeta tienen nombre accesible.
for (const [file, src] of [['island.js', islandSrc], ['card.js', cardSrc]]) {
    const blocks = [...src.matchAll(/new St\.Button\(\{([\s\S]*?)\}\);/g)].map(m => m[1]);
    assert(blocks.length > 0, `${file}: hay botones`);
    // La píldora y los botones del panel reciben el nombre al actualizarse (island.js), no al crearse.
    const late = b => file === 'island.js' && (/'dayana-pill'/.test(b) && /this\._pill\.accessible_name = /.test(src) ||
        /style_class: 'dayana-button',/.test(b) && /button\.accessible_name = b\.label/.test(src));
    blocks.forEach((b, i) => assert(/accessible_name:/.test(b) || late(b), `${file}: el botón ${i + 1} tiene accessible_name`));
}
assert(/accessible_name: 'Aprobar'/.test(cardSrc) && /accessible_name: 'Rechazar'/.test(cardSrc), 'card.js: Aprobar y Rechazar con nombre');

// «Entendido» en los avisos (la × pasa a ser un botón con texto).
assert(/label:\s*'Entendido'/.test(xButton ?? ''), 'island.js: el botón de cada aviso dice «Entendido»');

// Regla de RF-05 que no debe romperse: sudo sin botones; un detalle recortado no deja Aprobar (correo largo
// de MC.6); Aprobar solo tras 1 s.
const T = 1_000_000, EXP = T / 1000 + 120;
const card = (kind, detail) => [7, kind, 'Enviar correo', detail, EXP];
assert(model.approvalView(card('sudo', 'sudo apt install x'), T, T)?.buttons === false, 'sudo: sin botones');
const longMail = model.approvalView(card('normal', `Para: ${'a'.repeat(400)}@example.com`), T, T);
assert(longMail?.truncated === true && longMail.approvable === false, 'detalle recortado: no es aprobable');
assert(model.answerFor(card('normal', `Para: ${'a'.repeat(400)}@example.com`), true, T + 5000, T, model.approvalKey(card('normal', `Para: ${'a'.repeat(400)}@example.com`), ':1.1'), ':1.1') === null,
    'detalle recortado: Aprobar no responde ni tras 5 s');
const ok = card('normal', 'Para: ana@example.com');
const key = model.approvalKey(ok, ':1.1');
assert(model.answerFor(ok, true, T + 999, T, key, ':1.1') === null, 'Aprobar antes de 1 s: nada');
assert(model.answerFor(ok, true, T + 1000, T, key, ':1.1')?.method === 'approve', 'Aprobar a 1 s: approve');

// Pista de voz: el mismo texto y la misma regla que la ventana.
const rs = GLib.build_filenamev([dir, '..', '..', '..', 'crates', 'dayana-ui', 'src', 'view', 'conversation.rs']);
const rsHint = new TextDecoder().decode(GLib.file_get_contents(rs)[1]).match(/pub const VOICE_HINT: &str = "([^"]*)";/)?.[1];
assert(rsHint !== undefined, 'conversation.rs: VOICE_HINT');
assert(typeof model.VOICE_HINT === 'string' && model.VOICE_HINT === rsHint, `model.js: VOICE_HINT igual que la ventana (${rsHint})`);
assert(typeof model.heardState === 'function' && typeof model.voiceHint === 'function', 'model.js exporta heardState y voiceHint');
if (typeof model.heardState === 'function' && typeof model.voiceHint === 'function') {
    const {heardState: hs, voiceHint: vh, VOICE_HINT: H} = model;
    // heardState: tabla de heard_state de Rust.
    assert(hs('muted', 'approval') === 'muted', 'heardState: approval conserva muted');
    assert(hs('idle', 'thinking') === 'idle', 'heardState: thinking conserva idle');
    assert(hs(null, 'approval') === null, 'heardState: approval sin previo -> null');
    assert(hs('idle', 'muted') === 'muted', 'heardState: muted manda');
    assert(hs('idle', 'algo-nuevo') === null && hs('idle', null) === null && hs('idle', 42) === null, 'heardState: desconocido -> null');
    // voiceHint: tabla de voice_hint_visible de Rust.
    const M = s => [s, 0, 0];
    for (const heard of ['idle', 'listening', 'thinking', 'approval', 'speaking'])
        for (const meet of ['off', 'disabled'])
            assert(vh(heard, M(meet), 'normal') === H, `pista visible: ${heard}/${meet}`);
    const hidden = [
        ['idle', M('recording'), 'normal'], ['idle', M('finishing'), 'normal'], ['idle', M('raro'), 'normal'],
        ['idle', null, 'normal'], ['idle', 'off', 'normal'], ['idle', [], 'normal'],
        ['idle', M('off'), 'sudo'], ['idle', M('off'), 'unknown'], ['idle', M('off'), null], ['idle', M('off'), undefined],
        ['muted', M('off'), 'normal'], ['paused_locked', M('off'), 'normal'], ['deaf', M('off'), 'normal'],
        ['voice_off', M('off'), 'normal'], [null, M('off'), 'normal'], ['raro', M('off'), 'normal'],
    ];
    for (const [heard, meet, kind] of hidden)
        assert(vh(heard, meet, kind) === '', `pista oculta: ${heard}/${JSON.stringify(meet)}/${kind}`);
}
assert(/voiceHint\(/.test(islandSrc) && /heardState\(/.test(islandSrc), 'island.js usa heardState y voiceHint');

if (failures > 0) {
    console.error(`${failures} fallo(s)`);
    System.exit(1);
}
print('a11y.test.js: todo bien');
