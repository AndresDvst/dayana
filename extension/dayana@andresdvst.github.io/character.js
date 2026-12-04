// El personaje de la píldora (MB-14, RF-06.8, ADR-46): las 13 capas de character/ apiladas en un
// Clutter.BinLayout. Es decorativo: el estado lo dicen el texto y el nombre accesible de la píldora.
// Nada se carga ni se mueve sin `mapped` (error 14) y, en reposo, solo existe el temporizador del
// parpadeo. Las reglas (qué se anima, el tinte, los nombres) están en model.js y tienen prueba.
import Atk from 'gi://Atk';
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';

import {animationPlan, blinkDelayMs, characterActorName, glowStyle, moodFor, moodPlan, poseColor, poseFor, tintKey, tintSvg} from './model.js';

const LAYERS = Object.keys(poseFor(null).layers);
// Centro de cada parte en el lienzo de 100×100, para escalar o girar sobre sí misma.
const PIVOTS = {
    arcL: [0.08, 0.52], arcR: [0.92, 0.52], eyeL: [0.37, 0.5], eyeR: [0.63, 0.5], mouth: [0.5, 0.64],
    badge: [0.82, 0.2], sparks: [0.535, 0.2],
};
const IO = Clutter.AnimationMode.EASE_IN_OUT_SINE;
const OUT = Clutter.AnimationMode.EASE_OUT_QUAD;

const isCancelled = e => typeof e?.matches === 'function' && e.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED);

export class Character {
    // `dir`: el Gio.File de character/; `size`: el lado en píxeles lógicos.
    constructor(dir, size) {
        this._dir = dir;
        this._size = size;
        this._pose = poseFor(null);
        this._mood = null;
        // W-P5: #RRGGBB del acento o null (el violeta de serie).
        this._accent = null;
        this._blinkId = 0;
        this._moodId = 0;
        // Texto de cada simbólico: string, null si no se pudo leer, o ausente (pendiente o sin pedir).
        this._texts = new Map();
        this._reading = new Set();
        // Avisos únicos: por archivo (lecturas y existencia) y por tipo de paso o capa desconocidos.
        this._warnedFiles = new Set();
        this._warnedSteps = new Set();
        // Acotadas: los archivos de character/ (y, los simbólicos, por 4 colores).
        this._fileIcons = new Map();
        this._tinted = new Map();
        this._cancellable = new Gio.Cancellable();
        this._signals = [];
        // Sube en cada _stop: un onComplete de una animación ya parada no encadena la siguiente.
        this._gen = 0;

        this.actor = new St.Widget({
            name: characterActorName('root'), layout_manager: new Clutter.BinLayout(),
            width: size, height: size, y_align: Clutter.ActorAlign.CENTER, reactive: false, can_focus: false,
        });
        this.actor.set_pivot_point(0.5, 0.5);
        // Decorativo, como el icono de la tarjeta.
        this.actor.accessible_role = Atk.Role.FILLER;
        this._actors = {};
        for (const layer of LAYERS) {
            const icon = new St.Icon({name: characterActorName(layer), icon_size: size, visible: false});
            icon.accessible_role = Atk.Role.FILLER;
            icon.set_pivot_point(...(PIVOTS[layer] ?? [0.5, 0.5]));
            this._actors[layer] = icon;
            this.actor.add_child(icon);
        }
        // Desmapeada (pantalla completa, isla oculta) se para todo; al volver, la postura empieza otra vez.
        this._connect(this.actor, 'notify::mapped', () => this._apply());
        this._connect(St.Settings.get(), 'notify::enable-animations', () => this._apply());
    }

    _connect(obj, signal, cb) {
        this._signals.push([obj, obj.connect(signal, cb)]);
    }

    // `view` es el de viewFor. Solo cambia algo si cambia la postura: _update llega con cualquier propiedad.
    setPose(view) {
        const pose = poseFor(view);
        if (pose.pose === this._pose.pose)
            return;
        this._pose = pose;
        this._mood = null;
        this._apply();
    }

    // El acento de la isla (accentToApply). La caché `tintKey` incluye el color; se vacía para que no crezca
    // con cada color. Una emoción en curso no se corta: el `_apply` de su temporizador recoge el acento nuevo.
    setAccent(hex) {
        if (hex === this._accent)
            return;
        this._accent = hex;
        this._tinted.clear();
        if (this._mood === null)
            this._apply(false);
    }

    // 18 px en la píldora y 32 px con la isla desplegada (ADR-46): el mismo personaje, sin otro vivo a
    // la vez. Los bucles empiezan otra vez a la nueva escala (sus saltos van en fracciones del lado), sin
    // repetir el golpe de entrada. Una emoción en curso no se corta: su temporizador vuelve a la postura
    // ya a la nueva escala (lo que le quede de salto va en la vieja, unos cientos de ms).
    setSize(size) {
        if (size === this._size)
            return;
        this._size = size;
        this.actor.set_size(size, size);
        for (const icon of Object.values(this._actors))
            icon.icon_size = size;
        if (this._mood === null)
            this._apply(false);
    }

