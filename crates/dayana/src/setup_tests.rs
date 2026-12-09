#![allow(clippy::expect_used, clippy::unwrap_used)]
// En pruebas, un fallo de preparación debe abortar con mensaje.

//! W-13b-1 (RED): la lógica de `--set-key` y `--init-config`, sin binario y sin carpetas reales
//! (cada prueba usa su `tempfile`). Valen en Linux y en Windows (Wine).
//!
//! El contrato de los códigos: 2 uso/administrador/E/S, 3 `config.toml` ya existe, 4 entrada no
//! válida. Ningún mensaje de error lleva un valor de la entrada.

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::Path;

use dayana_common::config::{
    Config, ProviderKind, SttChoice, VERTEX_LOCATION_SIGNS, VERTEX_PROJECT_SIGNS,
};
use dayana_common::paths::Paths;
use dayana_common::secrets::Secrets;

use super::*;

const KEY: &str = "fake-key-0123456789";
const OLD_KEY: &str = "fake-previa-9876543210";

/// Un stdin que no debe leerse: pánico si alguien lo intenta.
struct NeverRead;
impl Read for NeverRead {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("no debía leerse stdin");
    }
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// Rutas dentro de `dir`, con sus carpetas ya creadas (las crea el instalador, no estas órdenes).
fn paths_in(dir: &Path) -> Paths {
    #[cfg(unix)]
    let paths = Paths::resolve(dir, None, None);
    #[cfg(windows)]
    let paths = Paths::resolve_windows(dir, &dir.join("roaming"), &dir.join("local"));
    std::fs::create_dir_all(&paths.config_dir).expect("config_dir");
    std::fs::create_dir_all(&paths.data_dir).expect("data_dir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for d in [&paths.config_dir, &paths.data_dir] {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        }
    }
    paths
}

fn code(e: &SetupError) -> u8 {
    e.exit_code()
}

/// Cada archivo bajo `dir`, recursivo.
fn files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).expect("read_dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            out.extend(files(&path));
        } else {
            out.push(path);
        }
    }
    out
}

// ---------------------------------------------------------------- códigos y argumentos

#[test]
fn exit_codes_follow_the_contract() {
    assert_eq!(EXIT_USAGE, crate::daemon::START_FAILED);
    assert_eq!(code(&SetupError::Usage(UsageError)), 2);
    assert_eq!(code(&SetupError::Elevated), 2);
    assert_eq!(code(&SetupError::Io("x".into())), 2);
    assert_eq!(code(&SetupError::ConfigExists), 3);
    assert_eq!(code(&SetupError::Input(InputError::Empty)), 4);
    assert_eq!(
        code(&SetupError::Input(InputError::Line {
            line: 1,
            field: None
        })),
        4
    );
}

#[test]
fn set_key_accepts_each_of_the_seven_snake_case_names() {
    for kind in ProviderKind::ALL {
        let got = parse_args(&os(&["--set-key", kind.name()]));
        assert_eq!(got, Some(Ok(SetupCommand::SetKey(kind))), "{}", kind.name());
    }
}

#[test]
fn init_config_takes_no_arguments() {
    assert_eq!(
        parse_args(&os(&["--init-config"])),
        Some(Ok(SetupCommand::InitConfig))
    );
}

#[test]
fn any_other_shape_is_a_usage_error() {
    for args in [
        &["--set-key"][..],
        &["--set-key", "vertex", "extra"],
        &["--set-key", KEY],
        &["--set-key", "VERTEX"],
        &["--set-key", "ai-studio"],
        &["--set-key", ""],
        &["--init-config", "extra"],
        &["--init-config", "--set-key", "vertex"],
    ] {
        assert_eq!(parse_args(&os(args)), Some(Err(UsageError)), "{args:?}");
    }
}

#[test]
fn other_commands_fall_through_to_the_daemon() {
    for args in [&[][..], &["--text"], &["--detect"], &["--muted"], &["x"]] {
        assert_eq!(parse_args(&os(args)), None, "{args:?}");
    }
}

// ---------------------------------------------------------------- lectura de stdin

#[test]
fn read_limited_accepts_exactly_the_limit_and_rejects_one_more() {
    let ok = vec![b'a'; MAX_INPUT_BYTES];
    assert_eq!(read_limited(&ok[..]).expect("en el límite"), ok);
    let big = vec![b'a'; MAX_INPUT_BYTES + 1];
    let e = read_limited(&big[..]).expect_err("uno más");
    assert!(matches!(e, SetupError::Input(InputError::TooLarge)), "{e}");
    assert_eq!(code(&e), 4);
    assert!(read_limited(&b""[..]).expect("vacío").is_empty());
}

// ---------------------------------------------------------------- parse_key

#[test]
fn parse_key_strips_exactly_one_trailing_newline() {
    for input in [KEY, "fake-key-0123456789\n", "fake-key-0123456789\r\n"] {
        let got = parse_key(input.as_bytes()).map(|k| k.expose().to_owned());
        assert_eq!(got.as_deref(), Ok(KEY), "{input:?}");
    }
}

#[test]
fn parse_key_rejects_empty_input() {
    for input in ["", "\n", "\r\n"] {
        assert_eq!(
            parse_key(input.as_bytes()),
            Err(InputError::Empty),
            "{input:?}"
        );
    }
}

