#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! La lógica pura de Ajustes (`ui_settings`), que comparten la ventana de GTK y la de Windows.
//! Movidas de `dayana-ui/tests/{window_view,accent_view}.rs` (W-11b).

use dayana_common::config::{ProviderKind, SttChoice};
use dayana_common::fsutil::Written;
use dayana_common::ui_settings::{
    add_tooltip, can_add, can_remove, key_subtitle, missing_model, move_down, move_up,
    provider_status, save_outcome, stt_warning,
};
use dayana_common::ui_text::strip_unsafe;

fn live() -> Vec<(String, String, String)> {
    vec![
        ("nvidia".into(), "m1".into(), "disponible".into()),
        ("vertex".into(), "m2".into(), "enfriando (5 min)".into()),
    ]
}

#[test]
fn provider_status_needs_same_position_kind_and_model() {
    let p = live();
    assert_eq!(
        provider_status(0, ProviderKind::Nvidia, "m1", &p).as_deref(),
        Some("disponible")
    );
    assert_eq!(
        provider_status(1, ProviderKind::Vertex, "m2", &p).as_deref(),
        Some("enfriando (5 min)")
    );
    // Otro tipo, otro modelo, la posición de otra fila o más filas que `Providers`: nada.
    assert_eq!(provider_status(0, ProviderKind::Groq, "m1", &p), None);
    assert_eq!(provider_status(0, ProviderKind::Nvidia, "m2", &p), None);
    assert_eq!(provider_status(0, ProviderKind::Vertex, "m2", &p), None);
    assert_eq!(provider_status(2, ProviderKind::Nvidia, "m1", &p), None);
    assert_eq!(provider_status(0, ProviderKind::Nvidia, "m1", &[]), None);
    // El modelo se compara entero, sin mayúsculas ni recortes.
    assert_eq!(provider_status(0, ProviderKind::Nvidia, "M1", &p), None);
    assert_eq!(provider_status(0, ProviderKind::Nvidia, "m1 ", &p), None);
}

#[test]
fn provider_status_text_is_returned_as_is_for_the_view_to_clean() {
    // El texto viene del demonio: la vista lo limpia con `strip_unsafe` al mostrarlo.
    let p = vec![("groq".to_owned(), "m".to_owned(), "ok\u{1b}[2J".to_owned())];
    let shown = provider_status(0, ProviderKind::Groq, "m", &p).map(|t| strip_unsafe(&t));
    assert_eq!(shown.as_deref(), Some("ok[2J"));
}

#[test]
fn stt_warning_table_four_choices_by_key_presence() {
    const SALE: &str = "el audio de la frase sale del PC";
    // (opción, proveedor en el aviso de clave)
    for (choice, name) in [
        (SttChoice::Groq, "Groq"),
        (SttChoice::OpenRouter, "OpenRouter"),
        (SttChoice::Nvidia, "Nvidia"),
    ] {
        let with_key = stt_warning(choice, Some(true)).unwrap_or_default();
        assert!(with_key.contains(SALE), "{choice:?}: {with_key}");
        assert!(
            !with_key.contains("falta la clave"),
            "{choice:?}: {with_key}"
        );

        let no_key = stt_warning(choice, Some(false)).unwrap_or_default();
        assert!(no_key.contains(SALE), "{choice:?}: {no_key}");
        assert!(
            no_key.contains(&format!("falta la clave de {name}")),
            "{choice:?}: {no_key}"
        );

        // `secrets.toml` ilegible: se avisa del audio, pero no se afirma que falte la clave.
        let unknown = stt_warning(choice, None).unwrap_or_default();
        assert!(unknown.contains(SALE), "{choice:?}: {unknown}");
        assert!(!unknown.contains("falta la clave"), "{choice:?}: {unknown}");
    }
    // El local no manda audio ni necesita clave, la tenga o no.
    for has in [Some(true), Some(false), None] {
        assert_eq!(stt_warning(SttChoice::Local, has), None);
    }
}

#[test]
fn stt_provider_names_the_key_each_whisper_uses() {
    use dayana_common::ui_settings::stt_provider;
    assert_eq!(stt_provider(SttChoice::Local), None);
    assert_eq!(
        stt_provider(SttChoice::Groq),
        Some((ProviderKind::Groq, "Groq"))
    );
    assert_eq!(
        stt_provider(SttChoice::OpenRouter),
        Some((ProviderKind::OpenRouter, "OpenRouter"))
    );
    assert_eq!(
        stt_provider(SttChoice::Nvidia),
        Some((ProviderKind::Nvidia, "Nvidia"))
    );
}

#[test]
fn live_status_tells_no_data_from_not_running_this_way() {
    use dayana_common::ui_settings::live_status;
    assert_eq!(
        live_status(0, ProviderKind::Nvidia, "m1", &[]),
        "Sin datos de Dayana ahora"
    );
    let p = live();
    assert_eq!(live_status(0, ProviderKind::Nvidia, "m1", &p), "disponible");
    assert_eq!(
        live_status(0, ProviderKind::Groq, "m1", &p),
        "No está en marcha con este tipo y este modelo"
    );
    let dirty = vec![(
        "groq".to_owned(),
        "m".to_owned(),
        "ok\u{1b}[2J\u{200B}".to_owned(),
    )];
    assert_eq!(live_status(0, ProviderKind::Groq, "m", &dirty), "ok[2J");
}

#[test]
fn plan_save_checks_every_typed_key_and_repeated_providers_without_the_key() {
    use dayana_common::ui_settings::plan_save;
    const BAD: &str = "SECRETO con espacio";
    const GOOD: &str = "SECRETO_ok-1";
    // Sin claves: nada que escribir. Con una buena: su fila.
    assert_eq!(plan_save(&[(ProviderKind::Groq, "")]), Ok(vec![]));
    assert_eq!(
        plan_save(&[(ProviderKind::Groq, ""), (ProviderKind::Nvidia, GOOD)]),
        Ok(vec![1])
    );
    // Una mala en cualquier fila: no se escribe nada, y el aviso no lleva la clave.
    let e =
        plan_save(&[(ProviderKind::Groq, GOOD), (ProviderKind::Nvidia, BAD)]).expect_err("mala");
    assert!(e.contains("proveedor 2"), "{e}");
    assert!(!e.contains("SECRETO"), "{e}");
    // Dos filas del mismo tipo con clave tecleada: no se sabe cuál vale.
    let e = plan_save(&[
        (ProviderKind::Groq, GOOD),
        (ProviderKind::Nvidia, ""),
        (ProviderKind::Groq, GOOD),
    ])
    .expect_err("repetida");
    assert!(e.contains("1 y 3") && e.contains("los dos Groq"), "{e}");
    assert!(!e.contains("SECRETO"), "{e}");
    // El mismo tipo dos veces pero con una sola clave tecleada sí vale.
    assert_eq!(
        plan_save(&[(ProviderKind::Groq, GOOD), (ProviderKind::Groq, "")]),
        Ok(vec![0])
    );
}

// F5-U11 (RF-08.11). CONTRATO nuevo, en `dayana_common::ui_settings`:
// - `can_add_repo(n: usize) -> bool`: `n < MAX_WATCH_REPOS` (10).
// - `parse_watch_repos(&[String]) -> Result<Vec<WatchRepo>, String>`: ignora las filas vacías (o solo
//   espacios); el error es fijo, con el número de fila (1 = primera fila, contando las vacías) y sin
//   el texto tecleado: «Fila N: usa github:dueño/repo o gitlab:grupo/proyecto». Más de 10 -> Err.
// - `SettingsSnapshot::has_unsaved` (antes `settings_unsaved`, MB-05) mira también las filas de
//   repositorios (tal cual, sin normalizar).

#[test]
fn has_unsaved_sees_providers_whisper_and_typed_keys() {
    use dayana_common::config::ProviderConfig;
    use dayana_common::ui_settings::SettingsSnapshot;
    let a = vec![ProviderConfig {
        kind: ProviderKind::Groq,
        model: "m".into(),
        images: false,
        project: None,
        location: None,
    }];
    let mut b = a.clone();
    b[0].model.push('x');
    let snap = |p: &[ProviderConfig], stt| SettingsSnapshot {
        providers: p.to_vec(),
        stt,
        ..Default::default()
    };
    let loaded = snap(&a, SttChoice::Groq);
    assert!(!loaded.has_unsaved(&snap(&a, SttChoice::Groq), false));
    assert!(
        loaded.has_unsaved(&snap(&b, SttChoice::Groq), false),
        "otro modelo"
    );
    assert!(
        loaded.has_unsaved(&snap(&a, SttChoice::Local), false),
        "otro Whisper"
    );
    assert!(
        loaded.has_unsaved(&snap(&a, SttChoice::Groq), true),
        "una clave tecleada"
    );
}

#[test]
fn has_unsaved_sees_an_added_removed_or_changed_repo() {
    use dayana_common::ui_settings::SettingsSnapshot;
    let snap = |r: &[&str]| SettingsSnapshot {
        watch_repos: r.iter().map(|s| (*s).to_owned()).collect(),
        ..Default::default()
    };
    let one = snap(&["github:a/b"]);
    assert!(!one.has_unsaved(&snap(&["github:a/b"]), false));
    assert!(snap(&[]).has_unsaved(&one, false), "añadido");
    assert!(one.has_unsaved(&snap(&[]), false), "quitado");
    assert!(one.has_unsaved(&snap(&["github:a/c"]), false), "cambiado");
}

#[test]
fn can_add_repo_stops_at_the_maximum() {
    use dayana_common::ui_settings::can_add_repo;
    assert!(can_add_repo(0));
    assert!(can_add_repo(9));
    assert!(!can_add_repo(10));
    assert!(!can_add_repo(11));
}

