//! Entorno compartido de ONNX Runtime y comprobación de la versión de la biblioteca (R-27).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ort::environment::Environment;

#[cfg(unix)]
use super::LIB_PREFIX;
use super::VadError;

/// R-27: `reported` es la cadena de versión de la biblioteca (p. ej. «1.21.0»). Vale «1.21» o
/// «1.21.N» con N solo de dígitos, seguido o no de un sufijo de empaquetado que empiece por `+`
/// («1.21.0+dfsg»); todo lo demás (otra menor, vacía, ilegible, un 4.º componente) es
/// `VadError::Version`.
pub(crate) fn check_version(reported: &str) -> Result<(), VadError> {
    let core = reported.split_once('+').map_or(reported, |(core, _)| core);
    let mut parts = core.split('.');
    let ok = parts.next() == Some("1")
        && parts.next() == Some("21")
        && parts
            .next()
            .is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && parts.next().is_none();
    if ok {
        Ok(())
    } else {
        Err(VadError::Version(format!(
            "«{reported}» (se necesita la 1.21.x)"
        )))
    }
}

/// Biblioteca ya cargada en el proceso y el `Environment` compartido, si ya se creó.
type Shared = Option<(PathBuf, Option<Environment>)>;

/// Una vez cargada una biblioteca, `ort::init_from` con otra ruta no la cambia (devuelve `Ok` sin
/// cargar nada): pedir otra es un error, no se ignora.
pub(crate) fn same_library(loaded: Option<&Path>, wanted: &Path) -> Result<(), VadError> {
    match loaded {
        Some(lib) if lib != wanted => Err(VadError::Library(format!(
            "ya está cargada «{}»; no se puede cargar «{}»",
            lib.display(),
            wanted.display()
        ))),
        _ => Ok(()),
    }
}

/// Lo que se comprueba tras `ort::init_from`: que la biblioteca pedida (`wanted`) es la que ya estaba
/// cargada (`loaded`), si la había, y en Unix la versión R-27 en el nombre real del archivo
/// (`libonnxruntime.so.1.21.0` → «1.21.0»). En Windows el nombre no lleva versión y esta ya se
/// comprobó antes de cargar. Puro: `environment` solo la llama.
#[cfg(unix)]
pub(crate) fn check_loaded(
    loaded: Option<&Path>,
    wanted: &Path,
    real_file_name: &str,
) -> Result<(), VadError> {
    same_library(loaded, wanted)?;
    let version = version_in_name(real_file_name).ok_or_else(|| {
        VadError::Version(format!(
            "«{real_file_name}» no lleva la versión en el nombre"
        ))
    })?;
    check_version(version)
}

#[cfg(windows)]
pub(crate) fn check_loaded(
    loaded: Option<&Path>,
    wanted: &Path,
    _real_file_name: &str,
) -> Result<(), VadError> {
    same_library(loaded, wanted)
}

/// R-27 en Windows: la versión sale del recurso de versión de la DLL, `[mayor, menor, compilación, _]`,
/// y se juzga como «mayor.menor.compilación» con `check_version`. El nombre `onnxruntime.dll` no la lleva.
#[cfg(windows)]
pub(crate) fn check_file_version(version: [u16; 4]) -> Result<(), VadError> {
    let [major, minor, build, _] = version;
    check_version(&format!("{major}.{minor}.{build}"))
}

