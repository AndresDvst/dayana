// Pruebas de MB-14 (fase RED): reglas puras del personaje en la isla. RF-06.8, ADR-46, R-64 (plan B).
// Se ejecuta con: gjs -m extension/dayana@andresdvst.github.io/tests/character.test.js
//
// Contrato (nuevas exportaciones de model.js, sin St ni Gio):
//   blinkDelayMs(rand) -> entero de ms en [12000, 20000]: Math.round(12000 + rand() * 8000) (AR-17, P7). Sin azar por
//     defecto (model.js es puro): character.js le pasa Math.random.
//   moodPlan(pose, {mapped, animationsEnabled}, name) -> moodFor(name) con `ms` (wink 300, happy 600,
//     celebrate 1000) | null sin mapped, sin animaciones, en una postura de fallo (disconnected, no_voice,
//     dizzy) o desconocida, o con un nombre que no es de MOODS. Solo `true` cuenta.
//   poseColor(pose, layer) -> el #RRGGBB de la capa: 'sparks' siempre el acento; si no, violeta en
//     rest/listen/think/speak, ámbar en alert, rojo en dizzy y gris en el resto. Los 4 de STATE_COLORS.
//   animationPlan(pose, {mapped, animationsEnabled}) -> {load, loop, entrance, blink, glow}
//     `pose` es el nombre que da poseFor(view).pose.
//     load: true solo si mapped === true (nada de cargar los SVG antes de notify::mapped).
//     Si load es false, o animationsEnabled !== true, o la postura es de fallo ('disconnected', 'no_voice'),
//     o desconocida: loop null, entrance null, blink false, glow false (postura fija). Si no:
//     loop = loopFor(pose), entrance = entranceFor(pose), blink = (pose === 'rest'), glow = (pose === 'think') (AR-17, P8: brillo fijo, sin ease).
//     Con animaciones apagadas load sigue siendo true: la postura fija se ve.
//     Valores que no sean exactamente true cuentan como false (undefined, 1, 'yes').
//   tintSvg(svg, color) -> string | null. Sustituye TODAS las apariciones de `currentColor` y del #bebebe
//     simbólico de GTK (los character/*-symbolic.svg usan #bebebe, no currentColor) por `color`; el resto
//     queda intacto. Devuelve null si color no es un string /^#[0-9a-fA-F]{6}$/ o si svg no es un string.
//   tintKey(layer, color) -> 'layer|#rrggbb' (color en minúsculas) | null si el color no es #RRGGBB o la capa
//     no es una cadena no vacía. Es la clave de la caché de Gio.BytesIcon: iguales para #A78BFA y #a78bfa.
//   characterActorName(layer) -> nombre único para el St.BoxLayout/St.Widget de la capa ('dayana-char-<layer>');
//     layer 'root' o una de las 13 de poseFor(...).layers; null si no es una de ellas (error 14: un name por actor).
//   CHARACTER_ACTOR_NAMES -> array congelado de los 14 nombres (root + 13 capas), sin repetidos.
// Solo de St, sin prueba aquí (para el implementador y gnome-shell-reviewer): sin transiciones CSS en el
// personaje, nada de ease() antes de mapped, parar el temporizador de parpadeo en disable() y al desmapear.
import GLib from 'gi://GLib';
import System from 'system';
import {viewFor, poseFor, loopFor, entranceFor, moodFor, moodPlan, poseColor} from '../model.js';
import {blinkDelayMs, animationPlan, tintSvg, tintKey, characterActorName, CHARACTER_ACTOR_NAMES} from '../model.js';

let failures = 0;
const assert = (c, m) => { if (!c) { failures++; console.error(`FALLO: ${m}`); } };
const assertEq = (a, e, m) => assert(JSON.stringify(a) === JSON.stringify(e),
    `${m}: esperado ${JSON.stringify(e)}, obtenido ${JSON.stringify(a)}`);

// 1. Intervalo del parpadeo.
assertEq(blinkDelayMs(() => 0), 12000, 'parpadeo: borde inferior');
assertEq(blinkDelayMs(() => 0.5), 16000, 'parpadeo: mitad');
assertEq(blinkDelayMs(() => 0.999999), 20000, 'parpadeo: borde superior');
for (let i = 0; i < 200; i++) {
    const d = blinkDelayMs(Math.random);
    assert(Number.isInteger(d) && d >= 12000 && d <= 20000, `parpadeo aleatorio fuera de rango: ${d}`);
}