fn rows(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn parse_watch_repos_ignores_empty_rows_and_keeps_order() {
    use dayana_common::config::{Forge, WatchRepo};
    use dayana_common::ui_settings::parse_watch_repos;
    assert_eq!(parse_watch_repos(&[]), Ok(vec![]));
    assert_eq!(parse_watch_repos(&rows(&["", "  "])), Ok(vec![]));
    let got = parse_watch_repos(&rows(&["github:a/b", "", "gitlab:g/sub/p"])).expect("valen");
    assert_eq!(
        got,
        vec![
            WatchRepo::new(Forge::Github, "a/b").expect("v"),
            WatchRepo::new(Forge::Gitlab, "g/sub/p").expect("v"),
        ]
    );
}

#[test]
fn parse_watch_repos_error_names_the_row_and_never_the_typed_text() {
    use dayana_common::ui_settings::parse_watch_repos;
    // El centinela no es un repositorio válido y no debe aparecer en el error.
    let sentinel = "bitbucket:SENTINEL-9f3a/x";
    let err = parse_watch_repos(&rows(&["github:a/b", sentinel])).expect_err("inválido");
    assert_eq!(err, "Fila 2: usa github:dueño/repo o gitlab:grupo/proyecto");
    assert!(!err.contains("SENTINEL"), "{err}");
    // La fila cuenta también las vacías.
    let err = parse_watch_repos(&rows(&["", "github:-x/b"])).expect_err("inválido");
    assert!(err.starts_with("Fila 2:"), "{err}");
}

#[test]
fn parse_watch_repos_rejects_more_than_ten() {
    use dayana_common::ui_settings::parse_watch_repos;
    let ten: Vec<String> = (0..10).map(|i| format!("github:a/r{i}")).collect();
    assert_eq!(parse_watch_repos(&ten).map(|v| v.len()), Ok(10));
    let mut eleven = ten;
    eleven.push("github:a/r10".to_owned());
    assert!(parse_watch_repos(&eleven).is_err());
}

#[test]
fn parse_watch_repos_trims_spaces_and_tabs() {
    use dayana_common::config::{Forge, WatchRepo};
    use dayana_common::ui_settings::parse_watch_repos;
    assert_eq!(
        parse_watch_repos(&rows(&[" github:a/b\t"])),
        Ok(vec![WatchRepo::new(Forge::Github, "a/b").expect("v")])
    );
}

#[test]
fn parse_watch_repos_too_many_says_the_limit_and_blank_rows_do_not_count() {
    use dayana_common::ui_settings::parse_watch_repos;
    let mut eleven: Vec<String> = (0..11).map(|i| format!("github:a/r{i}")).collect();
    assert_eq!(
        parse_watch_repos(&eleven),
        Err("Como mucho 10 repositorios".to_owned())
    );
    eleven[3] = "  ".to_owned();
    assert_eq!(parse_watch_repos(&eleven).map(|v| v.len()), Ok(10));
}

#[test]
fn parse_watch_repos_rejects_a_duplicate_without_the_text_and_names_its_row() {
    use dayana_common::ui_settings::{check_watch_repos, parse_watch_repos};
    let dup = rows(&["github:SENTINEL/x", "", " github:SENTINEL/x"]);
    let err = parse_watch_repos(&dup).expect_err("repetido");
    assert_eq!(err, "Fila 3: ese repositorio ya está en la lista");
    assert!(!err.contains("SENTINEL"), "{err}");
    // La fila que se marca en la ventana es la del error (índice 0 = la primera).
    assert_eq!(
        check_watch_repos(&dup).map_err(|(row, _)| row),
        Err(Some(2))
    );
    let bad = rows(&["", "bitbucket:a/b"]);
    assert_eq!(
        check_watch_repos(&bad).map_err(|(row, _)| row),
        Err(Some(1))
    );
    let many: Vec<String> = (0..11).map(|i| format!("github:a/r{i}")).collect();
    assert_eq!(check_watch_repos(&many).map_err(|(row, _)| row), Err(None));
}

// G2 de MB-05 parte 2: `alerts_to_save` pasa a `alerts_merge(fresh, loaded, now, parsed)`, que
// pone solo lo cambiado en Avisos encima del `[alerts]` releído al guardar.
fn snap_repos(r: &[&str]) -> dayana_common::ui_settings::SettingsSnapshot {
    dayana_common::ui_settings::SettingsSnapshot {
        watch_repos: rows(r),
        ..Default::default()
    }
}

#[test]
fn alerts_merge_keeps_the_file_when_avisos_was_not_touched() {
    use dayana_common::config::{AlertsConfig, Forge, WatchRepo};
    use dayana_common::ui_settings::alerts_merge;
    let a = WatchRepo::new(Forge::Github, "a/b").expect("v");
    let fresh = AlertsConfig {
        watch_repos: vec![a.clone()],
        ..AlertsConfig::default()
    };
    let one = snap_repos(&["github:a/b"]);
    // Sin tocar, leído o no: `None`, y `ConfigDraft` conserva el archivo.
    assert_eq!(
        alerts_merge(Some(&fresh), &one, &one, vec![a.clone()]),
        None
    );
    assert_eq!(alerts_merge(None, &one, &one, vec![a.clone()]), None);
    // Tocado: lo de la página.
    let none = snap_repos(&[]);
    assert_eq!(
        alerts_merge(None, &none, &one, vec![a.clone()]),
        Some(AlertsConfig {
            watch_repos: vec![a],
            ..AlertsConfig::default()
        })
    );
    // Tocado y vuelto al original (otra fila escrita y borrada), o una fila en blanco: no cuenta.
    assert_eq!(
        alerts_merge(None, &none, &snap_repos(&["", " "]), vec![]),
        None
    );
    assert_eq!(alerts_merge(None, &none, &snap_repos(&[""]), vec![]), None);
}

#[test]
fn alerts_merge_keeps_the_flags_of_the_file_when_only_the_repos_change() {
    use dayana_common::config::{AlertsConfig, Forge, WatchRepo};
    use dayana_common::ui_settings::alerts_merge;
    let a = WatchRepo::new(Forge::Github, "a/b").expect("v");
    let b = WatchRepo::new(Forge::Gitlab, "g/p").expect("v");
    let fresh = AlertsConfig {
        watch_repos: vec![a],
        battery: false,
        disk: false,
        speak: false,
    };
    // Los interruptores de la página dicen «encendidos» (los cargados), pero nadie los tocó:
    // mandan los del archivo, apagados.
    let saved = alerts_merge(
        Some(&fresh),
        &snap_repos(&["github:a/b"]),
        &snap_repos(&["gitlab:g/p"]),
        vec![b.clone()],
    )
    .expect("tocado");
    assert_eq!(
        saved,
        AlertsConfig {
            watch_repos: vec![b],
            ..fresh
        }
    );
    assert!(!saved.battery && !saved.disk && !saved.speak);
}

#[test]
fn save_outcome_warns_only_when_the_directory_was_not_synced() {
    assert_eq!(
        save_outcome(Written {
            dir_synced: true,
            unreadable: false,
            tmp_left: false
        }),
        None
    );
    assert_eq!(
        save_outcome(Written {
            dir_synced: false,
            unreadable: false,
            tmp_left: false
        })
        .as_deref(),
        Some("Guardado; no se pudo confirmar en disco")
    );
}

#[test]
fn provider_rows_are_limited_to_one_to_three() {
    assert!(can_add(0) && can_add(1) && can_add(2));
    assert!(!can_add(3) && !can_add(4));
    assert!(!can_remove(0) && !can_remove(1));
    assert!(can_remove(2) && can_remove(3));
}

#[test]
fn add_tooltip_only_when_full() {
    // AR-10d: el tooltip solo cuando «Añadir» está apagado.
    for n in 0..3 {
        assert_eq!(add_tooltip(n), None);
    }
    let full = Some("Como mucho 3 proveedores (uno principal y dos de respaldo)");
    assert_eq!(add_tooltip(3), full);
    assert_eq!(add_tooltip(4), full);
}

#[test]
fn missing_model_points_to_row() {
    // AR-20: la primera fila sin modelo (vacío o solo espacios), con su número para el usuario.
    let text = |n: usize| {
        format!(
            "Escribe el modelo del proveedor {n} (por ejemplo, el id que da la página de modelos de NVIDIA)"
        )
    };
    assert_eq!(missing_model(&["m1", "", ""]), Some((1, text(2))));
    assert_eq!(missing_model(&["", "m2"]), Some((0, text(1))));
    assert_eq!(missing_model(&["m1", "  "]), Some((1, text(2))));
}

#[test]
fn missing_model_none_when_all_filled() {
    assert_eq!(missing_model(&["m1", "m2", "m3"]), None);
    assert_eq!(missing_model(&[]), None);
}

#[test]
fn move_up_and_down_stop_at_the_edges() {
    // Devuelven la posición nueva de la fila; en el borde (o fuera de rango) no cambian nada.
    assert_eq!(move_up(0, 3), 0);
    assert_eq!(move_up(1, 3), 0);
    assert_eq!(move_up(2, 3), 1);
    assert_eq!(move_down(2, 3), 2);
    assert_eq!(move_down(1, 3), 2);
    assert_eq!(move_down(0, 3), 1);
    // Una sola fila: nada se mueve.
    assert_eq!((move_up(0, 1), move_down(0, 1)), (0, 0));
    // Índice fuera de rango o lista vacía: se queda donde está.
    assert_eq!(move_up(5, 3), 5);
    assert_eq!(move_down(5, 3), 5);
    assert_eq!((move_up(0, 0), move_down(0, 0)), (0, 0));
}

#[test]
fn key_subtitle_takes_only_whether_there_is_a_key_and_never_the_key() {
    // La firma es la garantía: no hay por dónde pasarle la clave. `None`: no se pudo leer.
    let f: fn(Option<bool>) -> &'static str = key_subtitle;
    assert_eq!(f(Some(true)), "configurada ✓");
    assert_eq!(f(Some(false)), "sin clave");
    assert_eq!(f(None), "no se pudo leer");
}

// MB-05, primera parte (RF-06.7, ADR-42). CONTRATO nuevo, en `dayana_common::ui_settings`:
// - `struct SettingsSnapshot { pub providers: Vec<ProviderConfig>, pub stt: SttChoice,
//   pub watch_repos: Vec<String> }` (Debug, Clone, PartialEq). Sustituye a la tupla `loaded` y a
//   `settings_unsaved`, que se borra. Los campos nuevos de MB-01 (apps, avisos...) se añaden aquí.
// - `SettingsSnapshot::has_unsaved(&self, now: &SettingsSnapshot, key_typed: bool) -> bool`
//   (pruebas `has_unsaved_*`):
//   `self` es lo cargado; `true` si algún campo difiere o hay una clave tecleada.
// - `on_kind_changed(p: &mut ProviderConfig, kind: ProviderKind)`: si `kind` es distinto del actual,
//   lo pone, vacía `model`, `project` y `location` y apaga `images`. Si es el mismo, no toca nada.
// - `kind_edit(on_screen, shown, new) -> KindEdit { config, clear_key }` (G2 de MB-05): lo que hace
//   la fila al cambiar el desplegable de `shown` a `new`; `clear_key` vacía la clave tecleada.
// - `move_row<T>(rows: &mut [T], i: usize, up: bool) -> usize`: intercambia la fila `i` con su
//   vecina (arriba o abajo) y devuelve su posición nueva; en el borde o fuera de rango no cambia
//   nada y devuelve `i`. Mueve la fila entera: tipo, modelo y clave viajan juntos.
// Descartado de esta parte: `SettingsEvent` (Event::Providers/Reloaded) necesita GTK; lo decide el
// implementador.

#[test]
fn on_kind_changed_clears_the_model_and_turns_images_off() {
    use dayana_common::config::ProviderConfig;
    use dayana_common::ui_settings::on_kind_changed;
    let mut p = ProviderConfig {
        kind: ProviderKind::Groq,
        model: "llama".into(),
        images: true,
        project: None,
        location: None,
    };
    on_kind_changed(&mut p, ProviderKind::Nvidia);
    assert_eq!(p.kind, ProviderKind::Nvidia);
    assert!(p.model.is_empty(), "el modelo del otro tipo no vale");
    assert!(!p.images, "«Acepta imágenes» se apaga");
}

#[test]
fn on_kind_changed_to_the_same_kind_keeps_everything() {
    use dayana_common::config::ProviderConfig;
    use dayana_common::ui_settings::on_kind_changed;
    let mut p = ProviderConfig {
        kind: ProviderKind::Groq,
        model: "llama".into(),
        images: true,
        project: None,
        location: None,
    };
    let before = p.clone();
    on_kind_changed(&mut p, ProviderKind::Groq);
    assert_eq!(p, before);
}

#[test]
fn move_row_keeps_kind_model_and_key_together() {
    use dayana_common::config::ProviderConfig;
    use dayana_common::ui_settings::move_row;
    let cfg = |kind, model: &str| ProviderConfig {
        kind,
        model: model.into(),
        images: false,
        project: None,
        location: None,
    };
    // Cada fila lleva su clave tecleada al lado, como las del formulario.
    let mut rows = vec![
        (cfg(ProviderKind::Groq, "g-model"), "key-g".to_owned()),
        (cfg(ProviderKind::Nvidia, "n-model"), "key-n".to_owned()),
        (cfg(ProviderKind::Vertex, "v-model"), "key-v".to_owned()),
    ];
    assert_eq!(move_row(&mut rows, 1, true), 0, "subir la segunda");
    assert_eq!(rows[0].0.kind, ProviderKind::Nvidia);
    assert_eq!(rows[0].0.model, "n-model");
    assert_eq!(rows[0].1, "key-n");
    assert_eq!(rows[1].0.model, "g-model");
    assert_eq!(rows[1].1, "key-g");
    assert_eq!(move_row(&mut rows, 1, false), 2, "bajar la segunda");
    assert_eq!(rows[2].0.model, "g-model");
    assert_eq!(rows[2].0.kind, ProviderKind::Groq);
    assert_eq!(rows[2].1, "key-g");
    assert_eq!(rows[1].0.model, "v-model");
    assert_eq!(rows[1].1, "key-v");
}

#[test]
fn move_row_at_the_edges_or_out_of_range_changes_nothing() {
    use dayana_common::ui_settings::move_row;
    let mut rows = vec!["a", "b", "c"];
    assert_eq!(move_row(&mut rows, 0, true), 0);
    assert_eq!(move_row(&mut rows, 2, false), 2);
    assert_eq!(move_row(&mut rows, 9, true), 9);
    assert_eq!(move_row(&mut rows, 9, false), 9);
    assert_eq!(rows, ["a", "b", "c"]);
    let mut empty: Vec<&str> = vec![];
    assert_eq!(move_row(&mut empty, 0, true), 0);
}

// G2 de MB-05, parte 1 (PT ALTO, SEC y R MEDIO): el cableado del desplegable de tipo.

fn provider(kind: ProviderKind, model: &str) -> dayana_common::config::ProviderConfig {
    dayana_common::config::ProviderConfig {
        kind,
        model: model.into(),
        images: false,
        project: None,
        location: None,
    }
}

#[test]
fn kind_edit_follows_groq_nvidia_vertex_with_the_shown_kind_advancing() {
    use dayana_common::ui_settings::kind_edit;
    // La fila ya dice el tipo nuevo; `shown` es el que tenía.
    let mut on_screen = provider(ProviderKind::Nvidia, "llama");
    on_screen.images = true;
    let mut shown = ProviderKind::Groq;
    let edit = kind_edit(&on_screen, shown, ProviderKind::Nvidia);
    assert!(edit.clear_key, "la clave de Groq no vale para NVIDIA");
    assert_eq!(edit.config, provider(ProviderKind::Nvidia, ""));
    shown = edit.config.kind;
    // En NVIDIA se escribe otro modelo, y en la fila oculta de Vertex queda un texto viejo.
    let mut on_screen = provider(ProviderKind::Vertex, "deepseek");
    on_screen.images = true;
    on_screen.project = Some("viejo".into());
    on_screen.location = Some("global".into());
    let edit = kind_edit(&on_screen, shown, ProviderKind::Vertex);
    assert!(edit.clear_key);
    assert_eq!(edit.config, provider(ProviderKind::Vertex, ""));
    assert_eq!(edit.config.kind, ProviderKind::Vertex, "`shown` avanza");
}

#[test]
fn kind_edit_to_the_same_kind_changes_nothing_and_keeps_the_key() {
    use dayana_common::ui_settings::kind_edit;
    let mut on_screen = provider(ProviderKind::Vertex, "m");
    on_screen.images = true;
    on_screen.project = Some("p".into());
    on_screen.location = Some("l".into());
    let edit = kind_edit(&on_screen, ProviderKind::Vertex, ProviderKind::Vertex);
    assert!(!edit.clear_key);
    assert_eq!(edit.config, on_screen);
}

#[test]
fn kind_edit_clears_the_key_only_when_the_kind_changes() {
    use dayana_common::ui_settings::kind_edit;
    for shown in ProviderKind::ALL {
        for new in ProviderKind::ALL {
            let edit = kind_edit(&provider(new, "m"), shown, new);
            assert_eq!(edit.clear_key, shown != new, "{shown:?} -> {new:?}");
        }
    }
}

#[test]
fn has_unsaved_sees_images_the_order_and_the_vertex_fields() {
    use dayana_common::ui_settings::SettingsSnapshot;
    let snap = |providers: Vec<dayana_common::config::ProviderConfig>| SettingsSnapshot {
        providers,
        ..Default::default()
    };
    let mut vertex = provider(ProviderKind::Vertex, "m");
    vertex.project = Some("p".into());
    vertex.location = Some("l".into());
    let groq = provider(ProviderKind::Groq, "g");
    let loaded = snap(vec![groq.clone(), vertex.clone()]);
    assert!(!loaded.has_unsaved(&snap(vec![groq.clone(), vertex.clone()]), false));
    let mut images = groq.clone();
    images.images = true;
    assert!(
        loaded.has_unsaved(&snap(vec![images, vertex.clone()]), false),
        "solo «Acepta imágenes»"
    );
    assert!(
        loaded.has_unsaved(&snap(vec![vertex.clone(), groq.clone()]), false),
        "otro orden"
    );
    let mut project = vertex.clone();
    project.project = Some("q".into());
    assert!(
        loaded.has_unsaved(&snap(vec![groq.clone(), project]), false),
        "otro proyecto"
    );
    let mut location = vertex;
    location.location = Some("global".into());
    assert!(
        loaded.has_unsaved(&snap(vec![groq, location]), false),
        "otra región"
    );
}

// ---------- MB-05 parte 2: pestañas Apps y Avisos, «un Guardar = una escritura» (RF-06.7) ----------
// CONTRATO, en `dayana_common::ui_settings`, tras la G2 de la parte 2:
// - `SettingsSnapshot` gana `apps_off: AppsOff` y `alerts: AlertSwitches { battery, disk, speak }`
//   (de serie, como `config.toml` sin esas secciones: ninguna app apagada, avisos encendidos);
//   `has_unsaved` los compara.
// - `struct AppsView { pub shown: AppsOff, pub warn: bool }` y `apps_to_show(read: Option<AppsOff>)`:
//   `None` (no se pudo leer) -> `AppsOff::ALL` y `warn`.
// - `apps_merge(fresh, loaded, now, read_ok) -> Option<AppsOff>`: con `read_ok` falso, siempre
//   `Some(now)` (lo que se ve es lo que se guarda); sin tocar, `None`; si no, solo las apps
//   cambiadas de `loaded` a `now` encima de `fresh` (o de `ALL` si no se pudo releer).
// - `alerts_merge(fresh: Option<&AlertsConfig>, loaded: &SettingsSnapshot, now: &SettingsSnapshot,
//   parsed: Vec<WatchRepo>) -> Option<AlertsConfig>`: igual para Avisos.
// - `struct SavePlan { alerts: Option<AlertsConfig>, apps_off: Option<AppsOff>, keys: Vec<usize> }`,
//   `enum SaveStep { WriteConfig, SaveKey(usize), Reload }`,
//   `save_steps(rows, alerts: Option<AlertsConfig>, apps_off: Option<AppsOff>) -> Result<SavePlan,
//   String>` (con `plan_save`) y `run_steps(&plan, exec: FnMut(SaveStep) -> Result<(), E>) ->
//   Vec<(SaveStep, E)>`: escritura -> claves -> recarga; si falla la escritura, para ahí; si
//   falla una clave, sigue.
// - `save_outcome(written)` avisa también con `written.unreadable` y nombra `config.toml.ilegible`.

mod mb05_part2 {
    use dayana_common::config::{AlertsConfig, App, AppsOff, ProviderKind};
    use dayana_common::fsutil::Written;
    use dayana_common::ui_settings::{
        AlertSwitches, AppsView, SavePlan, SaveStep, SettingsSnapshot, apps_merge, apps_to_show,
        run_steps, save_outcome, save_steps,
    };

    #[test]
    fn has_unsaved_sees_each_apps_and_alerts_field() {
        let loaded = SettingsSnapshot::default();
        assert!(!loaded.has_unsaved(&SettingsSnapshot::default(), false));
        let on = AlertSwitches::default();
        let cases = [
            ("apps", AppsOff::default().with(App::ALL[0]), on),
            (
                "battery",
                AppsOff::default(),
                AlertSwitches {
                    battery: false,
                    ..on
                },
            ),
            (
                "disk",
                AppsOff::default(),
                AlertSwitches { disk: false, ..on },
            ),
            (
                "speak",
                AppsOff::default(),
                AlertSwitches { speak: false, ..on },
            ),
        ];
        for (name, apps_off, alerts) in cases {
            let now = SettingsSnapshot {
                apps_off,
                alerts,
                ..Default::default()
            };
            assert!(loaded.has_unsaved(&now, false), "{name}");
            assert!(now.has_unsaved(&loaded, false), "{name} a la inversa");
        }
    }

    #[test]
    fn the_default_snapshot_is_a_config_without_apps_or_alerts() {
        let snap = SettingsSnapshot::default();
        assert!(snap.apps_off.is_empty());
        assert_eq!(snap.alerts, AlertSwitches::from(&AlertsConfig::default()));
    }

    #[test]
    fn unreadable_apps_show_all_off_and_warn_before_saving() {
        assert_eq!(
            apps_to_show(None),
            AppsView {
                shown: AppsOff::ALL,
                warn: true
            }
        );
        let some = AppsOff::default().with(App::ALL[1]);
        assert_eq!(
            apps_to_show(Some(some)),
            AppsView {
                shown: some,
                warn: false
            }
        );
        // Nada apagado y bien leído: sin aviso.
        let none = apps_to_show(Some(AppsOff::default()));
        assert!(none.shown.is_empty() && !none.warn);
    }

    #[test]
    fn apps_merge_keeps_the_file_unless_the_screen_changed() {
        let read = AppsOff::default().with(App::ALL[0]);
        let touched = read.with(App::ALL[2]);
        // Leído y sin tocar: el archivo manda, aunque lo releído sea otra cosa.
        assert_eq!(apps_merge(Some(read), read, read, true), None);
        assert_eq!(apps_merge(Some(AppsOff::ALL), read, read, true), None);
        // Tocada: lo de la pantalla (lo releído no cambió).
        assert_eq!(apps_merge(Some(read), read, touched, true), Some(touched));
        assert_eq!(
            apps_merge(Some(read), read, AppsOff::default(), true),
            Some(AppsOff::default()),
            "encender todas es un cambio, no «sin tocar»"
        );
    }

    #[test]
    fn apps_merge_keeps_an_app_turned_off_outside_while_another_is_touched() {
        // Al abrir, nada apagado. Fuera de la ventana se apaga la 0; en la ventana, la 2.
        let fresh = AppsOff::default().with(App::ALL[0]);
        let now = AppsOff::default().with(App::ALL[2]);
        assert_eq!(
            apps_merge(Some(fresh), AppsOff::default(), now, true),
            Some(fresh.with(App::ALL[2])),
            "las dos apagadas: la de fuera no se reenciende"
        );
        // Y una encendida en la ventana se enciende aunque fuera siga apagada.
        let loaded = AppsOff::default().with(App::ALL[1]);
        let fresh = loaded.with(App::ALL[3]);
        assert_eq!(
            apps_merge(Some(fresh), loaded, AppsOff::default(), true),
            Some(AppsOff::default().with(App::ALL[3]))
        );
    }

    #[test]
    fn apps_merge_without_a_reread_starts_from_all_off() {
        // Se leyó al abrir pero la relectura falla: todas apagadas más lo que encendió el usuario.
        let loaded = AppsOff::default().with(App::ALL[0]);
        // El usuario encendió la 0 (estaba apagada); el resto, de `ALL`.
        let expected = App::ALL
            .into_iter()
            .skip(1)
            .fold(AppsOff::default(), AppsOff::with);
        assert_eq!(
            apps_merge(None, loaded, AppsOff::default(), true),
            Some(expected)
        );
    }

    #[test]
    fn apps_merge_after_a_failed_read_saves_what_is_seen() {
        // Al abrir no se pudo leer: se veía `ALL`. Sin tocar, igual se guarda `ALL` (nunca `None`).
        assert_eq!(
            apps_merge(None, AppsOff::ALL, AppsOff::ALL, false),
            Some(AppsOff::ALL)
        );
        assert_eq!(
            apps_merge(Some(AppsOff::default()), AppsOff::ALL, AppsOff::ALL, false),
            Some(AppsOff::ALL),
            "aunque la relectura vaya bien, se guarda lo que se ve"
        );
        let one_on = App::ALL
            .into_iter()
            .skip(1)
            .fold(AppsOff::default(), AppsOff::with);
        assert_eq!(apps_merge(None, AppsOff::ALL, one_on, false), Some(one_on));
    }

    fn rows<'a>(keys: &[&'a str]) -> Vec<(ProviderKind, &'a str)> {
        [
            ProviderKind::Groq,
            ProviderKind::Nvidia,
            ProviderKind::Vertex,
        ]
        .into_iter()
        .zip(keys.iter().copied())
        .collect()
    }

    /// Lo que ejecuta `run_steps` con `fail` como resultado de cada paso.
    fn run(
        plan: &SavePlan,
        fail: impl Fn(SaveStep) -> Option<&'static str>,
    ) -> (Vec<SaveStep>, Vec<(SaveStep, &'static str)>) {
        let mut ran = Vec::new();
        let failed = run_steps(plan, |s| {
            ran.push(s);
            fail(s).map_or(Ok(()), Err)
        });
        (ran, failed)
    }

    #[test]
    fn one_save_is_one_write_the_typed_keys_and_one_reload_in_order() {
        let alerts = Some(AlertsConfig::default());
        let apps = Some(AppsOff::ALL);
        let plan = save_steps(&rows(&["k1", "", "k3"]), alerts.clone(), apps).expect("plan");
        assert_eq!(
            plan,
            SavePlan {
                alerts,
                apps_off: apps,
                keys: vec![0, 2],
            }
        );
        let (ran, failed) = run(&plan, |_| None);
        assert_eq!(
            ran,
            [
                SaveStep::WriteConfig,
                SaveStep::SaveKey(0),
                SaveStep::SaveKey(2),
                SaveStep::Reload,
            ]
        );
        assert!(failed.is_empty());
        // Sin claves tecleadas: igual una escritura y un Reload.
        let plan = save_steps(&rows(&["", ""]), None, None).expect("plan");
        assert_eq!(
            run(&plan, |_| None).0,
            [SaveStep::WriteConfig, SaveStep::Reload]
        );
    }

    #[test]
    fn an_invalid_plan_has_no_steps_at_all() {
        // Clave inválida (espacio).
        assert!(save_steps(&rows(&["mala clave"]), None, None).is_err());
        // Dos del mismo proveedor con clave.
        let dup = vec![(ProviderKind::Groq, "a"), (ProviderKind::Groq, "b")];
        assert!(save_steps(&dup, None, None).is_err());
    }

    #[test]
    fn a_failed_write_stops_before_keys_and_reload() {
        let plan = save_steps(&rows(&["k1", "k2"]), None, None).expect("plan");
        let (ran, failed) = run(&plan, |s| {
            (s == SaveStep::WriteConfig).then_some("disco lleno")
        });
        assert_eq!(ran, [SaveStep::WriteConfig], "solo se intentó la escritura");
        assert_eq!(failed, [(SaveStep::WriteConfig, "disco lleno")]);
    }

    #[test]
    fn a_failed_key_does_not_stop_the_other_keys_or_the_reload() {
        let plan = save_steps(&rows(&["k1", "k2"]), None, None).expect("plan");
        let (ran, failed) = run(&plan, |s| {
            (s == SaveStep::SaveKey(0)).then_some("sin permiso")
        });
        assert_eq!(
            ran,
            [
                SaveStep::WriteConfig,
                SaveStep::SaveKey(0),
                SaveStep::SaveKey(1),
                SaveStep::Reload,
            ],
            "se ejecutó todo, en orden"
        );
        assert_eq!(failed, [(SaveStep::SaveKey(0), "sin permiso")]);
    }

    #[test]
    fn save_outcome_names_the_ilegible_copy_when_the_old_file_was_unreadable() {
        let text = save_outcome(Written {
            dir_synced: true,
            unreadable: true,
            tmp_left: false,
        })
        .expect("avisa");
        assert!(text.contains("config.toml.ilegible"), "{text}");
        // Ilegible y sin sincronizar: se dicen las dos cosas.
        let both = save_outcome(Written {
            dir_synced: false,
            unreadable: true,
            tmp_left: false,
        })
        .expect("avisa");
        assert!(both.contains("config.toml.ilegible"), "{both}");
        assert!(both.contains("no se pudo confirmar en disco"), "{both}");
    }
}

