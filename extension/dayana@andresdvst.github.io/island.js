// La píldora en el área de trabajo del monitor principal, junto al borde de [ui] island_position
// (F4.4, W-P8), su panel desplegable y la tarjeta de aprobación. En reposo solo está el parpadeo
// del personaje (MB-14); los dos de la tarjeta solo existen mientras hay una aprobación pendiente (F4.2).
import Atk from 'gi://Atk';
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Pango from 'gi://Pango';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {ApprovalCard} from './card.js';
import {Character} from './character.js';
import {Daemon} from './daemon.js';
import {GNOME_ACCENTS, accentToApply, alertsView, answerFor, approvalKey, approvalMalformed, approvalView, errorText, heardState, islandPlacement, lookup, meetAction, meetErrorText, meetView, nextAccent, nextIslandPosition, isNoMemory, panelFor, viewFor, voiceHint, yesArmed} from './model.js';

const WINDOW_APP_ID = 'io.github.andresdvst.Dayana.Window.desktop';
// Nombre del tema, no una ruta: ctrlAltTab.js de GNOME 48 solo admite icon_name; lo instala el instalador.
const APP_ICON = 'io.github.andresdvst.Dayana';
const UNFOLD_MS = 300;
const FOLD_DELAY_MS = 300;
const FOLD_MS = 150;
const MESSAGE_MS = 3000;
// El personaje en la píldora, en lugar del punto, y con la isla desplegada como tarjeta (ADR-46).
const CHARACTER_PX = 18;
const CARD_CHARACTER_PX = 32;
// Algo más de 1 s: el temporizador va con reloj monotónico y answerFor con Date.now(); con 1000
// justos, Aprobar podría quedarse apagado por 1 ms de diferencia.
const ANSWER_DELAY_MS = 1050;

export class Island {
    // `dir`: el Gio.File de la extensión (Extension.dir).
    constructor(dir) {
        this._dir = dir;
        this._character = null;
        this._daemon = null;
        this._monitorsId = 0;
        this._workareasId = 0;
        // W-P8: [ui] island_position del demonio (IslandPosition).
        this._position = 'top';
        this._warnedPosition = false;
        // W-P5: [ui] accent del demonio (Accent) y lo que dice GNOME (null si no se puede leer).
        this._accent = null;
        // Último Accent desconocido avisado (en memoria, no en el registro): se avisa de nuevo si cambia.
        this._warnedAccent = null;
        this._systemAccent = null;
        this._highContrast = false;
        this._gnomeSettings = [];
        this._signals = [];
        // Las de los «Entendido» de los avisos: se rehacen con la lista (F5-U02).
        this._alertSignals = [];
        this._alertsKey = null;
        this._alertsSpoken = '';
        this._warnedAlerts = false;
        // Meet (F5-U10): lo que dice la píldora, la vista del botón (null sin dueño), cuándo cambió su
        // acción (reloj monotónico, ms) y si hay una llamada en curso.
        this._meetSpoken = '';
        this._meetView = null;
        this._meetChangedAt = 0;
        this._meetBusy = false;
        this._warnedMeet = false;
        this._inChrome = false;
        this._inCtrlAltTab = false;
        this._lastUnknown = null;
        this._noMemoryShown = false;
        this._warnedNoMonitor = false;
        this._warnedProviders = false;
        this._kbd = false;
        this._card = null;
        this._approvalRaw = null;
        // El último g_name_owner que llegó: va en la clave de la tarjeta (M1 de la G2 de cierre).
        this._owner = null;
        // El último State que dice algo de la voz (heardState): thinking y approval lo tapan.
        this._heard = null;
        this._shownKey = null;
        this._illegible = false;
        this._warnedApproval = false;
        this._answering = false;
        // this._seenAt solo lo asigna _armYes; hasta entonces es undefined y answerFor da null.
        // this._barFrom (inicio de la barra) solo lo asigna _updateApproval con cada clave nueva.
        this._enableId = 0;
        this._tickId = 0;
        this._laterId = 0;
        this._actor = null;
        try {
            this._build();

            // trackFullscreen: se oculta si el monitor principal tiene una ventana a pantalla completa.
            Main.layoutManager.addChrome(this._actor, {affectsInputRegion: true, trackFullscreen: true});
            this._inChrome = true;
            this._applyPosition();
            // AR-16: el primer style_class, ya en el escenario (si no, St avisa de get_theme_node).
            this._update({state: null, owner: null});
            Main.ctrlAltTabManager.addGroup(this._actor, 'Dayana', APP_ICON);
            this._inCtrlAltTab = true;
            this._monitorsId = Main.layoutManager.connect('monitors-changed', () => this._reposition());
            // Es de MetaDisplay: Main.layoutManager no la tiene (lección ISLA48).
            this._workareasId = global.display.connect('workareas-changed', () => this._reposition());
            this._reposition();
            this._watchGnomeAccent();

            this._daemon = new Daemon(props => this._update(props),
                (name, message) => this._showMessage(errorText(name, message)),
                mood => this._withCharacter(c => c.mood(mood)));
        } catch (e) {
            try {
                this.destroy();
            } catch (e2) {
                console.warn(`Dayana: fallo al deshacer la isla: ${e2.message}`);
            }
            throw e;
        }
    }

