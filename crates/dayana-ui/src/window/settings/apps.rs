//! Pestaña Apps de Ajustes (MB-05, ADR-42, ADR-43).

use adw::prelude::*;

use super::text;

/// El grupo de la pestaña.
// shortcut: solo un texto; los interruptores llegan con el permiso por app (MB-01, `[apps] off`).
pub(super) fn widgets() -> adw::PreferencesGroup {
    let note = text(
        "Aquí podrás apagar cada app de Dayana (música, Wi-Fi, Claude Code…). Llega con el \
         permiso por app.",
        &["dim-label"],
    );
    note.set_wrap(true);
    let group = adw::PreferencesGroup::new();
    group.add(&note);
    group
}