#[test]
fn parse_key_rejects_a_second_line() {
    for input in [
        "fake-key-0123456789\n\n",
        "fake-key-0123456789\r\n\r\n",
        "fake-key-0123456789\nsegunda\n",
        "primera\nfake-key-0123456789",
    ] {
        assert_eq!(
            parse_key(input.as_bytes()),
            Err(InputError::ExtraLine),
            "{input:?}"
        );
    }
}

#[test]
fn parse_key_rejects_characters_the_secrets_file_cannot_hold() {
    for input in [
        "bad key 123",
        "bad\"key",
        "bad'key",
        "clave-ñ-123",
        "bad\rkey",
        "bad\tkey",
    ] {
        let e = parse_key(input.as_bytes()).expect_err(input);
        assert_eq!(e, InputError::InvalidKey, "{input:?}");
        // El mensaje no repite lo que se pegó (la entrada entera, no una subcadena corta).
        assert!(!e.to_string().contains(input), "{e}");
    }
    assert_eq!(parse_key(&[0xff, 0xfe, b'a']), Err(InputError::NotUtf8));
}

// ---------------------------------------------------------------- parse_init

const GOOD: &str = "provider=vertex deepseek-ai/deepseek-v4.1-flash-maas\n\
provider=nvidia nvidia/nemotron-3.5-lightning-30b-a3b\n\
provider=ai_studio gemini-3.6-flash\n\
vertex_project=mi-proyecto\n\
vertex_location=global\n\
stt=local\n\
ram_total_mb=16000\n";

/// `GOOD` con los saltos que se pidan.
fn good_without(prefix: &str) -> String {
    GOOD.lines()
        .filter(|l| !l.starts_with(prefix))
        .map(|l| format!("{l}\n"))
        .collect()
}

fn init_err(text: &str) -> InputError {
    parse_init(text.as_bytes()).expect_err(text)
}

#[test]
fn parse_init_reads_the_full_example_in_priority_order() {
    let got = parse_init(GOOD.as_bytes()).expect("válido");
    let kinds: Vec<_> = got.providers.iter().map(|p| p.kind).collect();
    assert_eq!(
        kinds,
        [
            ProviderKind::Vertex,
            ProviderKind::Nvidia,
            ProviderKind::AiStudio
        ]
    );
    let models: Vec<_> = got.providers.iter().map(|p| p.model.as_str()).collect();
    assert_eq!(
        models,
        [
            "deepseek-ai/deepseek-v4.1-flash-maas",
            "nvidia/nemotron-3.5-lightning-30b-a3b",
            "gemini-3.6-flash"
        ]
    );
    assert_eq!(got.providers[0].project.as_deref(), Some("mi-proyecto"));
    assert_eq!(got.providers[0].location.as_deref(), Some("global"));
    assert_eq!(got.providers[1].project, None);
    assert_eq!(got.providers[2].location, None);
    assert_eq!(got.stt, SttChoice::Local);
    assert_eq!(got.ram_total_mb, Some(16000));
}

#[test]
fn parse_init_accepts_crlf_and_blank_lines() {
    let crlf = GOOD.replace('\n', "\r\n");
    assert_eq!(
        parse_init(crlf.as_bytes()).expect("CRLF"),
        parse_init(GOOD.as_bytes()).expect("LF")
    );
    let blanks = format!("\n{}\n\n", GOOD.replace('\n', "\n\n"));
    assert_eq!(
        parse_init(blanks.as_bytes()).expect("líneas vacías"),
        parse_init(GOOD.as_bytes()).expect("LF")
    );
}

#[test]
fn parse_init_without_ram_has_none_and_every_stt_name_works() {
    let text = good_without("ram_total_mb");
    assert_eq!(
        parse_init(text.as_bytes()).expect("sin ram").ram_total_mb,
        None
    );
    for (name, stt) in [
        ("local", SttChoice::Local),
        ("groq", SttChoice::Groq),
        ("nvidia", SttChoice::Nvidia),
        ("openrouter", SttChoice::OpenRouter),
    ] {
        let text = GOOD.replace("stt=local", &format!("stt={name}"));
        assert_eq!(parse_init(text.as_bytes()).expect(name).stt, stt, "{name}");
    }
}

#[test]
fn parse_init_without_vertex_needs_no_project_and_forbids_it() {
    let no_vertex =
        "provider=nvidia nvidia/m\nprovider=groq llama-3.3\nprovider=openai gpt-5\nstt=groq\n";
    let got = parse_init(no_vertex.as_bytes()).expect("sin Vertex");
    assert!(
        got.providers
            .iter()
            .all(|p| p.project.is_none() && p.location.is_none())
    );
    for extra in ["vertex_project=mi-proyecto\n", "vertex_location=global\n"] {
        assert!(matches!(
            init_err(&format!("{no_vertex}{extra}")),
            InputError::Line { .. }
        ));
    }
}

#[test]
fn parse_init_with_vertex_requires_both_project_and_location() {
    for missing in ["vertex_project", "vertex_location"] {
        let e = init_err(&good_without(missing));
        assert!(matches!(e, InputError::Line { .. }), "{missing}: {e}");
    }
}

