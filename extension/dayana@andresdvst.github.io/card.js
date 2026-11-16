// La tarjeta de aprobación del panel (F4.4). Solo dibuja: los temporizadores y las respuestas al
// demonio viven en island.js, que decide con answerFor antes de cada llamada (F4.7, capa 2).
import Atk from 'gi://Atk';
import Clutter from 'gi://Clutter';
import St from 'gi://St';

const LINES = 6;

// Un botón inerte no recibe clics ni foco; la pseudoclase la pone también aquí por si St no la
// sincroniza con reactive.
function setInert(button, inert) {
    button.reactive = !inert;
    button.can_focus = !inert;
    if (inert)
        button.add_style_pseudo_class('insensitive');
    else
        button.remove_style_pseudo_class('insensitive');
}

export class ApprovalCard {
    // onAnswer(yes) al pulsar Aprobar (true) o Rechazar (false); onOpen() en «ver en la ventana».
    constructor({onAnswer, onOpen}) {
        this._onAnswer = onAnswer;
        this._answers = null;
        this._yesWanted = false;
        this._answering = false;
        this._expired = false;
        // La pista de voz la decide island.js con voiceHint en cada State/Meet; aquí solo se pinta en 'normal'.
        this._kind = null;
        this._voiceOk = false;
        this._hintText = '';
        // Error 14: los contenedores llevan `name`, para que un aviso de Clutter diga cuál es.
        this.actor = new St.BoxLayout({name: 'dayana-card', style_class: 'dayana-card', vertical: true, visible: false});
        this.actor.accessible_role = Atk.Role.ALERT;

        const head = new St.BoxLayout({name: 'dayana-card-head', style_class: 'dayana-card-head'});
        this._icon = new St.Icon({style_class: 'dayana-card-icon', icon_size: 16, y_align: Clutter.ActorAlign.CENTER});
        this._icon.accessible_role = Atk.Role.FILLER;
        this._title = new St.Label({style_class: 'dayana-card-title', y_align: Clutter.ActorAlign.CENTER});
        head.add_child(this._icon);
        head.add_child(this._title);
        this._lines = Array.from({length: LINES}, () => new St.Label({style_class: 'dayana-card-line'}));
        this._command = new St.Label({style_class: 'dayana-card-command'});
        // El bloque #17171A del boceto: el detalle o el comando, sin el resto de la tarjeta.
        this._detail = new St.BoxLayout({name: 'dayana-card-detail', style_class: 'dayana-card-detail', vertical: true});
        for (const a of [...this._lines, this._command])
            this._detail.add_child(a);
        this._text = new St.Label({style_class: 'dayana-card-text'});
        this._notice = new St.Label({style_class: 'dayana-card-notice'});
        // La barra de caducidad: el relleno se encoge con scale_x, sin tocar el tamaño del panel.
        this._bar = new St.Widget({name: 'dayana-card-bar', style_class: 'dayana-card-bar'});
        this._fill = new St.Widget({name: 'dayana-card-fill', style_class: 'dayana-card-fill'});
        this._fill.set_pivot_point(0, 0.5);
        this._bar.add_child(this._fill);
        this._hint = new St.Label({style_class: 'dayana-card-hint'});
        this._open = new St.Button({
            style_class: 'dayana-card-link', label: 'ver en la ventana', can_focus: true,
            accessible_name: 'Ver la aprobación en la ventana de Dayana', x_align: Clutter.ActorAlign.START,
        });
        this._openId = this._open.connect('clicked', () => onOpen());

        // La pista va la última, bajo los botones (ADR-47 §6): _makeAnswers mete la fila justo encima.
        const parts = [head, this._detail, this._text, this._notice, this._bar, this._open, this._hint];
        for (const a of parts)
            this.actor.add_child(a);
    }

    show(view) {
        const normal = view.kind === 'normal';
        this._reset(normal ? 'dialog-question-symbolic' : 'system-lock-screen-symbolic', view.title);
        if (normal) {
            view.lines.forEach((line, i) => {
                this._lines[i].text = line;
                this._lines[i].visible = true;
            });
            this._detail.visible = view.lines.length > 0;
            if (view.truncated)
                this._showNotice('Detalle recortado: revísalo en la ventana');
            this._bar.visible = true;
            this.setFraction(view.fraction);
        } else {
            this._command.text = view.command;
            this._command.visible = true;
            this._detail.visible = true;
            this._text.text = view.text;
            this._text.visible = true;
        }
        this._kind = view.kind;
        this._voiceOk = view.voiceOk === true;
        this._applyHint();
        // Capa 1 de F4.7: sin botones si la vista no los trae (solo 'normal' exacto); ni se crean.
        // Aprobar, además, solo si se ve el detalle entero y aún no ha caducado.
        if (view.buttons === true)
            this._makeAnswers(view.approvable === true && view.fraction > 0);
        if (normal && view.fraction <= 0)
            this.setExpired();
        this.actor.show();
    }

