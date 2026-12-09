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
//     VOICE_HINT -> string, igual que `pub const VOICE_HINT` de crates/dayana-common/src/ui_text.rs
//       (se lee de ese archivo, no se copia).
//     heardState(previous, state) -> string | null. Como heard_state de Rust: `thinking` y `approval` tapan
//       a la voz en State y devuelven `previous`; otro estado de STATES se devuelve tal cual; un estado
//       desconocido, no string o null -> null (no se sabe).
//     voiceHint(heard, meet, kind, voiceOk) -> VOICE_HINT o ''. Como voice_hint_visible de Rust: VOICE_HINT solo si
//       kind === 'normal' Y meet es la propiedad Meet cruda (sxu) con meet[0] en {'off','disabled'} (null,
//       forma mala, 'recording', 'finishing' o cualquier otro -> '') Y heard en idle, listening, thinking,
//       approval o speaking (muted, paused_locked, deaf, voice_off, null o desconocido -> '').
//   island.js: la pista de la tarjeta sale de voiceHint(heardState(...), props.meet, card.kind, card.voiceOk) y se actualiza con
//     cada State/Meet (guarda el último `heard` entre actualizaciones). Ya no pinta view.hint.
//   Sin prueba aquí (para el implementador y gnome-shell-reviewer): personaje de 32 px en la cabecera de la
//     tarjeta, esquinas de 28 px.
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
// El cuerpo de un método de clase (de su firma al `}` de 4 espacios), para las aserciones de fuente.
const body = (src, name) => src.match(new RegExp(`\\n    ${name}\\([^)]*\\) \\{\\n([\\s\\S]*?)\\n    \\}\\n`))?.[1] ?? '';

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

// Regla de RF-05 que no debe romperse (PN3): sudo sin botones; Aprobar exige ver el final del detalle
// (seenEnd === true) y 1 s de espera. Un detalle que cabe en 16 KiB es aprobable; el límite es verlo
// entero con desplazamiento, no que quepa de golpe. El «no» no necesita ver el final.
const T = 1_000_000, EXP = T / 1000 + 120;
const card = (kind, detail) => [7, kind, 'Enviar correo', detail, EXP, true];
assert(model.approvalView(card('sudo', 'sudo apt install x'), T, T)?.buttons === false, 'sudo: sin botones');
const ok = card('normal', 'Para: ana@example.com');
const key = model.approvalKey(ok, ':1.1');
assert(model.approvalView(ok, T, T)?.approvable === true, 'ok: aprobable (cabe en 16 KiB)');
// Aprobar antes de 1 s: nada (con o sin seenEnd).
assert(model.answerFor(ok, true, T + 999, T, key, ':1.1', true) === null, 'Aprobar antes de 1 s: nada');
// A 1 s pero sin ver el final: nada (PN3, ADR-60). seenEnd false, undefined o truthy-distinto-de-true.
assert(model.answerFor(ok, true, T + 1000, T, key, ':1.1', false) === null, 'Aprobar a 1 s sin ver el final: nada');
assert(model.answerFor(ok, true, T + 1000, T, key, ':1.1', undefined) === null, 'Aprobar a 1 s con seenEnd undefined: nada');
assert(model.answerFor(ok, true, T + 1000, T, key, ':1.1', 1) === null, 'Aprobar a 1 s con seenEnd 1: nada');
// A 1 s y con el final visto: approve (PN3).
assert(model.answerFor(ok, true, T + 1000, T, key, ':1.1', true)?.method === 'approve', 'Aprobar a 1 s viendo el final: approve');
// El «no» no necesita ver el final.
assert(model.answerFor(ok, false, T + 1000, T, key, ':1.1', false)?.method === 'reject', 'Rechazar a 1 s sin ver el final: reject');
assert(model.approvalView(ok, T, T)?.voiceOk === true, 'approvalView lleva voiceOk (MB-15v)');
assert(/get voiceOk\(\)/.test(cardSrc), 'card.js: getter voiceOk junto a kind (MB-15v)');