/// `ort::init_from` (la PRIMERA llamada a `ort`) y el `Environment` compartido. `ort` solo admite un
/// `Environment` por proceso, y ni siquiera tras soltarlo; se guarda el primero para que un segundo
/// `Vad::load` (tras soltar el anterior) no falle. La biblioteca tampoco se descarga nunca
/// (condición 5 de SEC).
pub(super) fn environment(ort_lib: &Path) -> Result<Environment, VadError> {
    static SHARED: Mutex<Shared> = Mutex::new(None);
    let mut slot = SHARED
        .lock()
        .map_err(|_| VadError::Library("el entorno compartido quedó envenenado".into()))?;
    let loaded = slot.as_ref().map(|(lib, _)| lib.clone());
    // Con una biblioteca ya cargada, `init_from` con otra ruta no carga nada (ort rc.15:
    // `G_ORT_LIB.get_or_try_init`); `check_loaded` lo rechaza después.
    let builder =
        ort::init_from(ort_lib).map_err(|e| VadError::Library(format!("no carga: {e}")))?;
    // Cargada ya no se descarga: se apunta aunque falle lo que sigue.
    let (_, env) = slot.get_or_insert_with(|| (ort_lib.to_owned(), None));
    // En Windows la versión sale del recurso, antes de cargar (`check_library`): no hay nombre que leer.
    #[cfg(unix)]
    check_loaded(loaded.as_deref(), ort_lib, &real_file_name(ort_lib)?)?;
    #[cfg(windows)]
    check_loaded(loaded.as_deref(), ort_lib, "")?;
    if let Some(env) = env.as_ref() {
        return Ok(env.clone());
    }
    let built = builder
        .with_telemetry(false)
        .build()
        .map_err(|e| VadError::Library(format!("no se pudo crear el entorno: {e}")))?;
    *env = Some(built.clone());
    Ok(built)
}

/// La versión en el nombre del archivo real (`libonnxruntime.so.1.21.0` → «1.21.0»); `None` si el
/// nombre no es `libonnxruntime.so.<algo>`.
#[cfg(unix)]
pub(crate) fn version_in_name(file_name: &str) -> Option<&str> {
    file_name.strip_prefix(LIB_PREFIX).filter(|v| !v.is_empty())
}