    _build() {
        // Todo cuelga de this._actor desde el principio: destruirlo basta para no dejar actores sueltos.
        // Error 14: cada contenedor lleva `name`, para que un aviso de Clutter diga cuál es.
        this._actor = new St.BoxLayout({
            name: 'dayana-island', style_class: 'dayana-island', vertical: true, visible: false, reactive: true, track_hover: true,
        });
        this._actor.accessible_role = Atk.Role.STATUSBAR;

        // El personaje es decorativo: si no se puede crear, la isla se activa sin él (SF 1-2).
        try {
            this._character = new Character(this._dir.get_child('character'), CHARACTER_PX);
        } catch (e) {
            console.warn(`Dayana: no se pudo crear el personaje; la isla sigue sin él: ${e.message}`);
            this._character = null;
        }
        this._label = new St.Label({style_class: 'dayana-label', y_align: Clutter.ActorAlign.CENTER});
        const row = new St.BoxLayout({name: 'dayana-row', style_class: 'dayana-row'});
        // El punto rojo de Meet va a la izquierda (mockup); el texto lo lleva el nombre accesible de la píldora.
        this._meetDot = new St.Widget({name: 'dayana-meet-dot', style_class: 'dayana-meet-dot', y_align: Clutter.ActorAlign.CENTER, visible: false});
        row.add_child(this._meetDot);
        if (this._character)
            row.add_child(this._character.actor);
        row.add_child(this._label);
        // Número de avisos (F5-U02); ámbar si alguno es warn. Nunca despliega el panel.
        this._badge = new St.Label({style_class: 'dayana-badge', y_align: Clutter.ActorAlign.CENTER, visible: false});
        row.add_child(this._badge);
        this._pill = new St.Button({style_class: 'dayana-pill', child: row, can_focus: true, x_expand: true});
        this._actor.add_child(this._pill);
        this._actor.label_actor = this._label;

        this._panel = new St.BoxLayout({name: 'dayana-panel', style_class: 'dayana-panel', vertical: true, visible: false});
        this._panel.set_pivot_point(0.5, 0);
        this._status = new St.Label({style_class: 'dayana-status'});
        this._transcript = new St.Label({style_class: 'dayana-transcript'});
        this._provider = new St.Label({style_class: 'dayana-provider'});
        this._message = new St.Label({style_class: 'dayana-message', visible: false});
        const buttons = new St.BoxLayout({name: 'dayana-buttons', style_class: 'dayana-buttons'});
        // Los tres botones existen siempre; panelFor decide cuáles se ven.
        this._buttons = {};
        for (const id of ['stop', 'mute', 'unmute']) {
            this._buttons[id] = new St.Button({style_class: 'dayana-button', can_focus: true, visible: false});
            buttons.add_child(this._buttons[id]);
        }
        this._meetLabel = new St.Label({style_class: 'dayana-meet', visible: false});
        this._meetHint = new St.Label({style_class: 'dayana-meet-hint', visible: false});
        this._meetButton = new St.Button({
            style_class: 'dayana-button dayana-meet-button', can_focus: true, visible: false,
            accessible_name: 'Transcribir Meet',
        });
        buttons.add_child(this._meetButton);
        this._card = new ApprovalCard({onAnswer: yes => this._answer(yes), onOpen: () => this._openWindow()});
        // Si la tarjeta deja de verse (pantalla completa, isla oculta) y vuelve, el segundo de
        // espera empieza otra vez: nunca se aprueba sin haberla visto 1 s. La barra no se reinicia.
        this._connect(this._card.actor, 'notify::mapped', () => {
            if (this._card.actor.mapped && this._card.hasYes)
                this._armYes();
        });
        this._alerts = new St.BoxLayout({name: 'dayana-alerts', style_class: 'dayana-alerts', vertical: true, visible: false});
        for (const a of [this._card.actor, this._alerts, this._status, this._transcript, this._provider, this._meetLabel, this._meetHint, this._message, buttons])
            this._panel.add_child(a);
        this._actor.add_child(this._panel);

        // AR-16: notify::width/height saltan dentro de allocate; mover el actor ahí pide otro relayout
        // («Can't update stage views»). Se coloca antes del siguiente redibujado, una vez. El alto
        // cuenta (W-P8): abajo o a un lado, el panel desplegado no debe salirse del área de trabajo.
        const later = () => {
            if (this._laterId)
                return;
            this._laterId = global.compositor.get_laters().add(Meta.LaterType.BEFORE_REDRAW, () => {
                this._laterId = 0;
                this._reposition();
                return GLib.SOURCE_REMOVE;
            });
        };
        this._connect(this._actor, 'notify::width', later);
        this._connect(this._actor, 'notify::height', later);
        this._connect(this._actor, 'notify::hover', () => this._onHover());
        this._connect(this._actor, 'key-press-event', (_a, event) => this._onKey(event));
        this._connect(this._pill, 'clicked', () => this._openWindow());
        this._connect(this._buttons.stop, 'clicked', () => this._daemon?.cancel(stopped => {
            if (!stopped)
                this._showMessage('No había nada que detener');
        }));
        this._connect(this._buttons.mute, 'clicked', () => this._daemon?.setMuted(true));
        this._connect(this._buttons.unmute, 'clicked', () => this._daemon?.setMuted(false));
        this._connect(this._meetButton, 'clicked', () => this._toggleMeet());
        for (const a of [this._pill, ...Object.values(this._buttons), this._meetButton])
            this._trackFocus(a);
    }

