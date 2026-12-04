//! Apertura y comprobación de la biblioteca de ONNX Runtime y del modelo (dueño, permisos, tamaño, sha256).

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{FileType, Mode, OFlags};

use super::VadError;
use super::sha256::sha256_hex;

/// Condición 2 de SEC: ruta ABSOLUTA, archivo regular (se siguen los enlaces: en Debian
/// `.so.1.21` es un enlace), sin escritura de grupo ni de otros y con dueño `owner` (root, 0, en
/// producción). Todo incumplimiento es `VadError::Library` con la causa en el texto.
pub(crate) fn check_library(path: &Path, owner: u32) -> Result<(), VadError> {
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

/// Abre `path` con `O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK` y hace `fstat` sobre el descriptor
/// (archivo regular, uid `owner`, sin escritura de grupo ni de otros, tamaño <= `max_bytes`). El
/// error es ««nombre»: motivo», sin la ruta. Lo usan `read_owned` y `dayana-stt` (modelo Whisper).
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

/// Lee los bytes de un archivo validado con [`open_owned`]. Sale de `read_model` (F3-U04a).
pub(crate) fn read_owned(path: &Path, owner: u32, max_bytes: u64) -> Result<Vec<u8>, String> {
    let fd = open_owned(path, owner, max_bytes)?;
    let name = path
        .file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy());
    let mut bytes = Vec::new();
    // `take`: si el archivo crece tras el `fstat`, el tope sigue valiendo.
    File::from(fd)
        .take(max_bytes.saturating_add(1))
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
    owner: u32,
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

// Windows (W-09a, ADR-69): sin dueño ni modos; se rechazan enlaces (puntos de reanálisis), lo que no
// es un archivo regular y lo que pasa del tope. El SID dueño y la ACL llegan con W-04c.
#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod windows_tests {
    use super::*;
    use crate::vad::testing::{ABC_SHA, TempDir, is_lib_err, is_model_err};
    use std::fs;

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
        let d = TempDir::new("w-own-ok");
        let f = d.file("a.wav", b"abc", 0);
        assert_eq!(read_owned(&f, current_owner(), 1000).unwrap(), b"abc");
    }

    #[test]
    fn read_owned_rechaza_un_archivo_inexistente() {
        let d = TempDir::new("w-own-falta");
        let msg = read_owned(&d.0.join("no.wav"), current_owner(), 1000).unwrap_err();
        assert!(msg.contains("no.wav"), "lleva el nombre: {msg}");
        assert_error_without_path(&msg, &d);
    }

    #[test]
    fn read_owned_rechaza_una_carpeta() {
        let d = TempDir::new("w-own-dir");
        let sub = d.0.join("carpeta.wav");
        fs::create_dir(&sub).unwrap();
        let msg = read_owned(&sub, current_owner(), 1000).unwrap_err();
        assert_error_without_path(&msg, &d);
    }

    #[test]
    fn read_owned_rechaza_lo_que_pasa_del_tope_y_acepta_el_tamano_justo() {
        let d = TempDir::new("w-own-tope");
        let f = d.file("a.wav", b"abc", 0);
        let msg = read_owned(&f, current_owner(), 2).unwrap_err();
        assert!(msg.contains("pasa de 2 bytes"), "{msg}");
        assert_error_without_path(&msg, &d);
        assert_eq!(read_owned(&f, current_owner(), 3).unwrap(), b"abc");
        assert_eq!(read_owned(&f, current_owner(), 4).unwrap(), b"abc");
    }

    #[test]
    fn read_owned_acepta_un_archivo_vacio_con_tope_cero() {
        let d = TempDir::new("w-own-vacio");
        let f = d.file("vacio.wav", b"", 0);
        assert!(read_owned(&f, current_owner(), 0).unwrap().is_empty());
    }

    #[test]
    fn read_owned_rechaza_un_enlace_simbolico_aunque_el_destino_sea_bueno() {
        let d = TempDir::new("w-own-enlace");
        let real = d.file("real.wav", b"abc", 0);
        let link = d.0.join("link.wav");
        if let Err(e) = std::os::windows::fs::symlink_file(&real, &link) {
            // Crear enlaces pide privilegio (o Wine no lo deja): se salta, sin dar nada por probado.
            assert!(
                e.kind() == std::io::ErrorKind::PermissionDenied
                    || e.kind() == std::io::ErrorKind::Unsupported
                    || e.raw_os_error() == Some(1314),
                "fallo inesperado al crear el enlace: {e}"
            );
            eprintln!(
                "SALTADA: no se puede crear un enlace simbólico aquí ({e}); NO se ha probado"
            );
            return;
        }
        // Wine puede crear un enlace que luego no se resuelve: sin un enlace que funcione, la
        // prueba no distinguiría «rechazado por ser enlace» de «no se pudo abrir».
        if fs::read(&link).ok().as_deref() != Some(b"abc".as_slice()) {
            eprintln!("SALTADA: el enlace creado no se puede seguir aquí; NO se ha probado");
            return;
        }
        let msg = read_owned(&link, current_owner(), 1000).unwrap_err();
        assert!(msg.contains("link.wav"), "lleva el nombre: {msg}");
        assert!(msg.contains("no es un archivo regular"), "{msg}");
        assert_error_without_path(&msg, &d);
    }

    #[test]
    fn read_model_con_otro_sha256_da_error_explicito() {
        let d = TempDir::new("w-mod-sha");
        let m = d.file("m.onnx", b"abd", 0);
        let Err(VadError::Model(msg)) = read_model(&m, current_owner(), ABC_SHA, 1000) else {
            panic!("debía ser VadError::Model");
        };
        assert!(msg.contains("sha256"), "{msg}");
        assert!(msg.contains("m.onnx"), "lleva el nombre: {msg}");
        assert_error_without_path(&msg, &d);
    }

    #[test]
    fn read_model_correcto_da_sus_bytes_y_los_demas_fallos_son_de_modelo() {
        let d = TempDir::new("w-mod-ok");
        let m = d.file("m.onnx", b"abc", 0);
        assert_eq!(
            read_model(&m, current_owner(), ABC_SHA, 1000).unwrap(),
            b"abc"
        );
        assert!(is_model_err(read_model(&m, current_owner(), ABC_SHA, 2)));
        assert!(is_model_err(read_model(&m, current_owner(), "", 1000)));
        assert!(is_model_err(read_model(
            &d.0.join("no.onnx"),
            current_owner(),
            ABC_SHA,
            1000
        )));
    }

    #[test]
    fn check_library_en_windows_falla_siempre_hasta_w_04c() {
        let d = TempDir::new("w-lib");
        // Un archivo absoluto, existente y propio: en Unix pasaría; aquí falla cerrado igualmente.
        let dll = d.file("onnxruntime.dll", b"x", 0);
        for path in [dll, d.0.join("no-existe.dll"), "onnxruntime.dll".into()] {
            let r = check_library(&path, current_owner());
            assert!(is_lib_err(r), "{path:?}");
            let msg = check_library(&path, current_owner())
                .unwrap_err()
                .to_string();
            assert!(msg.contains("W-04c"), "{msg}");
        }
    }
}