#[test]
fn parse_init_checks_project_and_location_characters() {
    // La misma regla que `Config::parse` (van en la URL de Vertex).
    for (project, location) in [("my.co:proj-1", "us-central1"), ("a", "global")] {
        let text = GOOD
            .replace("mi-proyecto", project)
            .replace("=global", &format!("={location}"));
        parse_init(text.as_bytes()).expect(project);
    }
    for bad in [
        "Mi-Proyecto",
        "mi/proyecto",
        "-mi",
        ".mi",
        "mi proyecto",
        "mi\"p",
        "",
    ] {
        let text = GOOD.replace("mi-proyecto", bad);
        assert!(
            matches!(init_err(&text), InputError::Line { .. }),
            "project {bad:?}"
        );
    }
    for bad in ["Global", "us_central1", "us.central", "-us", "us/x", ""] {
        let text = GOOD.replace("=global", &format!("={bad}"));
        assert!(
            matches!(init_err(&text), InputError::Line { .. }),
            "location {bad:?}"
        );
    }
}

#[test]
fn parse_init_needs_exactly_three_distinct_known_providers() {
    let two = "provider=nvidia a\nprovider=groq b\nstt=groq\n";
    let four =
        "provider=nvidia a\nprovider=groq b\nprovider=openai c\nprovider=anthropic d\nstt=groq\n";
    let repeated = "provider=nvidia a\nprovider=nvidia b\nprovider=groq c\nstt=groq\n";
    let unknown = "provider=nvidia a\nprovider=gemini b\nprovider=groq c\nstt=groq\n";
    let no_model = "provider=nvidia\nprovider=groq b\nprovider=openai c\nstt=groq\n";
    let two_words = "provider=nvidia a b\nprovider=groq b\nprovider=openai c\nstt=groq\n";
    let provider = |line| InputError::Line {
        line,
        field: Some("provider"),
    };
    // Cada fallo dice la línea y el campo: el instalador los enseña tal cual.
    for (text, want) in [
        ("", InputError::Empty),
        ("\n", InputError::Empty),
        // Faltan proveedores: se señala la última línea.
        ("stt=groq\n", provider(1)),
        (two, provider(3)),
        // El cuarto sobra: se señala su línea.
        (four, provider(4)),
        (repeated, provider(2)),
        (unknown, provider(2)),
        (no_model, provider(1)),
        (two_words, provider(1)),
    ] {
        assert_eq!(parse_init(text.as_bytes()), Err(want), "{text:?}");
    }
}

#[test]
fn parse_init_model_charset_and_length() {
    let with = |model: &str| {
        format!("provider=nvidia {model}\nprovider=groq b\nprovider=openai c\nstt=groq\n")
    };
    for ok in ["a", "A.b_c-d:e/f@1", &"m".repeat(200)] {
        parse_init(with(ok).as_bytes()).expect(ok);
    }
    for bad in [
        "m\"x",
        "m'x",
        "m]x",
        "m[x",
        "m\rx",
        "m\tx",
        "m$x",
        "m`x",
        "m\\x",
        "mñx",
        &"m".repeat(201),
    ] {
        assert!(
            matches!(init_err(&with(bad)), InputError::Line { line: 1, .. }),
            "{bad:?}"
        );
    }
}

#[test]
fn parse_init_rejects_bad_stt_and_bad_ram() {
    for bad in ["whisper", "Local", "", "local local"] {
        let e = init_err(&GOOD.replace("stt=local", &format!("stt={bad}")));
        assert!(
            matches!(
                e,
                InputError::Line {
                    line: 6,
                    field: Some("stt")
                }
            ),
            "{bad:?}: {e:?}"
        );
    }
    for bad in [
        "0",
        "-1",
        "abc",
        "1.5",
        "",
        "16 000",
        "99999999999999999999999",
    ] {
        let e = init_err(&GOOD.replace("=16000", &format!("={bad}")));
        assert!(
            matches!(
                e,
                InputError::Line {
                    line: 7,
                    field: Some("ram_total_mb")
                }
            ),
            "{bad:?}: {e:?}"
        );
    }
}

#[test]
fn parse_init_rejects_repeated_keys_except_provider() {
    for key in [
        "stt=groq",
        "ram_total_mb=8000",
        "vertex_project=otro",
        "vertex_location=us-east1",
    ] {
        let e = init_err(&format!("{GOOD}{key}\n"));
        assert!(
            matches!(e, InputError::Line { line: 8, .. }),
            "{key}: {e:?}"
        );
    }
}

#[test]
fn parse_init_rejects_unknown_keys_and_lines_without_equals_without_echoing_them() {
    for text in [
        format!("{GOOD}key={KEY}\n"),
        format!("{GOOD}api_key={KEY}\n"),
        format!("{GOOD}{KEY}\n"),
        format!("{GOOD}{KEY}=\n"),
        format!("{GOOD}=valor\n"),
        format!("{GOOD}Stt=local\n"),
    ] {
        let e = init_err(&text);
        assert!(matches!(e, InputError::Line { line: 8, .. }), "{e:?}");
        let msg = e.to_string();
        assert!(msg.contains("línea 8"), "{msg}");
        assert!(!msg.contains(KEY) && !msg.contains("valor"), "{msg}");
    }
}

#[test]
fn parse_init_messages_name_the_line_and_the_key_but_never_the_value() {
    let e = init_err(&GOOD.replace("stt=local", "stt=sk-secreto-0123"));
    let msg = e.to_string();
    assert!(msg.contains("línea 6") && msg.contains("stt"), "{msg}");
    assert!(!msg.contains("sk-secreto"), "{msg}");
    let e = init_err(&GOOD.replace("gemini-3.6-flash", "sk-secreto\"0123"));
    let msg = e.to_string();
    assert!(msg.contains("línea 3"), "{msg}");
    assert!(!msg.contains("sk-secreto"), "{msg}");
}

