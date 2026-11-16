#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! MC-03 (RF-07.17, RF-05.12, ADR-50): la validación de `drive` en la frontera del modelo, la
//! preparación de `upload` (`fs::prepare`), el texto de aprobación y el archivo nuevo de `download`.
//! Sin red: aquí solo hay disco, dentro de un `TempDir`.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::{DriveAction, DriveId};
use crate::policy::approval::{ApprovalId, ApprovedBy, Decision, DescribeError, Granted, describe};
use crate::policy::risk::{PolicyEnv, Reason, Risk, classify};
use crate::policy::{Authorized, authorize};
use crate::tools::Action;
use crate::tools::fs::{PrepareError, create_download, prepare};

const MIB: u64 = 1024 * 1024;

fn env() -> PolicyEnv {
    PolicyEnv::for_tests("/home/prueba", 1)
}

fn parse(args: &Value) -> Result<Action, String> {
    Action::parse("drive", args, &env()).map_err(|e| e.message().to_owned())
}

fn did(id: &str) -> DriveId {
    DriveId::try_from(id).expect("id válido")
}

fn id_of(len: usize) -> String {
    "a".repeat(len)
}

// ---------------------------------------------------------------- lo que sí vale

#[test]
fn un_list_valido_se_analiza_con_query_y_carpeta_opcionales() {
    let cases = [
        (json!({"action": "list"}), None, None),
        (
            json!({"action": "list", "query": "informe"}),
            Some("informe"),
            None,
        ),
        (
            json!({"action": "list", "folder_id": "root"}),
            None,
            Some("root"),
        ),
        (
            json!({"action": "list", "query": "ñandú 🎉", "folder_id": "1aB_c-D"}),
            Some("ñandú 🎉"),
            Some("1aB_c-D"),
        ),
    ];
    for (args, query, folder) in cases {
        let got = parse(&args);
        assert_eq!(
            got,
            Ok(Action::Drive(DriveAction::List {
                query: query.map(str::to_owned),
                folder_id: folder.map(did),
            })),
            "{args}"
        );
    }
}

#[test]
fn un_upload_valido_se_analiza_sin_plan_y_con_la_ruta_expandida() {
    let got = parse(&json!({"action": "upload", "path": "~/Documentos/a.pdf"}));
    assert_eq!(
        got,
        Ok(Action::Drive(DriveAction::Upload {
            path: PathBuf::from("/home/prueba/Documentos/a.pdf"),
            plan: None,
        }))
    );
}

#[test]
fn un_download_valido_se_analiza_con_id_y_ruta_destino() {
    let got = parse(&json!({"action": "download", "id": "1aB_c-D", "path": "/home/prueba/x.pdf"}));
    assert_eq!(
        got,
        Ok(Action::Drive(DriveAction::Download {
            id: did("1aB_c-D"),
            path: PathBuf::from("/home/prueba/x.pdf"),
        }))
    );
}

// ---------------------------------------------------------------- query, folder_id, id

#[test]
fn la_query_de_200_caracteres_vale_y_la_de_201_no() {
    let ok = parse(&json!({"action": "list", "query": "ñ".repeat(200)}));
    assert!(ok.is_ok(), "{ok:?}");
    let long = parse(&json!({"action": "list", "query": "ñ".repeat(201)}));
    assert!(long.is_err(), "{long:?}");
}

#[test]
fn una_query_con_control_o_bidi_se_rechaza_sin_repetirlo() {
    for bad in ["a\nb", "a\0b", "a\u{202e}b", "a\tb", "a\u{7f}b"] {
        let msg = parse(&json!({"action": "list", "query": bad})).expect_err(bad);
        assert!(
            !msg.contains('\n') && !msg.contains('\0') && !msg.contains('\u{202e}'),
            "{msg:?}"
        );
    }
}

/// Lo que el demonio arma con comillas y barras lo escapa él (`drive_tests`); el modelo puede
/// mandarlas, y llegan tal cual.
#[test]
fn una_query_con_comillas_y_barras_vale_y_llega_tal_cual() {
    let got = parse(&json!({"action": "list", "query": r"O'Brien \ x"}));
    assert_eq!(
        got,
        Ok(Action::Drive(DriveAction::List {
            query: Some(r"O'Brien \ x".to_owned()),
            folder_id: None,
        }))
    );
}