    _connect(obj, signal, cb, list = this._signals) {
        list.push([obj, obj.connect(signal, cb)]);
    }

    // Con el teclado (Ctrl+Alt+Tab) el panel se abre al entrar el foco y se pliega al salir.
    // Un clic también deja el foco en el botón: solo cuenta como teclado si no hay ratón encima.
    _trackFocus(a, list = this._signals) {
        this._connect(a, 'key-focus-in', () => {
            if (!this._actor.hover)
                this._kbd = true;
            this._unfold();
        }, list);
        this._connect(a, 'key-focus-out', () => {
            this._kbd = false;
            if (!this._actor.hover)
                this._fold(FOLD_DELAY_MS);
        }, list);
    }

    // W-P5: accent-color y high-contrast de GNOME. Es decorativo: sin el esquema o la clave, o si falla,
    // la isla sigue con el violeta de serie.
    _watchGnomeAccent() {
        const source = Gio.SettingsSchemaSource.get_default();
        const watch = (schemaId, key, onChange) => {
            try {
                const schema = source?.lookup(schemaId, true);
                if (!schema?.has_key(key))
                    return;
                const settings = new Gio.Settings({settings_schema: schema});
                this._gnomeSettings.push([settings, settings.connect(`changed::${key}`, () => {
                    onChange(settings);
                    this._applyAccent();
                })]);
                onChange(settings);
            } catch (e) {
                console.warn(`Dayana: no se pudo leer ${schemaId} ${key}: ${e.message}`);
            }
        };
        watch('org.gnome.desktop.interface', 'accent-color', s => {
            this._systemAccent = s.get_string('accent-color');
        });
        watch('org.gnome.desktop.a11y.interface', 'high-contrast', s => {
            this._highContrast = s.get_boolean('high-contrast');
        });
    }

    _applyAccent() {
        const hex = accentToApply(this._accent, this._highContrast, lookup(GNOME_ACCENTS, this._systemAccent));
        this._withCharacter(c => c.setAccent(hex));
    }

