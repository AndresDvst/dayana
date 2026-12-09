//! Apertura y comprobación de la biblioteca de ONNX Runtime y del modelo (dueño, permisos, tamaño, sha256).

use std::fs::File;
use std::io::Read;
#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[cfg(unix)]
use rustix::fs::{FileType, Mode, OFlags};

use super::VadError;
#[cfg(windows)]
use dayana_common::fsutil::remote_volume_reason;
use dayana_common::sha256::sha256_hex;

/// Dueño que se exige a un archivo: el uid en Unix y el SID completo del usuario en Windows.
#[cfg(unix)]
pub(crate) type Owner = u32;
#[cfg(windows)]
pub(crate) type Owner = String;

/// Dueño que se exige a la biblioteca de ONNX Runtime: root.
#[cfg(unix)]
pub(crate) const LIBRARY_OWNER: Owner = 0;
/// En Windows no se pide un SID concreto a la DLL: se le pide D-95 (nadie de fuera puede escribirla),
/// así que `check_library` ignora este valor.
#[cfg(windows)]
pub(crate) const LIBRARY_OWNER: Owner = String::new();

/// El dueño que se exige a los archivos del usuario (modelos y referencias): el propio. En Windows,
/// si no se sabe quién es el usuario, falla cerrado.
#[cfg(unix)]
pub(crate) fn current_owner() -> Result<Owner, String> {
    Ok(rustix::process::getuid().as_raw())
}
#[cfg(windows)]
pub(crate) fn current_owner() -> Result<Owner, String> {
    dayana_win32::current_user_sid().map_err(|e| format!("no se pudo saber el usuario actual: {e}"))
}

/// Condición 2 de SEC: ruta ABSOLUTA, archivo regular (se siguen los enlaces: en Debian
/// `.so.1.21` es un enlace), sin escritura de grupo ni de otros y con dueño `owner` (root, 0, en
/// producción). Todo incumplimiento es `VadError::Library` con la causa en el texto.
#[cfg(unix)]
pub(crate) fn check_library(path: &Path, owner: Owner) -> Result<(), VadError> {
    let shown = path.display();
    if !path.is_absolute() {
        return Err(VadError::Library(format!(
            "la ruta «{shown}» no es absoluta"
        )));
    }
    let meta = std::fs::metadata(path)
        .map_err(|e| VadError::Library(format!("no se pudo leer «{shown}»: {e}")))?;
    if !meta.is_file() {
        return Err(VadError::Library(format!(
            "«{shown}» no es un archivo regular"
        )));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(VadError::Library(format!(
            "«{shown}» admite escritura de grupo u otros"
        )));
    }
    if meta.uid() != owner {
        return Err(VadError::Library(format!(
            "el dueño de «{shown}» es el uid {}, no el {owner}",
            meta.uid()
        )));
    }
    Ok(())
}

/// Windows: lo que se comprueba ANTES de `ort::init_from`, en este orden: ruta absoluta y de un disco
/// local; existe y es un archivo regular sin punto de reanálisis; D-95 sobre la DLL y sobre su carpeta
/// (si otro usuario puede escribir la carpeta, puede plantar la DLL); y la versión del recurso (R-27).
/// El dueño no se compara con un SID: lo que se exige es D-95, así que `_owner` no se usa. Los mensajes
/// llevan el nombre del archivo, no la ruta (puede llevar el nombre del usuario).
// shortcut: se comprueba por ruta y `ort::init_from` vuelve a abrir por ruta (TOCTOU); solo se mira la
// carpeta inmediata; la protege %ProgramFiles% (ADR-68); carpetas superiores y uniones intermedias:
// riesgo aceptado (decisión c de #79), mejorar solo si cambia el modelo de amenaza.
// D-95 deja que el dueño de la DLL sea el usuario: es el mismo criterio que con la carpeta del exe en
// W-04c, y quien ya es ese usuario podría cambiar el exe.
#[cfg(windows)]
pub(crate) fn check_library(path: &Path, _owner: Owner) -> Result<(), VadError> {
    use std::os::windows::fs::MetadataExt;

    let name = file_name(path);
    let lib = |what: String| VadError::Library(what);
    if !path.is_absolute() {
        return Err(lib(format!("la ruta de «{name}» no es absoluta")));
    }
    check_path(path).map_err(lib)?;
    // `symlink_metadata` no sigue el enlace: un punto de reanálisis se ve y se rechaza.
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| lib(format!("no se pudo leer «{name}»: {e}")))?;
    check_opened(meta.file_attributes(), meta.is_file(), 0, u64::MAX, &name).map_err(lib)?;
    let volume_file =
        std::fs::File::open(path).map_err(|e| lib(format!("no se pudo abrir «{name}»: {e}")))?;
    dayana_win32::check_local_volume(&volume_file)
        .map_err(|e| lib(format!("«{name}»: {}", remote_volume_reason(&e))))?;
    dayana_win32::check_not_writable_by_others(path)
        .map_err(|e| lib(format!("«{name}»: {}", d95_reason(&e))))?;
    let parent = path
        .parent()
        .ok_or_else(|| lib(format!("«{name}» no tiene carpeta")))?;
    dayana_win32::check_not_writable_by_others(parent)
        .map_err(|e| lib(format!("la carpeta de «{name}» {}", d95_reason(&e))))?;
    let version = dayana_win32::file_version(path)
        .map_err(|e| lib(format!("no se pudo leer la versión de «{name}»: {e}")))?;
    super::library::check_file_version(version)
}