// PN3: el detalle es un St.ScrollView enfocable con una sola etiqueta que envuelve (line_wrap), no
// seis etiquetas fijas. Orden de foco: detalle → Rechazar → Aprobar → «ver en la ventana» (la fila
// de botones se inserta antes que _open).
// ALTO 2 (G2 ronda 1): line_wrap/line_wrap_mode/ellipsize van en clutter_text (St.Label no los tiene);
// ALTO 3: se usa set_child, no add_actor (retirado en GNOME Shell reciente).
assert(/new St\.ScrollView\(\{[\s\S]*?can_focus:\s*true[\s\S]*?\}/.test(cardSrc), 'card.js: el detalle es un St.ScrollView con can_focus dentro del objeto');
assert(/hscrollbar_policy:\s*St\.PolicyType\.NEVER/.test(cardSrc), 'card.js: el ScrollView sin barra horizontal (hscrollbar_policy NEVER)');
assert(/this\._detailLabel\.clutter_text\.line_wrap\s*=\s*true/.test(cardSrc), 'card.js: line_wrap va en clutter_text (ALTO 2)');
assert(/this\._detailLabel\.clutter_text\.line_wrap_mode\s*=\s*Pango\.WrapMode\.WORD_CHAR/.test(cardSrc), 'card.js: line_wrap_mode va en clutter_text (ALTO 2)');
assert(/this\._detailLabel\.clutter_text\.ellipsize\s*=\s*Pango\.EllipsizeMode\.NONE/.test(cardSrc), 'card.js: ellipsize va en clutter_text (ALTO 2)');
// ISLA48: la etiqueta va en un St.BoxLayout (StScrollable) y ese es el hijo del ScrollView.
assert(/scrollBox\.add_child\(this\._detailLabel\)/.test(cardSrc) && /this\._scroll\.set_child\(scrollBox\)/.test(cardSrc), 'card.js: el detalle va en un St.BoxLayout puesto con set_child (ALTO 3, ISLA48)');
assert(!/add_actor\(/.test(cardSrc), 'card.js: sin add_actor (ALTO 3, retirado en GS reciente)');
assert(!/add_actor\(/.test(islandSrc), 'island.js: sin add_actor (ALTO 3)');
assert(/accessible_name:\s*'Detalle de la aprobación'/.test(cardSrc), 'card.js: el ScrollView lleva accessible_name (MEDIO a11y)');
assert(/this\._scroll\.accessible_role\s*=\s*Atk\.Role\.SCROLL_PANE/.test(cardSrc), 'card.js: el ScrollView lleva rol SCROLL_PANE (MEDIO a11y)');
// MEDIO ronda 1: _measured invalida el «visto» tras show; vadjustment.value = 0 al cambiar de texto.
assert(/this\._measured\s*=\s*false/.test(cardSrc), 'card.js: _measured se resetea (show/_reset)');
assert(/this\._measured\s*=\s*true/.test(cardSrc), 'card.js: _measured se pone a true (changed/idle)');
assert(/this\._scroll\.vadjustment\.value\s*=\s*0/.test(cardSrc), 'card.js: vadjustment.value = 0 al cambiar de aprobación');
// card.js usa seenAll y SCROLL_HINT (importadas de model.js).
assert(/import\s*\{[^}]*\bseenAll\b[^}]*\}\s*from\s*'\.\/model\.js'/.test(cardSrc), 'card.js importa seenAll de model.js');
assert(/import\s*\{[^}]*\bSCROLL_HINT\b[^}]*\}\s*from\s*'\.\/model\.js'/.test(cardSrc), 'card.js importa SCROLL_HINT de model.js');
// _reset y destroy sueltan los handlers del ScrollView (_scrollId, _changedId, _keyId).
for (const m of ['_reset', 'destroy']) {
    const b = body(cardSrc, m);
    assert(/this\._scrollId/.test(b), `card.js ${m}: suelta _scrollId`);
    assert(/this\._changedId/.test(b), `card.js ${m}: suelta _changedId`);
    assert(/this\._keyId/.test(b), `card.js ${m}: suelta _keyId`);
}
assert(/insert_child_below\(\s*row,\s*this\._open\s*\)/.test(cardSrc), 'card.js: la fila de botones va antes que «ver en la ventana» (orden de foco)');