    _update(props) {
        this._owner = props.owner ?? null;
        const {accent, unknown: unknownAccent} = nextAccent(this._accent, props.accent);
        if (unknownAccent && props.accent !== this._warnedAccent)
            console.warn('Dayana: Accent desconocido; se conserva el anterior');
        this._warnedAccent = unknownAccent ? props.accent : null;
        if (accent !== this._accent) {
            this._accent = accent;
            this._applyAccent();
        }
        const {position, unknown} = nextIslandPosition(this._position, props.islandPosition);
        if (unknown && !this._warnedPosition)
            console.warn('Dayana: IslandPosition desconocida; la isla va arriba');
        this._warnedPosition = unknown;
        if (position !== this._position) {
            this._position = position;
            this._applyPosition();
            this._reposition();
        }
        // Sin dueño o sin bus, lo que hubiera en la caché no vale: ni avisos ni aprobación (como el id 0).
        const live = !props.busError && props.owner !== null && props.owner !== undefined;
        this._heard = heardState(this._heard, live ? props.state : null);
        this._updateAlerts(live ? props.alerts : null);
        this._updateMeet(props.meet, live);
        const view = viewFor(props);
        if (view.unknown) {
            const shown = String(props.state).slice(0, 64);
            if (shown !== this._lastUnknown)
                console.warn(`Dayana: estado desconocido ${JSON.stringify(shown)}`);
            this._lastUnknown = shown;
        } else {
            this._lastUnknown = null;
        }
        this._label.text = view.label;
        // AR-16: solo si cambia; cada style_class nuevo pide otra asignación y, a medio dibujar,
        // Clutter avisa de «Can't update stage views … needs an allocation».
        const cls = `dayana-island ${view.cssClass}`;
        if (this._actor.style_class !== cls)
            this._actor.style_class = cls;
        this._pill.accessible_name = `${view.label}${this._alertsSpoken}${this._meetSpoken}. Abrir la ventana de Dayana`;

        const panel = panelFor(props);
        this._status.text = panel.statusText;
        this._status.visible = panel.statusText !== '';
        this._transcript.text = panel.transcript;
        this._transcript.visible = panel.transcriptVisible;
        // #139: el aviso de falta de memoria despliega el panel una vez; el Transcript sigue ahí hasta el reposo.
        const noMemory = isNoMemory(panel.transcript);
        if (noMemory && !this._noMemoryShown)
            this._unfoldBriefly();
        this._noMemoryShown = noMemory;
        this._provider.text = panel.provider;
        this._provider.visible = panel.providerVisible;
        if (panel.providerWarn && !this._warnedProviders)
            console.warn('Dayana: la propiedad Providers llegó mal formada');
        this._warnedProviders ||= panel.providerWarn;

        // Primero se muestran los que quedan; antes de ocultar el enfocado, el foco pasa a un hermano
        // visible o a la píldora (como en _updateMeet): si no, el panel se plegaría (GS M2).
        const kept = panel.buttons.map(b => this._buttons[b.id]).filter(Boolean);
        for (const b of panel.buttons) {
            const button = this._buttons[b.id];
            if (!button)
                continue;
            button.label = b.label;
            button.accessible_name = b.label;
            button.visible = true;
        }
        for (const button of Object.values(this._buttons)) {
            if (kept.includes(button))
                continue;
            if (button.has_key_focus())
                (kept[0] ?? (this._meetButton.visible ? this._meetButton : this._pill)).grab_key_focus();
            button.visible = false;
        }

        this._updateApproval(live ? props.approval : null);
        // Con cada State o Meet: la pista solo promete la voz si de verdad se puede contestar así (ADR-47 §6).
        this._card.setHint(voiceHint(this._heard, live ? props.meet : null, this._card.kind, this._card.voiceOk));
        // Al final y protegido: un fallo del personaje no puede dejar sin pintar la aprobación (RF-05).
        this._withCharacter(c => c.setPose(view));
    }

    // Un fallo del personaje (decorativo) lo quita una vez, con un aviso, y la isla sigue sin él.
    _withCharacter(fn) {
        if (!this._character)
            return;
        try {
            fn(this._character);
        } catch (e) {
            console.warn(`Dayana: el personaje falló y se quita; la isla sigue sin él: ${e.message}`);
            this._dropCharacter();
        }
    }

    _dropCharacter() {
        const character = this._character;
        this._character = null;
        try {
            character?.destroy();
        } catch (e) {
            console.warn(`Dayana: fallo al quitar el personaje: ${e.message}`);
        }
    }