/// Windows: el nombre del archivo para los mensajes, nunca la ruta.
#[cfg(windows)]
fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy().into_owned())
}

/// Windows: el motivo de un fallo de D-95. `PermissionDenied` es el veredicto (sin el SID ni la máscara
/// que lleva el error); cualquier otro es que no se pudo comprobar.
#[cfg(windows)]
fn d95_reason(e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        "admite escritura de otros usuarios".into()
    } else {
        format!("no se pudo comprobar sus permisos: {e}")
    }
}

/// Abre `path` con `O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK` y hace `fstat` sobre el descriptor
/// (archivo regular, uid `owner`, sin escritura de grupo ni de otros, tamaño <= `max_bytes`). El
/// error es ««nombre»: motivo», sin la ruta. Lo usan `read_owned` y `dayana-stt` (modelo Whisper).
#[cfg(unix)]
pub fn open_owned(path: &Path, owner: u32, max_bytes: u64) -> Result<OwnedFd, String> {
    let name = path
        .file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy());
    let fail = |what: String| format!("«{name}»: {what}");
    // NONBLOCK: abrir un FIFO no se queda esperando a un escritor; `fstat` lo rechaza después.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let fd = rustix::fs::open(path, flags, Mode::empty())
        .map_err(|e| fail(format!("no se pudo abrir: {e}")))?;
    let st = rustix::fs::fstat(&fd).map_err(|e| fail(format!("fstat: {e}")))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(fail("no es un archivo regular".into()));
    }
    if st.st_uid != owner {
        return Err(fail(format!("es del uid {}, no del {owner}", st.st_uid)));
    }
    if st.st_mode & 0o022 != 0 {
        return Err(fail("admite escritura de grupo u otros".into()));
    }
    if u64::try_from(st.st_size).map_or(true, |n| n > max_bytes) {
        return Err(fail(format!("pasa de {max_bytes} bytes")));
    }
    Ok(fd)
}

/// Abre `path` y lo valida con `open_owned`: así lo hace Unix.
#[cfg(unix)]
fn open_checked(path: &Path, owner: Owner, max_bytes: u64) -> Result<File, String> {
    open_owned(path, owner, max_bytes).map(File::from)
}

/// Windows: ruta de entrada. Rechaza, antes de abrir, un `:` en un componente (un flujo alternativo
/// `archivo:flujo` tiene los atributos del archivo principal) y una ruta UNC o de dispositivo (abrirla
/// provoca autenticación NTLM contra otro servidor). Solo valen las rutas locales (`C:\…`, `\\?\C:\…`)
/// y las relativas. El mensaje lleva el nombre del archivo, no la ruta.
#[cfg(windows)]
fn check_path(path: &Path) -> Result<(), String> {
    use std::path::{Component, Prefix};

    let name = path
        .file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy());
    for component in path.components() {
        match component {
            Component::Prefix(p)
                if !matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) =>
            {
                return Err(format!("«{name}»: solo se admiten rutas de un disco local"));
            }
            Component::Normal(c) if c.to_string_lossy().contains(':') => {
                return Err(format!(
                    "«{name}»: un «:» en el nombre (flujo alternativo) no vale"
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Windows: lo que decide si un archivo ya abierto vale, con sus atributos, si es regular y su
/// tamaño. Pura, para probarla sin crear enlaces.
#[cfg(windows)]
fn check_opened(
    attributes: u32,
    is_file: bool,
    len: u64,
    max_bytes: u64,
    name: &str,
) -> Result<(), String> {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!(
            "«{name}»: no es un archivo regular: es un enlace, una unión o un archivo de la nube \
             sin descargar (OneDrive); usa el archivo real y descargado"
        ));
    }
    if !is_file {
        return Err(format!("«{name}»: no es un archivo regular"));
    }
    if len > max_bytes {
        return Err(format!("«{name}»: pasa de {max_bytes} bytes"));
    }
    Ok(())
}

/// Windows: abre el enlace mismo (sin seguirlo) y valida con los metadatos del descriptor abierto
/// (`check_opened`): ni punto de reanálisis ni nada que no sea un archivo regular, y de tamaño <=
/// `max_bytes`. Después, el dueño del handle tiene que ser `owner` y D-95 (nadie de fuera escribe). Todo
/// error de la API es un error de la lectura: falla cerrado.
#[cfg(windows)]
fn open_checked(path: &Path, owner: Owner, max_bytes: u64) -> Result<File, String> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_SHARE_READ: u32 = 0x1;

    check_path(path)?;
    let name = path
        .file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy());
    let fail = |what: String| format!("«{name}»: {what}");
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .map_err(|e| fail(format!("no se pudo abrir: {e}")))?;
    let meta = file
        .metadata()
        .map_err(|e| fail(format!("no se pudo leer sus metadatos: {e}")))?;
    check_opened(
        meta.file_attributes(),
        meta.is_file(),
        meta.len(),
        max_bytes,
        &name,
    )?;
    let actual = dayana_win32::file_owner_sid(&file)
        .map_err(|e| fail(format!("no se pudo saber su dueño: {e}")))?;
    // El SID no va en el mensaje.
    if actual != owner {
        return Err(fail("es de otro usuario".into()));
    }
    dayana_win32::check_local_volume(&file).map_err(|e| fail(remote_volume_reason(&e)))?;
    dayana_win32::check_file_not_writable_by_others(&file).map_err(|e| fail(d95_reason(&e)))?;
    Ok(file)
}