// PN3 ALTO ronda 2 (pr-test-analyzer): la guarda _measured sí se prueba. Sin esto, quitarla deja dar
// por visto el final con el ajuste de la tarjeta anterior (RF-05.4).
// model.js exporta measured (decisión pura «page > 0 y mapeado»), igual que seenAll.
assert(typeof model.measured === 'function', 'model.js exporta measured (PN3 ronda 2)');
assert(/import\s*\{[^}]*\bmeasured\b[^}]*\}\s*from\s*'\.\/model\.js'/.test(cardSrc), 'card.js importa measured de model.js');
// seenEnd hace `if (!this._measured) return false` ANTES de seenAll (sin la guarda, la mutación pasa).
assert(/get\s+seenEnd\(\)\s*\{[\s\S]*?if\s*\(\s*!this\._measured\s*\)\s*return false/.test(cardSrc), 'card.js: seenEnd devuelve false si !_measured antes de seenAll');
// show() y _reset ponen this._measured = false (invalida el visto al cambiar de aprobación).
assert((cardSrc.match(/this\._measured\s*=\s*false/g) ?? []).length >= 2, 'card.js: _measured = false en show y _reset (>= 2)');
assert(/this\._measured\s*=\s*false/.test(body(cardSrc, 'show')), 'card.js show: _measured = false');
assert(/this\._measured\s*=\s*false/.test(body(cardSrc, '_reset')), 'card.js _reset: _measured = false');
// show() programa la comprobación SIN depender de una señal: llama a _scheduleRefresh() (idle),
// no a _refreshYes() síncrono. Sin esto, si no llega changed/notify::value, _measured queda false.
assert(/this\._scheduleRefresh\(\)/.test(body(cardSrc, 'show')), 'card.js show: programa _scheduleRefresh (idle, no _refreshYes síncrono)');
assert(!/this\._refreshYes\(\)/.test(body(cardSrc, 'show')), 'card.js show: sin _refreshYes síncrono (va por idle)');
// _measured = true va condicionado a measured(page_size, mapped) (page > 0 internamente en model.js,
// probado en model.test.js 30c). Sin esto, el idle pondría true antes del relayout (ajuste viejo).
assert(/this\._measured\s*=\s*true/.test(cardSrc), 'card.js: existe _measured = true');
const measureBody = body(cardSrc, '_measureAndRefresh');
assert(/measured\(\s*adj\.page_size/.test(measureBody), 'card.js: _measureAndRefresh usa measured(adj.page_size, ...)');
assert(/this\._measured\s*=\s*true/.test(measureBody), 'card.js: _measured = true dentro de _measureAndRefresh (condicionado a measured)');
// notify::mapped conectado: si la isla está plegada al llegar la aprobación, el idle no mide (no
// mapeado); al desplegarse, notify::mapped reprograma. Sin esto, Aprobar queda inerte hasta otra señal.
assert(/notify::mapped/.test(cardSrc), 'card.js: conecta notify::mapped (reintenta la medición al mostrarse)');
// destroy y _reset sueltan _mappedId (el handler de notify::mapped), como ya sueltan los otros.
for (const m of ['_reset', 'destroy']) {
    const b = body(cardSrc, m);
    assert(/this\._mappedId/.test(b), `card.js ${m}: suelta _mappedId`);
}

// Pista de voz: el mismo texto y la misma regla que la ventana.
const rs = GLib.build_filenamev([dir, '..', '..', '..', 'crates', 'dayana-common', 'src', 'ui_text.rs']);
const rsHint = new TextDecoder().decode(GLib.file_get_contents(rs)[1]).match(/pub const VOICE_HINT: &str = "([^"]*)";/)?.[1];
assert(rsHint !== undefined, 'ui_text.rs: VOICE_HINT');
assert(typeof model.VOICE_HINT === 'string' && model.VOICE_HINT === rsHint, `model.js: VOICE_HINT igual que la ventana (${rsHint})`);
assert(typeof model.heardState === 'function' && typeof model.voiceHint === 'function', 'model.js exporta heardState y voiceHint');

// #139: el aviso de falta de memoria es el mismo texto que la ventana y la voz.
const rsNoMem = new TextDecoder().decode(GLib.file_get_contents(rs)[1]).match(/pub const NO_MEMORY: &str = "([^"]*)";/)?.[1];
assert(rsNoMem !== undefined, 'ui_text.rs: NO_MEMORY');
assert(model.NO_MEMORY === rsNoMem, `model.js: NO_MEMORY igual que ui_text.rs (${rsNoMem})`);
assert(model.isNoMemory(rsNoMem) === true, 'isNoMemory: el aviso');
assert(model.isNoMemory('hola') === false && model.isNoMemory(null) === false && model.isNoMemory(`${rsNoMem} y más`) === false, 'isNoMemory: solo el aviso exacto');