    _updateApproval(raw) {
        this._approvalRaw = raw;
        const illegible = approvalMalformed(raw);
        if (illegible && !this._warnedApproval)
            console.warn('Dayana: la propiedad Approval llegó mal formada');
        this._warnedApproval ||= illegible;
        const key = approvalKey(raw, this._owner);
        if (key === this._shownKey && illegible === this._illegible)
            return;
        this._stopApprovalTimers();
        this._answering = false;
        if (key === null) {
            this._shownKey = null;
            this._illegible = illegible;
            if (illegible) {
                this._card.showIllegible();
                this._unfold();
                return;
            }
            this._card.hide();
            if (!this._actor.hover && !this._focusInside())
                this._fold(FOLD_DELAY_MS);
            return;
        }
        // La barra empieza llena y cuenta desde ahora; el segundo de espera (R-38) lo cuenta _armYes.
        const now = Date.now();
        this._barFrom = now;
        const view = approvalView(raw, now, now);
        this._card.show(view);
        // Solo con la tarjeta ya pintada: si show() lanza, la próxima actualización lo reintenta.
        this._shownKey = key;
        this._illegible = false;
        // Sin grab_key_focus: la tarjeta aparece sola y no puede robar el teclado a otra app.
        this._unfold();
        if (!view.buttons || this._card.expired)
            return;
        this._armYes();
        this._tickId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 1, () => this._tick());
    }

    // Único sitio que fija seenAt (clave nueva y tarjeta que vuelve a verse): Aprobar, inerte; al
    // pasar el segundo se activa solo si answerFor lo permite.
    _armYes() {
        if (this._enableId)
            GLib.Source.remove(this._enableId);
        this._seenAt = Date.now();
        this._card.setYesEnabled(false);
        this._enableId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, ANSWER_DELAY_MS, () => {
            this._enableId = 0;
            // ALTO 1 (G2 ronda 1): la decisión de ARMAR (no contestar) solo mira tiempo, approvable y
            // dueño. seenEnd se comprueba en vivo en card._apply; sin esto, un detalle largo deja
            // _yesWanted en false y al llegar al final nadie lo levanta. La última puerta sigue siendo
            // _answer con el seenEnd real.
            this._card.setYesEnabled(yesArmed(this._approvalRaw, Date.now(), this._seenAt, this._shownKey, this._owner));
            return GLib.SOURCE_REMOVE;
        });
    }

    _tick() {
        const view = approvalView(this._approvalRaw, Date.now(), this._seenAt, this._barFrom);
        if (approvalKey(this._approvalRaw, this._owner) !== this._shownKey || !view) {
            this._tickId = 0;
            return GLib.SOURCE_REMOVE;
        }
        this._card.setFraction(view.fraction);
        if (view.fraction > 0)
            return GLib.SOURCE_CONTINUE;
        // Caducada: «Caducada», botones inertes y la barra quieta hasta que el demonio la quite.
        this._card.setExpired();
        this._tickId = 0;
        return GLib.SOURCE_REMOVE;
    }

    _stopApprovalTimers() {
        if (this._enableId)
            GLib.Source.remove(this._enableId);
        this._enableId = 0;
        if (this._tickId)
            GLib.Source.remove(this._tickId);
        this._tickId = 0;
    }

    // Único camino hacia Approve/Reject: answerFor decide qué y con qué id (F4.7, capa 2).
    _answer(yes) {
        if (this._answering)
            return;
        const a = answerFor(this._approvalRaw, yes, Date.now(), this._seenAt, this._shownKey, this._owner, this._card?.seenEnd === true);
        if (!a) {
            // La tarjeta es de otro dueño del nombre: se vuelve a mostrar y el segundo de espera empieza otra vez.
            if (approvalKey(this._approvalRaw, this._owner) !== this._shownKey)
                this._updateApproval(this._approvalRaw);
            this._showMessage('No se puede responder ahora');
            return;
        }
        const key = this._shownKey;
        this._setAnswering(true);
        const same = () => this._card !== null && key === this._shownKey;
        this._daemon?.[a.method](a.id, resolved => {
            if (same())
                this._setAnswering(false);
            if (!resolved)
                this._showMessage('Ya no estaba pendiente');
        }, (name, message) => {
            if (same())
                this._setAnswering(false);
            this._showMessage(name === null ? 'Sin respuesta; mira en la ventana si se aplicó' : errorText(name, message));
        });
    }

    // F5-U02: la insignia y la lista. Un aviso nuevo no despliega la isla ni pone temporizadores: se ve
    // en la insignia y la lista espera a que el usuario abra el panel.
    _updateAlerts(raw) {
        const view = alertsView(raw);
        // Un aviso por racha: si vuelve a llegar bien y luego mal otra vez, se avisa de nuevo.
        if (view.malformed && !this._warnedAlerts)
            console.warn('Dayana: la propiedad Alerts llegó mal formada');
        this._warnedAlerts = view.malformed === true;
        // Solo se rehace si cambió: cualquier otra propiedad también llega aquí, y rehacer quitaría el foco.
        const key = JSON.stringify(view);
        if (key === this._alertsKey)
            return;
        this._alertsKey = key;
        const n = view.items.length;
        // Ilegible no es «sin avisos»: insignia neutra «?».
        this._badge.text = view.malformed ? '?' : String(n);
        this._badge.visible = view.malformed === true || n > 0;
        // El ámbar de la insignia también se dice: el color solo acompaña.
        const important = view.warn ? ` (${n === 1 ? 'importante' : 'alguno importante'})` : '';
        this._badge.accessible_name = view.malformed ? 'Avisos ilegibles' : `${n} ${n === 1 ? 'aviso' : 'avisos'}${important}`;
        this._badge.style_class = view.warn ? 'dayana-badge dayana-badge-warn' : 'dayana-badge';
        this._alertsSpoken = this._badge.visible ? `. ${this._badge.accessible_name}` : '';
        // El «Entendido» enfocado (por su posición): al rehacer, el foco va al de esa fila, o al último si
        // ahora hay menos; a la píldora solo si la lista queda vacía.
        const focus = global.stage.key_focus;
        const focused = focus && this._panel.visible
            ? this._alerts.get_children().findIndex(r => r.contains(focus)) : -1;
        this._clearAlertRows();
        const xs = [];
        for (const item of view.items) {
            const row = new St.BoxLayout({name: 'dayana-alert-row', style_class: 'dayana-alert-row'});
            const label = new St.Label({
                style_class: `dayana-alert ${item.cls}`, text: item.label, x_expand: true,
                y_align: Clutter.ActorAlign.CENTER,
            });
            // El aviso entero (hasta 300), en varias líneas dentro del max-width de .dayana-alert.
            label.clutter_text.line_wrap = true;
            label.clutter_text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
            label.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
            row.add_child(label);
            const x = new St.Button({
                style_class: 'dayana-button dayana-alert-x', label: 'Entendido', can_focus: true,
                accessible_name: `Entendido: ${item.label}`,
            });
            this._connect(x, 'clicked', () => this._dismissAlert(item.id), this._alertSignals);
            this._trackFocus(x, this._alertSignals);
            row.add_child(x);
            this._alerts.add_child(row);
            xs.push(x);
        }
        this._alerts.visible = n > 0;
        if (focused >= 0)
            (xs[Math.min(focused, xs.length - 1)] ?? this._pill).grab_key_focus();
    }

    // Lo que falle se explica con errorText; si ya no estaba, la propiedad Alerts ya lo refleja.
    _dismissAlert(id) {
        this._daemon?.dismissAlert(id, () => {}, (name, message) => this._showMessage(errorText(name, message)));
    }

    // F5-U10: el punto rojo, «Meet · desde HH:MM» o «Terminando · N partes» y el botón. Sin
    // temporizadores: la hora de inicio no cambia. Sin dueño o sin bus no se muestra nada.
    _updateMeet(raw, live) {
        const view = meetView(raw);
        // null con dueño: aún no publicada (meetView no la da por mal formada; GS M1).
        const malformed = live && view.malformed === true;
        if (malformed && !this._warnedMeet) {
            const why = Array.isArray(raw)
                ? `lista de ${raw.length}, estado ${JSON.stringify(String(raw[0]).slice(0, 32))}` : typeof raw;
            console.warn(`Dayana: la propiedad Meet llegó mal formada (${why})`);
        }
        this._warnedMeet = malformed;
        this._meetDot.visible = live && view.dot;
        this._meetLabel.text = view.label;
        this._meetLabel.visible = live && view.label !== '';
        this._meetHint.text = view.hint;
        this._meetHint.visible = live && view.hint !== '';
        const shown = live ? view : null;
        if ((shown?.button ?? null) !== (this._meetView?.button ?? null))
            this._meetChangedAt = GLib.get_monotonic_time() / 1000;
        this._meetView = shown;
        const visible = shown !== null && view.button !== null;
        // Como con los «Entendido» de los avisos: el foco no se pierde con el botón (la isla se plegaría).
        if (!visible && this._meetButton.has_key_focus())
            this._pill.grab_key_focus();
        this._meetButton.visible = visible;
        if (view.button !== null) {
            this._meetButton.label = view.button;
            this._meetButton.accessible_name = view.button;
        }
        this._meetSpoken = live && view.label !== '' ? `. ${view.label}` : '';
    }

    // Una llamada cada vez: el botón queda inerte hasta la respuesta (5 s como mucho, en _call).
    _toggleMeet() {
        if (this._meetBusy)
            return;
        if (!this._daemon) {
            console.warn('Dayana: botón de Meet sin conexión con el demonio');
            return;
        }
        this._message.visible = false;
        const action = meetAction(this._meetView, this._meetChangedAt, GLib.get_monotonic_time() / 1000);
        if (action === null) {
            this._showMessage('El botón acaba de cambiar; vuelve a pulsarlo');
            return;
        }
        this._setMeetBusy(true);
        const fail = (name, message) => {
            this._setMeetBusy(false);
            this._showMessage(meetErrorText(name, message));
        };
        if (action === 'stop') {
            this._daemon.stopMeet(stopped => {
                this._setMeetBusy(false);
                if (!stopped)
                    this._showMessage('Meet ya no estaba grabando');
            }, fail);
        } else {
            this._daemon.startMeet(() => this._setMeetBusy(false), fail);
        }
    }

    _setMeetBusy(on) {
        this._meetBusy = on;
        if (!this._meetButton)
            return;
        // Como en card.js: reactive y :insensitive van juntos.
        this._meetButton.reactive = !on;
        if (on)
            this._meetButton.add_style_pseudo_class('insensitive');
        else
            this._meetButton.remove_style_pseudo_class('insensitive');
    }

    _clearAlertRows() {
        for (const [obj, id] of this._alertSignals)
            obj.disconnect(id);
        this._alertSignals = [];
        this._alerts?.destroy_all_children();
    }

    _setAnswering(on) {
        this._answering = on;
        this._card.setAnswering(on);
    }

    _focusInside() {
        const focus = global.stage.key_focus;
        return Boolean(focus && this._actor.contains(focus));
    }

    _onHover() {
        if (this._actor.hover) {
            this._unfold();
            return;
        }
        // Con el teclado no se pliega: dejaría el foco en un botón oculto. Tras un clic, el foco
        // se suelta y se pliega como siempre.
        if (this._kbd && this._focusInside())
            return;
        if (this._focusInside())
            global.stage.set_key_focus(null);
        this._fold(FOLD_DELAY_MS);
    }

    _onKey(event) {
        if (event.get_key_symbol() !== Clutter.KEY_Escape)
            return Clutter.EVENT_PROPAGATE;
        global.stage.set_key_focus(null);
        // Una aprobación caducada sí deja plegar con Escape.
        this._fold(0, this._card.expired);
        return Clutter.EVENT_STOP;
    }

    // onDone se llama al quedar desplegado del todo (no si otra transición lo interrumpe).
    _unfold(onDone) {
        // Cancela un plegado pendiente: el plegado diferido es un ease, no un temporizador (§0.2, punto 9).
        this._panel.remove_all_transitions();
        if (!this._panel.visible) {
            this._panel.opacity = 0;
            this._panel.scale_y = 0;
            this._panel.show();
        }
        // Las esquinas de abajo pasan de la píldora al panel.
        this._actor.add_style_pseudo_class('expanded');
        this._withCharacter(c => c.setSize(CARD_CHARACTER_PX));
        if (!St.Settings.get().enable_animations) {
            this._panel.opacity = 255;
            this._panel.scale_y = 1;
            return;
        }
        this._panel.ease({opacity: 255, duration: UNFOLD_MS, mode: Clutter.AnimationMode.EASE_OUT_QUAD});
        this._panel.ease({
            scale_y: 1, duration: UNFOLD_MS, mode: Clutter.AnimationMode.EASE_OUT_BACK, onComplete: onDone,
        });
    }

    _fold(delay, force = false) {
        // Con la tarjeta a la vista (también la ilegible) el panel no se pliega: el foco podría estar
        // en uno de sus botones, que no entran en el bucle de key-focus-in/out.
        if (!this._panel.visible || (this._card?.actor.visible && !force))
            return;
        this._panel.remove_all_transitions();
        // Sin animaciones el final se aplica aquí: no depende de que llegue un onComplete.
        if (!St.Settings.get().enable_animations) {
            this._folded();
            return;
        }
        this._panel.ease({
            opacity: 0, scale_y: 0, delay, duration: FOLD_MS, mode: Clutter.AnimationMode.EASE_OUT_QUAD,
            // Solo si termina: un remove_all_transitions() al volver a entrar no lo llama.
            onComplete: () => this._folded(),
        });
    }

    _folded() {
        this._panel.hide();
        this._actor.remove_style_pseudo_class('expanded');
        this._withCharacter(c => c.setSize(CHARACTER_PX));
        this._message.visible = false;
    }

    _showMessage(text) {
        if (!this._message)
            return;
        this._message.text = text;
        this._message.visible = true;
        // shortcut: sin animaciones del sistema el mensaje no se pliega solo (se pliega al salir el
        // ratón o con Escape), porque el plegado diferido usa ease; mejorarlo si se echa de menos.
        this._unfoldBriefly();
    }

    // Despliega el panel y, si no hay ratón ni foco dentro, lo pliega solo a los MESSAGE_MS.
    _unfoldBriefly() {
        this._unfold(() => {
            if (!this._actor.hover && !this._focusInside())
                this._fold(MESSAGE_MS);
        });
    }

    _openWindow() {
        const app = Shell.AppSystem.get_default().lookup_app(WINDOW_APP_ID);
        if (!app) {
            console.warn(`Dayana: no se encontró ${WINDOW_APP_ID}`);
            this._showMessage('Falta instalar la ventana de Dayana');
            return;
        }
        this._fold(0);
        // Si falla, el cursor de carga de StartupNotify se quedaría sin explicación.
        try {
            app.activate();
        } catch (e) {
            console.warn(`Dayana: no se pudo abrir la ventana: ${e.message}`);
            this._showMessage('No se pudo abrir la ventana');
        }
    }

    // W-P8: el panel crece hacia dentro de la pantalla, encima de la píldora si la isla va abajo.
    _applyPosition() {
        const bottom = this._position === 'bottom';
        if (bottom)
            this._actor.set_child_below_sibling(this._panel, this._pill);
        else
            this._actor.set_child_above_sibling(this._panel, this._pill);
        this._panel.set_pivot_point(0.5, bottom ? 1 : 0);
        if (bottom)
            this._actor.add_style_pseudo_class('bottom');
        else
            this._actor.remove_style_pseudo_class('bottom');
    }

    _reposition() {
        // AR-16: fuera del escenario, Clutter avisa de un allocate espurio.
        if (!this._actor?.get_stage())
            return;
        const monitor = Main.layoutManager.primaryMonitor;
        if (!monitor) {
            this._actor.hide();
            if (!this._warnedNoMonitor)
                console.warn('Dayana: no hay monitor principal; la isla queda oculta');
            this._warnedNoMonitor = true;
            return;
        }
        this._warnedNoMonitor = false;
        // AR-16: el tamaño natural no depende de la asignación; así se coloca también oculta
        // (pantalla completa) o con un relayout pendiente, y el primer fotograma ya sale en su sitio.
        // La píldora queda anclada y el actor entero solo se mueve si no cabe: la tarjeta no se sale del área.
        const [, width] = this._actor.get_preferred_width(-1);
        const [, height] = this._actor.get_preferred_height(width);
        const [, pillHeight] = this._pill.get_preferred_height(width);
        const area = Main.layoutManager.getWorkAreaForMonitor(monitor.index);
        const {x, y} = islandPlacement(area, {width, height: pillHeight}, {width, height}, this._position);
        this._actor.set_position(x, y);
        // La misma regla que aplica la Shell a trackFullscreen (layout.js): mostrarla sin más
        // la sacaría encima de una ventana a pantalla completa al cambiar de ancho.
        this._actor.visible = !(global.window_group.visible && monitor.inFullscreen);
    }

    // Idempotente y tolerante a una construcción a medias.
    destroy() {
        try {
            this._daemon?.destroy();
        } finally {
            this._daemon = null;
            this._stopApprovalTimers();
            if (this._laterId)
                global.compositor.get_laters().remove(this._laterId);
            this._laterId = 0;
            if (this._monitorsId)
                Main.layoutManager.disconnect(this._monitorsId);
            this._monitorsId = 0;
            if (this._workareasId)
                global.display.disconnect(this._workareasId);
            this._workareasId = 0;
            for (const [settings, id] of this._gnomeSettings)
                settings.disconnect(id);
            this._gnomeSettings = [];
            for (const [obj, id] of this._signals)
                obj.disconnect(id);
            this._signals = [];
            // Antes de destruir el actor: sin señales, su temporizador y sus lecturas ya no llegan a nada.
            this._dropCharacter();
            this._clearAlertRows();
            if (this._inCtrlAltTab)
                Main.ctrlAltTabManager.removeGroup(this._actor);
            this._inCtrlAltTab = false;
            // Sin transiciones vivas: un onComplete no puede llegar a un actor destruido.
            this._panel?.remove_all_transitions();
            // AR-16: se destruye todo aún en el escenario (fuera de él, St pide el theme node y avisa).
            // Sin removeChrome: la Shell ya suelta el actor con su señal destroy (layout.js, _trackActor).
            try {
                this._card?.destroy();
            } finally {
                this._card = null;
                this._actor?.destroy();
                this._actor = null;
                this._inChrome = false;
            }
            this._pill = null;
            this._label = null;
            this._panel = null;
            this._transcript = null;
            this._provider = null;
            this._status = null;
            this._message = null;
            this._buttons = null;
            this._meetDot = null;
            this._meetLabel = null;
            this._meetHint = null;
            this._meetButton = null;
            this._alerts = null;
            this._badge = null;
        }
    }
}