#[test]
fn parse_init_rejects_non_utf8() {
    assert_eq!(parse_init(&[0xff, 0xfe, b'\n']), Err(InputError::NotUtf8));
}

// ---------------------------------------------------------------- set_key

fn key_stdin(text: &str) -> &[u8] {
    text.as_bytes()
}

/// Nombres de entradas en `dir`, ordenados (sin recursión).
fn entry_names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .expect("read_dir")
        .map(|e| {
            e.expect("entrada")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    v.sort();
    v
}

fn setup_error_shown(e: &SetupError) -> String {
    format!("{e} | {e:?}")
}

/// Deja un `secrets` inválido que aun así incluye `OLD_KEY` en claro (sellado con DPAPI en Windows).
fn write_corrupt_secrets_with_old_key(paths: &Paths) -> Vec<u8> {
    // Comilla sin cerrar: la carga falla sin reescribir el archivo.
    let plain = format!("groq = \"{OLD_KEY}\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&paths.secrets_file, &plain).expect("escribir");
        std::fs::set_permissions(&paths.secrets_file, std::fs::Permissions::from_mode(0o600))
            .expect("chmod");
        std::fs::read(&paths.secrets_file).expect("leer")
    }
    #[cfg(windows)]
    {
        let sealed = dayana_win32::dpapi_protect(plain.as_bytes()).expect("sellar");
        std::fs::write(&paths.secrets_file, &sealed).expect("escribir");
        sealed
    }
}

#[test]
fn set_key_saves_the_key_and_keeps_the_others() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    set_key(
        &paths,
        ProviderKind::Groq,
        key_stdin("fake-groq-0123456789\n"),
        false,
    )
    .expect("groq");
    set_key(
        &paths,
        ProviderKind::Vertex,
        key_stdin("fake-key-0123456789\r\n"),
        false,
    )
    .expect("vertex");
    let secrets = Secrets::load(&paths.secrets_file).expect("cargar");
    assert_eq!(
        secrets.get(ProviderKind::Vertex).map(|k| k.expose()),
        Some(KEY)
    );
    assert_eq!(
        secrets.get(ProviderKind::Groq).map(|k| k.expose()),
        Some("fake-groq-0123456789")
    );
    assert!(secrets.get(ProviderKind::Nvidia).is_none());
}

#[test]
fn set_key_leaves_the_key_in_no_other_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    set_key(
        &paths,
        ProviderKind::Vertex,
        key_stdin("fake-key-0123456789\n"),
        false,
    )
    .expect("ok");
    for file in files(dir.path()) {
        let bytes = std::fs::read(&file).expect("leer");
        let has_key = bytes.windows(KEY.len()).any(|w| w == KEY.as_bytes());
        // En Linux el único que la lleva en claro es `secrets.toml`; en Windows va cifrada con
        // DPAPI y no debe verse en ningún archivo.
        let allowed = cfg!(unix) && file == paths.secrets_file;
        assert!(!has_key || allowed, "la clave está en {}", file.display());
    }
}

#[test]
fn set_key_with_bad_input_writes_nothing_and_exits_4() {
    let too_big = "a".repeat(MAX_INPUT_BYTES);
    for input in ["", "\n", "bad key\n", "una\ndos\n", &format!("{too_big}\n")] {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = paths_in(dir.path());
        let e = set_key(&paths, ProviderKind::Vertex, key_stdin(input), false)
            .expect_err(&input[..input.len().min(10)]);
        assert_eq!(code(&e), 4, "{e}");
        assert!(!paths.secrets_file.exists());
        assert!(!e.to_string().contains("bad key"));
    }
}

#[test]
fn set_key_when_elevated_refuses_without_reading_or_writing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    let e = set_key(&paths, ProviderKind::Vertex, NeverRead, true).expect_err("elevado");
    assert!(matches!(e, SetupError::Elevated), "{e}");
    assert_eq!(code(&e), 2);
    assert!(!paths.secrets_file.exists());
}

#[test]
fn set_key_write_failure_exits_2_and_does_not_leak_the_key() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    // Carpeta donde iría el archivo: falla al cargar lo que hay (E/S), antes de escribir nada; el
    // fallo de escritura de verdad está en `set_key_with_an_unwritable_folder_exits_2_...`, y el de un
    // archivo con claves previas, en la prueba del `secrets` corrupto.
    std::fs::create_dir(&paths.secrets_file).expect("carpeta");
    let e = set_key(
        &paths,
        ProviderKind::Vertex,
        key_stdin("fake-key-0123456789\n"),
        false,
    )
    .expect_err("fallo de escritura");
    assert_eq!(code(&e), 2, "{e}");
    assert!(!e.to_string().contains(KEY), "{e}");
    assert!(!format!("{e:?}").contains(KEY), "{e:?}");
}