#[test]
fn folder_id_e_id_cumplen_el_patron_de_128_caracteres_ascii() {
    for ok in [id_of(1), id_of(128), "A-b_9".to_owned(), "root".to_owned()] {
        let list = parse(&json!({"action": "list", "folder_id": ok}));
        assert!(list.is_ok(), "folder_id {ok}: {list:?}");
        let down = parse(&json!({"action": "download", "id": ok, "path": "/home/prueba/x"}));
        assert!(down.is_ok(), "id {ok}: {down:?}");
    }
    let bad = [
        id_of(129),
        "a b".to_owned(),
        "a/b".to_owned(),
        "a'b".to_owned(),
        "a\\b".to_owned(),
        "a.b".to_owned(),
        "ñ".to_owned(),
        "a\nb".to_owned(),
        "../x".to_owned(),
        "a' or '1'='1".to_owned(),
    ];
    for b in bad {
        let list = parse(&json!({"action": "list", "folder_id": b}));
        assert!(list.is_err(), "folder_id {b:?} debía fallar: {list:?}");
        let down = parse(&json!({"action": "download", "id": b, "path": "/home/prueba/x"}));
        assert!(down.is_err(), "id {b:?} debía fallar: {down:?}");
    }
    // Vacío no es «sin id»: un id obligatorio vacío falla igual.
    let empty = parse(&json!({"action": "download", "id": "", "path": "/home/prueba/x"}));
    assert!(empty.is_err(), "{empty:?}");
}

// ---------------------------------------------------------------- claves de más y faltas

#[test]
fn upload_no_acepta_folder_id_ni_las_claves_de_otras_acciones() {
    let base = json!({"action": "upload", "path": "/home/prueba/a.pdf"});
    assert!(parse(&base).is_ok());
    for (key, value) in [
        ("folder_id", "root"),
        ("id", "abc"),
        ("query", "x"),
        ("parents", "root"),
        ("name", "otro.pdf"),
    ] {
        let mut args = base.clone();
        args[key] = json!(value);
        let got = parse(&args);
        assert!(got.is_err(), "`{key}` debía rechazarse: {got:?}");
    }
}

#[test]
fn list_y_download_rechazan_las_claves_que_no_leen() {
    let got = parse(&json!({"action": "list", "path": "/home/prueba"}));
    assert!(got.is_err(), "{got:?}");
    let got = parse(&json!({"action": "list", "id": "abc"}));
    assert!(got.is_err(), "{got:?}");
    for (key, value) in [("folder_id", "root"), ("query", "x")] {
        let mut args = json!({"action": "download", "id": "abc", "path": "/home/prueba/x"});
        args[key] = json!(value);
        let got = parse(&args);
        assert!(got.is_err(), "`{key}` debía rechazarse: {got:?}");
    }
}

#[test]
fn faltan_los_obligatorios_y_las_rutas_relativas_se_rechazan() {
    let bad = [
        json!({"action": "upload"}),
        json!({"action": "upload", "path": "a.pdf"}),
        json!({"action": "upload", "path": "~otro/a.pdf"}),
        json!({"action": "upload", "path": "/home/prueba/a\u{0}.pdf"}),
        json!({"action": "download", "id": "abc"}),
        json!({"action": "download", "path": "/home/prueba/x"}),
        json!({"action": "download", "id": "abc", "path": "x.pdf"}),
        json!({"action": "download", "id": "abc", "path": "/home/prueba/\u{202e}x"}),
    ];
    for args in bad {
        let got = parse(&args);
        assert!(got.is_err(), "{args}: {got:?}");
    }
}

#[test]
fn las_acciones_que_c1_descarta_no_existen() {
    for action in [
        "delete",
        "trash",
        "share",
        "rename",
        "move",
        "mkdir",
        "create_folder",
        "export",
        "",
    ] {
        let got = parse(&json!({"action": action, "id": "abc"}));
        assert!(got.is_err(), "{action}: {got:?}");
    }
}

