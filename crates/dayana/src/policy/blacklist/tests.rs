use super::tables::{GUI, TABLE};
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