#[test]
fn set_key_with_corrupt_secrets_exits_2_without_leaking_keys_or_touching_the_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    let before = write_corrupt_secrets_with_old_key(&paths);
    let secret_name = paths
        .secrets_file
        .file_name()
        .expect("nombre")
        .to_string_lossy()
        .into_owned();
    let parent = paths.secrets_file.parent().expect("carpeta del secreto");
    assert_eq!(
        entry_names(parent),
        [secret_name.as_str()],
        "sin .bak ni temporal"
    );

    let e = set_key(
        &paths,
        ProviderKind::Vertex,
        key_stdin(&format!("{KEY}\n")),
        false,
    )
    .expect_err("secrets inválido");
    assert_eq!(code(&e), 2, "{e}");
    let shown = setup_error_shown(&e);
    // El motivo sí se dice (para que el usuario sepa qué arreglar), sin ningún valor del archivo.
    assert!(shown.contains("TOML válido"), "{shown}");
    for leaked in [KEY, OLD_KEY] {
        assert!(!shown.contains(leaked), "{shown}");
    }
    assert_eq!(
        std::fs::read(&paths.secrets_file).expect("leer"),
        before,
        "el archivo no debe cambiar"
    );
    assert_eq!(
        entry_names(parent),
        [secret_name.as_str()],
        "sin .bak ni temporal tras el fallo"
    );
    for file in files(dir.path()) {
        let bytes = std::fs::read(&file).expect("leer");
        for leaked in [KEY.as_bytes(), OLD_KEY.as_bytes()] {
            let in_file = bytes.windows(leaked.len()).any(|w| w == leaked);
            let allowed = cfg!(unix) && file == paths.secrets_file && leaked == OLD_KEY.as_bytes();
            assert!(!in_file || allowed, "clave filtrada en {}", file.display());
        }
    }
}

#[test]
fn init_config_when_elevated_refuses_without_reading_or_writing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    let e = init_config(&paths, NeverRead, true).expect_err("elevado");
    assert!(matches!(e, SetupError::Elevated), "{e}");
    assert_eq!(code(&e), 2);
    assert!(!paths.config_file.exists());
    assert!(files(&paths.config_dir).is_empty());
}

// ---------------------------------------------------------------- init_config

#[test]
fn init_config_writes_a_config_that_parses_back_as_asked() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    init_config(&paths, GOOD.as_bytes(), false).expect("ok");
    let text = std::fs::read_to_string(&paths.config_file).expect("config.toml");
    let config = Config::parse(&text).expect("válido");
    let got: Vec<_> = config
        .providers()
        .iter()
        .map(|p| {
            (
                p.kind,
                p.model.as_str(),
                p.project.as_deref(),
                p.location.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (
                ProviderKind::Vertex,
                "deepseek-ai/deepseek-v4.1-flash-maas",
                Some("mi-proyecto"),
                Some("global")
            ),
            (
                ProviderKind::Nvidia,
                "nvidia/nemotron-3.5-lightning-30b-a3b",
                None,
                None
            ),
            (ProviderKind::AiStudio, "gemini-3.6-flash", None, None),
        ]
    );
    assert_eq!(config.voice().stt, SttChoice::Local);
    assert_eq!(config.ram().total_mb, Some(16000));
    assert_eq!(config.ram().tope_mb, dayana_common::ram::DEFAULT_TOPE_MB);
    // Solo lo pedido: nada de secciones ni umbrales explícitos. `[alerts]` no está en la lista porque
    // `render_full` la escribe siempre, con sus valores por defecto (ADR-30).
    for absent in ["[apps]", "[ui]", "wake_threshold"] {
        assert!(!text.contains(absent), "{absent} en:\n{text}");
    }
}

#[test]
fn init_config_without_ram_leaves_it_unset() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    init_config(&paths, good_without("ram_total_mb").as_bytes(), false).expect("ok");
    let text = std::fs::read_to_string(&paths.config_file).expect("config.toml");
    assert_eq!(Config::parse(&text).expect("válido").ram().total_mb, None);
}

#[test]
fn init_config_with_an_existing_config_exits_3_without_reading_or_touching_it() {
    let original = b"# lo mio\n[[providers]]\nkind = \"groq\"\nmodel = \"x\"\n";
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    std::fs::write(&paths.config_file, original).expect("escribir");
    let e = init_config(&paths, NeverRead, false).expect_err("existe");
    assert!(matches!(e, SetupError::ConfigExists), "{e}");
    assert_eq!(code(&e), 3);
    assert_eq!(std::fs::read(&paths.config_file).expect("leer"), original);
    // Ni `.bak` ni otros archivos nuevos.
    assert_eq!(
        files(&paths.config_dir),
        std::slice::from_ref(&paths.config_file)
    );
}

// Un temporal de otra ejecución (`.config.toml.<pid>.tmp`) no es un `config.toml` existente: E/S (2).
// Solo Unix: en Windows el temporal privado lleva un nombre aleatorio y no choca.
#[cfg(unix)]
#[test]
fn init_config_with_a_leftover_temp_is_an_io_error_not_config_exists() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    let leftover = paths
        .config_dir
        .join(format!(".config.toml.{}.tmp", std::process::id()));
    std::fs::write(&leftover, b"sobrante").expect("temporal");
    let e = init_config(&paths, GOOD.as_bytes(), false).expect_err("temporal plantado");
    assert!(matches!(e, SetupError::Io(_)), "{e}");
    assert_eq!(code(&e), 2);
    assert!(e.to_string().contains("temporal"), "{e}");
    assert!(!paths.config_file.exists());
    assert_eq!(std::fs::read(&leftover).expect("leer"), b"sobrante");
}