// ---------------------------------------------------------------- escenario de archivos

struct Home {
    _tmp: TempDir,
    env: PolicyEnv,
}

fn home() -> Home {
    let tmp = TempDir::new().expect("TempDir");
    let env = PolicyEnv::for_tests(tmp.path(), 4242);
    Home { _tmp: tmp, env }
}

impl Home {
    fn h(&self, rel: &str) -> PathBuf {
        self.env.home.join(rel)
    }

    fn file(&self, rel: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let p = self.h(rel);
        fs::create_dir_all(p.parent().expect("padre")).expect("crear padre");
        fs::write(&p, content).expect("crear archivo");
        p
    }

    fn upload(&self, path: &Path) -> Action {
        Action::Drive(DriveAction::Upload {
            path: path.to_path_buf(),
            plan: None,
        })
    }

    /// Lo que hace `gate` con lo que va a `Allow` o `Confirm`: preparar.
    fn prepared(&self, path: &Path) -> Result<Action, PrepareError> {
        prepare(self.upload(path), &self.env)
    }
}

fn has_plan(a: &Action) -> bool {
    matches!(a, Action::Drive(DriveAction::Upload { plan: Some(_), .. }))
}

fn granted() -> Option<Decision> {
    let id = ApprovalId::new(1).expect("1 no es 0");
    Some(Decision::Approved(Granted::for_tests(
        id,
        ApprovedBy::Window,
    )))
}

// ---------------------------------------------------------------- preparar la subida (fs::prepare)

#[test]
fn preparar_un_archivo_normal_guarda_el_plan() {
    let h = home();
    let f = h.file("Documentos/informe.pdf", b"%PDF-1.7 contenido");
    let got = h.prepared(&f).expect("se puede preparar");
    assert!(has_plan(&got), "{got:?}");
}

#[test]
fn el_archivo_de_25_mib_se_prepara_y_el_de_25_mib_mas_uno_no() {
    let h = home();
    let at = h.file("justo.bin", b"");
    fs::OpenOptions::new()
        .write(true)
        .open(&at)
        .expect("abrir")
        .set_len(25 * MIB)
        .expect("set_len");
    assert!(has_plan(&h.prepared(&at).expect("25 MiB valen")));
    let big = h.file("grande.bin", b"");
    fs::OpenOptions::new()
        .write(true)
        .open(&big)
        .expect("abrir")
        .set_len(25 * MIB + 1)
        .expect("set_len");
    let e = h.prepared(&big).expect_err("25 MiB + 1 no vale");
    assert!(
        matches!(e, PrepareError::Refused(_)),
        "se rechaza antes de preguntar: {e:?}"
    );
}

#[test]
fn una_carpeta_un_enlace_y_un_fifo_no_se_suben() {
    let h = home();
    let dir = h.h("carpeta");
    fs::create_dir_all(&dir).expect("carpeta");
    let real = h.file("real.txt", b"x");
    let link = h.h("enlace.txt");
    symlink(&real, &link).expect("enlace");
    let fifo = h.h("tuberia");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &fifo,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .expect("mkfifo");
    for bad in [dir, link, fifo, h.h("no-existe.txt")] {
        let got = h.prepared(&bad);
        assert!(got.is_err(), "{bad:?} no debía prepararse: {got:?}");
    }
}

#[test]
fn una_ruta_never_no_se_prepara_y_una_protegida_si() {
    let h = home();
    let secrets = h.file(".config/dayana/secrets.toml", b"clave");
    let never = h.prepared(&secrets).expect_err("Never");
    assert!(matches!(never, PrepareError::Forbidden(_)), "{never:?}");
    // Lo protegido se prepara: el usuario lo verá en la ventana y decidirá.
    let key = h.file(".ssh/id_ed25519", b"privada");
    let got = h.prepared(&key).expect("protegida se prepara");
    assert!(has_plan(&got), "{got:?}");
}