// Pista de desplazamiento (PN3, ADR-60): el mismo texto que la ventana. SCROLL_HINT vive en ui_text.rs.
const rsView = GLib.build_filenamev([dir, '..', '..', '..', 'crates', 'dayana-common', 'src', 'ui_text.rs']);
const rsScroll = new TextDecoder().decode(GLib.file_get_contents(rsView)[1]).match(/pub const SCROLL_HINT:\s*&str = "([^"]*)";/)?.[1];
assert(rsScroll !== undefined, 'ui_text.rs: SCROLL_HINT');
assert(typeof model.SCROLL_HINT === 'string' && model.SCROLL_HINT === rsScroll, `model.js: SCROLL_HINT igual que la ventana (${rsScroll})`);
assert(typeof model.seenAll === 'function', 'model.js exporta seenAll (PN3)');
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
            assert(vh(heard, M(meet), 'normal', true) === H, `pista visible: ${heard}/${meet}`);
    const hidden = [
        ['idle', M('recording'), 'normal'], ['idle', M('finishing'), 'normal'], ['idle', M('raro'), 'normal'],
        ['idle', null, 'normal'], ['idle', 'off', 'normal'], ['idle', [], 'normal'],
        ['idle', M('off'), 'sudo'], ['idle', M('off'), 'unknown'], ['idle', M('off'), null], ['idle', M('off'), undefined],
        ['muted', M('off'), 'normal'], ['paused_locked', M('off'), 'normal'], ['deaf', M('off'), 'normal'],
        ['voice_off', M('off'), 'normal'], [null, M('off'), 'normal'], ['raro', M('off'), 'normal'],
    ];
    // MB-15v: voice_ok distinto de true (p. ej. gmail.send, CC-11.10) oculta la pista; falla cerrado.
    hidden.push(['idle', M('off'), 'normal', false], ['approval', M('off'), 'normal', false],
        ['idle', M('off'), 'normal', undefined], ['idle', M('off'), 'normal', 1], ['idle', M('off'), 'normal', 'true']);
    // Sin 4.º elemento vale true; un `undefined` explícito se prueba tal cual (un valor por defecto lo taparía).
    for (const entry of hidden) {
        const [heard, meet, kind] = entry;
        const voiceOk = entry.length > 3 ? entry[3] : true;
        assert(vh(heard, meet, kind, voiceOk) === '', `pista oculta: ${heard}/${JSON.stringify(meet)}/${kind}/${voiceOk}`);
    }
}
assert(/voiceHint\(/.test(islandSrc) && /heardState\(/.test(islandSrc), 'island.js usa heardState y voiceHint');

// ---- Ronda de la G2 de MB-15 ----

// PT ALTO-1: el cableado de la pista. Sin dueño o sin bus, ni State ni Meet cuentan (falla cerrado), y
// la pista se pide después de _updateApproval, con la tarjeta ya pintada y su kind al día.
const update = body(islandSrc, '_update');
const heardAt = update.search(/this\._heard\s*=\s*heardState\(\s*this\._heard\s*,\s*live\s*\?\s*props\.state\s*:\s*null\s*\)/);
const approvalAt = update.search(/this\._updateApproval\(\s*live\s*\?\s*props\.approval\s*:\s*null\s*\)/);
const hintAt = update.search(/this\._card\.setHint\(\s*voiceHint\(\s*this\._heard\s*,\s*live\s*\?\s*props\.meet\s*:\s*null\s*,\s*this\._card\.kind\s*,\s*this\._card\.voiceOk\s*\)\s*\)/);
assert(heardAt >= 0, 'island.js _update: this._heard = heardState(this._heard, live ? props.state : null)');
assert(approvalAt >= 0, 'island.js _update: _updateApproval(live ? props.approval : null)');
assert(hintAt >= 0, 'island.js _update: setHint(voiceHint(this._heard, live ? props.meet : null, this._card.kind, this._card.voiceOk))');
assert(hintAt > approvalAt, 'island.js _update: la pista va después de _updateApproval');
assert(/const live = !props\.busError && props\.owner !== null && props\.owner !== undefined;/.test(update),
    'island.js _update: live exige bus y dueño');

// SEC / PT MEDIO-1: la pista solo en 'normal', con texto y sin caducar; se borra al ocultar o rehacer la tarjeta.
const applyHint = body(cardSrc, '_applyHint');
assert(/this\._kind === 'normal'/.test(applyHint) && /this\._hintText !== ''/.test(applyHint) && /!this\._expired/.test(applyHint),
    'card.js _applyHint: normal, texto no vacío y no caducada');
assert(/this\._applyHint\(\)/.test(body(cardSrc, 'setExpired')), 'card.js setExpired: vuelve a decidir la pista');
for (const m of ['hide', '_reset']) {
    assert(/this\._kind = null;/.test(body(cardSrc, m)), `card.js ${m}: this._kind = null`);
    assert(/this\._hintText = '';/.test(body(cardSrc, m)), `card.js ${m}: this._hintText = ''`);
}
// Bajo los botones (ADR-47 §6): la pista es el último hijo fijo; la fila de botones entra antes que
// «ver en la ventana» (PN3: orden de foco detalle → Rechazar → Aprobar → ver; antes iba sobre _hint).
assert(/const parts = \[[^\]]*this\._hint\];/.test(cardSrc), 'card.js: la pista es la última pieza de la tarjeta');
assert(/this\.actor\.insert_child_below\(row, this\._open\)/.test(body(cardSrc, '_makeAnswers')), 'card.js: la fila de botones entra antes que «ver en la ventana» (PN3, orden de foco)');

// GS 2 / PT MEDIO-3: un solo personaje que cambia de tamaño, sin actores ni señales nuevos.
const characterSrc = text('character.js');
const setSize = body(characterSrc, 'setSize');
assert(setSize !== '' && !/new St\./.test(setSize) && !/\.connect\(|_connect\(/.test(setSize),
    'character.js setSize: no crea actores ni conecta señales');
// GS 1: con una emoción en curso no la corta (_apply la pararía).
assert(/if \(this\._mood === null\)\s*\n\s*this\._apply\(false\);/.test(setSize), 'character.js setSize: no corta una emoción');
const unfold = body(islandSrc, '_unfold');
const sizeAt = unfold.indexOf('this._withCharacter(c => c.setSize(CARD_CHARACTER_PX));');
assert(sizeAt >= 0 && sizeAt < unfold.indexOf('enable_animations'), 'island.js _unfold: 32 px antes de la rama sin animaciones');
assert(/this\._withCharacter\(c => c\.setSize\(CHARACTER_PX\)\);/.test(body(islandSrc, '_folded')), 'island.js _folded: vuelve a 18 px');
assert(/if \(!St\.Settings\.get\(\)\.enable_animations\) \{\s*this\._folded\(\);/.test(body(islandSrc, '_fold')),
    'island.js _fold: sin animaciones también pasa por _folded');

// GS 3 / PT BAJO-1: el :hover de Aprobar se distingue del normal y su texto sigue >= 7:1; el de
// Rechazar, >= 4,5:1. El texto es el de la regla sin pseudoclase (el :hover no lo cambia).
const rule = sel => cssSrc.match(new RegExp(`${sel.replace(/[.:]/g, m => `\\${m}`)} \\{([^}]*)\\}`))?.[1] ?? '';
// #fff se lee como #ffffff.
const prop = (r, p) => r.match(new RegExp(`(?<![-\\w])${p}:\\s*#([0-9a-fA-F]{6}|[0-9a-fA-F]{3})\\b`))?.[1]
    ?.replace(/^(\w)(\w)(\w)$/, '$1$1$2$2$3$3').replace(/^/, '#');
const yesHover = prop(rule('.dayana-button-yes:hover'), 'background-color');
assert(!prop(rule('.dayana-button-yes:hover'), 'color'), 'Aprobar :hover no cambia el texto');
assert(yesHover && yesFg && contrast(yesHover, yesFg) >= 7, `Aprobar :hover: texto >= 7:1 (hoy ${yesHover})`);
assert(yesHover && yesBg && contrast(yesHover, yesBg) >= 1.8, `Aprobar :hover: se distingue del normal (hoy ${yesHover && yesBg ? contrast(yesHover, yesBg).toFixed(2) : '-'})`);
const noFg = prop(rule('.dayana-button'), 'color');
const noHover = prop(rule('.dayana-button:hover'), 'background-color');
assert(noFg && noHover && contrast(noHover, noFg) >= 4.5, `Rechazar :hover: texto >= 4,5:1 (hoy ${noHover}/${noFg})`);
assertEqCss(prop(rule('.dayana-button-yes:insensitive'), 'border-color'), '#26262b', 'Aprobar inerte: borde como .dayana-button');

// PT «mejor protección» y MEDIO-4: los mismos casos que la ventana (window_view.rs, mod mb15).
const tsv = name => text(`tests/${name}`).split('\n').filter(l => l !== '' && !l.startsWith('#')).map(l => l.split('\t'));
const nul = v => (v === '-' ? null : v);
const hintCases = tsv('voice_hint_cases.tsv');
assert(hintCases.length >= 30, `voice_hint_cases.tsv: al menos 30 casos (hoy ${hintCases.length})`);
for (const [heard, meet, kind, voiceOk, visible] of hintCases) {
    const shown = model.voiceHint(nul(heard), meet === '-' ? null : [meet, 0, 0], nul(kind), voiceOk === '1');
    assert(shown === (visible === '1' ? model.VOICE_HINT : ''), `voice_hint_cases.tsv: ${heard}/${meet}/${kind}`);
}
const heardCases = tsv('heard_state_cases.tsv');
for (const [previous, state, heard] of heardCases)
    assert(model.heardState(nul(previous), nul(state)) === nul(heard), `heard_state_cases.tsv: ${previous}/${state}`);
for (const s of [...model.STATES, '__proto__', 'constructor']) {
    assert(hintCases.some(([h]) => h === s), `voice_hint_cases.tsv cubre heard ${s}`);
    assert(heardCases.some(([, st]) => st === s), `heard_state_cases.tsv cubre ${s}`);
}
for (const k of ['__proto__', 'constructor'])
    assert(hintCases.some(([, m]) => m === k) && hintCases.some(([, , kd]) => kd === k), `voice_hint_cases.tsv: ${k} en meet y kind`);

if (failures > 0) {
    console.error(`${failures} fallo(s)`);
    System.exit(1);
}
print('a11y.test.js: todo bien');