// El destino que no se puede ni mirar (carpeta sin permiso de búsqueda) no es «un temporal sobrante».
#[cfg(unix)]
#[test]
fn init_save_error_names_the_real_cause_when_the_destination_cannot_be_inspected() {
    let dir = tempfile::tempdir().expect("tempdir");
    // `ENOTDIR`: un archivo donde debería haber una carpeta.
    let file = dir.path().join("archivo");
    std::fs::write(&file, b"").expect("archivo");
    let config_file = file.join("config.toml");
    let exists = SaveConfigError::Write {
        path: config_file.clone(),
        source: std::io::Error::from(std::io::ErrorKind::AlreadyExists),
    };
    let e = init_save_error(exists, &config_file);
    assert!(matches!(e, SetupError::Io(_)), "{e}");
    assert!(
        e.to_string().contains("no se pudo mirar config.toml"),
        "{e}"
    );
    assert!(!e.to_string().contains("temporal"), "{e}");
}

#[test]
fn only_an_unsupported_hard_link_gets_the_hint_about_hard_links() {
    use std::io::{Error, ErrorKind};
    assert!(lacks_hard_links(&Error::from(ErrorKind::Unsupported)));
    #[cfg(unix)]
    assert!(lacks_hard_links(&Error::from_raw_os_error(1)));
    // Permisos, disco lleno o carpeta inexistente no son «sin enlaces duros».
    assert!(!lacks_hard_links(&Error::from(ErrorKind::PermissionDenied)));
    assert!(!lacks_hard_links(&Error::from(ErrorKind::NotFound)));
    #[cfg(unix)]
    assert!(!lacks_hard_links(&Error::from_raw_os_error(28)));
    let write = |source| SaveConfigError::Write {
        path: "config.toml".into(),
        source,
    };
    let denied = init_save_error(
        write(Error::from(ErrorKind::PermissionDenied)),
        Path::new("config.toml"),
    );
    assert!(!denied.to_string().contains("enlace duro"), "{denied}");
    let unsupported = init_save_error(
        write(Error::from(ErrorKind::Unsupported)),
        Path::new("config.toml"),
    );
    assert!(
        unsupported.to_string().contains("enlace duro"),
        "{unsupported}"
    );
}

// RF-05: como root (euid 0) la orden se trata como elevada; con cualquier otro usuario, no.
#[test]
fn only_root_is_elevated_on_linux() {
    assert!(elevated_for_euid(0));
    assert!(!elevated_for_euid(1000));
}

#[test]
fn init_config_counts_a_directory_as_existing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    std::fs::create_dir(&paths.config_file).expect("carpeta");
    let e = init_config(&paths, NeverRead, false).expect_err("existe");
    assert_eq!(code(&e), 3, "{e}");
}

#[cfg(unix)]
#[test]
fn init_config_counts_a_dangling_symlink_as_existing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    std::os::unix::fs::symlink(dir.path().join("no-existe"), &paths.config_file).expect("enlace");
    let e = init_config(&paths, NeverRead, false).expect_err("existe");
    assert_eq!(code(&e), 3, "{e}");
    assert!(
        !dir.path().join("no-existe").exists(),
        "no debe seguir el enlace"
    );
}

#[test]
fn init_config_with_bad_input_exits_4_and_writes_nothing() {
    let too_big = format!("{GOOD}# {}\n", "x".repeat(MAX_INPUT_BYTES));
    for input in [
        format!("{GOOD}api_key={KEY}\n"),
        GOOD.replace("stt=local", "stt=nope"),
        too_big,
        String::new(),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = paths_in(dir.path());
        let e = init_config(&paths, input.as_bytes(), false).expect_err("entrada mala");
        assert_eq!(code(&e), 4, "{e}");
        assert!(!e.to_string().contains(KEY), "{e}");
        assert!(!paths.config_file.exists());
        assert!(files(dir.path()).is_empty(), "{:?}", files(dir.path()));
    }
}

#[test]
fn init_config_does_not_read_or_write_the_secrets_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    // Basura que `Secrets::load` rechazaría: si la orden lo abriera, fallaría o lo cambiaría.
    std::fs::write(&paths.secrets_file, b"esto no es un archivo de secretos").expect("escribir");
    init_config(&paths, GOOD.as_bytes(), false).expect("ok");
    assert_eq!(
        std::fs::read(&paths.secrets_file).expect("leer"),
        b"esto no es un archivo de secretos"
    );
}

// ---------------------------------------------------------------- BOM de Windows PowerShell 5.1

#[test]
fn set_key_ignores_a_leading_utf8_bom() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    let input = [&b"\xEF\xBB\xBF"[..], b"fake-key-0123456789\r\n"].concat();
    set_key(&paths, ProviderKind::Vertex, &input[..], false).expect("con BOM");
    let secrets = Secrets::load(&paths.secrets_file).expect("cargar");
    assert_eq!(
        secrets.get(ProviderKind::Vertex).map(|k| k.expose()),
        Some(KEY)
    );
}

#[test]
fn init_config_ignores_a_leading_utf8_bom() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    let input = [&b"\xEF\xBB\xBF"[..], GOOD.as_bytes()].concat();
    init_config(&paths, &input[..], false).expect("con BOM");
    assert!(paths.config_file.exists());
}

// ---------------------------------------------------------------- #93 (D4-T1): deuda MEDIO/BAJO de W-13b-1

const USER_CONFIG: &[u8] = b"# lo mio\n[[providers]]\nkind = \"groq\"\nmodel = \"x\"\n";

/// Un stdin que, al leerse por primera vez, crea el `config.toml` del usuario: lo que haría otro
/// proceso entre que `init_config` mira y guarda (`init_config` lee stdin justo en medio).
struct CreatesConfigOnRead<'a> {
    path: &'a Path,
    created: bool,
    rest: &'a [u8],
}
impl Read for CreatesConfigOnRead<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.created {
            std::fs::write(self.path, USER_CONFIG)?;
            self.created = true;
        }
        self.rest.read(buf)
    }
}

