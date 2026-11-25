// La tarjeta de aprobación del panel (F4.4). Solo dibuja: los temporizadores y las respuestas al
// demonio viven en island.js, que decide con answerFor antes de cada llamada (F4.7, capa 2).
// PN3 (ADR-60): el detalle es un St.ScrollView de alto fijo; Aprobar exige ver el final (seenEnd).
import Atk from 'gi://Atk';
import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';
import Pango from 'gi://Pango';
import St from 'gi://St';
import {seenAll, SCROLL_HINT} from './model.js';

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
        // PN3 (ADR-60): el detalle es un St.ScrollView enfocable con una sola etiqueta que envuelve
        // (line_wrap, WORD_CHAR, sin elipsis). Alto fijo por CSS (~10 líneas, CC-13.7). _command va
        // para 'sudo'; en 'normal' se oculta y se ve el ScrollView.
        // ALTO 2 (G2 ronda 1): St.Label no tiene line_wrap/line_wrap_mode/ellipsize (lanza excepción en
        // GJS); van en clutter_text, como hace island.js con los avisos. Sin esto, la isla no arranca.
        this._detailLabel = new St.Label({style_class: 'dayana-card-detail-text'});
        this._detailLabel.clutter_text.line_wrap = true;
        this._detailLabel.clutter_text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
        this._detailLabel.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
        // ALTO 3 (G2 ronda 1): add_actor se retiró en GNOME Shell reciente; set_child existe desde GS 46.
        // MEDIO accesibilidad: el ScrollView enfocable lleva nombre y rol SCROLL_PANE para el lector.
        this._scroll = new St.ScrollView({
            name: 'dayana-card-scroll', style_class: 'dayana-card-scroll',
            hscrollbar_policy: St.PolicyType.NEVER, can_focus: true,
            accessible_name: 'Detalle de la aprobación',
        });
        this._scroll.accessible_role = Atk.Role.SCROLL_PANE;
        this._scroll.set_child(this._detailLabel);
        this._command = new St.Label({style_class: 'dayana-card-command'});
        // El bloque #17171A del boceto: el detalle (ScrollView) o el comando, sin el resto de la tarjeta.
        this._detail = new St.BoxLayout({name: 'dayana-card-detail', style_class: 'dayana-card-detail', vertical: true});
        this._detail.add_child(this._scroll);
        this._detail.add_child(this._command);
        // MEDIO ronda 1: _measured evita que seenEnd se dé por visto con el ajuste viejo de la tarjeta
        // anterior (upper/page_size aún sin actualizar). Se pone a false en show() y a true tras el
        // primer `changed` o en el idle que pinta, lo que llegue último.
        this._measured = false;
        // Los handlers del ScrollView: _reset los suelta y reconecta en cada show, destroy los suelta.
        this._scrollId = 0;
        this._changedId = 0;
        this._keyId = 0;
        this._refreshId = 0;
        this._reconnectScroll();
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
            // PN3: el detalle entero en el ScrollView; se baja arriba al cambiar el texto.
            // MEDIO ronda 1: _measured = false invalida el «visto» hasta el primer `changed`/idle tras
            // pintar, para que seenEnd no mienta con el ajuste (upper/page_size) de la tarjeta anterior.
            this._measured = false;
            this._detailLabel.text = view.detailText;
            this._scroll.vadjustment.value = 0;
            const hasDetail = view.detailText !== '';
            this._scroll.visible = hasDetail;
            this._command.visible = false;
            this._detail.visible = hasDetail || view.tooLong === true || (view.notice !== null && view.notice !== undefined);
            // tooLong (16 KiB +): el aviso fijo; si no, SCROLL_HINT cuando no se ha visto el final.
            this._tooLong = view.tooLong === true;
            this._noticeText = view.notice;
            if (this._tooLong || view.notice !== null)
                this._showNotice(view.notice);
            this._bar.visible = true;
            this.setFraction(view.fraction);
        } else {
            this._command.text = view.command;
            this._command.visible = true;
            this._scroll.visible = false;
            this._detail.visible = true;
            this._text.text = view.text;
            this._text.visible = true;
            this._tooLong = false;
            this._noticeText = null;
        }
        this._kind = view.kind;
        this._voiceOk = view.voiceOk === true;
        this._applyHint();
        // Capa 1 de F4.7: sin botones si la vista no los trae (solo 'normal' exacto); ni se crean.
        // Aprobar, además, exige ver el final (seenEnd); el «no» no.
        if (view.buttons === true)
            this._makeAnswers(view.approvable === true && view.fraction > 0);
        if (normal && view.fraction <= 0)
            this.setExpired();
        // PN3: tras pintar, se mira el final (puede que quepa y ya esté visto) y la pista.
        this._refreshYes();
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

    // PN3 (ADR-60): ¿se ha visto el final del detalle? page > 0 y value + page >= upper - 1. Además exige
    // _measured (MEDIO ronda 1): tras show(), el ajuste aún tiene upper/page_size de la tarjeta anterior;
    // hasta que el layout mida el texto nuevo, no se da por visto (aunque seenAll diga true).
    get seenEnd() {
        if (!this._measured)
            return false;
        const adj = this._scroll.vadjustment;
        return seenAll(adj.value, adj.page_size, adj.upper);
    }

    // PN3: al desplazarse, se reevalúan Aprobar (seenEnd) y la pista (SCROLL_HINT) en un idle. El aviso
    // de tooLong es fijo y manda sobre SCROLL_HINT.
    _refreshYes() {
        this._apply();
        if (this._kind !== 'normal' || this._expired || this._tooLong)
            return;
        if (this._detailLabel.text === '')
            return;
        const adj = this._scroll.vadjustment;
        // MEDIO ronda 1: si no se pudo medir (page_size 0 justo tras pintar, o el ScrollView no mapeó),
        // no se pide bajar algo que quizá no exista; va el aviso de «no se pudo medir» y un warn.
        if (!this._measured || adj.page_size === 0) {
            console.warn('dayana: no se pudo medir el detalle de la aprobación');
            this._showNotice('No se pudo medir el detalle: ábrela en la ventana');
            return;
        }
        if (!this.seenEnd)
            this._showNotice(SCROLL_HINT);
        else
            this._notice.visible = false;
    }

    _scheduleRefresh() {
        if (this._refreshId)
            return;
        this._refreshId = GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
            this._refreshId = 0;
            // MEDIO ronda 1: el idle corre tras el layout del frame; ya se puede dar por medido.
            this._measured = true;
            this._refreshYes();
            return GLib.SOURCE_REMOVE;
        });
    }

    // Teclas de desplazamiento del detalle: ↑ ↓ RePág AvPág Inicio Fin.
    _onKey(event) {
        const adj = this._scroll.vadjustment;
        const step = adj.step_increment || 24;
        const page = adj.page_size || step * 4;
        let value = null;
        switch (event.get_key_symbol()) {
            case Clutter.KEY_Up: value = Math.max(0, adj.value - step); break;
            case Clutter.KEY_Down: value = Math.min(adj.upper - adj.page_size, adj.value + step); break;
            case Clutter.KEY_Page_Up: value = Math.max(0, adj.value - page); break;
            case Clutter.KEY_Page_Down: value = Math.min(adj.upper - adj.page_size, adj.value + page); break;
            case Clutter.KEY_Home: value = 0; break;
            case Clutter.KEY_End: value = Math.max(0, adj.upper - adj.page_size); break;
        }
        if (value !== null) {
            adj.value = value;
            return Clutter.EVENT_STOP;
        }
        return Clutter.EVENT_PROPAGATE;
    }

    // PN3 MEDIO 8: conectar los tres handlers del ScrollView. Se llama en el constructor y tras cada
    // _reset (que los suelta), para no acumular señales al cambiar de aprobación.
    _reconnectScroll() {
        this._scrollId = this._scroll.vadjustment.connect('notify::value', () => this._scheduleRefresh());
        this._changedId = this._scroll.vadjustment.connect('changed', () => { this._measured = true; this._scheduleRefresh(); });
        this._keyId = this._scroll.connect('key-press-event', (a, e) => this._onKey(e));
    }

    _reset(iconName, title) {
        this._dropAnswers();
        if (this._refreshId) {
            GLib.Source.remove(this._refreshId);
            this._refreshId = 0;
        }
        // PN3 MEDIO 8: se sueltan los handlers del ScrollView y se reconectan (no acumular).
        if (this._scrollId) {
            this._scroll.vadjustment.disconnect(this._scrollId);
            this._scrollId = 0;
        }
        if (this._changedId) {
            this._scroll.vadjustment.disconnect(this._changedId);
            this._changedId = 0;
        }
        if (this._keyId) {
            this._scroll.disconnect(this._keyId);
            this._keyId = 0;
        }
        this._yesWanted = false;
        this._answering = false;
        this._expired = false;
        this._kind = null;
        this._voiceOk = false;
        this._hintText = '';
        this._tooLong = false;
        this._noticeText = null;
        this._measured = false;
        this._icon.icon_name = iconName;
        this._title.text = title;
        this.actor.accessible_name = title;
        for (const a of [this._detail, this._scroll, this._command, this._text, this._notice, this._bar, this._hint])
            a.visible = false;
        // PN3 MEDIO 8: reconectar los handlers sueltos arriba (no acumular entre aprobaciones).
        this._reconnectScroll();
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
            setInert(this._answers.yes, !this._yesWanted || !this.seenEnd || this._answering || this._expired);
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
        // PN3: la fila va antes que «ver en la ventana» (orden de foco: detalle → Rechazar → Aprobar → ver).
        this.actor.insert_child_below(row, this._open);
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
        if (this._refreshId)
            GLib.Source.remove(this._refreshId);
        this._refreshId = 0;
        // PN3: los handlers del ScrollView se sueltan antes de destruir el actor.
        if (this._scrollId)
            this._scroll.vadjustment.disconnect(this._scrollId);
        this._scrollId = 0;
        if (this._changedId)
            this._scroll.vadjustment.disconnect(this._changedId);
        this._changedId = 0;
        if (this._keyId)
            this._scroll.disconnect(this._keyId);
        this._keyId = 0;
        if (this._openId)
            this._open.disconnect(this._openId);
        this._openId = 0;
        this.actor?.destroy();
        this.actor = null;
        this._onAnswer = null;
    }
}