#[test]
fn preparar_no_toca_el_archivo() {
    let h = home();
    let f = h.file("a.txt", b"uno");
    let before = fs::metadata(&f).expect("meta");
    h.prepared(&f).expect("preparar");
    let after = fs::metadata(&f).expect("meta");
    assert_eq!(
        (
            before.ino(),
            before.len(),
            before.mtime(),
            before.mtime_nsec()
        ),
        (after.ino(), after.len(), after.mtime(), after.mtime_nsec())
    );
}

// ---------------------------------------------------------------- riesgo de las acciones preparadas

#[test]
fn upload_preparado_es_confirm_external_o_peor_y_las_rutas_protegidas_pesan_mas() {
    let h = home();
    let plain = h.file("a.txt", b"x");
    let key = h.file(".ssh/id_ed25519", b"k");
    let secrets = h.h(".config/dayana/secrets.toml");
    for tainted in [false, true] {
        let e = PolicyEnv {
            tainted,
            ..h.env.clone()
        };
        let up = |p: &Path| {
            Action::Drive(DriveAction::Upload {
                path: p.to_path_buf(),
                plan: None,
            })
        };
        assert_eq!(classify(&up(&plain), &e), Risk::Confirm(Reason::External));
        assert_eq!(
            classify(&up(&key), &e),
            Risk::Confirm(Reason::ProtectedPath)
        );
        assert_eq!(classify(&up(&secrets), &e), Risk::Deny("ruta prohibida"));
    }
}

#[test]
fn download_es_confirm_writefile_y_un_destino_en_la_configuracion_se_niega() {
    let h = home();
    let down = |p: PathBuf| {
        Action::Drive(DriveAction::Download {
            id: did("abc"),
            path: p,
        })
    };
    for tainted in [false, true] {
        let e = PolicyEnv {
            tainted,
            ..h.env.clone()
        };
        assert_eq!(
            classify(&down(h.h("Descargas/x.pdf")), &e),
            Risk::Confirm(Reason::WriteFile),
            "tainted={tainted}"
        );
        for inside in [
            ".config/dayana/x.toml",
            ".config/dayana/config.toml",
            ".config/dayana/secrets.toml",
            ".config",
        ] {
            assert_eq!(
                classify(&down(h.h(inside)), &e),
                Risk::Deny("ruta prohibida"),
                "{inside} tainted={tainted}"
            );
        }
        // Lo protegido (no la configuración) se pregunta igual, sin bajar de `WriteFile`: es el
        // orden de `Risk::worst`, como en `fs.write` (`escribir_en_un_destino_protegido_no_baja_de_write_file`).
        assert_eq!(
            classify(&down(h.h(".ssh/authorized_keys")), &e),
            Risk::Confirm(Reason::WriteFile)
        );
    }
}

// ---------------------------------------------------------------- texto de aprobación y voz

#[test]
fn describir_una_subida_sin_preparar_da_not_prepared_y_preparada_enseña_archivo_y_tamano() {
    let h = home();
    let f = h.file("Documentos/informe.pdf", b"0123456789");
    let risk = Risk::Confirm(Reason::External);
    let raw = h.upload(&f);
    assert_eq!(
        describe(&raw, &risk, "").err(),
        Some(DescribeError::NotPrepared)
    );
    let ready = h.prepared(&f).expect("preparar");
    let text = describe(&ready, &risk, "").expect("cabe");
    let detail = text.detail();
    assert!(detail.contains("Archivo:"), "{detail}");
    assert!(detail.contains(&*f.to_string_lossy()), "{detail}");
    assert!(detail.contains("Tamaño:"), "{detail}");
    assert!(
        detail.contains("10 bytes") || detail.contains("10 B"),
        "{detail}"
    );
    // El archivo es la ruta pedida: no hay un «Origen real» distinto que enseñar.
    assert!(!detail.contains("Origen real:"), "{detail}");
}