// MEDIO 3: no pisar un config.toml que aparece entre mirar y guardar.
#[test]
fn init_config_does_not_overwrite_a_config_created_while_it_was_reading_stdin() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    let stdin = CreatesConfigOnRead {
        path: &paths.config_file,
        created: false,
        rest: GOOD.as_bytes(),
    };
    let e = init_config(&paths, stdin, false).expect_err("apareció a mitad");
    assert!(matches!(e, SetupError::ConfigExists), "{e}");
    assert_eq!(code(&e), 3);
    assert_eq!(
        std::fs::read(&paths.config_file).expect("leer"),
        USER_CONFIG
    );
    // Ni `.bak` ni otros archivos nuevos.
    assert_eq!(
        files(&paths.config_dir),
        std::slice::from_ref(&paths.config_file)
    );
}

// MEDIO 4: la clave sale de `parse_key` ya como `ApiKey`, cuyo `Debug` no la enseña.
#[test]
fn parse_key_returns_an_api_key_whose_debug_hides_the_value() {
    let got = parse_key(format!("{KEY}\n").as_bytes());
    let key: &ApiKey = got.as_ref().expect("válida");
    assert_eq!(key.expose(), KEY);
    let shown = format!("{got:?}");
    assert!(!shown.contains(KEY), "{shown}");
    assert!(shown.contains("***"), "{shown}");
}

// BOM de Windows PowerShell 5.1 (comentario del PC): también en los parseadores, no solo de punta a punta.
#[test]
fn parse_key_and_parse_init_ignore_a_leading_utf8_bom() {
    let bom = b"\xEF\xBB\xBF";
    let key = parse_key(&[&bom[..], b"fake-key-0123456789\r\n"].concat()).expect("clave con BOM");
    assert_eq!(key.expose(), KEY);
    assert_eq!(parse_key(&bom[..]), Err(InputError::Empty));
    assert_eq!(
        parse_init(&[&bom[..], GOOD.as_bytes()].concat()).expect("init con BOM"),
        parse_init(GOOD.as_bytes()).expect("init")
    );
}

// MEDIO 5 (resto): el fallo de escritura de verdad, con la carpeta sin permiso de escritura.
#[cfg(unix)]
#[test]
fn set_key_with_an_unwritable_folder_exits_2_and_does_not_leak_the_key() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    let chmod = |mode| {
        std::fs::set_permissions(&paths.config_dir, std::fs::Permissions::from_mode(mode))
            .expect("chmod");
    };
    chmod(0o500);
    // Como root (o con otra regla) la carpeta seguiría siendo escribible: no hay fallo que probar.
    let probe = paths.config_dir.join("sonda");
    if std::fs::write(&probe, b"").is_ok() {
        std::fs::remove_file(&probe).expect("quitar sonda");
        chmod(0o700);
        eprintln!("OMITIDA: la carpeta sigue siendo escribible (¿root?); no hay fallo que probar");
        return;
    }
    let result = set_key(
        &paths,
        ProviderKind::Vertex,
        key_stdin("fake-key-0123456789\n"),
        false,
    );
    chmod(0o700);
    let e = result.expect_err("no se puede escribir");
    assert_eq!(code(&e), 2, "{e}");
    assert!(
        matches!(e, SetupError::Io(_)),
        "debe ser E/S, no entrada: {e}"
    );
    let shown = setup_error_shown(&e);
    assert!(!shown.contains(KEY), "{shown}");
    assert!(!paths.secrets_file.exists());
    assert!(files(dir.path()).is_empty(), "{:?}", files(dir.path()));
}

// BAJO 10: un error al preguntar si el token va elevado es de E/S, con su causa; no «elevado».
#[test]
fn elevation_or_io_passes_the_answer_and_turns_an_error_into_io_with_its_cause() {
    assert!(matches!(elevation_or_io(Ok::<bool, &str>(true)), Ok(true)));
    assert!(matches!(
        elevation_or_io(Ok::<bool, &str>(false)),
        Ok(false)
    ));
    let e = elevation_or_io(Err::<bool, _>("OpenProcessToken: acceso denegado (5)"))
        .expect_err("error del token");
    assert!(matches!(e, SetupError::Io(_)), "{e}");
    assert!(e.to_string().contains("acceso denegado (5)"), "{e}");
    assert_eq!(code(&e), 2);
}

// BAJO 11: el uso de estas dos órdenes se dice con sus nombres.
#[test]
fn the_usage_error_of_the_setup_commands_names_both_commands() {
    let shown = SetupError::Usage(UsageError).to_string();
    assert!(
        shown.contains("--set-key") && shown.contains("--init-config"),
        "{shown}"
    );
}

// BAJO 14: cada variante de `SttChoice` tiene su nombre en `--init-config` (el `match` obliga a
// revisar esta lista cuando se añada una).
#[test]
fn stt_from_name_knows_every_stt_choice() {
    for stt in [
        SttChoice::Groq,
        SttChoice::Local,
        SttChoice::Nvidia,
        SttChoice::OpenRouter,
    ] {
        match stt {
            SttChoice::Groq | SttChoice::Local | SttChoice::Nvidia | SttChoice::OpenRouter => {}
        }
        assert_eq!(stt_from_name(stt.name()), Some(stt), "{}", stt.name());
    }
    assert_eq!(stt_from_name("whisper"), None);
}