// 2. Cuándo se anima.
const ON = {mapped: true, animationsEnabled: true};
const poseOf = state => poseFor(viewFor({state, owner: ':1.1'})).pose;
assertEq(animationPlan('rest', ON), {load: true, loop: null, entrance: null, blink: true, glow: false}, 'reposo parpadea');
assertEq(animationPlan('think', ON).glow, true, 'pensar: brillo en la píldora');
for (const pose of ['rest', 'listen', 'speak', 'alert', 'muted', 'pause', 'dizzy'])
    assertEq(animationPlan(pose, ON).glow, false, `${pose}: sin brillo`);
assertEq(animationPlan('listen', ON).loop, loopFor('listen'), 'escucha: bucle');
assertEq(animationPlan('alert', ON).entrance, entranceFor('alert'), 'aprobación: golpe');
assertEq(animationPlan('listen', ON).blink, false, 'solo el reposo parpadea');
for (const pose of ['rest', 'listen', 'think', 'speak', 'alert', 'muted', 'pause', 'dizzy']) {
    assertEq(animationPlan(pose, {mapped: false, animationsEnabled: true}),
        {load: false, loop: null, entrance: null, blink: false, glow: false}, `${pose}: sin mapped no hay nada`);
    assertEq(animationPlan(pose, {mapped: true, animationsEnabled: false}),
        {load: true, loop: null, entrance: null, blink: false, glow: false}, `${pose}: sin animaciones, postura fija`);
    assertEq(animationPlan(pose, {mapped: undefined, animationsEnabled: true}).load, false, `${pose}: mapped undefined`);
    assertEq(animationPlan(pose, {mapped: true, animationsEnabled: 1}).blink, false, `${pose}: animationsEnabled no booleano`);
}
const disconnected = poseFor(viewFor({state: 'idle', owner: null})).pose;
const layerKeys = Object.keys(poseFor(viewFor({state: 'idle', owner: ':1.1'})).layers);
for (const pose of [disconnected, poseOf('voice_off'), 'disconnected', 'no_voice', 'inventada', undefined, null]) {
    assertEq(animationPlan(pose, ON), {load: true, loop: null, entrance: null, blink: false, glow: false}, `fallo/desconocida ${pose}: quieta`);
}
assertEq(animationPlan('rest', undefined).load, false, 'sin opciones: nada');

// 2b. Cuándo se ve una emoción, y cuánto dura.
const MOOD_MS = {wink: 300, happy: 600, celebrate: 1000};
const ALL_POSES = ['rest', 'listen', 'think', 'speak', 'alert', 'muted', 'pause', 'dizzy', 'no_voice', 'disconnected'];
const FAIL_POSES = ['dizzy', 'no_voice', 'disconnected'];
assertEq(poseOf('deaf'), 'dizzy', 'deaf es la postura mareada (sin audio)');
for (const pose of [...ALL_POSES, 'inventada', undefined, null]) {
    for (const mapped of [true, false, undefined]) {
        for (const animationsEnabled of [true, false, 1]) {
            for (const [name, ms] of Object.entries(MOOD_MS)) {
                const shows = mapped === true && animationsEnabled === true && ALL_POSES.includes(pose) && !FAIL_POSES.includes(pose);
                const got = moodPlan(pose, {mapped, animationsEnabled}, name);
                const what = `moodPlan(${pose}, mapped ${mapped}, animaciones ${animationsEnabled}, ${name})`;
                if (shows)
                    assertEq(got, {...moodFor(name), ms}, what);
                else
                    assertEq(got, null, what);
            }
        }
    }
}
for (const bad of ['surprise', 'toString', '', null, undefined, 5])
    assertEq(moodPlan('rest', ON, bad), null, `moodPlan: nombre ${JSON.stringify(bad)}`);
assertEq(moodPlan('rest', undefined, 'wink'), null, 'moodPlan: sin opciones');
{
    const m = moodPlan('rest', ON, 'happy');
    m.ms = 1;
    assertEq(moodPlan('rest', ON, 'happy').ms, 600, 'moodPlan: copia, la tabla no cambia');
}

