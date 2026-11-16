// Pruebas de MB-14 (fase RED): reglas puras del personaje en la isla. RF-06.8, ADR-46, R-64 (plan B).
// Se ejecuta con: gjs -m extension/dayana@andresdvst.github.io/tests/character.test.js
//
// Contrato (nuevas exportaciones de model.js, sin St ni Gio):
//   blinkDelayMs(rand = Math.random) -> entero de ms en [5000, 8000]: Math.round(5000 + rand() * 3000).
//   animationPlan(pose, {mapped, animationsEnabled}) -> {load, loop, entrance, blink}
//     `pose` es el nombre que da poseFor(view).pose.
//     load: true solo si mapped === true (nada de cargar los SVG antes de notify::mapped).
//     Si load es false, o animationsEnabled !== true, o la postura es de fallo ('disconnected', 'no_voice'),
//     o desconocida: loop null, entrance null, blink false (postura fija). Si no:
//     loop = loopFor(pose), entrance = entranceFor(pose), blink = (pose === 'rest').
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
import System from 'system';
import {viewFor, poseFor, loopFor, entranceFor} from '../model.js';
import {blinkDelayMs, animationPlan, tintSvg, tintKey, characterActorName, CHARACTER_ACTOR_NAMES} from '../model.js';

let failures = 0;
const assert = (c, m) => { if (!c) { failures++; console.error(`FALLO: ${m}`); } };
const assertEq = (a, e, m) => assert(JSON.stringify(a) === JSON.stringify(e),
    `${m}: esperado ${JSON.stringify(e)}, obtenido ${JSON.stringify(a)}`);

// 1. Intervalo del parpadeo.
assertEq(blinkDelayMs(() => 0), 5000, 'parpadeo: borde inferior');
assertEq(blinkDelayMs(() => 0.5), 6500, 'parpadeo: mitad');
assertEq(blinkDelayMs(() => 0.999999), 8000, 'parpadeo: borde superior');
for (let i = 0; i < 200; i++) {
    const d = blinkDelayMs();
    assert(Number.isInteger(d) && d >= 5000 && d <= 8000, `parpadeo aleatorio fuera de rango: ${d}`);
}

// 2. Cuándo se anima.
const ON = {mapped: true, animationsEnabled: true};
const poseOf = state => poseFor(viewFor({state, owner: ':1.1'}, 0)).pose;
assertEq(animationPlan('rest', ON), {load: true, loop: null, entrance: null, blink: true}, 'reposo parpadea');
assertEq(animationPlan('listen', ON).loop, loopFor('listen'), 'escucha: bucle');
assertEq(animationPlan('alert', ON).entrance, entranceFor('alert'), 'aprobación: golpe');
assertEq(animationPlan('listen', ON).blink, false, 'solo el reposo parpadea');
for (const pose of ['rest', 'listen', 'think', 'speak', 'alert', 'muted', 'pause', 'dizzy']) {
    assertEq(animationPlan(pose, {mapped: false, animationsEnabled: true}),
        {load: false, loop: null, entrance: null, blink: false}, `${pose}: sin mapped no hay nada`);
    assertEq(animationPlan(pose, {mapped: true, animationsEnabled: false}),
        {load: true, loop: null, entrance: null, blink: false}, `${pose}: sin animaciones, postura fija`);
    assertEq(animationPlan(pose, {mapped: undefined, animationsEnabled: true}).load, false, `${pose}: mapped undefined`);
    assertEq(animationPlan(pose, {mapped: true, animationsEnabled: 1}).blink, false, `${pose}: animationsEnabled no booleano`);
}
const disconnected = poseFor(viewFor({state: 'idle', owner: null}, 0)).pose;
for (const pose of [disconnected, poseOf('voice_off'), 'disconnected', 'no_voice', 'inventada', undefined, null]) {
    assertEq(animationPlan(pose, ON), {load: true, loop: null, entrance: null, blink: false}, `fallo/desconocida ${pose}: quieta`);
}
assertEq(animationPlan('rest', undefined).load, false, 'sin opciones: nada');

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
const layerKeys = Object.keys(poseFor(viewFor({state: 'idle', owner: ':1.1'}, 0)).layers);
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