/// Lee los bytes de un archivo validado (`open_checked`). Sale de `read_model` (F3-U04a).
pub(crate) fn read_owned(path: &Path, owner: Owner, max_bytes: u64) -> Result<Vec<u8>, String> {
    let file = open_checked(path, owner, max_bytes)?;
    let name = path
        .file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy());
    let mut bytes = Vec::new();
    // `take`: si el archivo crece tras la validación, el tope sigue valiendo.
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("«{name}»: no se pudo leer: {e}"))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("«{name}»: pasa de {max_bytes} bytes"));
    }
    Ok(bytes)
}

/// Condición 3 de SEC: lee con `read_owned` y comprueba que el sha256 es `expected_sha256`. Todo
/// incumplimiento es `VadError::Model`, sin colgarse con un FIFO. Los mensajes llevan el nombre del
/// archivo, no la ruta.
pub(crate) fn read_model(
    path: &Path,
    owner: Owner,
    expected_sha256: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, VadError> {
    let bytes = read_owned(path, owner, max_bytes).map_err(VadError::Model)?;
    let name = path
        .file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy());
    // Comparación exacta: un sha vacío, corto o en mayúsculas nunca coincide.
    if sha256_hex(&bytes) != expected_sha256 {
        return Err(VadError::Model(format!(
            "«{name}»: el sha256 no coincide con el fijado"
        )));
    }
    Ok(bytes)
}