#[test]
fn si_la_ruta_real_es_otra_la_aprobacion_enseña_el_destino_real_sacado_del_plan() {
    let h = home();
    let real = h.file("real/a.txt", b"x");
    symlink(h.h("real"), h.h("atajo")).expect("enlace a carpeta");
    let via = h.h("atajo/a.txt");
    let ready = h.prepared(&via).expect("preparar");
    let text = describe(&ready, &Risk::Confirm(Reason::External), "").expect("cabe");
    let detail = text.detail();
    assert!(detail.contains("Origen real:"), "{detail}");
    let real = fs::canonicalize(&real).expect("canon");
    assert!(detail.contains(&*real.to_string_lossy()), "{detail}");
}

#[test]
fn describir_una_bajada_enseña_el_id_y_la_ruta_destino_sin_consultar_nada() {
    let down = Action::Drive(DriveAction::Download {
        id: did("1aB_c-D"),
        path: PathBuf::from("/home/prueba/Descargas/x.pdf"),
    });
    let text = describe(&down, &Risk::Confirm(Reason::WriteFile), "").expect("cabe");
    let detail = text.detail();
    assert!(detail.contains("1aB_c-D"), "{detail}");
    assert!(detail.contains("/home/prueba/Descargas/x.pdf"), "{detail}");
}

/// CC-11.13 (decisión del usuario): subir y bajar se aprueban por voz con la regla de siempre.
#[test]
fn subir_y_bajar_se_pueden_aprobar_por_voz() {
    let h = home();
    let f = h.file("a.txt", b"x");
    let down = Action::Drive(DriveAction::Download {
        id: did("abc"),
        path: h.h("Descargas/x"),
    });
    let ready = h.prepared(&f).expect("preparar");
    for (action, risk) in [
        (ready, Risk::Confirm(Reason::External)),
        (down, Risk::Confirm(Reason::WriteFile)),
    ] {
        let text = describe(&action, &risk, "").expect("cabe");
        assert!(text.voice_ok(), "{action:?}");
    }
}

#[test]
fn el_texto_de_aprobacion_no_se_pide_para_listar() {
    let list = Action::Drive(DriveAction::List {
        query: None,
        folder_id: None,
    });
    assert_eq!(
        describe(&list, &Risk::Allow, "").err(),
        Some(DescribeError::NotConfirm)
    );
}

// ---------------------------------------------------------------- el archivo nuevo de una bajada

fn download_auth(h: &Home, path: &Path) -> Authorized {
    let action = Action::Drive(DriveAction::Download {
        id: did("abc"),
        path: path.to_path_buf(),
    });
    authorize(action, &h.env, granted()).expect("aprobada")
}

#[test]
fn crear_la_bajada_hace_un_archivo_nuevo_de_modo_0600() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let dest = h.h("Descargas/x.pdf");
    let new = create_download(&download_auth(&h, &dest), &dest).expect("crear");
    let mode = fs::metadata(&dest).expect("existe").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    use std::io::Write;
    new.file().write_all(b"hola").expect("escribir");
    assert_eq!(fs::read(&dest).expect("leer"), b"hola");
}

#[test]
fn un_destino_que_ya_existe_da_error_y_no_se_toca() {
    let h = home();
    let dest = h.file("Descargas/x.pdf", b"viejo");
    let e = create_download(&download_auth(&h, &dest), &dest)
        .err()
        .expect("ya existe");
    assert!(e.content.contains("ya existe"), "{}", e.content);
    assert_eq!(fs::read(&dest).expect("leer"), b"viejo");
    // Tampoco sigue un enlace final: ni al archivo ni a uno que no existe.
    let target = h.h("otro.txt");
    let link = h.h("Descargas/enlace");
    symlink(&target, &link).expect("enlace");
    let e = create_download(&download_auth(&h, &link), &link)
        .err()
        .expect("enlace");
    assert!(!e.content.is_empty());
    assert!(!target.exists(), "el enlace no se siguió");
}

#[test]
fn quitar_la_bajada_borra_ese_archivo() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let dest = h.h("Descargas/x.pdf");
    let new = create_download(&download_auth(&h, &dest), &dest).expect("crear");
    assert!(new.remove());
    assert!(!dest.exists());
}