    showIllegible() {
        this._reset('dialog-warning-symbolic', 'Aprobación ilegible: ábrela en la ventana');
        this.actor.show();
    }

    hide() {
        this._dropAnswers();
        this._kind = null;
        this._voiceOk = false;
        this._hintText = '';
        this.actor.hide();
    }

    // Texto plano: St.Label no interpreta etiquetas. Vacío la oculta.
    setHint(text) {
        this._hintText = text;
        this._applyHint();
    }

    _applyHint() {
        this._hint.text = this._hintText;
        // Caducada ya no se puede contestar, tampoco por voz.
        this._hint.visible = this._kind === 'normal' && this._hintText !== '' && !this._expired;
    }

    setFraction(fraction) {
        this._fill.scale_x = fraction;
    }

    // Aprobar nace inerte; island.js lo activa al pasar 1 s (R-38).
    setYesEnabled(on) {
        this._yesWanted = on;
        this._apply();
    }

    // Tras un clic, los dos quedan inertes hasta la respuesta: un doble clic no llama dos veces.
    setAnswering(on) {
        this._answering = on;
        this._apply();
    }

    setExpired() {
        this._expired = true;
        this.setFraction(0);
        this._showNotice('Caducada');
        this._apply();
        this._applyHint();
    }

    get expired() {
        return this._expired;
    }

    // 'normal', 'sudo' o 'unknown' de la tarjeta a la vista; null sin tarjeta o ilegible.
    get kind() {
        return this._kind;
    }

    // ¿Puede contestarla la voz? (MB-15v; false sin tarjeta, ilegible o en un correo, CC-11.10.)
    get voiceOk() {
        return this._voiceOk;
    }

    get hasYes() {
        return Boolean(this._answers?.yes) && !this._expired;
    }

    _reset(iconName, title) {
        this._dropAnswers();
        this._yesWanted = false;
        this._answering = false;
        this._expired = false;
        this._kind = null;
        this._voiceOk = false;
        this._hintText = '';
        this._icon.icon_name = iconName;
        this._title.text = title;
        this.actor.accessible_name = title;
        for (const a of [this._detail, ...this._lines, this._command, this._text, this._notice, this._bar, this._hint])
            a.visible = false;
    }

    _showNotice(text) {
        this._notice.text = text;
        this._notice.visible = true;
    }

    _apply() {
        if (!this._answers)
            return;
        setInert(this._answers.no, this._answering || this._expired);
        if (this._answers.yes)
            setInert(this._answers.yes, !this._yesWanted || this._answering || this._expired);
    }

    _makeAnswers(withYes) {
        const row = new St.BoxLayout({style_class: 'dayana-buttons'});
        // Rechazar primero: va antes en el orden de foco y lleva el estilo por defecto.
        const no = new St.Button({style_class: 'dayana-button', label: 'Rechazar', can_focus: true, accessible_name: 'Rechazar'});
        row.add_child(no);
        const ids = [[no, no.connect('clicked', () => this._onAnswer(false))]];
        let yes = null;
        if (withYes) {
            yes = new St.Button({style_class: 'dayana-button dayana-button-yes', label: 'Aprobar', accessible_name: 'Aprobar'});
            row.add_child(yes);
            ids.push([yes, yes.connect('clicked', () => this._onAnswer(true))]);
        }
        this.actor.insert_child_below(row, this._hint);
        this._answers = {row, no, yes, ids};
        this._apply();
    }

    _dropAnswers() {
        if (!this._answers)
            return;
        for (const [obj, id] of this._answers.ids)
            obj.disconnect(id);
        this._answers.row.destroy();
        this._answers = null;
    }

    destroy() {
        this._dropAnswers();
        if (this._openId)
            this._open.disconnect(this._openId);
        this._openId = 0;
        this.actor?.destroy();
        this.actor = null;
        this._onAnswer = null;
    }
}