// Dueño, modos, enlaces y FIFOs de Unix: en Windows va `windows_tests`.
#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod tests {
    use super::*;
    use crate::vad::testing::{ABC_SHA, TempDir, is_lib_err, is_model_err};
    use crate::vad::{MODEL_MAX_BYTES, ORT_LIB};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn la_ruta_fija_de_la_biblioteca_es_la_de_debian() {
        assert_eq!(ORT_LIB, "/usr/lib/x86_64-linux-gnu/libonnxruntime.so.1.21");
    }

    #[test]
    fn una_biblioteca_correcta_pasa() {
        let d = TempDir::new("lib-ok");
        let lib = d.file("libx.so", b"x", 0o755);
        assert!(check_library(&lib, d.uid()).is_ok());
    }

    #[test]
    fn biblioteca_inexistente_relativa_o_directorio_dan_error_claro() {
        let d = TempDir::new("lib-mal");
        assert!(is_lib_err(check_library(
            &d.0.join("no-existe.so"),
            d.uid()
        )));
        assert!(is_lib_err(check_library(
            Path::new("libonnxruntime.so.1.21"),
            d.uid()
        )));
        assert!(is_lib_err(check_library(Path::new("./libx.so"), d.uid())));
        assert!(
            is_lib_err(check_library(&d.0, d.uid())),
            "una carpeta no vale"
        );
    }

    #[test]
    fn biblioteca_de_otro_dueno_da_error() {
        let d = TempDir::new("lib-dueno");
        let lib = d.file("libx.so", b"x", 0o755);
        assert!(is_lib_err(check_library(&lib, d.uid() + 1)));
    }

    #[test]
    fn una_carpeta_con_permisos_correctos_no_es_una_biblioteca() {
        let d = TempDir::new("lib-carpeta");
        let dir = d.0.join("lib.so");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let msg = check_library(&dir, d.uid()).unwrap_err().to_string();
        assert!(msg.contains("no es un archivo regular"), "{msg}");
    }

    #[test]
    fn una_ruta_relativa_que_existe_y_es_propia_no_vale() {
        // `cargo test` corre en la carpeta del crate: `Cargo.toml` existe y es nuestro.
        let rel = Path::new("Cargo.toml");
        let uid = fs::metadata(rel).expect("Cargo.toml del crate").uid();
        let msg = check_library(rel, uid).unwrap_err().to_string();
        assert!(msg.contains("no es absoluta"), "{msg}");
    }

    #[test]
    fn biblioteca_escribible_por_grupo_o_por_otros_da_error() {
        let d = TempDir::new("lib-modo");
        for mode in [0o775, 0o757, 0o777, 0o770 | 0o002] {
            let lib = d.file(&format!("lib{mode:o}.so"), b"x", mode);
            assert!(is_lib_err(check_library(&lib, d.uid())), "modo {mode:o}");
        }
    }

    #[test]
    fn un_enlace_a_una_biblioteca_correcta_se_sigue() {
        // En Debian `libonnxruntime.so.1.21` es un enlace al archivo real.
        let d = TempDir::new("lib-enlace");
        let real = d.file("libx.so.1.21.0", b"x", 0o755);
        let link = d.0.join("libx.so.1.21");
        symlink(&real, &link).unwrap();
        assert!(check_library(&link, d.uid()).is_ok());
    }

    #[test]
    fn el_mensaje_de_la_biblioteca_no_es_un_panico_ni_esta_vacio() {
        let e = check_library(Path::new("relativa.so"), 0).unwrap_err();
        assert!(!e.to_string().is_empty());
    }

    // ---- read_owned (F3-U04a): la apertura de read_model sin el sha256 ----

    #[test]
    fn read_owned_lee_un_archivo_correcto() {
        let d = TempDir::new("own-ok");
        let m = d.file("a.wav", b"abc", 0o600);
        assert_eq!(read_owned(&m, d.uid(), 1000).unwrap(), b"abc");
    }

    #[test]
    fn read_owned_rechaza_symlink_modo_dueno_y_tamano_sin_la_ruta() {
        let d = TempDir::new("own-bad");
        let real = d.file("real.wav", b"abc", 0o600);
        let link = d.0.join("link.wav");
        symlink(&real, &link).unwrap();
        let loose = d.file("loose.wav", b"abc", 0o664);
        let casos = [
            (link, d.uid(), 1000),
            (loose, d.uid(), 1000),
            (real.clone(), d.uid() + 1, 1000),
            (real, d.uid(), 2),
        ];
        for (path, uid, max) in casos {
            let msg = read_owned(&path, uid, max).unwrap_err();
            assert!(!msg.is_empty(), "{path:?}");
            assert!(
                !msg.contains(d.0.to_str().unwrap()),
                "la ruta no va en el mensaje: {msg}"
            );
        }
    }

    #[test]
    fn read_owned_rechaza_un_fifo_propio_que_se_leeria_vacio() {
        // FIFO del usuario con modo 0600: con O_NONBLOCK y sin escritor, leerlo da 0 bytes sin
        // error; solo la comprobación de archivo regular lo rechaza.
        let d = TempDir::new("own-fifo");
        let fifo = d.0.join("tubo.wav");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        let msg = read_owned(&fifo, d.uid(), 1000).unwrap_err();
        assert!(msg.contains("regular"), "{msg}");
    }

    #[test]
    fn read_owned_no_se_cuelga_con_un_directorio() {
        let d = TempDir::new("own-dir");
        assert!(read_owned(&d.0, d.uid(), 1000).is_err());
    }

    // ---- modelo (condición 3 de SEC) ----

    #[test]
    fn un_modelo_correcto_se_lee_con_sus_bytes() {
        let d = TempDir::new("mod-ok");
        let m = d.file("m.onnx", b"abc", 0o600);
        assert_eq!(read_model(&m, d.uid(), ABC_SHA, 1000).unwrap(), b"abc");
    }

    #[test]
    fn un_modelo_con_otro_sha256_da_error() {
        let d = TempDir::new("mod-sha");
        let m = d.file("m.onnx", b"abd", 0o600);
        assert!(is_model_err(read_model(&m, d.uid(), ABC_SHA, 1000)));
        // Un sha con mayúsculas o de otra longitud no se da por bueno.
        let bad = d.file("n.onnx", b"abc", 0o600);
        assert!(is_model_err(read_model(&bad, d.uid(), "", 1000)));
        assert!(is_model_err(read_model(
            &bad,
            d.uid(),
            &ABC_SHA.to_uppercase(),
            1000
        )));
        assert!(is_model_err(read_model(
            &bad,
            d.uid(),
            &ABC_SHA[..63],
            1000
        )));
    }

    #[test]
    fn un_modelo_que_es_enlace_simbolico_da_error() {
        let d = TempDir::new("mod-enlace");
        let real = d.file("real.onnx", b"abc", 0o600);
        let link = d.0.join("enlace.onnx");
        symlink(&real, &link).unwrap();
        assert!(is_model_err(read_model(&link, d.uid(), ABC_SHA, 1000)));
    }

    #[test]
    fn un_modelo_escribible_por_grupo_o_por_otros_da_error() {
        let d = TempDir::new("mod-modo");
        for mode in [0o660, 0o620, 0o602, 0o666] {
            let m = d.file(&format!("m{mode:o}.onnx"), b"abc", mode);
            assert!(
                is_model_err(read_model(&m, d.uid(), ABC_SHA, 1000)),
                "modo {mode:o}"
            );
        }
        // Que otros lo lean no importa.
        let m = d.file("lee.onnx", b"abc", 0o644);
        assert!(read_model(&m, d.uid(), ABC_SHA, 1000).is_ok());
    }

    #[test]
    fn un_modelo_de_otro_dueno_da_error() {
        let d = TempDir::new("mod-dueno");
        let m = d.file("m.onnx", b"abc", 0o600);
        assert!(is_model_err(read_model(&m, d.uid() + 1, ABC_SHA, 1000)));
    }

    #[test]
    fn un_modelo_mas_grande_que_el_tope_da_error_y_justo_en_el_tope_pasa() {
        let d = TempDir::new("mod-tope");
        let m = d.file("m.onnx", b"abc", 0o600);
        assert!(is_model_err(read_model(&m, d.uid(), ABC_SHA, 2)));
        assert!(read_model(&m, d.uid(), ABC_SHA, 3).is_ok());
    }

    #[test]
    fn el_tope_de_produccion_cubre_el_modelo_y_no_mucho_mas() {
        const { assert!(MODEL_MAX_BYTES >= 2_327_524) };
        const { assert!(MODEL_MAX_BYTES <= 2_500_000) };
    }

    #[test]
    fn inexistente_carpeta_y_fifo_dan_error_sin_colgarse() {
        let d = TempDir::new("mod-tipos");
        assert!(is_model_err(read_model(
            &d.0.join("no.onnx"),
            d.uid(),
            ABC_SHA,
            1000
        )));
        assert!(is_model_err(read_model(&d.0, d.uid(), ABC_SHA, 1000)));
        let fifo = d.0.join("fifo.onnx");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        // En otro hilo y con plazo: sin NONBLOCK, `open` se colgaría esperando a un escritor.
        let uid = d.uid();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            tx.send(is_model_err(read_model(&fifo, uid, ABC_SHA, 1000)))
                .unwrap();
        });
        let rejected = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("read_model se colgó con un FIFO sin escritor");
        assert!(rejected, "un FIFO no es el modelo");
    }

    #[test]
    fn un_fifo_con_datos_y_un_escritor_abierto_da_error_sin_colgarse() {
        let d = TempDir::new("mod-fifo-datos");
        let fifo = d.0.join("fifo.onnx");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        // O_RDWR no espera a un lector; el escritor sigue abierto mientras `read_model` mira.
        let writer =
            rustix::fs::open(&fifo, OFlags::RDWR | OFlags::CLOEXEC, Mode::empty()).unwrap();
        rustix::io::write(&writer, b"abc").unwrap();
        let uid = d.uid();
        let path = fifo.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            tx.send(is_model_err(read_model(&path, uid, ABC_SHA, 1000)))
                .unwrap();
        });
        let rejected = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("read_model se colgó con un FIFO");
        assert!(rejected, "un FIFO con «abc» no es el modelo");
        drop(writer);
    }

    #[test]
    fn el_mensaje_del_modelo_lleva_el_nombre_y_no_la_ruta() {
        let d = TempDir::new("mod-msg");
        let m = d.file("secreto.onnx", b"abd", 0o600);
        let msg = read_model(&m, d.uid(), ABC_SHA, 1000)
            .unwrap_err()
            .to_string();
        assert!(msg.contains("secreto.onnx"), "{msg}");
        assert!(!msg.contains(d.0.to_str().unwrap()), "{msg}");
    }
}

