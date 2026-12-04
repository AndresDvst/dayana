#[cfg(target_os = "linux")]
use super::tables::GUI;
use super::tables::TABLE;
use super::*;
use std::collections::HashSet;

#[test]
fn ningun_programa_esta_en_dos_filas_de_la_tabla() {
    let mut seen = HashSet::new();
    for (_, names) in TABLE {
        for n in names.split_whitespace() {
            assert!(seen.insert(n), "repetido: {n}");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn un_programa_con_pantalla_se_niega_y_si_nombra_la_configuracion_gana_la_ruta() {
    let env = PolicyEnv::for_tests("/home/prueba", 4242);
    let at = |c: &str| classify_command_in(c, &env, &[]);
    for c in [
        "xdg-open x",
        "/usr/bin/xdg-open x",
        "sudo xdg-open x",
        "sudo -n xdg-open x",
        "sudo -u root firefox",
        "gio open x",
        "gio open https://x",
        "flatpak run x",
        "flatpak --user run x",
        "flatpak -v run x",
    ] {
        assert_eq!(at(c), Risk::Deny(GUI), "{c}");
    }
    for c in [
        "xdg-open /home/prueba/.config/dayana/secrets.toml",
        "sudo xdg-open /home/prueba/.config/dayana/secrets.toml",
        "gio open /home/prueba/.config/dayana/secrets.toml",
        "flatpak run x /home/prueba/.config/dayana/secrets.toml",
    ] {
        assert_eq!(at(c), Risk::Deny("ruta prohibida"), "{c}");
    }
    for c in [
        "firefox /home/prueba/.config/dayana/config.toml",
        "sudo firefox /home/prueba/.config/dayana/config.toml",
        "gio open /home/prueba/.config/dayana/config.toml",
    ] {
        assert_eq!(at(c), Risk::Deny(CONFIG_DIR), "{c}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn un_find_que_borra_o_ejecuta_en_la_configuracion_se_niega_y_el_que_lee_pregunta() {
    let dir = tempfile::TempDir::new().expect("TempDir");
    std::fs::write(dir.path().join("find"), "").expect("programa");
    let env = PolicyEnv::for_tests("/home/prueba", 4242);
    let at = |c: &str| classify_command_in(c, &env, &[dir.path().to_path_buf()]);
    for c in [
        "find /home/prueba/.config/dayana -delete",
        "find /home/prueba/.config/dayana -exec rm {} ;",
    ] {
        assert_eq!(at(c), Risk::Deny(CONFIG_DIR), "{c}");
    }
    assert_eq!(
        at("find /home/prueba/.config/dayana -name x"),
        Risk::Confirm(Reason::ProtectedPath)
    );
}

/// #74: un comodín en la ruta de una búsqueda recursiva llega al antepasado de lo protegido.
#[cfg(target_os = "linux")]
#[test]
fn un_find_con_un_comodin_que_alcanza_un_antepasado_de_lo_protegido_pregunta() {
    let dir = tempfile::TempDir::new().expect("TempDir");
    std::fs::write(dir.path().join("find"), "").expect("programa");
    let env = PolicyEnv::for_tests("/home/prueba", 4242);
    let at = |c: &str| classify_command_in(c, &env, &[dir.path().to_path_buf()]);
    // Control: sin comodín ya preguntaba, y con un comodín que no alcanza nada protegido, no.
    assert_eq!(
        at("find /home/prueba/.config -name x"),
        Risk::Confirm(Reason::ProtectedPath)
    );
    assert_eq!(at("find /home/prueba/notas -name x"), Risk::Allow);
    assert_eq!(at("find /home/prueba/not* -name x"), Risk::Allow);
    for c in [
        "find /home/prueba/.conf* -name x",
        "find /home/prueba/.conf?g -name x",
        "find /home/prueba/.[c]onfig -name x",
    ] {
        assert_eq!(at(c), Risk::Confirm(Reason::ProtectedPath), "{c}");
    }
    // Y la raíz misma, con el acceso de lectura del propio `find`.
    assert_eq!(
        at("find /home/prueba/.ss? -name x"),
        Risk::Confirm(Reason::ProtectedPath)
    );
}

#[test]
fn un_config_dir_vacio_o_raiz_no_niega_todo_lo_que_no_se_analiza() {
    for dir in ["", "/"] {
        let env = PolicyEnv {
            config_dir: PathBuf::from(dir),
            ..PolicyEnv::for_tests("/home/prueba", 4242)
        };
        assert_eq!(
            classify_command_in("ls; echo hola", &env, &[]),
            UNV,
            "{dir:?}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn un_programa_que_no_se_puede_resolver_pide_aprobacion() {
    let dir = tempfile::TempDir::new().expect("TempDir");
    std::os::unix::fs::symlink("no-existe", dir.path().join("roto")).expect("enlace");
    let env = PolicyEnv::for_tests("/home/prueba", 4242);
    assert_eq!(
        classify_command_in("roto", &env, &[dir.path().to_path_buf()]),
        UNV
    );
}

#[test]
fn getopt_separa_opciones_valores_y_operandos() {
    let args: Vec<String> = [
        "-rA",
        "3",
        "-ex",
        "--max-count",
        "1",
        "--color=never",
        "d",
        "--",
        "-n",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    let o = Opts::parse(&args, "Aem", |n| n == "max-count");
    assert_eq!(o.short, [('r', None), ('A', Some("3")), ('e', Some("x"))]);
    assert_eq!(o.long, [("max-count", Some("1")), ("color", Some("never"))]);
    assert_eq!(o.operands, ["d", "-n"]);
}

// ---- MB-03 (ADR-43, RF-06.7): programas de una app apagada ----

use super::super::risk::APP_OFF;

fn env_off(app: dayana_common::config::App) -> PolicyEnv {
    PolicyEnv {
        apps_off: dayana_common::config::AppsOff::default().with(app),
        ..PolicyEnv::for_tests("/home/prueba", 4242)
    }
}

#[test]
fn un_programa_de_una_app_apagada_se_niega_tambien_con_sudo_y_con_ruta() {
    use dayana_common::config::App;
    let off = |app, c: &str| classify_command_in(c, &env_off(app), &[]);
    let casos = [
        (App::Music, "playerctl play-pause"),
        (App::Music, "/usr/bin/playerctl next"),
        (App::Music, "sudo playerctl status"),
        (App::Apps, "gtk-launch firefox"),
        (App::WifiBluetooth, "nmcli device wifi list"),
        (App::WifiBluetooth, "nmtui"),
        (App::WifiBluetooth, "bluetoothctl devices"),
        (App::WifiBluetooth, "rfkill list"),
        (App::WifiBluetooth, "sudo rfkill unblock all"),
        (App::ClaudeCode, "claude --version"),
        (App::ClaudeCode, "sudo claude"),
        (App::Screen, "gnome-screenshot -f x.png"),
        (App::Github, "gh pr list"),
        (App::Github, "sudo gh pr list"),
        (App::Gitlab, "glab mr list"),
    ];
    for (app, c) in casos {
        assert_eq!(off(app, c), Risk::Deny(APP_OFF), "{} · {c}", app.name());
    }
}

#[test]
fn encendida_o_de_otra_app_la_clasificacion_es_la_de_siempre() {
    use dayana_common::config::App;
    let normal = PolicyEnv::for_tests("/home/prueba", 4242);
    for (app, c) in [
        (App::Github, "glab mr list"),
        (App::Gitlab, "gh pr list"),
        (App::Music, "nmcli device wifi list"),
        (App::WifiBluetooth, "playerctl status"),
        (App::Screen, "claude --version"),
        (App::Screen, "ls -l"),
        // Solo cuenta el programa: el nombre como argumento no es la app.
        (App::Github, "echo gh"),
        (App::Music, "ls playerctl"),
    ] {
        let got = classify_command_in(c, &env_off(app), &[]);
        assert_eq!(
            got,
            classify_command_in(c, &normal, &[]),
            "{} · {c}",
            app.name()
        );
        assert_ne!(got, Risk::Deny(APP_OFF), "{} · {c}", app.name());
    }
}

#[test]
fn una_tuberia_con_un_tramo_de_app_apagada_se_niega_aunque_el_otro_nombre_la_configuracion() {
    use dayana_common::config::App;
    let off = env_off(App::Github);
    let on = PolicyEnv::for_tests("/home/prueba", 4242);
    for c in [
        "gh pr list | tee /home/prueba/.config/dayana/x",
        "ls | gh pr list",
        "ls && gh pr list",
        "ls; sudo gh pr list",
    ] {
        assert_eq!(
            classify_command_in(c, &off, &[]),
            Risk::Deny(APP_OFF),
            "{c}"
        );
        assert_ne!(classify_command_in(c, &on, &[]), Risk::Deny(APP_OFF), "{c}");
    }
}

// ---- G2 de MB-03: comandos sin analizar, envoltorios, opciones de sudo y la tabla ----

use super::super::risk::APP_OFF_UNPARSED;
use super::tables::{PROGRAM_APPS, SUDO_ONLY};

/// Sin analizar (`$`, `` ` ``, `;`, `&&`): el programa de la app apagada como orden da `APP_OFF`, y
/// encendida no; comillas, `\` y rutas no lo esconden.
#[test]
fn sin_analizar_una_orden_de_app_apagada_se_niega_y_encendida_no() {
    use dayana_common::config::App;
    let on = PolicyEnv::for_tests("/home/prueba", 4242);
    for (app, c) in [
        (App::Github, "echo $(gh pr list)"),
        (App::Music, "`playerctl next`"),
        (App::Github, "\"gh\" pr list; ls"),
        (App::Github, "g\\h pr list && ls"),
        (App::Github, "/usr/bin/gh pr list; ls"),
        (App::Github, "ls; GH_TOKEN=x gh pr list"),
        (App::Github, "ls; nohup gh pr list"),
    ] {
        assert_eq!(
            classify_command_in(c, &env_off(app), &[]),
            Risk::Deny(APP_OFF),
            "{c}"
        );
        let normal = classify_command_in(c, &on, &[]);
        assert_ne!(normal, Risk::Deny(APP_OFF), "{c}");
        assert_ne!(normal, Risk::Deny(APP_OFF_UNPARSED), "{c}");
    }
}

/// Sin analizar, el nombre fuera del sitio de una orden no se afirma ejecutado: motivo propio.
#[test]
fn sin_analizar_un_nombre_que_no_es_la_orden_da_el_motivo_propio() {
    use dayana_common::config::App;
    for c in ["echo gh && ls", "ls; cat notas-de-gh.txt gh"] {
        assert_eq!(
            classify_command_in(c, &env_off(App::Github), &[]),
            Risk::Deny(APP_OFF_UNPARSED),
            "{c}"
        );
    }
}

/// Límite de palabra: `ghost`, `gh-foo` o `github` no son `gh`, ni analizados ni sin analizar.
#[test]
fn una_palabra_que_solo_empieza_como_el_programa_no_cuenta() {
    use dayana_common::config::App;
    let on = PolicyEnv::for_tests("/home/prueba", 4242);
    for c in [
        "ghost pr list",
        "gh-foo x",
        "github x",
        "ghost; ls",
        "gh-foo && ls",
        "echo github; ls",
        "echo $(ghost)",
    ] {
        assert_eq!(
            classify_command_in(c, &env_off(App::Github), &[]),
            classify_command_in(c, &on, &[]),
            "{c}"
        );
    }
}

/// Asignaciones delanteras y envoltorios (también tras `sudo`): se mira el programa de dentro.
#[test]
fn las_asignaciones_y_los_envoltorios_no_esconden_el_programa() {
    use dayana_common::config::App;
    let on = PolicyEnv::for_tests("/home/prueba", 4242);
    for (app, c) in [
        (App::Github, "GH_TOKEN=x gh pr list"),
        (App::Github, "env gh pr list"),
        (App::Github, "env -i A=1 gh pr list"),
        (App::Github, "nohup gh pr list"),
        (App::Github, "timeout 5 gh pr list"),
        (App::Music, "nice -n 5 playerctl next"),
        (App::Music, "stdbuf -oL playerctl status"),
        (App::Github, "command gh pr list"),
        (App::Github, "time setsid gh pr list"),
        (App::Github, "sudo env gh pr list"),
        (App::Github, "env sudo gh pr list"),
    ] {
        assert_eq!(
            classify_command_in(c, &env_off(app), &[]),
            Risk::Deny(APP_OFF),
            "{c}"
        );
        assert_ne!(classify_command_in(c, &on, &[]), Risk::Deny(APP_OFF), "{c}");
    }
}

/// Las opciones de `sudo` se saltan; una prohibida deja el `Deny` de `rules::sudo`.
#[test]
fn sudo_con_opciones_tambien_se_niega_y_con_una_prohibida_manda_la_de_sudo() {
    use dayana_common::config::App;
    for (app, c) in [
        (App::Github, "sudo -n gh pr list"),
        (App::Music, "sudo -u root playerctl status"),
        (App::WifiBluetooth, "sudo -- nmcli x"),
        (App::ClaudeCode, "sudo -E claude"),
    ] {
        assert_eq!(
            classify_command_in(c, &env_off(app), &[]),
            Risk::Deny(APP_OFF),
            "{c}"
        );
    }
    assert_eq!(
        classify_command_in("sudo -i gh", &env_off(App::Github), &[]),
        Risk::Deny(SUDO_ONLY)
    );
}

/// Guardián (TD MEDIO-2): cada app con programa de línea de órdenes está en `PROGRAM_APPS`; las
/// excepciones, escritas aquí, no lo tienen. Ningún programa está en dos apps.
#[test]
fn cada_app_con_programa_esta_en_la_tabla_y_ninguno_se_repite() {
    use dayana_common::config::App;
    // Terminal es todo `run_command`; Meet solo va por D-Bus.
    let sin_programa = [App::Terminal, App::Meet];
    for app in App::ALL {
        let en_tabla = PROGRAM_APPS.iter().any(|(a, _)| *a == app);
        assert_ne!(en_tabla, sin_programa.contains(&app), "{}", app.name());
    }
    // Correo y calendario a la vez (AR-11b): solo esos dos, una vez en Calendar y otra en Gmail.
    let mut seen = std::collections::HashMap::<&str, Vec<App>>::new();
    for (app, names) in PROGRAM_APPS {
        for n in names.split_whitespace() {
            seen.entry(n).or_default().push(*app);
        }
    }
    for (n, apps) in seen {
        if ["thunderbird", "evolution"].contains(&n) {
            assert_eq!(apps, [App::Calendar, App::Gmail], "{n}");
        } else {
            assert_eq!(apps.len(), 1, "repetido: {n}");
        }
    }
}

// ---- AR-11b: reproductores, clientes de correo y de calendario con su app apagada ----

#[test]
fn reproductores_y_clientes_de_correo_o_calendario_se_niegan_con_su_app_apagada() {
    use dayana_common::config::App;
    let casos = [
        (App::Music, "spotify"),
        (App::Music, "mpv x.mp3"),
        (App::Music, "vlc"),
        (App::Music, "sudo mpv x.mp3"),
        (App::Music, "ls | vlc -"),
        (App::Music, "ls; sudo spotify"),
        (App::Music, "rhythmbox"),
        (App::Gmail, "mail -s hola a@b.c"),
        (App::Gmail, "s-nail a@b.c"),
        (App::Gmail, "swaks --to a@b.c"),
        (App::Gmail, "xdg-email a@b.c"),
        (App::Gmail, "thunderbird -compose"),
        (App::Calendar, "thunderbird"),
        (App::Calendar, "evolution"),
        (App::Calendar, "gnome-calendar"),
    ];
    for (app, c) in casos {
        assert_eq!(
            classify_command_in(c, &env_off(app), &[]),
            Risk::Deny(APP_OFF),
            "{} · {c}",
            app.name()
        );
        let normal = PolicyEnv::for_tests("/home/prueba", 4242);
        assert_ne!(
            classify_command_in(c, &normal, &[]),
            Risk::Deny(APP_OFF),
            "{c}"
        );
    }
}

#[test]
fn open_app_de_una_app_apagada_se_niega_por_su_nombre() {
    use dayana_common::config::{App, AppsOff};
    let off = |app| AppsOff::default().with(app);
    assert!(super::opens_off_app("spotify", off(App::Music)));
    assert!(super::opens_off_app("Spotify", off(App::Music)));
    assert!(super::opens_off_app("com.spotify.Client", off(App::Music)));
    assert!(!super::opens_off_app("firefox", off(App::Music)));
    assert!(!super::opens_off_app("spotify", AppsOff::default()));
    // Thunderbird y Evolution son correo y calendario: basta con una de las dos apagada.
    assert!(super::opens_off_app("Thunderbird", off(App::Calendar)));
    assert!(super::opens_off_app(
        "org.mozilla.Thunderbird",
        off(App::Gmail)
    ));
    assert!(super::opens_off_app("Evolution", off(App::Gmail)));
    assert!(!super::opens_off_app("thunderbird", off(App::Music)));
    // Ids reales (G2 de AR-11b, ronda 1).
    assert!(super::opens_off_app(
        "org.gnome.Calendar",
        off(App::Calendar)
    ));
    assert!(super::opens_off_app(
        "org.gnome.Rhythmbox3",
        off(App::Music)
    ));
    assert!(super::opens_off_app("spotify-launcher", off(App::Music)));
    assert!(super::opens_off_app("spotify-qt", off(App::Music)));
    for app in App::ALL {
        assert!(!super::opens_off_app("org.mozilla.firefox", off(app)));
        assert!(!super::opens_off_app("firefox", off(app)));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn snap_run_se_niega_como_flatpak_run_y_el_resto_de_snap_sigue_como_gestor() {
    let env = PolicyEnv::for_tests("/home/prueba", 4242);
    let at = |c: &str| classify_command_in(c, &env, &[]);
    assert_eq!(at("snap run spotify"), Risk::Deny(GUI));
    assert_eq!(at("snap --debug run spotify"), Risk::Deny(GUI));
    assert_eq!(at("snap install x"), Risk::Confirm(Reason::Install));
    // Fuera de `run`, igual que otro gestor de paquetes.
    assert_eq!(at("snap list --all"), at("apt list --all"));
}

#[test]
fn los_programas_nuevos_de_ar11b_se_niegan_con_su_app_apagada() {
    use dayana_common::config::App;
    let casos = [
        (
            App::Music,
            "cvlc mplayer ffplay cmus mocp ncmpcpp totem celluloid spotify-launcher",
        ),
        (App::Gmail, "geary claws-mail alpine ssmtp sendemail"),
        (App::Calendar, "korganizer calcurse"),
    ];
    for (app, list) in casos {
        for c in list.split_whitespace() {
            assert_eq!(
                classify_command_in(c, &env_off(app), &[]),
                Risk::Deny(APP_OFF),
                "{c}"
            );
        }
    }
}