// BAJO 16: los signos de Vertex viven en dos constantes de `dayana-common` y las usan los dos lados.
#[test]
fn project_and_location_signs_are_the_shared_constants_on_both_sides() {
    let config_with = |project: &str, location: &str| {
        format!(
            "[[providers]]\nkind = \"vertex\"\nmodel = \"m\"\nproject = \"{project}\"\nlocation = \"{location}\"\n"
        )
    };
    let init_with = |project: &str, location: &str| {
        GOOD.replace("mi-proyecto", project)
            .replace("=global", &format!("={location}"))
    };
    for sign in VERTEX_PROJECT_SIGNS.chars() {
        let project = format!("a{sign}b");
        assert!(
            Config::parse(&config_with(&project, "global")).is_ok(),
            "{project}"
        );
        assert!(
            parse_init(init_with(&project, "global").as_bytes()).is_ok(),
            "{project}"
        );
    }
    for sign in VERTEX_LOCATION_SIGNS.chars() {
        let location = format!("a{sign}b");
        assert!(
            Config::parse(&config_with("mi-proyecto", &location)).is_ok(),
            "{location}"
        );
        assert!(
            parse_init(init_with("mi-proyecto", &location).as_bytes()).is_ok(),
            "{location}"
        );
    }
    // Un signo fuera de las constantes lo rechazan los dos.
    for (project, location) in [
        ("a_b", "global"),
        ("mi-proyecto", "a.b"),
        ("mi-proyecto", "a:b"),
    ] {
        assert!(
            Config::parse(&config_with(project, location)).is_err(),
            "{project} {location}"
        );
        assert!(
            parse_init(init_with(project, location).as_bytes()).is_err(),
            "{project} {location}"
        );
    }
}

/// El código de producción de un archivo: hasta su primer `#[cfg(test)]`.
fn production_part(source: &'static str) -> &'static str {
    source.split("#[cfg(test)]").next().expect("split da algo")
}

// BAJO 16: sin literales duplicados. La prueba mira solo producción (hasta `#[cfg(test)]`).
#[test]
fn vertex_sign_literals_live_only_in_the_constants() {
    let setup = production_part(include_str!("setup.rs"));
    let config = production_part(include_str!("../../dayana-common/src/config.rs"));
    let project_literal = concat!("\"", ".:-", "\"");
    assert_eq!(setup.matches(project_literal).count(), 0, "setup.rs");
    assert!(
        !setup.contains(concat!("\"vertex_location\", ", "\"-\"")),
        "setup.rs"
    );
    // Una sola vez: la definición de la constante.
    assert_eq!(config.matches(project_literal).count(), 1, "config.rs");
    assert!(
        !config.contains(concat!("location, ", "\"-\"")),
        "config.rs"
    );
}

// BAJO 29: `set_key` con una clave que ya existe, en el borde de la entrada y con `\r` suelto.
#[test]
fn set_key_replaces_the_key_of_a_provider_that_already_has_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = paths_in(dir.path());
    set_key(
        &paths,
        ProviderKind::Groq,
        key_stdin("fake-groq-0123456789\n"),
        false,
    )
    .expect("groq");
    set_key(
        &paths,
        ProviderKind::Vertex,
        key_stdin("fake-previa-9876543210\n"),
        false,
    )
    .expect("vertex 1");
    set_key(
        &paths,
        ProviderKind::Vertex,
        key_stdin("fake-key-0123456789\n"),
        false,
    )
    .expect("vertex 2");
    let secrets = Secrets::load(&paths.secrets_file).expect("cargar");
    assert_eq!(
        secrets.get(ProviderKind::Vertex).map(|k| k.expose()),
        Some(KEY)
    );
    assert_eq!(
        secrets.get(ProviderKind::Groq).map(|k| k.expose()),
        Some("fake-groq-0123456789")
    );
    // La clave vieja no queda en ningún archivo (ni en una copia).
    for file in files(dir.path()) {
        let bytes = std::fs::read(&file).expect("leer");
        let old = OLD_KEY.as_bytes();
        assert!(
            !bytes.windows(old.len()).any(|w| w == old),
            "{}",
            file.display()
        );
    }
}

#[test]
fn set_key_accepts_the_longest_input_and_every_allowed_sign() {
    // Con el `\n`, justo MAX_INPUT_BYTES.
    let longest = "a".repeat(MAX_INPUT_BYTES - 1);
    let signs = "Az09._~+/=-";
    for key in [longest.as_str(), signs] {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = paths_in(dir.path());
        set_key(
            &paths,
            ProviderKind::Nvidia,
            key_stdin(&format!("{key}\n")),
            false,
        )
        .expect("en el borde");
        let secrets = Secrets::load(&paths.secrets_file).expect("cargar");
        assert_eq!(
            secrets.get(ProviderKind::Nvidia).map(|k| k.expose()),
            Some(key)
        );
    }
}

#[test]
fn set_key_rejects_a_stray_trailing_cr_and_writes_nothing() {
    for input in [
        "fake-key-0123456789\r",
        "fake-key-0123456789\r\r\n",
        "fake-key-0123456789\n\r",
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = paths_in(dir.path());
        let e =
            set_key(&paths, ProviderKind::Vertex, key_stdin(input), false).expect_err("\\r suelto");
        assert_eq!(code(&e), 4, "{input:?}: {e}");
        assert!(!paths.secrets_file.exists(), "{input:?}");
    }
}