// G2 de MB-05 parte 2 (PT M4): `alerts_merge` pone solo los interruptores tocados encima de lo
// releído, con valores a `false` para que no pase por casualidad con los de serie.
#[test]
fn alerts_merge_puts_only_the_touched_switches_over_the_reread() {
    use dayana_common::config::{AlertsConfig, Forge, WatchRepo};
    use dayana_common::ui_settings::{AlertSwitches, SettingsSnapshot, alerts_merge};
    let a = WatchRepo::new(Forge::Github, "a/b").expect("v");
    let snap = |alerts| SettingsSnapshot {
        watch_repos: rows(&["github:a/b"]),
        alerts,
        ..Default::default()
    };
    let on = AlertSwitches::default();
    // Al abrir, todo encendido; el usuario apaga solo `speak`.
    let loaded = snap(on);
    let now = snap(AlertSwitches { speak: false, ..on });
    // Mientras tanto, fuera de la ventana se apagó `battery` y se quitó el repositorio.
    let fresh = AlertsConfig {
        watch_repos: vec![],
        battery: false,
        disk: true,
        speak: true,
    };
    let saved = alerts_merge(Some(&fresh), &loaded, &now, vec![a.clone()]).expect("tocado");
    assert!(!saved.battery, "la de fuera se queda apagada");
    assert!(saved.disk);
    assert!(!saved.speak, "la tocada, como en la pantalla");
    assert!(
        saved.watch_repos.is_empty(),
        "las filas no se tocaron: mandan las del archivo"
    );
    // Sin relectura: lo de serie, con lo tocado encima y las filas de la página.
    let saved = alerts_merge(None, &loaded, &now, vec![a.clone()]).expect("tocado");
    assert_eq!(
        saved,
        AlertsConfig {
            watch_repos: vec![a],
            speak: false,
            ..AlertsConfig::default()
        }
    );
}