// Windows (W-09a, ADR-69): el SID dueño y la ACL (D-95); se rechazan enlaces (puntos de reanálisis), lo
// que no es un archivo regular y lo que pasa del tope.
#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod windows_tests {
    use super::*;
    use crate::vad::testing::{ABC_SHA, TempDir, is_model_err};
    use std::fs;

    /// El dueño que se exige en las pruebas: el propio, como en producción.
    fn owner() -> Owner {
        current_owner().unwrap()
    }

    /// Un SID de otro usuario (con forma válida) que nunca es el del que corre la prueba.
    const OTHER_SID: &str = "S-1-5-21-111-222-333-1999";

    /// Elevado, el dueño de un temporal es Administradores y `owner()` no coincide: se explica el fallo.
    fn not_elevated() {
        assert!(
            !dayana_win32::is_elevated().unwrap(),
            "pásala sin elevar (tarea con /RL LIMITED): elevado, el dueño de un temporal es Administradores"
        );
    }

    /// Los mensajes llevan el nombre del archivo, nunca la ruta de la carpeta.
    fn assert_error_without_path(msg: &str, d: &TempDir) {
        assert!(!msg.is_empty());
        assert!(
            !msg.contains(d.0.to_str().unwrap()),
            "la ruta no va en el mensaje: {msg}"
        );
    }

    #[test]
    fn read_owned_lee_un_archivo_correcto() {
        not_elevated();
        let d = TempDir::new("w-own-ok");
        let f = d.file("a.wav", b"abc", 0);
        assert_eq!(read_owned(&f, owner(), 1000).unwrap(), b"abc");
    }

    #[test]
    fn read_owned_rechaza_un_archivo_inexistente() {
        let d = TempDir::new("w-own-falta");
        let msg = read_owned(&d.0.join("no.wav"), owner(), 1000).unwrap_err();
        assert!(msg.contains("no.wav"), "lleva el nombre: {msg}");
        assert_error_without_path(&msg, &d);
    }

    #[test]
    fn read_owned_rechaza_una_carpeta() {
        let d = TempDir::new("w-own-dir");
        let sub = d.0.join("carpeta.wav");
        fs::create_dir(&sub).unwrap();
        let msg = read_owned(&sub, owner(), 1000).unwrap_err();
        // Hoy falla en `open` (sin FILE_FLAG_BACKUP_SEMANTICS); si cambiara, el texto lo delata.
        assert!(
            msg.contains("carpeta.wav") && msg.contains("no se pudo abrir"),
            "{msg}"
        );
        assert_error_without_path(&msg, &d);
    }

    #[test]
    fn check_opened_acepta_un_archivo_regular_dentro_del_tope() {
        assert!(check_opened(0x20, true, 3, 3, "a.wav").is_ok());
        assert!(check_opened(0, true, 0, 0, "a.wav").is_ok());
    }

    #[test]
    fn check_opened_rechaza_un_punto_de_reanalisis_aunque_parezca_regular() {
        // 0x400 con `is_file` verdadero: un archivo de la nube o un enlace que se ve regular.
        for attrs in [0x400, 0x420] {
            let msg = check_opened(attrs, true, 3, 1000, "a.wav").unwrap_err();
            assert!(
                msg.contains("a.wav") && msg.contains("no es un archivo regular"),
                "{msg}"
            );
            assert!(msg.contains("enlace") && msg.contains("OneDrive"), "{msg}");
        }
    }

    #[test]
    fn check_opened_rechaza_lo_que_no_es_un_archivo_regular() {
        let msg = check_opened(0x10, false, 0, 1000, "carpeta.wav").unwrap_err();
        assert_eq!(msg, "«carpeta.wav»: no es un archivo regular");
    }

    #[test]
    fn check_opened_rechaza_lo_que_pasa_del_tope() {
        let msg = check_opened(0x20, true, 4, 3, "a.wav").unwrap_err();
        assert_eq!(msg, "«a.wav»: pasa de 3 bytes");
    }

    #[test]
    fn check_path_rechaza_un_flujo_alternativo_sin_la_ruta() {
        for p in [
            r"C:\datos\a.wav:flujo",
            r"C:\datos\a.wav::$DATA",
            r"a.wav:x",
            r"C:\d:s\a.wav",
        ] {
            let msg = check_path(Path::new(p)).unwrap_err();
            assert!(msg.contains("flujo alternativo"), "{p}: {msg}");
            assert!(
                !msg.contains(r"C:\datos"),
                "la ruta no va en el mensaje: {msg}"
            );
        }
    }

    #[test]
    fn check_path_rechaza_unc_y_dispositivos_pero_no_discos_locales() {
        for p in [
            r"\\servidor\recurso\a.wav",
            r"\\?\UNC\servidor\recurso\a.wav",
            r"\\.\COM1",
            r"\\?\Volume{1234}\a.wav",
        ] {
            let msg = check_path(Path::new(p)).unwrap_err();
            assert!(msg.contains("disco local"), "{p}: {msg}");
            assert!(
                !msg.contains("servidor"),
                "la ruta no va en el mensaje: {msg}"
            );
        }
        for p in [
            r"C:\datos\a.wav",
            r"\\?\C:\datos\a.wav",
            r"datos\a.wav",
            "a.wav",
        ] {
            assert!(check_path(Path::new(p)).is_ok(), "{p}");
        }
    }

    #[test]
    fn read_owned_rechaza_una_ruta_unc_antes_de_abrir() {
        // Sin tocar la red: `check_path` corta antes de `open`.
        let msg =
            read_owned(Path::new(r"\\servidor-que-no-existe\r\a.wav"), owner(), 10).unwrap_err();
        assert!(msg.contains("disco local"), "{msg}");
    }

    #[test]
    fn read_owned_rechaza_lo_que_pasa_del_tope_y_acepta_el_tamano_justo() {
        not_elevated();
        let d = TempDir::new("w-own-tope");
        let f = d.file("a.wav", b"abc", 0);
        let msg = read_owned(&f, owner(), 2).unwrap_err();
        assert!(msg.contains("pasa de 2 bytes"), "{msg}");
        assert_error_without_path(&msg, &d);
        assert_eq!(read_owned(&f, owner(), 3).unwrap(), b"abc");
        assert_eq!(read_owned(&f, owner(), 4).unwrap(), b"abc");
    }

    #[test]
    fn read_owned_acepta_un_archivo_vacio_con_tope_cero() {
        not_elevated();
        let d = TempDir::new("w-own-vacio");
        let f = d.file("vacio.wav", b"", 0);
        assert!(read_owned(&f, owner(), 0).unwrap().is_empty());
    }

    #[test]
    #[ignore = "Wine no sigue enlaces simbólicos; se prueba en el PC con --include-ignored"]
    fn read_owned_rechaza_un_enlace_simbolico_aunque_el_destino_sea_bueno() {
        let d = TempDir::new("w-own-enlace");
        let real = d.file("real.wav", b"abc", 0);
        let link = d.0.join("link.wav");
        // Sin privilegio para crear el enlace, la prueba FALLA: nunca pasa sin haber probado nada.
        std::os::windows::fs::symlink_file(&real, &link).unwrap_or_else(|e| {
            panic!("no se pudo crear el enlace simbólico ({e}); hace falta el modo desarrollador o un administrador")
        });
        assert_eq!(
            fs::read(&link).unwrap(),
            b"abc",
            "el enlace creado no se puede seguir"
        );
        let msg = read_owned(&link, owner(), 1000).unwrap_err();
        assert!(msg.contains("link.wav"), "lleva el nombre: {msg}");
        assert!(msg.contains("no es un archivo regular"), "{msg}");
        assert_error_without_path(&msg, &d);
    }

    #[test]
    fn read_model_con_otro_sha256_da_error_explicito() {
        not_elevated();
        let d = TempDir::new("w-mod-sha");
        let m = d.file("m.onnx", b"abd", 0);
        let Err(VadError::Model(msg)) = read_model(&m, owner(), ABC_SHA, 1000) else {
            panic!("debía ser VadError::Model");
        };
        assert!(msg.contains("sha256"), "{msg}");
        assert!(msg.contains("m.onnx"), "lleva el nombre: {msg}");
        assert_error_without_path(&msg, &d);
    }

    #[test]
    fn read_model_correcto_da_sus_bytes_y_los_demas_fallos_son_de_modelo() {
        not_elevated();
        let d = TempDir::new("w-mod-ok");
        let m = d.file("m.onnx", b"abc", 0);
        assert_eq!(read_model(&m, owner(), ABC_SHA, 1000).unwrap(), b"abc");
        assert!(is_model_err(read_model(&m, owner(), ABC_SHA, 2)));
        assert!(is_model_err(read_model(&m, owner(), "", 1000)));
        assert!(is_model_err(read_model(
            &d.0.join("no.onnx"),
            owner(),
            ABC_SHA,
            1000
        )));
    }

    // ---- dueño y ACL (W-09a, 2a) ----

    #[test]
    fn el_dueno_que_se_exige_es_el_sid_completo_del_usuario() {
        let sid = owner();
        assert_eq!(sid, dayana_win32::current_user_sid().unwrap());
        assert!(sid.starts_with("S-1-5-"), "{sid}");
    }

    #[test]
    fn read_owned_rechaza_un_archivo_de_otro_dueno_sin_el_sid_ni_la_ruta() {
        let d = TempDir::new("w-own-otro");
        let f = d.file("a.wav", b"abc", 0);
        let msg = read_owned(&f, OTHER_SID.to_owned(), 1000).unwrap_err();
        assert!(
            msg.contains("a.wav") && msg.contains("otro usuario"),
            "{msg}"
        );
        assert!(!msg.contains("S-1-"), "el SID no va en el mensaje: {msg}");
        assert_error_without_path(&msg, &d);
    }

    #[test]
    fn read_model_rechaza_un_modelo_de_otro_dueno_aunque_el_sha256_coincida() {
        let d = TempDir::new("w-mod-otro");
        let m = d.file("m.onnx", b"abc", 0);
        assert!(is_model_err(read_model(
            &m,
            OTHER_SID.to_owned(),
            ABC_SHA,
            1000
        )));
    }

    #[test]
    fn un_dueno_vacio_nunca_es_el_del_archivo() {
        // Fallo cerrado: un dueño «desconocido» (vacío) no se acepta como comodín.
        let d = TempDir::new("w-own-vacio-sid");
        let f = d.file("a.wav", b"abc", 0);
        assert!(read_owned(&f, String::new(), 1000).is_err());
    }

    #[test]
    #[ignore = "PC real: sin elevar. Elevado (SSH), el dueño es Administradores y se rechaza, por diseño"]
    fn read_owned_lee_un_temporal_propio_en_el_pc_real() {
        let d = TempDir::new("w-own-pc");
        let f = d.file("a.wav", b"abc", 0);
        assert!(
            !dayana_win32::is_elevated().unwrap(),
            "hay que correrla sin elevar"
        );
        assert_eq!(read_owned(&f, owner(), 1000).unwrap(), b"abc");
    }

    #[test]
    #[ignore = "PC real: Wine 10 no guarda las DACL y no tiene `icacls`; solo sobre un temporal propio"]
    #[allow(clippy::disallowed_methods)] // sin `reaper`; solo toca el temporal de la propia prueba
    fn read_owned_rechaza_un_archivo_que_otros_usuarios_pueden_escribir() {
        let d = TempDir::new("w-own-acl");
        let f = d.file("abierto.wav", b"abc", 0);
        grant_users(&f, "F");
        // Se usa el dueño real del archivo, para que solo falle la ACL (D-95).
        let file = fs::File::open(&f).unwrap();
        let real_owner = dayana_win32::file_owner_sid(&file).unwrap();
        let msg = read_owned(&f, real_owner, 1000).unwrap_err();
        assert!(msg.contains("admite escritura de otros usuarios"), "{msg}");
        assert!(!msg.contains("S-1-"), "el SID no va en el mensaje: {msg}");
        assert_error_without_path(&msg, &d);
    }

    /// Da a Users (`S-1-5-32-545`) el derecho `rights` sobre `path` con `icacls`. Solo para temporales.
    #[allow(clippy::disallowed_methods)] // sin `reaper`; solo toca el temporal de la propia prueba
    fn grant_users(path: &Path, rights: &str) {
        let status = std::process::Command::new("icacls")
            .arg(path)
            .args(["/grant", &format!("*S-1-5-32-545:{rights}")])
            .status()
            .unwrap();
        assert!(status.success(), "icacls falló");
    }

    // ---- check_library: todo antes de `ort::init_from` (W-09a, 2a) ----

    fn lib_msg<T: std::fmt::Debug>(r: Result<T, VadError>) -> String {
        match r {
            Err(VadError::Library(msg) | VadError::Version(msg)) => msg,
            other => panic!("debía ser Library o Version: {other:?}"),
        }
    }

    #[test]
    fn check_library_rechaza_una_ruta_relativa_con_su_causa() {
        let msg = lib_msg(check_library(Path::new("onnxruntime.dll"), LIBRARY_OWNER));
        assert!(msg.contains("no es absoluta"), "{msg}");
    }

    #[test]
    fn check_library_rechaza_una_dll_que_no_existe() {
        let d = TempDir::new("w-lib-falta");
        let msg = lib_msg(check_library(&d.0.join("no-existe.dll"), LIBRARY_OWNER));
        assert!(
            msg.contains("no se pudo leer") && msg.contains("no-existe.dll"),
            "{msg}"
        );
        assert!(!msg.contains(d.0.to_str().unwrap()), "{msg}");
    }

    #[test]
    fn check_library_rechaza_una_carpeta() {
        let d = TempDir::new("w-lib-carpeta");
        let dir = d.0.join("onnxruntime.dll");
        fs::create_dir(&dir).unwrap();
        let msg = lib_msg(check_library(&dir, LIBRARY_OWNER));
        assert!(msg.contains("no es un archivo regular"), "{msg}");
    }

    #[test]
    fn check_library_rechaza_una_ruta_unc_o_con_flujo_alternativo() {
        for (p, cause) in [
            (r"\\servidor\r\onnxruntime.dll", "disco local"),
            (r"C:\d\onnxruntime.dll:flujo", "flujo alternativo"),
        ] {
            let msg = lib_msg(check_library(Path::new(p), LIBRARY_OWNER));
            assert!(msg.contains(cause), "{p}: {msg}");
        }
    }

    #[test]
    fn check_library_con_un_archivo_sin_recurso_de_version_nunca_da_ok() {
        // «x» es un temporal propio: pasa la ACL, y la versión no se puede leer.
        let d = TempDir::new("w-lib-sin-version");
        let dll = d.file("onnxruntime.dll", b"x", 0);
        let msg = lib_msg(check_library(&dll, LIBRARY_OWNER));
        assert!(msg.contains("no se pudo leer la versión"), "{msg}");
    }

    #[test]
    fn check_library_no_depende_del_dueno_que_se_le_pasa() {
        // En Windows se decide por D-95, no por un SID: el mismo veredicto con cualquier valor.
        let d = TempDir::new("w-lib-dueno");
        let dll = d.file("onnxruntime.dll", b"x", 0);
        let a = lib_msg(check_library(&dll, LIBRARY_OWNER));
        let b = lib_msg(check_library(&dll, OTHER_SID.to_owned()));
        assert_eq!(a, b);
        assert!(a.contains("versión"), "{a}");
    }

    #[test]
    #[ignore = "PC real: solo lectura. kernel32.dll pasa las ACL (DLL y System32) y llega a la versión"]
    fn check_library_sobre_kernel32_llega_a_la_version_y_la_rechaza() {
        let r = check_library(
            Path::new(r"C:\Windows\System32\kernel32.dll"),
            LIBRARY_OWNER,
        );
        assert!(matches!(r, Err(VadError::Version(_))), "{r:?}");
    }

    #[test]
    #[ignore = "PC real: Wine 10 no guarda las DACL y no tiene `icacls`; solo sobre un temporal propio"]
    fn check_library_rechaza_una_dll_que_otros_usuarios_pueden_escribir() {
        let d = TempDir::new("w-lib-acl-dll");
        let dll = d.file("onnxruntime.dll", b"x", 0);
        grant_users(&dll, "F");
        let msg = lib_msg(check_library(&dll, LIBRARY_OWNER));
        assert!(msg.contains("admite escritura de otros usuarios"), "{msg}");
        assert!(!msg.contains("S-1-"), "el SID no va en el mensaje: {msg}");
    }

    #[test]
    #[ignore = "PC real: Wine 10 no guarda las DACL y no tiene `icacls`; solo sobre un temporal propio"]
    fn check_library_rechaza_una_carpeta_que_otros_usuarios_pueden_escribir() {
        // `(CI)` sin `(OI)`: la DLL no hereda el permiso; solo la carpeta lo tiene.
        let d = TempDir::new("w-lib-acl-carpeta");
        let dll = d.file("onnxruntime.dll", b"x", 0);
        grant_users(&d.0, "(CI)F");
        let msg = lib_msg(check_library(&dll, LIBRARY_OWNER));
        assert!(
            msg.contains("carpeta") && msg.contains("admite escritura de otros usuarios"),
            "{msg}"
        );
        assert!(!msg.contains("S-1-"), "el SID no va en el mensaje: {msg}");
    }
}