    // Señal Mood del demonio. Un golpe sobre la postura; un cambio de estado lo corta.
    mood(name) {
        if (moodFor(name) === null) {
            console.warn(`Dayana: emoción desconocida ${JSON.stringify(String(name).slice(0, 32))}`);
            return;
        }
        // Sin animaciones, oculta o en un fallo, la emoción no se ve: la postura sigue fija.
        const mood = moodPlan(this._pose.pose, this._opts(), name);
        if (mood === null)
            return;
        this._stop();
        this._mood = mood;
        this._show();
        for (const step of mood.steps)
            this._run(step);
        this._moodId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, mood.ms, () => {
            this._moodId = 0;
            this._mood = null;
            // Vuelve a la postura sin repetir su golpe de entrada.
            this._apply(false);
            return GLib.SOURCE_REMOVE;
        });
    }

    _opts() {
        return {mapped: this.actor.mapped, animationsEnabled: St.Settings.get().enable_animations};
    }

    _apply(entrance = true) {
        this._stop();
        this._mood = null;
        const plan = animationPlan(this._pose.pose, this._opts());
        if (!plan.load)
            return;
        this._show();
        for (const step of plan.loop ?? [])
            this._run(step);
        for (const step of entrance ? plan.entrance ?? [] : [])
            this._run(step);
        if (plan.blink)
            this._armBlink();
        if (plan.glow)
            this._setGlow(true);
    }

    // Para todo y deja cada capa en su sitio. Si remove_all_transitions() dispara algún onComplete, la
    // generación nueva le impide encadenar nada.
    _stop() {
        this._gen++;
        if (this._blinkId)
            GLib.Source.remove(this._blinkId);
        this._blinkId = 0;
        if (this._moodId)
            GLib.Source.remove(this._moodId);
        this._moodId = 0;
        this._setGlow(false);
        for (const a of [this.actor, ...Object.values(this._actors)]) {
            a.remove_all_transitions();
            a.set_scale(1, 1);
            a.set_translation(0, 0, 0);
            a.rotation_angle_z = 0;
            a.opacity = 255;
        }
    }

    // El halo: la clase pone el violeta de serie y, con acento, el estilo en línea lo cambia (el actor no usa otro).
    _setGlow(on) {
        if (on) {
            this.actor.add_style_class_name('dayana-char-glow');
            this.actor.set_style(glowStyle(this._accent));
        } else {
            this.actor.remove_style_class_name('dayana-char-glow');
            this.actor.set_style(null);
        }
    }

    // Las capas de la postura, con las de la emoción encima.
    _show() {
        const files = {...this._pose.layers, ...this._mood?.layers};
        for (const layer of LAYERS)
            this._setIcon(layer, files[layer]);
    }

    _setIcon(layer, file) {
        const icon = file ? this._icon(layer, file) : null;
        const actor = this._actors[layer];
        actor.gicon = icon;
        actor.visible = icon !== null;
    }

    // null mientras se lee el simbólico (o si no se pudo leer: la capa no se ve y el estado sigue en el texto).
    _icon(layer, file) {
        if (!file.endsWith('-symbolic.svg')) {
            if (!this._fileIcons.has(file)) {
                const f = this._dir.get_child(file);
                this._fileIcons.set(file, Gio.FileIcon.new(f));
                this._checkExists(f, file);
            }
            return this._fileIcons.get(file);
        }
        const color = poseColor(this._pose.pose, layer, this._accent);
        const key = tintKey(file, color);
        if (this._tinted.has(key))
            return this._tinted.get(key);
        const text = this._texts.get(file);
        if (text === undefined) {
            this._read(file);
            return null;
        }
        const svg = tintSvg(text, color);
        if (svg === null)
            return null;
        const icon = Gio.BytesIcon.new(new GLib.Bytes(new TextEncoder().encode(svg)));
        this._tinted.set(key, icon);
        return icon;
    }

    // Una lectura por archivo y sin bloquear el hilo de la Shell; al llegar, solo se ponen los iconos.
    _read(file) {
        if (this._reading.has(file))
            return;
        this._reading.add(file);
        this._dir.get_child(file).load_contents_async(this._cancellable, (f, res) => {
            let text = null;
            try {
                text = new TextDecoder().decode(f.load_contents_finish(res)[1]);
            } catch (e) {
                if (isCancelled(e))
                    return;
                this._warnFile(file, `no se pudo leer character/${file}: ${e.message}`);
            }
            if (this.actor === null)
                return;
            this._reading.delete(file);
            this._texts.set(file, text);
            if (this.actor.mapped)
                this._show();
        });
    }

    _warnFile(file, message) {
        if (!this._warnedFiles.has(file))
            console.warn(`Dayana: ${message}`);
        this._warnedFiles.add(file);
    }

    // St no avisa si falta el SVG de un Gio.FileIcon (la capa sale vacía): se mira una vez, sin bloquear.
    _checkExists(f, file) {
        f.query_info_async('standard::type', Gio.FileQueryInfoFlags.NONE, GLib.PRIORITY_LOW, this._cancellable, (_f, res) => {
            try {
                f.query_info_finish(res);
            } catch (e) {
                if (!isCancelled(e))
                    this._warnFile(file, `falta character/${file}: ${e.message}`);
            }
        });
    }

    _armBlink() {
        this._blinkId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, blinkDelayMs(Math.random), () => {
            // El siguiente se arma ya: el parpadeo (180 ms) dura mucho menos que la espera.
            this._armBlink();
            for (const eye of [this._actors.eyeL, this._actors.eyeR])
                eye.ease({scale_y: 0.1, duration: 90, mode: IO, repeatCount: 1, autoReverse: true});
            return GLib.SOURCE_REMOVE;
        });
    }

    // Un paso de loopFor, entranceFor o moodFor. Traslaciones en fracciones del lado (boceto a 112 px).
    _run(step) {
        // hasOwn: una capa como «toString» no sale del prototipo.
        const a = step.layer === 'root' ? this.actor : Object.hasOwn(this._actors, step.layer) ? this._actors[step.layer] : null;
        if (!a) {
            this._warnStep(`capa ${step.layer}`);
            return;
        }
        const s = this._size;
        const delay = step.delay ?? 0;
        const forever = {repeatCount: -1, autoReverse: true, delay, mode: IO};
        switch (step.kind) {
        case 'pulse':
            a.opacity = step.from ?? 102;
            a.ease({opacity: 255, scale_x: step.scale ?? 1.12, scale_y: step.scale ?? 1.12, duration: step.ms ?? 700, ...forever});
            break;
        case 'bounce':
            a.opacity = 89;
            a.ease({opacity: 255, translation_y: -(step.hop ?? 0.125) * s, duration: 450, ...forever});
            break;
        case 'jump':
            this._chain(a, [{translation_y: -0.1 * s, duration: 180, mode: OUT, delay}, {translation_y: 0, duration: 180}]);
            break;
        case 'beat':
            a.ease({scale_x: 1.18, scale_y: 1.18, duration: 300, repeatCount: 2 * (step.repeat ?? 1) - 1, autoReverse: true, delay, mode: IO});
            break;
        case 'close':
            // Empieza con los ojos abiertos (`from`) y acaba en los de la postura.
            this._setIcon(step.layer, step.from);
            this._chain(a, [{scale_y: 0.1, duration: 200, delay}], () => {
                a.scale_y = 1;
                this._setIcon(step.layer, this._pose.layers[step.layer]);
            });
            break;
        case 'pop':
            a.set_scale(0, 0);
            a.ease({scale_x: 1, scale_y: 1, duration: 360, delay, mode: Clutter.AnimationMode.EASE_OUT_BACK});
            break;
        case 'float':
            a.opacity = 0;
            this._chain(a, [
                {opacity: 255, translation_x: 0.02 * s, translation_y: -0.05 * s, duration: 540, mode: OUT, delay},
                {opacity: 0, translation_x: 0.045 * s, translation_y: -0.14 * s, duration: 1260, mode: OUT},
            ]);
            break;
        case 'sway': {
            const swings = Array.from({length: 2 * (step.repeat ?? 1)}, (_, i) => ({rotation_angle_z: i % 2 ? -8 : 8, duration: 240}));
            this._chain(a, [...swings, {rotation_angle_z: 0, duration: 240}]);
            break;
        }
        case 'spin':
            a.opacity = 0;
            a.rotation_angle_z = -140;
            a.set_scale(0.6, 0.6);
            a.ease({opacity: 255, rotation_angle_z: 0, scale_x: 1, scale_y: 1, duration: 1000, delay, mode: OUT});
            break;
        case 'wink':
            a.scale_y = 0.1;
            a.ease({scale_y: 1, duration: 120, delay, mode: IO});
            break;
        default:
            // Un tipo de las tablas de model.js que este archivo aún no dibuja: la capa se queda quieta.
            this._warnStep(`paso ${step.kind}`);
        }
    }

    _warnStep(what) {
        if (!this._warnedSteps.has(what))
            console.warn(`Dayana: personaje: ${what} desconocido`);
        this._warnedSteps.add(what);
    }

    // Eases en fila: el siguiente empieza en el onComplete del anterior, solo si nada se paró entre medias
    // (misma generación) y el personaje sigue vivo.
    _chain(actor, eases, done, gen = this._gen) {
        if (gen !== this._gen || !this.actor)
            return;
        const [first, ...rest] = eases;
        if (!first) {
            done?.();
            return;
        }
        actor.ease({mode: IO, ...first, onComplete: () => this._chain(actor, rest, done, gen)});
    }

    // Idempotente. Lo llama Island.destroy() antes de destruir sus actores.
    destroy() {
        this._cancellable?.cancel();
        this._cancellable = null;
        if (!this.actor)
            return;
        this._stop();
        for (const [obj, id] of this._signals)
            obj.disconnect(id);
        this._signals = [];
        this.actor.destroy();
        this.actor = null;
        this._actors = {};
        this._fileIcons.clear();
        this._tinted.clear();
        this._texts.clear();
    }
}