// ---------- MB-06: pestaña Voz (RF-06.7, ADR-42) ----------
// CONTRATO nuevo, en `dayana_common::ui_settings` y `dayana_common::config`:
// - `dayana_common::config::is_voice_name(&str) -> bool` (ver tests/voice_name.rs).
// - `installed_voices(dir: &Path) -> Vec<String>`: los nombres (sin «.onnx») de las voces de `dir`,
//   ordenados. Cuenta un `X.onnx` si es archivo normal (no enlace, no carpeta), `X` cumple
//   `is_voice_name` y al lado hay un `X.onnx.json` también normal. Un `.part` no cuenta.
//   Una carpeta que no existe o no se lee da `vec![]`.
// - `struct Spin { pub min: f64, pub max: f64, pub step: f64 }` (Debug, Clone, Copy, PartialEq) y
//   las constantes `LENGTH_SPIN`, `NOISE_SPIN`, `NOISE_W_SPIN`, `THRESHOLD_SPIN: Spin`: min y max
//   son los de `LENGTH_SCALE_RANGE`, `NOISE_SCALE_RANGE`, `NOISE_W_RANGE` y `WAKE_THRESHOLD_RANGE`;
//   `step` es > 0 y cabe en el rango.
// - `pub const SPEECH_DEFAULT: (f64, f64, f64)` (velocidad, expresividad, variación: lo que
//   muestra el SpinRow si no hay valor puesto) y `pub const WAKE_THRESHOLD_DEFAULT: f64`; los dos
//   dentro de sus rangos.
// - `speech_to_save(read: (Option<f32>, Option<f32>, Option<f32>), shown: (f64, f64, f64))
//   -> (Option<f32>, Option<f32>, Option<f32>)`: el valor que va a `with_speech`, por parámetro.
//   Si lo mostrado es lo cargado (o `SPEECH_DEFAULT` si no había ninguno), da `read` tal cual
//   (`Some` se conserva, `None` sigue `None`); si no, lo mostrado con 2 decimales. Compara con lo
//   que enseña el control: lo cargado redondeado a `SPIN_DIGITS` y `UNTOUCHED_TOLERANCE` (0,005)
//   de margen, igual en los 4 (ALTO de PT en la G2).
// - `threshold_to_save(read: Option<f32>, shown: f64) -> Option<f32>`: igual, con
//   `WAKE_THRESHOLD_DEFAULT` (= `DEFAULT_WAKE_THRESHOLD` de `dayana-common`).
// - `SettingsSnapshot` gana `piper_voice: String`, `length_scale`, `noise_scale`, `noise_w`
//   (`Option<f32>` cada una: lo que se guardaría) y `wake_threshold: Option<f32>`; `has_unsaved`
//   los compara (Default: "" y None).