/// No se borra lo que otro haya puesto en su sitio: se compara `(dev, ino)`.
#[test]
fn quitar_la_bajada_no_borra_otro_archivo_que_ocupe_su_sitio() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let dest = h.h("Descargas/x.pdf");
    let new = create_download(&download_auth(&h, &dest), &dest).expect("crear");
    let other = h.file("otro.pdf", b"AJENO");
    fs::rename(&other, &dest).expect("sustituir");
    assert!(!new.remove(), "no era el suyo");
    assert_eq!(fs::read(&dest).expect("leer"), b"AJENO");
}

// ---------------------------------------------------------------- G2: enlaces de carpeta y voz

/// PT-A1: la ruta se clasifica por su destino real. Un enlace de carpeta hacia la configuración de
/// Dayana no la abre ni para subir ni para bajar, ni aprobándolo.
#[test]
fn un_enlace_de_carpeta_hacia_la_configuracion_se_niega_al_subir_y_al_bajar() {
    let h = home();
    h.file(".config/dayana/secrets.toml", b"clave");
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    symlink(h.h(".config/dayana"), h.h("Descargas/enl")).expect("enlace");
    symlink(h.h(".config/dayana"), h.h("enl")).expect("enlace");
    let down = Action::Drive(DriveAction::Download {
        id: did("abc"),
        path: h.h("Descargas/enl/config.toml"),
    });
    assert_eq!(classify(&down, &h.env), Risk::Deny("ruta prohibida"));
    assert!(authorize(down, &h.env, granted()).is_err());
    let up = h.upload(&h.h("enl/secrets.toml"));
    assert_eq!(classify(&up, &h.env), Risk::Deny("ruta prohibida"));
    let e = prepare(up, &h.env).expect_err("prohibida");
    assert!(matches!(e, PrepareError::Forbidden(_)), "{e:?}");
    assert!(!h.h(".config/dayana/config.toml").exists());
}

/// PT-A1: la rama de `prepare` en que la ruta real es protegida y no es la pedida: aprobar el enlace
/// no vale para lo que hay detrás.
#[test]
fn preparar_por_un_enlace_hacia_una_carpeta_protegida_se_niega() {
    let h = home();
    h.file(".ssh/id_ed25519", b"privada");
    symlink(h.h(".ssh"), h.h("enl")).expect("enlace");
    let e = h
        .prepared(&h.h("enl/id_ed25519"))
        .expect_err("no es la pedida");
    assert_eq!(
        e,
        PrepareError::Forbidden("la ruta real es protegida y no es la pedida")
    );
}

/// REQUERIMIENTOS v0.34 (excepción a CC-11.13): subir un archivo protegido solo se aprueba en la isla
/// o la ventana; las demás subidas y las bajadas siguen por voz.
#[test]
fn subir_un_archivo_protegido_no_se_aprueba_por_voz() {
    let h = home();
    let key = h.file(".ssh/x", b"privada");
    let doc = h.file("Documentos/x.pdf", b"%PDF");
    let ready = |p: &Path| h.prepared(p).expect("preparar");
    let voice = |a: &Action, r: Risk| describe(a, &r, "").expect("cabe").voice_ok();
    assert!(!voice(&ready(&key), Risk::Confirm(Reason::ProtectedPath)));
    assert!(voice(&ready(&doc), Risk::Confirm(Reason::External)));
    let down = Action::Drive(DriveAction::Download {
        id: did("abc"),
        path: h.h(".ssh/authorized_keys"),
    });
    assert!(voice(&down, Risk::Confirm(Reason::WriteFile)));
}

/// TD-A: una bajada que se suelta sin `keep` (un `?`, un pánico, el futuro abortado) quita su archivo;
/// con `keep`, se queda.
#[test]
fn soltar_la_bajada_sin_keep_la_quita_y_con_keep_se_queda() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let dropped = h.h("Descargas/a.pdf");
    drop(create_download(&download_auth(&h, &dropped), &dropped).expect("crear"));
    assert!(!dropped.exists());
    let kept = h.h("Descargas/b.pdf");
    create_download(&download_auth(&h, &kept), &kept)
        .expect("crear")
        .keep();
    assert!(kept.exists());
}