/// R-27: la versión sale del nombre real del archivo, tras resolver el enlace. `ort` ya rechaza al
/// cargar una menor < 21 leyendo `GetVersionString`. Un nombre que no es UTF-8 es `VadError::Version`.
// shortcut: `ort` no expone `GetVersionString` sin `unsafe`; leerla de ahí si una versión lo ofrece.
#[cfg(unix)]
pub(crate) fn real_file_name(ort_lib: &Path) -> Result<String, VadError> {
    let real = std::fs::canonicalize(ort_lib).map_err(|e| {
        VadError::Library(format!("no se pudo resolver «{}»: {e}", ort_lib.display()))
    })?;
    match real.file_name().and_then(|n| n.to_str()) {
        Some(name) => Ok(name.to_owned()),
        None => Err(VadError::Version(format!(
            "«{}» no lleva la versión en el nombre",
            real.display()
        ))),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::vad::testing::is_lib_err;
    #[cfg(unix)]
    use crate::vad::testing::{ABC_SHA, TempDir, is_model_err};
    #[cfg(unix)]
    use crate::vad::{ORT_LIB, Vad};
    #[cfg(unix)]
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    #[cfg(unix)]
    #[test]
    fn load_con_biblioteca_inexistente_o_relativa_da_error_de_biblioteca_sin_panico() {
        let d = TempDir::new("load-lib");
        let m = d.file("m.onnx", b"abc", 0o600);
        assert!(is_lib_err(Vad::load_with(&d.0.join("no.so"), &m, ABC_SHA)));
        assert!(is_lib_err(Vad::load_with(Path::new("lib.so"), &m, ABC_SHA)));
        // La biblioteca de verdad no está en la VPS: la ruta fija tampoco debe dar pánico.
        if !Path::new(ORT_LIB).exists() {
            assert!(is_lib_err(Vad::load(&m)));
        }
    }

    #[cfg(unix)]
    fn lib_msg(r: Result<Vad, VadError>) -> String {
        match r {
            Err(VadError::Library(msg)) => msg,
            other => panic!("debía ser Library: {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn la_biblioteca_se_comprueba_antes_de_init_from_y_la_causa_se_ve() {
        // Un archivo cualquiera: si llegara a `init_from`, el error sería «no carga», no la causa.
        let d = TempDir::new("load-dueno");
        assert_ne!(d.uid(), 0, "la prueba no tiene sentido como root");
        let m = d.file("m.onnx", b"abc", 0o600);
        let open = d.file("abierta.so", b"x", 0o777);
        let msg = lib_msg(Vad::load_with(&open, &m, ABC_SHA));
        assert!(
            msg.contains("escritura") && !msg.contains("no carga"),
            "{msg}"
        );
        let ours = d.file("propia.so", b"x", 0o755);
        let msg = lib_msg(Vad::load_with(&ours, &m, ABC_SHA));
        assert!(msg.contains("dueño") && !msg.contains("no carga"), "{msg}");
    }

    #[cfg(unix)]
    #[test]
    fn biblioteca_mala_y_modelo_malo_da_error_de_biblioteca() {
        // La biblioteca va primero: con las dos mal, el error es de la biblioteca, no del modelo.
        let d = TempDir::new("load-ambas");
        let bad_model = d.file("m.onnx", b"abd", 0o666);
        let open = d.file("abierta.so", b"x", 0o777);
        let msg = lib_msg(Vad::load_with(&open, &bad_model, ABC_SHA));
        assert!(msg.contains("escritura"), "{msg}");
        let msg = lib_msg(Vad::load_with(&d.0.join("no.so"), &bad_model, ABC_SHA));
        assert!(msg.contains("no se pudo leer"), "{msg}");
    }

    #[test]
    fn otra_ruta_de_biblioteca_tras_cargar_una_es_un_error() {
        let a = Path::new("/usr/lib/a.so");
        let b = Path::new("/usr/lib/b.so");
        assert!(same_library(None, a).is_ok(), "sin nada cargado vale");
        assert!(same_library(Some(a), a).is_ok(), "la misma vale");
        let msg = match same_library(Some(a), b) {
            Err(VadError::Library(msg)) => msg,
            other => panic!("debía ser Library: {other:?}"),
        };
        assert!(msg.contains("ya está cargada"), "{msg}");
    }

    #[cfg(unix)]
    #[test]
    fn tras_init_from_se_comprueban_la_ruta_cargada_y_la_version() {
        let a = Path::new("/usr/lib/libonnxruntime.so.1.21");
        let b = Path::new("/opt/libonnxruntime.so.1.21");
        let good = "libonnxruntime.so.1.21.0";
        assert!(check_loaded(None, a, good).is_ok(), "la primera vez vale");
        assert!(check_loaded(Some(a), a, good).is_ok(), "la misma ruta vale");
        assert!(
            is_lib_err(check_loaded(Some(a), b, good)),
            "otra ruta, aunque la versión valga"
        );
        for bad in ["libonnxruntime.so.1.22.0", "libonnxruntime.so", "true"] {
            assert!(
                matches!(check_loaded(None, a, bad), Err(VadError::Version(_))),
                "{bad}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn el_modelo_malo_se_rechaza_antes_de_llamar_a_ort() {
        // `/usr/bin/true` pasa la comprobación de la biblioteca (root, sin escritura de otros). Si el
        // código llamase a `init_from` antes de mirar el modelo, el error sería `Library`.
        let lib = Path::new("/usr/bin/true");
        assert!(
            fs::metadata(lib).is_ok(),
            "la prueba necesita /usr/bin/true"
        );
        let d = TempDir::new("load-orden");
        let bad_sha = d.file("a.onnx", b"abd", 0o600);
        assert!(is_model_err(Vad::load_with(lib, &bad_sha, ABC_SHA)));
        let open = d.file("b.onnx", b"abc", 0o666);
        assert!(is_model_err(Vad::load_with(lib, &open, ABC_SHA)));
        let missing = d.0.join("no.onnx");
        assert!(is_model_err(Vad::load_with(lib, &missing, ABC_SHA)));
    }

    #[cfg(unix)]
    #[test]
    fn una_biblioteca_que_no_carga_da_error_de_biblioteca_y_no_panico() {
        // R-27: `init_from` falla con un ejecutable que no es una biblioteca; debe salir `VadError`.
        let d = TempDir::new("load-falla");
        let m = d.file("m.onnx", b"abc", 0o600);
        let msg = lib_msg(Vad::load_with(Path::new("/usr/bin/true"), &m, ABC_SHA));
        assert!(msg.contains("no carga"), "{msg}");
    }

    // ---- versión (R-27) ----

    #[test]
    fn solo_vale_la_version_1_21() {
        for ok in [
            "1.21.0",
            "1.21.1",
            "1.21.10",
            "1.21",
            "1.21.0+dfsg",
            "1.21.0+dfsg.1",
        ] {
            assert!(check_version(ok).is_ok(), "{ok}");
        }
        for bad in [
            "1.20.1",
            "1.22.0",
            "1.31.0",
            "2.21.0",
            "0.21.0",
            "1.2",
            "1.210.0",
            "",
            "abc",
            " 1.21.0",
            "1.21.0.1",
            "1.21.",
            "1.21.x",
            "1.21.-1",
            "1.21.0dfsg",
            "1.22.0+dfsg",
            "+1.21.0",
        ] {
            assert!(
                matches!(check_version(bad), Err(VadError::Version(_))),
                "{bad:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn la_version_sale_del_nombre_del_archivo() {
        assert_eq!(version_in_name("libonnxruntime.so.1.21.0"), Some("1.21.0"));
        assert_eq!(version_in_name("libonnxruntime.so."), None);
        assert_eq!(version_in_name("libonnxruntime.so"), None);
        assert_eq!(version_in_name("libotra.so.1.21.0"), None);
    }

    #[cfg(unix)]
    #[test]
    fn la_version_se_lee_del_archivo_real_tras_el_enlace() {
        let d = TempDir::new("lib-version");
        let cases = [
            ("libonnxruntime.so.1.21.0", true),
            ("libonnxruntime.so.1.21.0+dfsg", true),
            ("libonnxruntime.so.1.22.0", false),
            ("libonnxruntime.so", false),
        ];
        for (i, (real, ok)) in cases.into_iter().enumerate() {
            let sub = d.0.join(i.to_string());
            fs::create_dir(&sub).unwrap();
            let target = sub.join(real);
            fs::write(&target, b"x").unwrap();
            let link = sub.join("libonnxruntime.so.1.21");
            symlink(&target, &link).unwrap();
            let r = real_file_name(&link).and_then(|n| check_loaded(None, &link, &n));
            assert_eq!(r.is_ok(), ok, "{real}: {r:?}");
            if !ok {
                assert!(matches!(r, Err(VadError::Version(_))), "{real}: {r:?}");
            }
        }
        assert!(is_lib_err(real_file_name(&d.0.join("no-existe"))));
    }
}

// Windows (W-09a, 2a): la versión sale del recurso de versión, no del nombre; el nombre no la lleva.
#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod windows_tests {
    use super::*;
    use crate::vad::testing::is_lib_err;

    #[test]
    fn solo_vale_la_version_1_21_del_recurso() {
        for ok in [
            [1, 21, 0, 0],
            [1, 21, 0, 7],
            [1, 21, 10, 3],
            [1, 21, 65535, 0],
        ] {
            assert!(check_file_version(ok).is_ok(), "{ok:?}");
        }
        for bad in [
            [1, 20, 1, 0],
            [1, 22, 0, 0],
            [2, 21, 0, 0],
            [0, 21, 0, 0],
            [0, 0, 0, 0],
            [21, 1, 0, 0],
            [1, 210, 0, 0],
        ] {
            assert!(
                matches!(check_file_version(bad), Err(VadError::Version(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn una_firma_mala_del_recurso_da_version_aunque_los_numeros_sean_1_21() {
        // `fixed_file_version` da `None` con la firma mala: nunca se llega a juzgar «1.21».
        assert!(dayana_win32::fixed_file_version(0, 0x0001_0015, 0).is_none());
        let good = dayana_win32::FIXED_FILE_INFO_SIGNATURE;
        let [major, minor, build, _] =
            dayana_win32::fixed_file_version(good, 0x0001_0015, 0).expect("firma buena");
        assert!(check_file_version([major, minor, build, 0]).is_ok());
    }

    #[test]
    fn tras_init_from_en_windows_se_comprueba_la_ruta_y_no_la_version_del_nombre() {
        let a = Path::new(r"C:\app\onnxruntime.dll");
        let b = Path::new(r"C:\otra\onnxruntime.dll");
        // El nombre `onnxruntime.dll` no lleva versión: la versión ya se comprobó antes de cargar.
        assert!(check_loaded(None, a, "onnxruntime.dll").is_ok());
        assert!(check_loaded(Some(a), a, "onnxruntime.dll").is_ok());
        assert!(is_lib_err(check_loaded(Some(a), b, "onnxruntime.dll")));
    }
}
