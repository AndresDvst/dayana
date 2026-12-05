#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! MC-03 (RF-07.17, RF-05.12, ADR-50): la validación de `drive` en la frontera del modelo, la
//! preparación de `upload` (`fs::prepare`), el texto de aprobación y el archivo nuevo de `download`.
//! Sin red: aquí solo hay disco, dentro de un `TempDir`.

#[cfg(not(windows))]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
#[cfg(not(windows))]
use std::path::Path;
use std::path::PathBuf;

use serde_json::{Value, json};
#[cfg(not(windows))]
use tempfile::TempDir;

use super::{DriveAction, DriveFolder, DriveId, DrivePlan, ShareRole};
use crate::policy::approval::SHARE_NOTICE;
#[cfg(target_os = "linux")]
use crate::policy::approval::{ApprovalId, ApprovedBy, Decision, Granted};
use crate::policy::approval::{DescribeError, describe};
use crate::policy::risk::{PolicyEnv, Reason, Risk, classify};
#[cfg(target_os = "linux")]
use crate::policy::{Authorized, authorize};
use crate::tools::Action;
#[cfg(target_os = "linux")]
use crate::tools::fs::create_download;
#[cfg(target_os = "linux")]
use crate::tools::fs::{PrepareError, prepare};

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
#[test]
fn un_upload_valido_se_analiza_sin_plan_y_con_la_ruta_expandida() {
    let got = parse(&json!({"action": "upload", "path": "~/Documentos/a.pdf"}));
    assert_eq!(
        got,
        Ok(Action::Drive(DriveAction::Upload {
            path: PathBuf::from("/home/prueba/Documentos/a.pdf"),
            folder: None,
            plan: None,
        }))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn un_download_valido_se_analiza_con_id_y_ruta_destino() {
    let got = parse(&json!({"action": "download", "id": "1aB_c-D", "path": "/home/prueba/x.pdf"}));
    assert_eq!(
        got,
        Ok(Action::Drive(DriveAction::Download {
            id: did("1aB_c-D"),
            path: PathBuf::from("/home/prueba/x.pdf"),
            plan: None,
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

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
#[test]
fn upload_no_acepta_las_claves_de_otras_acciones() {
    let base = json!({"action": "upload", "path": "/home/prueba/a.pdf"});
    assert!(parse(&base).is_ok());
    for (key, value) in [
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
    // `rename`, `trash` y `share` existen desde MC-04 y `move` desde MC-07; esto sigue fuera.
    for action in ["delete", "mkdir", "create_folder", "export", ""] {
        let got = parse(&json!({"action": action, "id": "abc"}));
        assert!(got.is_err(), "{action}: {got:?}");
    }
}

// ---------------------------------------------------------------- escenario de archivos

#[cfg(not(windows))]
struct Home {
    _tmp: TempDir,
    env: PolicyEnv,
}

#[cfg(not(windows))]
fn home() -> Home {
    let tmp = TempDir::new().expect("TempDir");
    let env = PolicyEnv::for_tests(tmp.path(), 4242);
    Home { _tmp: tmp, env }
}

#[cfg(not(windows))]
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

    #[cfg(target_os = "linux")]
    fn upload(&self, path: &Path) -> Action {
        Action::Drive(DriveAction::Upload {
            path: path.to_path_buf(),
            folder: None,
            plan: None,
        })
    }

    #[cfg(target_os = "linux")]
    /// Lo que hace `gate` con lo que va a `Allow` o `Confirm`: preparar.
    fn prepared(&self, path: &Path) -> Result<Action, PrepareError> {
        prepare(self.upload(path), &self.env)
    }
}

#[cfg(target_os = "linux")]
fn has_plan(a: &Action) -> bool {
    matches!(a, Action::Drive(DriveAction::Upload { plan: Some(_), .. }))
}

#[cfg(target_os = "linux")]
fn granted() -> Option<Decision> {
    let id = ApprovalId::new(1).expect("1 no es 0");
    Some(Decision::Approved(Granted::for_tests(
        id,
        ApprovedBy::Window,
    )))
}

// ---------------------------------------------------------------- preparar la subida (fs::prepare)

#[cfg(target_os = "linux")]
#[test]
fn preparar_un_archivo_normal_guarda_el_plan() {
    let h = home();
    let f = h.file("Documentos/informe.pdf", b"%PDF-1.7 contenido");
    let got = h.prepared(&f).expect("se puede preparar");
    assert!(has_plan(&got), "{got:?}");
}

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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

// Reglas de rutas de Linux; las de Windows, en `tests/win_path_actions.rs` (#115).
#[cfg(not(windows))]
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
                folder: None,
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

// Reglas de rutas de Linux; las de Windows, en `tests/win_path_actions.rs` (#115).
#[cfg(not(windows))]
#[test]
fn download_es_confirm_writefile_y_un_destino_en_la_configuracion_se_niega() {
    let h = home();
    let down = |p: PathBuf| {
        Action::Drive(DriveAction::Download {
            id: did("abc"),
            path: p,
            plan: None,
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

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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

// MC-04: el texto de una bajada ya necesita su plan (nombre y tamaño); lo prueban `drive_tests`.

#[cfg(target_os = "linux")]
/// CC-13.8 (sustituye a CC-11.13 en la voz): la ruta absoluta lleva `/`, que Piper no dice, así que
/// subir solo se aprueba en la isla o la ventana.
#[test]
fn subir_no_se_aprueba_por_voz_por_su_ruta() {
    let h = home();
    let f = h.file("a.txt", b"x");
    let ready = h.prepared(&f).expect("preparar");
    let text = describe(&ready, &Risk::Confirm(Reason::External), "").expect("cabe");
    assert!(!text.voice_ok(), "{ready:?}");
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

#[cfg(target_os = "linux")]
fn download_auth(h: &Home, path: &Path) -> Authorized {
    let action = Action::Drive(DriveAction::Download {
        id: did("abc"),
        path: path.to_path_buf(),
        plan: None,
    });
    authorize(action, &h.env, granted()).expect("aprobada")
}

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
#[test]
fn quitar_la_bajada_borra_ese_archivo() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let dest = h.h("Descargas/x.pdf");
    let new = create_download(&download_auth(&h, &dest), &dest).expect("crear");
    assert!(new.remove());
    assert!(!dest.exists());
}

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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
        plan: None,
    });
    assert_eq!(classify(&down, &h.env), Risk::Deny("ruta prohibida"));
    assert!(authorize(down, &h.env, granted()).is_err());
    let up = h.upload(&h.h("enl/secrets.toml"));
    assert_eq!(classify(&up, &h.env), Risk::Deny("ruta prohibida"));
    let e = prepare(up, &h.env).expect_err("prohibida");
    assert!(matches!(e, PrepareError::Forbidden(_)), "{e:?}");
    assert!(!h.h(".config/dayana/config.toml").exists());
}

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
/// CC-13.8: una subida nunca se aprueba por voz, porque su ruta siempre es absoluta; la de un archivo
/// protegido (REQUERIMIENTOS v0.34) tampoco. Solo isla o ventana.
#[test]
fn subir_un_archivo_protegido_no_se_aprueba_por_voz() {
    let h = home();
    let key = h.file(".ssh/x", b"privada");
    let doc = h.file("Documentos/x.pdf", b"%PDF");
    let ready = |p: &Path| h.prepared(p).expect("preparar");
    let voice = |a: &Action, r: Risk| describe(a, &r, "").expect("cabe").voice_ok();
    assert!(!voice(&ready(&key), Risk::Confirm(Reason::ProtectedPath)));
    assert!(!voice(&ready(&doc), Risk::Confirm(Reason::External)));
}

#[cfg(target_os = "linux")]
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

// ================================================================ MC-04: renombrar, papelera y compartir
// `move` queda fuera de C1 (vuelve con MC-07). Se prueba contra `Action::parse`, sin mirar cómo
// guarda cada variante el `id`.

fn drive_err(args: &Value) -> String {
    match parse(args) {
        Ok(a) => panic!("{args}: debía fallar y dio {a:?}"),
        Err(msg) => msg,
    }
}

fn email_of_len(total: usize) -> String {
    // 64 + 1 + 63 + 1 + 63 + 1 + n + 4 = 197 + n
    let n = total - 197;
    format!(
        "{}@{}.{}.{}.com",
        "a".repeat(64),
        "b".repeat(63),
        "b".repeat(63),
        "b".repeat(n)
    )
}

#[test]
fn rename_trash_y_share_validos_se_analizan_sin_plan() {
    let got =
        parse(&json!({"action": "rename", "id": "1aB_c-D", "name": "Informe final (v2).pdf"}));
    assert!(
        matches!(
            &got,
            Ok(Action::Drive(DriveAction::Rename { name, plan: None, .. }))
                if name == "Informe final (v2).pdf"
        ),
        "{got:?}"
    );
    let got = parse(&json!({"action": "trash", "id": "1aB_c-D"}));
    assert!(
        matches!(
            &got,
            Ok(Action::Drive(DriveAction::Trash { plan: None, .. }))
        ),
        "{got:?}"
    );
    for (role, want) in [
        ("reader", ShareRole::Reader),
        ("commenter", ShareRole::Commenter),
        ("writer", ShareRole::Writer),
    ] {
        let got = parse(
            &json!({"action": "share", "id": "1aB_c-D", "email": "ana@ejemplo.com", "role": role}),
        );
        assert!(
            matches!(
                &got,
                Ok(Action::Drive(DriveAction::Share { email, role, plan: None, .. }))
                    if email == "ana@ejemplo.com" && *role == want
            ),
            "{role}: {got:?}"
        );
    }
}

#[test]
fn el_nombre_nuevo_tiene_hasta_200_caracteres_sin_barra_control_ni_bidi() {
    for ok in [
        "a".to_owned(),
        "ñ".repeat(200),
        "Informe (final) v2.pdf".to_owned(),
        "fiesta 🎉.txt".to_owned(),
        "a'b\"c".to_owned(),
    ] {
        let got = parse(&json!({"action": "rename", "id": "abc", "name": ok}));
        assert!(got.is_ok(), "{ok:?}: {got:?}");
    }
    for bad in [
        String::new(),
        "ñ".repeat(201),
        "a/b".to_owned(),
        "/".to_owned(),
        "a\nb".to_owned(),
        "a\0b".to_owned(),
        "a\tb".to_owned(),
        "a\u{7f}b".to_owned(),
        "a\u{202e}b".to_owned(),
        "a\u{200b}b".to_owned(),
        "a\u{e0041}b".to_owned(),
    ] {
        let msg = drive_err(&json!({"action": "rename", "id": "abc", "name": bad}));
        // Lo que se rechaza no se repite al modelo con su control o su bidi.
        assert!(
            !msg.contains('\n') && !msg.contains('\0') && !msg.contains('\u{202e}'),
            "{msg:?}"
        );
    }
    // Un nombre que no es texto.
    for bad in [json!(5), json!(["a"]), json!(null), json!(true)] {
        drive_err(&json!({"action": "rename", "id": "abc", "name": bad}));
    }
}

#[test]
fn el_id_de_rename_trash_y_share_cumple_el_patron_de_128_caracteres_ascii() {
    let with = |action: &str, id: &str| match action {
        "rename" => json!({"action": "rename", "id": id, "name": "x"}),
        "trash" => json!({"action": "trash", "id": id}),
        _ => json!({"action": "share", "id": id, "email": "a@b.com", "role": "reader"}),
    };
    for action in ["rename", "trash", "share"] {
        for ok in [id_of(1), id_of(128), "A-b_9".to_owned()] {
            let got = parse(&with(action, &ok));
            assert!(got.is_ok(), "{action} {ok}: {got:?}");
        }
        for bad in [
            String::new(),
            id_of(129),
            "a b".to_owned(),
            "a/b".to_owned(),
            "a'b".to_owned(),
            "a.b".to_owned(),
            "ñ".to_owned(),
            "a\nb".to_owned(),
            "../x".to_owned(),
            "a?b=1".to_owned(),
            "a%2Fb".to_owned(),
        ] {
            let got = parse(&with(action, &bad));
            assert!(got.is_err(), "{action} {bad:?} debía fallar: {got:?}");
        }
    }
}

#[test]
fn share_acepta_una_sola_direccion_ascii_de_hasta_254_bytes() {
    let share = |email: &str| {
        parse(&json!({"action": "share", "id": "abc", "email": email, "role": "reader"}))
    };
    for ok in [
        "ana@ejemplo.com",
        "a.b+c@sub.ejemplo.co",
        "o'brien@ejemplo.com",
    ] {
        assert!(share(ok).is_ok(), "{ok}: {:?}", share(ok));
    }
    let max = email_of_len(254);
    assert_eq!(max.len(), 254);
    assert!(share(&max).is_ok(), "254 bytes debía valer");
    let over = email_of_len(255);
    assert!(share(&over).is_err(), "255 bytes debía fallar");
    for bad in [
        "",
        "sin-arroba",
        "a@b",
        "a@b@c.com",
        "ana@ejemplo.com, luis@ejemplo.com",
        "ana@ejemplo.com;luis@ejemplo.com",
        "a b@c.com",
        "ñ@c.com",
        "ana@ejemplo.com\r\nBcc: x@y.com",
        "<ana@ejemplo.com>",
        "Ana <ana@ejemplo.com>",
        "a@.com",
        "a@b..com",
        "@ejemplo.com",
    ] {
        assert!(share(bad).is_err(), "{bad:?} debía fallar");
    }
    // Una sola dirección: una lista no vale.
    let list =
        parse(&json!({"action": "share", "id": "abc", "email": ["a@b.com"], "role": "reader"}));
    assert!(list.is_err(), "{list:?}");
}

#[test]
fn el_permiso_de_share_es_uno_de_tres_y_nunca_se_rellena_solo() {
    let share = |role: Value| {
        parse(&json!({"action": "share", "id": "abc", "email": "a@b.com", "role": role}))
    };
    for bad in [
        json!("owner"),
        json!("organizer"),
        json!("fileOrganizer"),
        json!("Reader"),
        json!("READER"),
        json!(""),
        json!(" reader"),
        json!("reader writer"),
        json!("reader,writer"),
        json!(1),
        json!(["reader"]),
        json!(null),
    ] {
        let got = share(bad.clone());
        assert!(got.is_err(), "{bad}: {got:?}");
    }
    // Sin `role` no hay un permiso por defecto: se pide.
    let got = parse(&json!({"action": "share", "id": "abc", "email": "a@b.com"}));
    assert!(got.is_err(), "{got:?}");
}

#[test]
fn faltan_los_obligatorios_de_rename_trash_y_share() {
    for args in [
        json!({"action": "rename", "id": "abc"}),
        json!({"action": "rename", "name": "x"}),
        json!({"action": "trash"}),
        json!({"action": "share", "email": "a@b.com", "role": "reader"}),
        json!({"action": "share", "id": "abc", "role": "reader"}),
        json!({"action": "share", "id": "abc", "email": "a@b.com"}),
    ] {
        let got = parse(&args);
        assert!(got.is_err(), "{args}: {got:?}");
    }
}

/// Nada de enlaces públicos, de cambiar de dueño, de mensajes ni de quitar el aviso de Google: esas
/// claves no existen y el modelo no las puede colar (ADR-38).
#[test]
fn las_claves_de_mas_se_rechazan_y_no_hay_forma_de_compartir_con_todos() {
    let rename = json!({"action": "rename", "id": "abc", "name": "x"});
    let trash = json!({"action": "trash", "id": "abc"});
    let share = json!({"action": "share", "id": "abc", "email": "a@b.com", "role": "reader"});
    for base in [&rename, &trash, &share] {
        assert!(parse(base).is_ok(), "{base}");
        for (key, value) in [
            ("type", json!("anyone")),
            ("type", json!("domain")),
            ("anyone", json!(true)),
            ("allowFileDiscovery", json!(true)),
            ("owner", json!("a@b.com")),
            ("transferOwnership", json!(true)),
            ("emailMessage", json!("hola")),
            ("sendNotificationEmail", json!(true)),
            ("move", json!("x")),
            ("folder_id", json!("root")),
            ("parents", json!("root")),
            ("addParents", json!("root")),
            ("trashed", json!(true)),
            ("path", json!("/home/prueba/x")),
            ("query", json!("x")),
        ] {
            let mut args = base.clone();
            args[key] = value;
            let got = parse(&args);
            assert!(got.is_err(), "{base} + `{key}` debía rechazarse: {got:?}");
        }
    }
    // Cada acción solo lee lo suyo.
    for (extra_key, extra_value, base) in [
        ("email", json!("a@b.com"), &rename),
        ("role", json!("reader"), &rename),
        ("name", json!("x"), &trash),
        ("email", json!("a@b.com"), &trash),
        ("name", json!("x"), &share),
    ] {
        let mut args = base.clone();
        args[extra_key] = extra_value;
        let got = parse(&args);
        assert!(
            got.is_err(),
            "{base} + `{extra_key}` debía rechazarse: {got:?}"
        );
    }
    for args in [
        json!({"action": "delete", "id": "abc"}),
        json!({"action": "untrash", "id": "abc"}),
        json!({"action": "copy", "id": "abc", "name": "x"}),
    ] {
        let got = parse(&args);
        assert!(got.is_err(), "{args}: {got:?}");
    }
}

#[test]
fn una_clave_sobrante_vacia_o_falsa_se_ignora_como_en_las_demas_acciones() {
    // Hay modelos que rellenan todo el esquema (`reject_unread`): `""`, `null` y `false` no cuentan.
    let got = parse(&json!({
        "action": "trash", "id": "abc",
        "name": "", "email": "", "role": "", "path": "", "query": "", "folder_id": ""
    }));
    assert!(got.is_ok(), "{got:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn describir_sin_plan_da_not_prepared_para_las_cuatro_acciones_con_id() {
    let down = parse(&json!({"action": "download", "id": "abc", "path": "/home/prueba/x"}));
    let rename = parse(&json!({"action": "rename", "id": "abc", "name": "x"}));
    let trash = parse(&json!({"action": "trash", "id": "abc"}));
    let share =
        parse(&json!({"action": "share", "id": "abc", "email": "a@b.com", "role": "reader"}));
    for (what, action, reason) in [
        ("download", down, Reason::WriteFile),
        ("rename", rename, Reason::External),
        ("trash", trash, Reason::Delete),
        ("share", share, Reason::External),
    ] {
        let action = action.expect(what);
        assert_eq!(
            describe(&action, &Risk::Confirm(reason), "").err(),
            Some(DescribeError::NotPrepared),
            "{what}"
        );
    }
}

#[test]
fn rename_limpio_es_allow_y_no_se_describe_porque_no_se_pregunta() {
    let rename = parse(&json!({"action": "rename", "id": "abc", "name": "x"})).expect("rename");
    assert_eq!(classify(&rename, &env()), Risk::Allow);
    assert_eq!(
        describe(&rename, &Risk::Allow, "").err(),
        Some(DescribeError::NotConfirm)
    );
}

#[test]
fn el_esquema_ofrece_rename_move_trash_y_share_con_su_permiso_cerrado() {
    let spec = crate::tools::specs()
        .into_iter()
        .find(|t| t.name == "drive")
        .expect("drive");
    let props = &spec.parameters["properties"];
    let actions: Vec<&str> = props["action"]["enum"]
        .as_array()
        .expect("enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for want in [
        "list", "upload", "download", "rename", "move", "trash", "share",
    ] {
        assert!(actions.contains(&want), "{want} en {actions:?}");
    }
    for no in ["delete", "mkdir", "create_folder", "export"] {
        assert!(!actions.contains(&no), "{no} no debía ofrecerse");
    }
    assert!(props["name"].is_object() && props["email"].is_object());
    let roles: Vec<&str> = props["role"]["enum"]
        .as_array()
        .expect("`role` cerrado")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(roles, ["reader", "commenter", "writer"]);
    // Lo que no existe no se ofrece.
    for no in [
        "type",
        "anyone",
        "owner",
        "emailMessage",
        "sendNotificationEmail",
    ] {
        assert!(props.get(no).is_none(), "{no}");
    }
    assert!(
        spec.description.chars().count() <= 120,
        "{}",
        spec.description
    );
}

// ---------------------------------------------------------------- G2 de MC-04

fn plan(id: &str, size: Option<u64>, known: bool) -> Option<DrivePlan> {
    let (mime, owner) = if known {
        (Some("application/x-secreto"), Some("dueno@ejemplo.com"))
    } else {
        (None, None)
    };
    Some(DrivePlan::new(did(id), "secreto.pdf", mime, size, owner))
}

#[test]
fn root_no_vale_como_archivo_en_rename_trash_ni_share() {
    for args in [
        json!({"action": "rename", "id": "root", "name": "x"}),
        json!({"action": "trash", "id": "root"}),
        json!({"action": "share", "id": "root", "email": "a@b.com", "role": "reader"}),
    ] {
        let msg = drive_err(&args);
        assert!(msg.contains("`id`"), "{args}: {msg}");
    }
    // Como carpeta de `list` sigue valiendo.
    assert!(parse(&json!({"action": "list", "folder_id": "root"})).is_ok());
}

#[test]
fn el_debug_con_plan_no_lleva_nombre_dueno_ni_tipo_del_archivo() {
    let p = plan("abc", Some(5), true);
    let actions = [
        DriveAction::Download {
            id: did("abc"),
            path: PathBuf::from("/home/prueba/x"),
            plan: p.clone(),
        },
        DriveAction::Rename {
            id: did("abc"),
            name: "nuevo".into(),
            plan: p.clone(),
        },
        DriveAction::Trash {
            id: did("abc"),
            plan: p.clone(),
        },
        DriveAction::Share {
            id: did("abc"),
            email: "a@b.com".into(),
            role: ShareRole::Reader,
            plan: p,
        },
    ];
    for a in actions {
        let line = format!("{a:?}");
        for private in ["secreto.pdf", "dueno@ejemplo.com", "application/x-secreto"] {
            assert!(!line.contains(private), "{line}");
        }
        assert!(line.contains("abc"), "{line}");
    }
}

#[test]
fn describir_una_bajada_preparada_enseña_el_archivo_el_id_y_el_destino() {
    let down = Action::Drive(DriveAction::Download {
        id: did("1aB_c-D"),
        path: PathBuf::from("/home/prueba/Descargas/x.pdf"),
        plan: plan("1aB_c-D", Some(2048), true),
    });
    let text = describe(&down, &Risk::Confirm(Reason::WriteFile), "").expect("cabe");
    let detail = text.detail();
    for want in [
        "Guardar en: /home/prueba/Descargas/x.pdf",
        "Id: 1aB_c-D",
        "secreto.pdf",
        "application/x-secreto",
        "2048 bytes",
        "dueno@ejemplo.com",
    ] {
        assert!(detail.contains(want), "{want} en {detail}");
    }
    assert!(
        !text.voice_ok(),
        "CC-13.8: la ruta y el correo llevan signos"
    );
}

#[test]
fn el_archivo_se_describe_con_su_tamano_o_como_desconocido() {
    let trash = |p| {
        Action::Drive(DriveAction::Trash {
            id: did("abc"),
            plan: p,
        })
    };
    let detail = |a: &Action| {
        describe(a, &Risk::Confirm(Reason::Delete), "")
            .expect("cabe")
            .detail()
            .to_owned()
    };
    let one = detail(&trash(plan("abc", Some(1), true)));
    assert!(one.contains("1 byte,") && !one.contains("1 bytes"), "{one}");
    let many = detail(&trash(plan("abc", Some(7), true)));
    assert!(many.contains("7 bytes"), "{many}");
    let unknown = detail(&trash(plan("abc", None, false)));
    for want in [
        "tamaño desconocido",
        "tipo desconocido",
        "dueño desconocido",
    ] {
        assert!(unknown.contains(want), "{want} en {unknown}");
    }
}

#[test]
fn un_plan_de_otro_archivo_cuenta_como_sin_preparar() {
    let other = plan("otro", Some(1), true);
    let cases = [
        (
            Action::Drive(DriveAction::Download {
                id: did("abc"),
                path: PathBuf::from("/home/prueba/x"),
                plan: other.clone(),
            }),
            Reason::WriteFile,
        ),
        (
            Action::Drive(DriveAction::Rename {
                id: did("abc"),
                name: "x".into(),
                plan: other.clone(),
            }),
            Reason::External,
        ),
        (
            Action::Drive(DriveAction::Trash {
                id: did("abc"),
                plan: other.clone(),
            }),
            Reason::Delete,
        ),
        (
            Action::Drive(DriveAction::Share {
                id: did("abc"),
                email: "a@b.com".into(),
                role: ShareRole::Reader,
                plan: other,
            }),
            Reason::External,
        ),
    ];
    for (a, reason) in cases {
        assert_eq!(
            describe(&a, &Risk::Confirm(reason), "").err(),
            Some(DescribeError::NotPrepared),
            "{a:?}"
        );
    }
}

/// Dayana no apaga el aviso de Google (decisión 5): el usuario lo sabe antes de decir «sí».
#[test]
fn compartir_avisa_de_que_google_mandara_un_correo() {
    let share = Action::Drive(DriveAction::Share {
        id: did("abc"),
        email: "a@b.com".into(),
        role: ShareRole::Writer,
        plan: plan("abc", Some(1), true),
    });
    let text = describe(&share, &Risk::Confirm(Reason::External), "").expect("cabe");
    assert!(text.detail().contains(SHARE_NOTICE), "{}", text.detail());
    assert!(SHARE_NOTICE.contains("correo"));
}

// ================================================================ MC-07: mover

#[test]
fn mover_se_analiza_con_id_y_carpeta_destino_y_root_vale_de_destino() {
    for to in ["0BDest_1", "root"] {
        let got = parse(&json!({"action": "move", "id": "abc", "folder_id": to}))
            .unwrap_or_else(|e| panic!("{to}: {e}"));
        let Action::Drive(DriveAction::Move { id, to: dest, plan }) = got else {
            panic!("{to}: no es un `move`");
        };
        assert_eq!((id.as_str(), dest.as_str()), ("abc", to));
        assert!(plan.is_none(), "el plan lo pone solo `Drive::prepare`");
    }
}

#[test]
fn mover_rechaza_lo_que_falta_lo_raro_y_las_claves_que_no_lee() {
    let bad = [
        json!({"action": "move", "id": "abc"}),
        json!({"action": "move", "folder_id": "root"}),
        json!({"action": "move", "id": "abc", "folder_id": ""}),
        // `root` es una carpeta, nunca el archivo que se mueve.
        json!({"action": "move", "id": "root", "folder_id": "abc"}),
        json!({"action": "move", "id": "abc", "folder_id": "a b"}),
        json!({"action": "move", "id": "abc", "folder_id": "a,b"}),
        json!({"action": "move", "id": "abc", "folder_id": "../x"}),
        json!({"action": "move", "id": "a&b", "folder_id": "root"}),
        json!({"action": "move", "id": "abc", "folder_id": "root", "name": "x"}),
        json!({"action": "move", "id": "abc", "folder_id": "root", "path": "/home/prueba/x"}),
        json!({"action": "move", "id": "abc", "folder_id": "root", "query": "x"}),
        json!({"action": "move", "id": "abc", "folder_id": "root", "email": "a@b.com"}),
        json!({"action": "move", "id": "abc", "folder_id": "root", "parents": "root"}),
        json!({"action": "move", "id": "abc", "folder_id": "root", "addParents": "x"}),
    ];
    for args in bad {
        let got = parse(&args);
        assert!(got.is_err(), "{args}: {got:?}");
    }
}

#[test]
fn el_registro_de_mover_dice_el_archivo_y_la_carpeta_sin_plan() {
    let a = parse(&json!({"action": "move", "id": "abc", "folder_id": "0BDest_1"})).expect("move");
    let line = format!("{a:?}");
    assert!(line.contains("abc") && line.contains("0BDest_1"), "{line}");
}

/// Con plan o sin él, mover sin preparar no se describe; con su plan, enseña archivo, origen y
/// destino. CC-13.8: con ids que llevan `_`, la voz no la contesta, solo isla o ventana.
#[test]
fn mover_se_describe_con_su_plan() {
    let a = parse(&json!({"action": "move", "id": "abc", "folder_id": "0BDest_1"})).expect("move");
    let risk = Risk::Confirm(Reason::External);
    assert_eq!(
        describe(&a, &risk, "").err(),
        Some(DescribeError::NotPrepared)
    );
    let Action::Drive(DriveAction::Move { id, to, .. }) = a else {
        panic!("move");
    };
    let plan = DrivePlan::new(
        did("abc"),
        "informe.pdf",
        Some("application/pdf"),
        None,
        None,
    )
    .with_parents(vec![did("0AOrigen")]);
    // Sin la carpeta destino leída (MC-07) tampoco.
    let no_dest = Action::Drive(DriveAction::Move {
        id: id.clone(),
        to: to.clone(),
        plan: Some(plan.clone()),
    });
    assert_eq!(
        describe(&no_dest, &risk, "").err(),
        Some(DescribeError::NotPrepared)
    );
    let dest = DriveFolder::new(did("0BDest_1"), "Destino", "tuya");
    let ready = Action::Drive(DriveAction::Move {
        id,
        to,
        plan: Some(plan.with_dest(Some(dest))),
    });
    let text = describe(&ready, &risk, "").expect("con plan se describe");
    for want in [
        "informe.pdf",
        "Desde la carpeta: 0AOrigen",
        "A la carpeta: \"Destino\" (tuya) · id 0BDest_1",
    ] {
        assert!(text.detail().contains(want), "{want} en {}", text.detail());
    }
    assert!(!text.voice_ok(), "CC-13.8: los ids llevan `_`");
    // Un plan de otro archivo no vale.
    let Action::Drive(DriveAction::Move { to, .. }) = ready else {
        panic!("move");
    };
    let other = DrivePlan::new(did("otro"), "otro.pdf", None, None, None);
    let wrong = Action::Drive(DriveAction::Move {
        id: did("abc"),
        to,
        plan: Some(other),
    });
    assert_eq!(
        describe(&wrong, &risk, "").err(),
        Some(DescribeError::NotPrepared)
    );
}

// ================================================================ MC-07: subir a una carpeta

#[cfg(target_os = "linux")]
#[test]
fn upload_acepta_folder_id_root_o_un_id_valido_y_sin_el_va_a_la_raiz() {
    for (args, want) in [
        (
            json!({"action": "upload", "path": "/home/prueba/a.pdf"}),
            None,
        ),
        (
            json!({"action": "upload", "path": "/home/prueba/a.pdf", "folder_id": ""}),
            None,
        ),
        (
            json!({"action": "upload", "path": "/home/prueba/a.pdf", "folder_id": "root"}),
            Some("root"),
        ),
        (
            json!({"action": "upload", "path": "/home/prueba/a.pdf", "folder_id": "0BDest_1"}),
            Some("0BDest_1"),
        ),
    ] {
        let got = parse(&args).unwrap_or_else(|e| panic!("{args}: {e}"));
        let Action::Drive(DriveAction::Upload { folder, plan, .. }) = got else {
            panic!("{args}: no es un `upload`");
        };
        assert_eq!(folder.as_ref().map(DriveId::as_str), want, "{args}");
        assert!(plan.is_none());
    }
}

#[test]
fn upload_rechaza_una_carpeta_con_un_id_raro() {
    for bad in ["a b", "a,b", "../x", "a&b", "x/y", "a%2F", &"a".repeat(129)] {
        let got =
            parse(&json!({"action": "upload", "path": "/home/prueba/a.pdf", "folder_id": bad}));
        assert!(got.is_err(), "{bad}: {got:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn la_aprobacion_de_subir_a_una_carpeta_enseña_el_destino_y_el_registro_lo_dice() {
    let h = home();
    let f = h.file("Documentos/informe.pdf", b"0123456789");
    let raw =
        parse(&json!({"action": "upload", "path": f, "folder_id": "0BDest_1"})).expect("upload");
    assert!(format!("{raw:?}").contains("0BDest_1"));
    let ready = prepare(raw, &h.env).expect("preparar");
    let risk = classify(&ready, &h.env);
    assert_eq!(risk, Risk::Confirm(Reason::External));
    // Sin la carpeta leída por `Drive::prepare` (MC-07) no se pregunta.
    assert_eq!(
        describe(&ready, &risk, "").err(),
        Some(DescribeError::NotPrepared)
    );
    let Action::Drive(DriveAction::Upload {
        path,
        folder,
        plan: Some(plan),
    }) = ready
    else {
        panic!("upload preparado");
    };
    let dest = DriveFolder::new(did("0BDest_1"), "Destino", "de Ana");
    let ready = Action::Drive(DriveAction::Upload {
        path,
        folder,
        plan: Some(plan.with_dest(Some(dest))),
    });
    let text = describe(&ready, &risk, "").expect("cabe");
    assert!(
        text.detail()
            .contains("Carpeta de Drive: \"Destino\" (de Ana) · id 0BDest_1"),
        "{}",
        text.detail()
    );
    assert!(!text.voice_ok(), "CC-13.8: la ruta lleva `/`");
    // Sin carpeta no se inventa una.
    let ready = h.prepared(&f).expect("preparar");
    let text = describe(&ready, &risk, "").expect("cabe");
    assert!(
        !text.detail().contains("Carpeta de Drive"),
        "{}",
        text.detail()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn subir_una_ruta_protegida_a_una_carpeta_sigue_sin_aprobarse_por_voz() {
    let h = home();
    let key = h.file(".ssh/id_ed25519", b"k");
    let raw =
        parse(&json!({"action": "upload", "path": key, "folder_id": "root"})).expect("upload");
    let ready = prepare(raw, &h.env).expect("preparar");
    let risk = classify(&ready, &h.env);
    assert_eq!(risk, Risk::Confirm(Reason::ProtectedPath));
    assert!(!describe(&ready, &risk, "").expect("cabe").voice_ok());
}