// La carpeta temporal de las pruebas: un fallo al prepararla debe abortar con mensaje, y al
// soltarla no hay a quién avisar si no se borra.
#[allow(clippy::expect_used, clippy::let_underscore_must_use)]
mod mb06 {
    use std::fs;
    use std::path::{Path, PathBuf};

    use dayana_common::config::{
        LENGTH_SCALE_RANGE, NOISE_SCALE_RANGE, NOISE_W_RANGE, WAKE_THRESHOLD_RANGE,
    };
    use dayana_common::ui_settings::{
        LENGTH_SPIN, NOISE_SPIN, NOISE_W_SPIN, SENSITIVITY_SPIN, SPEECH_DEFAULT, SettingsSnapshot,
        Spin, installed_voices, sensitivity_shown, speech_to_save, threshold_to_save,
    };

    /// Carpeta temporal propia (dayana-ui no depende de `tempfile`); se borra al soltarla.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Dir {
            let p = std::env::temp_dir().join(format!("dayana-mb06-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).expect("crear carpeta temporal");
            Dir(p)
        }
        fn touch(&self, name: &str) {
            fs::write(self.0.join(name), b"x").expect("crear archivo");
        }
        fn voice(&self, name: &str) {
            self.touch(&format!("{name}.onnx"));
            self.touch(&format!("{name}.onnx.json"));
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn list(d: &Path) -> Vec<String> {
        installed_voices(d)
    }

    #[test]
    fn lists_only_complete_voices_sorted() {
        let d = Dir::new("sorted");
        d.voice("es_ES-davefx-medium");
        d.voice("es_AR-daniela-high");
        d.voice("a");
        assert_eq!(
            list(&d.0),
            ["a", "es_AR-daniela-high", "es_ES-davefx-medium"]
        );
    }

    #[test]
    fn skips_onnx_without_json_and_json_without_onnx() {
        let d = Dir::new("nojson");
        d.voice("buena");
        d.touch("sinjson.onnx");
        d.touch("solojson.onnx.json");
        d.touch("otra.json");
        assert_eq!(list(&d.0), ["buena"]);
    }

    #[test]
    fn skips_part_files() {
        let d = Dir::new("part");
        d.voice("buena");
        d.touch("a.onnx.part");
        d.touch("a.onnx.json");
        d.touch("b.onnx");
        d.touch("b.onnx.json.part");
        assert_eq!(list(&d.0), ["buena"]);
    }

    #[test]
    fn skips_names_that_are_not_valid() {
        let d = Dir::new("names");
        d.voice("buena");
        d.voice("con espacio");
        d.voice("ñandú");
        d.voice(&"a".repeat(65));
        // El stem es «.»: el archivo se llama «..onnx».
        d.voice(".");
        assert_eq!(list(&d.0), ["buena"]);
    }

    #[test]
    fn skips_directories_named_like_a_voice() {
        let d = Dir::new("dir");
        d.voice("buena");
        fs::create_dir(d.0.join("x.onnx")).expect("carpeta");
        d.touch("x.onnx.json");
        fs::create_dir(d.0.join("y.onnx")).expect("carpeta");
        fs::create_dir(d.0.join("y.onnx.json")).expect("carpeta");
        d.touch("z.onnx");
        fs::create_dir(d.0.join("z.onnx.json")).expect("carpeta");
        assert_eq!(list(&d.0), ["buena"]);
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_symlinks() {
        use std::os::unix::fs::symlink;
        let d = Dir::new("link");
        d.voice("buena");
        let fuera = Dir::new("link-fuera");
        fuera.voice("ajena");
        // El .onnx es un enlace a un archivo de verdad.
        symlink(fuera.0.join("ajena.onnx"), d.0.join("enlazada.onnx")).expect("enlace");
        d.touch("enlazada.onnx.json");
        // El .onnx.json es el enlace.
        d.touch("conjsonenlace.onnx");
        symlink(
            fuera.0.join("ajena.onnx.json"),
            d.0.join("conjsonenlace.onnx.json"),
        )
        .expect("enlace");
        // Enlace roto.
        symlink(d.0.join("no-existe"), d.0.join("rota.onnx")).expect("enlace");
        d.touch("rota.onnx.json");
        assert_eq!(list(&d.0), ["buena"]);
    }

    #[test]
    fn missing_or_empty_dir_gives_no_voices() {
        let d = Dir::new("vacia");
        assert!(list(&d.0).is_empty());
        assert!(list(&d.0.join("no-existe")).is_empty());
        // Un archivo en vez de carpeta.
        d.touch("archivo");
        assert!(list(&d.0.join("archivo")).is_empty());
    }

    #[test]
    fn spin_ranges_are_the_common_ones() {
        let same = |s: Spin, r: &std::ops::RangeInclusive<f32>| {
            assert_eq!(s.min, f64::from(*r.start()));
            assert_eq!(s.max, f64::from(*r.end()));
            assert!(s.step > 0.0 && s.step <= s.max - s.min, "{s:?}");
        };
        same(LENGTH_SPIN, &LENGTH_SCALE_RANGE);
        same(NOISE_SPIN, &NOISE_SCALE_RANGE);
        same(NOISE_W_SPIN, &NOISE_W_RANGE);
        // AR-15v: la sensibilidad es 1 − el rango del umbral.
        assert!(
            (SENSITIVITY_SPIN.min - (1.0 - f64::from(*WAKE_THRESHOLD_RANGE.end()))).abs() < 1e-6
        );
        assert!(
            (SENSITIVITY_SPIN.max - (1.0 - f64::from(*WAKE_THRESHOLD_RANGE.start()))).abs() < 1e-6
        );
        let step_ok = |s: Spin| s.step > 0.0 && s.step <= s.max - s.min;
        assert!(step_ok(SENSITIVITY_SPIN), "{SENSITIVITY_SPIN:?}");
    }

    #[test]
    fn defaults_shown_are_inside_their_ranges() {
        let (l, n, w) = SPEECH_DEFAULT;
        for (v, s) in [
            (l, LENGTH_SPIN),
            (n, NOISE_SPIN),
            (w, NOISE_W_SPIN),
            (sensitivity_shown(None), SENSITIVITY_SPIN),
        ] {
            assert!((s.min..=s.max).contains(&v), "{v} fuera de {s:?}");
        }
    }

    #[test]
    fn untouched_speech_is_not_written() {
        let (l, n, w) = SPEECH_DEFAULT;
        // Sin nada puesto y los SpinRow en los de serie: nada que escribir.
        assert_eq!(
            speech_to_save((None, None, None), (l, n, w)),
            (None, None, None)
        );
    }

    #[test]
    fn untouched_speech_keeps_what_was_loaded_despite_f32_rounding() {
        // El SpinRow da f64: 0.7_f32 como f64 y 0.7 tecleado no son iguales bit a bit.
        let read = (Some(0.7_f32), Some(0.33_f32), Some(1.1_f32));
        for shown in [
            (f64::from(0.7_f32), f64::from(0.33_f32), f64::from(1.1_f32)),
            (0.7, 0.33, 1.1),
        ] {
            assert_eq!(speech_to_save(read, shown), read, "{shown:?}");
        }
    }

    #[test]
    fn touching_one_speech_param_writes_it_and_keeps_the_others() {
        let (l, n, w) = SPEECH_DEFAULT;
        // Solo cambia la velocidad: la expresividad cargada se conserva y la variación sigue sin poner.
        assert_eq!(
            speech_to_save((Some(0.9), Some(0.5), None), (1.25, 0.5, w)),
            (Some(1.25), Some(0.5), None)
        );
        // Sin nada puesto, se toca solo la variación.
        assert_eq!(
            speech_to_save((None, None, None), (l, n, 1.0)),
            (None, None, Some(1.0))
        );
        // Volver a poner el valor de serie cuando había uno cargado es un cambio.
        assert_eq!(
            speech_to_save((Some(0.9), None, None), (l, n, w)),
            (Some(l as f32), None, None)
        );
    }

    #[test]
    fn threshold_is_written_only_when_touched() {
        // AR-15v: `shown` es la sensibilidad (1 − umbral).
        assert_eq!(threshold_to_save(None, sensitivity_shown(None)), None);
        assert_eq!(
            threshold_to_save(Some(0.84), sensitivity_shown(Some(0.84))),
            Some(0.84)
        );
        assert_eq!(threshold_to_save(Some(0.84), 0.16), Some(0.84));
        assert_eq!(threshold_to_save(None, 0.5), Some(0.5));
        assert_eq!(threshold_to_save(Some(0.84), 0.6), Some(0.4));
    }

    #[test]
    fn has_unsaved_sees_each_voice_field() {
        let loaded = SettingsSnapshot::default();
        assert!(!loaded.has_unsaved(&SettingsSnapshot::default(), false));
        let cases = [
            (
                "voz",
                SettingsSnapshot {
                    piper_voice: "es_AR-daniela-high".into(),
                    ..Default::default()
                },
            ),
            (
                "velocidad",
                SettingsSnapshot {
                    length_scale: Some(1.2),
                    ..Default::default()
                },
            ),
            (
                "expresividad",
                SettingsSnapshot {
                    noise_scale: Some(0.5),
                    ..Default::default()
                },
            ),
            (
                "variación",
                SettingsSnapshot {
                    noise_w: Some(0.9),
                    ..Default::default()
                },
            ),
            (
                "umbral",
                SettingsSnapshot {
                    wake_threshold: Some(0.8),
                    ..Default::default()
                },
            ),
        ];
        for (name, now) in cases {
            assert!(loaded.has_unsaved(&now, false), "{name}");
            assert!(now.has_unsaved(&loaded, false), "{name} al revés");
        }
    }
}

// ---------- MB-06, ronda de la G2 (PT, R y SF) ----------
// CONTRATO añadido, en `dayana_common::ui_settings`:
// - `SPIN_DIGITS: u32` (2) y `UNTOUCHED_TOLERANCE: f64` (0,005).
// - `scan_voices(dir) -> VoiceScan { voices, error: Option<&'static str>, unreadable: usize }`;
//   `VoiceScan::note() -> Option<String>`. Una carpeta que no existe no es un error; un `.onnx`
//   vacío no cuenta.
// - `clamp_threshold(Option<f32>) -> (Option<f32>, Option<String>)`.
// - `apply_voice_tab(fresh: Option<VoiceConfig>, screen: &VoiceConfig, loaded, now)
//   -> Result<VoiceConfig, VoiceFieldError>`, con `VoiceFieldError::{Voice, Speed,
//   Expressiveness, Variation, Sensitivity}`.
#[allow(clippy::expect_used, clippy::let_underscore_must_use)]
mod mb06_g2 {
    use std::fs;
    use std::path::PathBuf;

    use dayana_common::config::{DEFAULT_WAKE_THRESHOLD, SttChoice, VoiceConfig};
    use dayana_common::ui_settings::{
        SPIN_DIGITS, SettingsSnapshot, UNTOUCHED_TOLERANCE, VoiceFieldError, VoiceScan,
        WAKE_THRESHOLD_DEFAULT, apply_voice_tab, clamp_threshold, installed_voices, scan_voices,
        speech_to_save, threshold_to_save,
    };

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Dir {
            let p =
                std::env::temp_dir().join(format!("dayana-mb06g2-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).expect("crear carpeta temporal");
            Dir(p)
        }
        fn write(&self, name: &str, body: &[u8]) {
            fs::write(self.0.join(name), body).expect("crear archivo");
        }
        fn voice(&self, name: &str) {
            self.write(&format!("{name}.onnx"), b"x");
            self.write(&format!("{name}.onnx.json"), b"{}");
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const NONE3: (Option<f32>, Option<f32>, Option<f32>) = (None, None, None);

    #[test]
    fn the_controls_show_two_decimals_and_the_margin_is_half_of_the_last_one() {
        assert_eq!(SPIN_DIGITS, 2);
        assert_eq!(UNTOUCHED_TOLERANCE, 0.005);
    }

    #[test]
    fn the_default_threshold_is_the_daemon_one() {
        assert_eq!(WAKE_THRESHOLD_DEFAULT, f64::from(DEFAULT_WAKE_THRESHOLD));
    }

    #[test]
    fn what_the_control_shows_for_a_default_is_not_a_change() {
        // 0,667 sale como 0,67.
        assert_eq!(speech_to_save(NONE3, (1.0, 0.67, 0.8)), NONE3);
        assert_eq!(
            speech_to_save((None, Some(0.667), None), (1.0, 0.67, 0.8)),
            (None, Some(0.667), None)
        );
    }

    #[test]
    fn one_exact_step_is_a_change() {
        assert_eq!(
            speech_to_save(NONE3, (1.05, 0.67, 0.8)),
            (Some(1.05), None, None)
        );
        assert_eq!(
            speech_to_save((Some(1.0), None, None), (1.05, 0.67, 0.8)),
            (Some(1.05), None, None)
        );
        // Sensibilidad 0,29 → umbral 0,71.
        assert_eq!(threshold_to_save(None, 0.29), Some(0.71));
        assert_eq!(threshold_to_save(Some(0.70), 0.29), Some(0.71));
    }

    #[test]
    fn a_hundredth_typed_is_a_change() {
        // 0,68 tecleado sobre un 0,667 cargado (el control enseñaba 0,67).
        assert_eq!(
            speech_to_save((None, Some(0.667), None), (1.0, 0.68, 0.8)),
            (None, Some(0.68), None)
        );
        assert_eq!(
            speech_to_save(NONE3, (1.0, 0.68, 0.8)),
            (None, Some(0.68), None)
        );
        // 1,02 sobre el de serie.
        assert_eq!(
            speech_to_save(NONE3, (1.02, 0.67, 0.8)),
            (Some(1.02), None, None)
        );
    }

    #[test]
    fn the_margin_has_a_limit_above_and_below() {
        let inside = UNTOUCHED_TOLERANCE * 0.8;
        let outside = UNTOUCHED_TOLERANCE * 1.2;
        // Sobre la sensibilidad mostrada: la de serie (0,45) y la de un umbral 0,84 (0,16).
        for (read, base) in [(None, 0.45), (Some(0.84_f32), 0.16)] {
            assert_eq!(
                threshold_to_save(read, base + inside),
                read,
                "{base} +dentro"
            );
            assert_eq!(
                threshold_to_save(read, base - inside),
                read,
                "{base} -dentro"
            );
            assert_ne!(
                threshold_to_save(read, base + outside),
                read,
                "{base} +fuera"
            );
            assert_ne!(
                threshold_to_save(read, base - outside),
                read,
                "{base} -fuera"
            );
        }
        let (l, n, w) = (1.0, 0.67, 0.8);
        assert_eq!(
            speech_to_save(NONE3, (l + inside, n - inside, w + inside)),
            NONE3
        );
        let moved = speech_to_save(NONE3, (l + outside, n - outside, w + outside));
        assert!(
            moved.0.is_some() && moved.1.is_some() && moved.2.is_some(),
            "{moved:?}"
        );
    }

    #[test]
    fn clamp_threshold_brings_it_into_range_with_a_note() {
        let (t, note) = clamp_threshold(Some(0.2));
        assert_eq!(t, Some(0.30));
        assert!(
            note.as_deref()
                .is_some_and(|n| n.contains("0,20") && n.contains("0,30")),
            "{note:?}"
        );
        let (t, note) = clamp_threshold(Some(5.0));
        assert_eq!(t, Some(0.95));
        assert!(note.is_some());
        assert_eq!(clamp_threshold(Some(0.5)), (Some(0.5), None));
        assert_eq!(clamp_threshold(None), (None, None));
    }

    fn voice_cfg(name: &str, length: Option<f32>, threshold: Option<f32>) -> VoiceConfig {
        VoiceConfig::default()
            .with_piper_voice(name)
            .and_then(|v| v.with_speech(length, None, None))
            .and_then(|v| v.with_wake_threshold(threshold))
            .expect("voz válida")
    }

    fn snap(name: &str) -> SettingsSnapshot {
        SettingsSnapshot {
            piper_voice: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn untouched_voice_tab_keeps_the_fresh_file() {
        let fresh = voice_cfg("otra", Some(1.2), Some(0.8));
        let screen = voice_cfg("a", None, None);
        let got = apply_voice_tab(Some(fresh.clone()), &screen, &snap("a"), &snap("a"));
        assert_eq!(got, Ok(fresh));
    }

    #[test]
    fn a_change_made_elsewhere_survives_and_only_the_touched_field_is_applied() {
        // Otro puso la velocidad 1,2 en el archivo; aquí solo se cambió la voz.
        let fresh = voice_cfg("a", Some(1.2), None);
        let screen = voice_cfg("a", None, None);
        let got = apply_voice_tab(Some(fresh), &screen, &snap("a"), &snap("b")).expect("válida");
        assert_eq!(got.piper_voice(), "b");
        assert_eq!(got.length_scale(), Some(1.2));
        assert_eq!(got.wake_threshold(), None);

        // Solo se tocó la expresividad.
        let fresh = voice_cfg("x", Some(1.2), Some(0.8));
        let now = SettingsSnapshot {
            noise_scale: Some(0.5),
            ..snap("a")
        };
        let got = apply_voice_tab(Some(fresh), &screen, &snap("a"), &now).expect("válida");
        assert_eq!(
            (
                got.piper_voice(),
                got.length_scale(),
                got.noise_scale(),
                got.wake_threshold()
            ),
            ("x", Some(1.2), Some(0.5), Some(0.8))
        );
    }

    #[test]
    fn each_touched_field_reaches_the_config() {
        let base = voice_cfg("a", None, None);
        let loaded = snap("a");
        let now = SettingsSnapshot {
            stt: SttChoice::Local,
            length_scale: Some(1.5),
            noise_scale: Some(0.4),
            noise_w: Some(1.1),
            wake_threshold: Some(0.6),
            ..snap("a")
        };
        let got = apply_voice_tab(Some(base.clone()), &base, &loaded, &now).expect("válida");
        assert_eq!(got.stt, SttChoice::Local);
        assert_eq!(
            (
                got.length_scale(),
                got.noise_scale(),
                got.noise_w(),
                got.wake_threshold()
            ),
            (Some(1.5), Some(0.4), Some(1.1), Some(0.6))
        );
    }

    #[test]
    fn without_a_reread_the_base_is_the_screen_one() {
        let screen = voice_cfg("a", Some(0.9), None);
        let got = apply_voice_tab(None, &screen, &snap("a"), &snap("a"));
        assert_eq!(got, Ok(screen));
    }

    #[test]
    fn a_clamped_threshold_counts_as_a_change_and_is_written() {
        // Al abrir, `loaded` guarda el 0,2 leído y la página enseña 0,30.
        let fresh = voice_cfg("a", None, None)
            .with_wake_threshold(None)
            .expect("válida");
        let loaded = SettingsSnapshot {
            wake_threshold: Some(0.2),
            ..snap("a")
        };
        let now = SettingsSnapshot {
            wake_threshold: Some(0.30),
            ..snap("a")
        };
        assert!(loaded.has_unsaved(&now, false));
        let got = apply_voice_tab(Some(fresh.clone()), &fresh, &loaded, &now).expect("válida");
        assert_eq!(got.wake_threshold(), Some(0.30));
    }

    #[test]
    fn the_error_names_the_field_that_fails() {
        let base = voice_cfg("a", None, None);
        let loaded = snap("a");
        let cases = [
            (snap("a/b"), VoiceFieldError::Voice),
            (
                SettingsSnapshot {
                    length_scale: Some(5.0),
                    ..snap("a")
                },
                VoiceFieldError::Speed,
            ),
            (
                SettingsSnapshot {
                    noise_scale: Some(9.0),
                    ..snap("a")
                },
                VoiceFieldError::Expressiveness,
            ),
            (
                SettingsSnapshot {
                    noise_w: Some(9.0),
                    ..snap("a")
                },
                VoiceFieldError::Variation,
            ),
            (
                SettingsSnapshot {
                    wake_threshold: Some(0.1),
                    ..snap("a")
                },
                VoiceFieldError::Sensitivity,
            ),
        ];
        for (now, field) in cases {
            assert_eq!(
                apply_voice_tab(Some(base.clone()), &base, &loaded, &now),
                Err(field)
            );
        }
        assert_eq!(
            VoiceFieldError::Sensitivity.to_string(),
            "la sensibilidad de «Dayana» no es válida"
        );
    }

    #[test]
    fn a_missing_folder_is_no_voices_and_no_error() {
        let d = Dir::new("missing");
        let scan = scan_voices(&d.0.join("no-existe"));
        assert_eq!(scan, VoiceScan::default());
        assert_eq!(scan.note(), None);
    }

    #[test]
    fn an_unreadable_folder_says_why_without_the_path() {
        let d = Dir::new("notdir");
        d.write("archivo", b"x");
        let scan = scan_voices(&d.0.join("archivo"));
        assert_eq!(scan.error, Some("no es una carpeta"));
        let note = scan.note().expect("aviso");
        assert!(!note.contains(d.0.to_str().expect("utf-8")), "{note}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = Dir::new("locked");
            locked.voice("buena");
            fs::set_permissions(&locked.0, fs::Permissions::from_mode(0o000)).expect("permisos");
            // Como root se lee igual: no hay nada que comprobar.
            if fs::read_dir(&locked.0).is_err() {
                let scan = scan_voices(&locked.0);
                assert_eq!(scan.error, Some("sin permiso"));
                assert!(scan.voices.is_empty() && scan.note().is_some());
            }
        }
    }

    #[test]
    fn unreadable_entries_are_counted_in_the_note() {
        let one = VoiceScan {
            unreadable: 1,
            ..VoiceScan::default()
        };
        assert!(one.note().is_some_and(|n| n.starts_with("1 entrada ")));
        let two = VoiceScan {
            unreadable: 2,
            ..VoiceScan::default()
        };
        assert!(two.note().is_some_and(|n| n.starts_with("2 entradas ")));
    }

    #[test]
    fn edge_names_and_files() {
        let d = Dir::new("edges");
        let largo = "a".repeat(64);
        d.voice(&largo);
        // `.onnx` vacío: una descarga rota no es una voz.
        d.write("vacia.onnx", b"");
        d.write("vacia.onnx.json", b"{}");
        // «...onnx»: el nombre es «..».
        d.write("...onnx", b"x");
        d.write("...onnx.json", b"{}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            // Un enlace a una carpeta.
            let fuera = Dir::new("edges-fuera");
            symlink(&fuera.0, d.0.join("carpeta.onnx")).expect("enlace");
            d.write("carpeta.onnx.json", b"{}");
        }
        assert_eq!(installed_voices(&d.0), [largo]);
    }
}

// ---------- MB-05c: la pestaña Apps va en secciones (CC-11.8) ----------
//
// CONTRATO (en `ui_settings`; `app_label`, en `ui_views`):
//   pub enum AppSection { Media, Desktop, Google, Dev }   // Debug + Clone + Copy + PartialEq
//   pub fn section_of(app: App) -> AppSection;            // match exhaustivo, sin `_ =>`
//   pub fn section_title(s: AppSection) -> &'static str;
//   impl AppSection { pub const ALL: [AppSection; 4] }    // orden de CC-11.8
//   pub const DISPLAY_ORDER: [App; App::ALL.len()];       // orden de CC-11.8, la única lista
//   pub fn apps_in(s: AppSection) -> impl Iterator<Item = App>; // DISPLAY_ORDER filtrado por section_of
//   pub fn app_label(app: App) -> &'static str;           // match exhaustivo, sin `_ =>`
//   pub const ALWAYS_ON: &[&str];                         // «Siempre activas», sin interruptor

use dayana_common::config::App;
use dayana_common::ui_settings::{
    ALWAYS_ON, AppSection, DISPLAY_ORDER, apps_in, section_of, section_title,
};
use dayana_common::ui_views::app_label;

#[test]
fn sections_come_in_the_cc_11_8_order_with_their_titles() {
    // Sin `_ =>`: una sección nueva no compila hasta añadirla aquí (y, con ello, a ALL).
    let _exhaustive = |s: AppSection| match s {
        AppSection::Media | AppSection::Desktop | AppSection::Google | AppSection::Dev => (),
    };
    assert_eq!(
        AppSection::ALL,
        [
            AppSection::Media,
            AppSection::Desktop,
            AppSection::Google,
            AppSection::Dev
        ]
    );
    let titles: Vec<_> = AppSection::ALL.into_iter().map(section_title).collect();
    assert_eq!(
        titles,
        [
            "Multimedia",
            "Escritorio y sistema",
            "Cuentas de Google",
            "Desarrollo"
        ]
    );
}

#[test]
fn apps_are_grouped_and_ordered_as_in_cc_11_8() {
    let of = |s| apps_in(s).collect::<Vec<_>>();
    assert_eq!(of(AppSection::Media), [App::Music, App::Meet]);
    assert_eq!(
        of(AppSection::Desktop),
        [App::Apps, App::Screen, App::WifiBluetooth, App::Terminal]
    );
    assert_eq!(
        of(AppSection::Google),
        [App::Calendar, App::Gmail, App::Drive]
    );
    assert_eq!(
        of(AppSection::Dev),
        [App::ClaudeCode, App::Github, App::Gitlab]
    );
}

/// Con la longitud fija por el compilador, sin duplicados = están todas. Y la sección de cada
/// una está en `AppSection::ALL`: ninguna se queda sin enseñar.
#[test]
fn display_order_has_every_app_once_and_every_section_is_shown() {
    for app in App::ALL {
        let n = DISPLAY_ORDER.iter().filter(|a| **a == app).count();
        assert_eq!(n, 1, "{app:?} debe salir una sola vez en DISPLAY_ORDER");
        assert!(AppSection::ALL.contains(&section_of(app)), "{app:?}");
    }
    let shown: usize = AppSection::ALL
        .into_iter()
        .map(|s| apps_in(s).count())
        .sum();
    assert_eq!(shown, App::ALL.len());
}

/// Las 12 etiquetas, en el orden de `App::ALL`.
#[test]
fn app_labels_in_the_order_of_app_all() {
    let labels: Vec<_> = App::ALL.into_iter().map(app_label).collect();
    assert_eq!(
        labels,
        [
            "Música y YouTube",
            "Abrir y cerrar apps",
            "Wi-Fi y Bluetooth",
            "Claude Code",
            "Mirar la pantalla",
            "Meet",
            "Terminal",
            "Calendar",
            "GitHub",
            "GitLab",
            "Gmail",
            "Drive"
        ]
    );
}

/// Una app con interruptor no puede salir también en «Siempre activas».
#[test]
fn no_app_label_is_always_on() {
    for app in App::ALL {
        assert!(!ALWAYS_ON.contains(&app_label(app)), "{app:?}");
    }
}

#[test]
fn always_on_lists_the_ten_names_in_order() {
    assert_eq!(
        ALWAYS_ON,
        [
            "Archivos",
            "Abrir carpetas",
            "Notas",
            "Fondo de pantalla",
            "Webs",
            "Portapapeles",
            "Volumen",
            "Energía",
            "Procesos",
            "Batería"
        ]
        .as_slice()
    );
}

// AR-15v (P3 = b): el control enseña la sensibilidad (1 − umbral); `config.toml` guarda el umbral.
// - `SENSITIVITY_SPIN: Spin`: 1 − el rango del umbral.
// - `sensitivity_shown(Option<f32>) -> f64`: lo que enseña el control (redondeado a 2 decimales).
// - `threshold_to_save(read, shown_sensitivity) -> Option<f32>`.
// - `sensitivity_note(f64) -> Option<&'static str>`: aviso por debajo de 0,35.
mod ar15v {
    use dayana_common::config::WAKE_THRESHOLD_RANGE;
    use dayana_common::ui_settings::{
        SENSITIVITY_SPIN, sensitivity_note, sensitivity_shown, threshold_to_save,
    };

    #[test]
    fn inverted_roundtrip_keeps_stored_value() {
        for (t, s) in [
            (0.55_f32, 0.45),
            (0.7, 0.3),
            (0.3, 0.7),
            (0.95, 0.05),
            (0.84, 0.16),
        ] {
            let shown = sensitivity_shown(Some(t));
            assert_eq!(shown, s, "{t}");
            assert_eq!(threshold_to_save(Some(t), shown), Some(t), "{t}");
        }
        // Sin nada guardado, de serie 0,45.
        assert_eq!(sensitivity_shown(None), 0.45);
        // Tocado: se guarda 1 − lo mostrado, sin colas como 0,44999.
        assert_eq!(threshold_to_save(None, 0.3), Some(0.7));
        assert_eq!(threshold_to_save(Some(0.55), 0.46), Some(0.54));
        assert_eq!(threshold_to_save(Some(0.55), 0.6), Some(0.4));
    }

    #[test]
    fn inverted_untouched_saves_nothing() {
        assert_eq!(threshold_to_save(None, sensitivity_shown(None)), None);
        assert_eq!(threshold_to_save(None, 0.45), None);
        assert_eq!(threshold_to_save(Some(0.84), 0.16), Some(0.84));
    }

    #[test]
    fn sensitivity_low_note_below_035() {
        let note = sensitivity_note(0.34);
        assert!(
            note.is_some_and(|n| n.contains("poca sensibilidad")),
            "{note:?}"
        );
        assert!(sensitivity_note(SENSITIVITY_SPIN.min).is_some());
        assert_eq!(sensitivity_note(0.35), None);
        // La tolerancia cubre el ruido de f64 justo debajo del límite.
        assert_eq!(sensitivity_note(0.35 - 1e-9), None);
        assert!(sensitivity_note(0.30).is_some());
    }

    #[test]
    fn sensitivity_no_note_at_default() {
        assert_eq!(sensitivity_note(sensitivity_shown(None)), None);
        assert_eq!(sensitivity_note(SENSITIVITY_SPIN.max), None);
    }

    #[test]
    fn sensitivity_spin_extremes_mirror_the_threshold_range() {
        let (low, high) = (*WAKE_THRESHOLD_RANGE.start(), *WAKE_THRESHOLD_RANGE.end());
        assert_eq!(SENSITIVITY_SPIN.min, sensitivity_shown(Some(high)));
        assert_eq!(SENSITIVITY_SPIN.max, sensitivity_shown(Some(low)));
        assert_eq!((SENSITIVITY_SPIN.min, SENSITIVITY_SPIN.max), (0.05, 0.7));
        assert_eq!(threshold_to_save(None, SENSITIVITY_SPIN.min), Some(high));
        assert_eq!(threshold_to_save(None, SENSITIVITY_SPIN.max), Some(low));
    }
}

mod accent_selector {
    use dayana_common::accent::{Accent, Rgb};
    use dayana_common::ui_settings::{
        ACCENTS, SettingsSnapshot, accent_at, accent_choice, accent_index, accent_to_save,
    };

    fn hex(text: &str) -> Rgb {
        Rgb::parse_hex(text).unwrap_or_else(|| panic!("hex válido: {text}"))
    }

    // ---------- el selector de Ajustes ----------

    fn snap(accent: Accent) -> SettingsSnapshot {
        SettingsSnapshot {
            accent,
            ..SettingsSnapshot::default()
        }
    }

    #[test]
    fn selector_options_are_system_plus_five_fixed_colors_in_order() {
        let want = [
            (Accent::System, "Del sistema"),
            (Accent::Color(hex("#A78BFA")), "Violeta"),
            (Accent::Color(hex("#3584E4")), "Azul"),
            (Accent::Color(hex("#3A944A")), "Verde"),
            (Accent::Color(hex("#ED5B00")), "Naranja"),
            (Accent::Color(hex("#D56199")), "Rosa"),
        ];
        assert_eq!(ACCENTS, want);
    }

    #[test]
    fn selector_index_and_at_are_inverse_and_reject_the_unlisted() {
        for (i, (accent, _)) in ACCENTS.iter().enumerate() {
            let i = u32::try_from(i).expect("cabe");
            assert_eq!(accent_index(*accent), Some(i));
            assert_eq!(accent_at(i), Some(*accent));
        }
        // Un color válido del archivo que la lista no tiene: sin índice.
        assert_eq!(accent_index(Accent::Color(hex("#112233"))), None);
        // Fuera de la lista (también `GTK_INVALID_LIST_POSITION`).
        assert_eq!(accent_at(6), None);
        assert_eq!(accent_at(u32::MAX), None);
        // El de la plataforma siempre está en la lista.
        assert!(accent_index(Accent::default()).is_some());
    }

    #[test]
    fn accent_to_save_is_none_unless_the_selector_changed() {
        let violet = Accent::Color(hex("#A78BFA"));
        let blue = Accent::Color(hex("#3584E4"));
        for same in [Accent::System, violet, blue] {
            assert_eq!(accent_to_save(&snap(same), &snap(same)), None, "{same:?}");
        }
        // Un `#112233` del archivo que el selector no puede mostrar: sin tocarlo no se pisa.
        let unlisted = Accent::Color(hex("#112233"));
        assert_eq!(accent_to_save(&snap(unlisted), &snap(unlisted)), None);
        // Cambió: se guarda lo nuevo, también volver a «Del sistema» o al violeta.
        assert_eq!(accent_to_save(&snap(violet), &snap(blue)), Some(blue));
        assert_eq!(
            accent_to_save(&snap(blue), &snap(Accent::System)),
            Some(Accent::System)
        );
        assert_eq!(
            accent_to_save(&snap(Accent::System), &snap(violet)),
            Some(violet)
        );
        assert_eq!(accent_to_save(&snap(unlisted), &snap(blue)), Some(blue));
    }

    #[test]
    fn accent_choice_keeps_the_loaded_one_without_a_valid_row() {
        let unlisted = Accent::Color(hex("#112233"));
        // Sin elección (`GTK_INVALID_LIST_POSITION` o fuera de la lista): el cargado, aunque no esté en la lista.
        assert_eq!(accent_choice(u32::MAX, unlisted), unlisted);
        assert_eq!(accent_choice(6, Accent::System), Accent::System);
        // Con elección, manda la fila.
        for (i, (accent, _)) in ACCENTS.iter().enumerate() {
            let row = u32::try_from(i).expect("cabe");
            assert_eq!(accent_choice(row, unlisted), *accent);
        }
    }

    #[test]
    fn changing_the_accent_counts_as_unsaved() {
        let loaded = snap(Accent::Color(hex("#A78BFA")));
        assert!(!loaded.has_unsaved(&loaded.clone(), false));
        for (other, _) in ACCENTS {
            if other == loaded.accent {
                continue;
            }
            assert!(loaded.has_unsaved(&snap(other), false), "{other:?}");
        }
    }
}