// 2c. Colores por postura: los mismos 4 que la ventana (STATE_COLORS de dayana-ui/src/view/sidebar.rs).
{
    const here = GLib.path_get_dirname(GLib.filename_from_uri(import.meta.url)[0]);
    const rs = GLib.build_filenamev([here, '..', '..', '..', 'crates', 'dayana-ui', 'src', 'view', 'sidebar.rs']);
    const [, bytes] = GLib.file_get_contents(rs);
    const line = new TextDecoder().decode(bytes).match(/pub const STATE_COLORS: &\[&str\] = &\[([^\]]*)\];/);
    assert(line !== null, 'sidebar.rs: STATE_COLORS');
    const [VIOLET, AMBER, RED, GRAY] = [...(line?.[1] ?? '').matchAll(/"(#[0-9A-Fa-f]{6})"/g)].map(m => m[1]);
    // Por estado, como state_color de la ventana; '-' es sin conexión.
    const BY_STATE = {
        idle: VIOLET, listening: VIOLET, thinking: VIOLET, speaking: VIOLET, approval: AMBER, deaf: RED,
        muted: GRAY, paused_locked: GRAY, voice_off: GRAY, '-': GRAY,
    };
    const used = new Set();
    for (const [state, color] of Object.entries(BY_STATE)) {
        const pose = state === '-' ? disconnected : poseOf(state);
        for (const layer of layerKeys.filter(l => l !== 'sparks')) {
            assertEq(poseColor(pose, layer), color, `poseColor ${state}/${layer}`);
            used.add(poseColor(pose, layer));
        }
        assertEq(poseColor(pose, 'sparks'), VIOLET, `poseColor ${state}: destellos en el acento`);
    }
    assertEq([...used].sort(), [VIOLET, AMBER, RED, GRAY].sort(), 'poseColor usa los 4 colores de la ventana');
    for (const bad of ['inventada', 'toString', undefined, null])
        assertEq(poseColor(bad, 'arcL'), GRAY, `poseColor: postura ${bad} en gris`);
}

// 3. Plan B de R-64: teñir el SVG simbólico.
const SVG = '<svg><path fill="#bebebe"/><path fill="currentColor"/><path fill="#BEBEBE"/><rect fill="#112233"/></svg>';
assertEq(tintSvg(SVG, '#A78BFA'),
    '<svg><path fill="#A78BFA"/><path fill="#A78BFA"/><path fill="#A78BFA"/><rect fill="#112233"/></svg>',
    'tintSvg sustituye currentColor y #bebebe, y deja el resto');
assertEq(tintSvg('<svg/>', '#F5B547'), '<svg/>', 'tintSvg sin marcas: igual');
for (const bad of ['red', '#FFF', '#A78BFAA', 'A78BFA', '#GGGGGG', '#A78BFA"/><script', '', null, undefined, 5])
    assertEq(tintSvg(SVG, bad), null, `tintSvg rechaza el color ${JSON.stringify(bad)}`);
assertEq(tintSvg(null, '#A78BFA'), null, 'tintSvg rechaza un svg que no es texto');

// 3b. La caché es acotada: la clave depende solo de (capa, color).
assertEq(tintKey('arcL', '#A78BFA'), 'arcL|#a78bfa', 'clave normalizada');
assertEq(tintKey('arcL', '#a78bfa'), tintKey('arcL', '#A78BFA'), 'mayúsculas no duplican la caché');
assertEq(tintKey('arcL', 'azul'), null, 'clave: color inválido');
assertEq(tintKey('', '#A78BFA'), null, 'clave: capa vacía');
assertEq(tintKey(undefined, '#A78BFA'), null, 'clave: sin capa');
{
    const colors = ['#A78BFA', '#F5B547', '#F87171', '#A1A1AA', '#a78bfa'];
    const keys = new Set();
    for (let i = 0; i < 1000; i++)
        for (const layer of ['arcL', 'arcR', 'dot1', 'badge']) keys.add(tintKey(layer, colors[i % colors.length]));
    assertEq(keys.size, 16, '1000 cambios de estado: 4 capas x 4 colores, sin crecer');
}

// 4. Error 14: un name por actor, todos distintos.
assertEq(CHARACTER_ACTOR_NAMES.length, 14, 'root + 13 capas');
assertEq(new Set(CHARACTER_ACTOR_NAMES).size, 14, 'nombres de actor sin repetidos');
assert(Object.isFrozen(CHARACTER_ACTOR_NAMES), 'la lista de nombres está congelada');
assert(CHARACTER_ACTOR_NAMES.every(n => /^dayana-char-[a-z0-9]+$/.test(n)), 'nombres con prefijo dayana-char-');
assertEq(layerKeys.map(characterActorName), CHARACTER_ACTOR_NAMES.filter(n => n !== characterActorName('root')),
    'un nombre por cada capa de poseFor');
assertEq(characterActorName('root'), 'dayana-char-root', 'nombre del actor raíz');
assertEq(characterActorName('toString'), null, 'capa desconocida: null');
assertEq(characterActorName(undefined), null, 'capa undefined: null');

if (failures > 0) {
    console.error(`${failures} fallo(s)`);
    System.exit(1);
}
print('character.test.js: todo bien');