// La comprobación de volumen remoto (#79) vive en código solo de Windows: esta prueba de texto corre
// en todos los SO y falla si una de las dos rutas deja de llamarla. Las cadenas buscadas van partidas
// con `concat!` para que este módulo no las contenga.
#[cfg(test)]
#[allow(clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod volume_call_sites {
    /// El texto de producción entre dos marcadores. Empieza en la ÚLTIMA aparición de `from`: las
    /// funciones de Windows van detrás de las de Unix, que llevan la misma firma.
    fn between(from: &str, to: &str) -> &'static str {
        let src = include_str!("files.rs");
        let start = src.rfind(from).expect("marcador de inicio");
        let rest = &src[start..];
        &rest[..rest.find(to).expect("marcador de fin")]
    }

    const CALL: &str = concat!("dayana_win32::check_", "local_volume(&");

    /// La llamada abre su línea (no es un `let _ =` ni un comentario) y su instrucción acaba en `?`
    /// tras un `map_err`: el error del volumen se propaga, no se descarta.
    fn propagates_error(body: &str) -> bool {
        let code: String = body
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let Some(start) = code.find(CALL) else {
            return false;
        };
        let line_start = code[..start].rfind('\n').map_or(0, |n| n + 1);
        let stmt = &code[start..];
        let stmt = &stmt[..stmt.find(';').unwrap_or(stmt.len())];
        code[line_start..start].trim().is_empty()
            && stmt.contains(".map_err(")
            && stmt.trim_end().ends_with('?')
    }

    #[test]
    fn check_library_de_windows_comprueba_el_volumen_local() {
        let body = between(
            concat!("fn check_library(path: &Path, ", "_owner: Owner)"),
            concat!("fn file_", "name(path"),
        );
        assert!(
            propagates_error(body),
            "check_library no propaga el error de check_local_volume"
        );
    }

    #[test]
    fn open_checked_de_windows_comprueba_el_volumen_local() {
        let body = between(
            concat!("fn open_checked(", "path: &Path, owner: Owner"),
            concat!("pub(crate) fn read_", "owned("),
        );
        assert!(
            propagates_error(body),
            "open_checked no propaga el error de check_local_volume"
        );
    }
}
