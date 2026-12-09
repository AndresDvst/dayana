//! Barrera de integridad para los binarios de terceros y los modelos de voz (W-09b; RF-05, RF-02.1,
//! CC-01.3, ADR-69, ADR-67, R-136 y R-146).
//!
//! Antes de ejecutar un binario ajeno (Whisper, Piper) o de cargar un modelo se comprueba su tamaño y
//! su sha256 contra la tabla [`PINNED`], y el valor devuelto por
//! [`verify`] **retiene los descriptores abiertos** mientras vive: mientras el niño o el modelo usen
//! el archivo, nadie puede reescribirlo ni renombrarlo (en Windows, se abre con `FILE_SHARE_READ` solo
//! y rechazando puntos de reanálisis). Todo fallo es un [`VerifyError`] y significa «no se ejecuta»:
//! fallo cerrado.
//!
//! La comprobación del sha256 va por trozos (bloques de 1 MiB) para no leer un modelo de 190 MB entero
//! a memoria (CC-01).

use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

use dayana_common::sha256::Sha256;

/// Bloque de lectura del sha256: un modelo grande no se lee entero a memoria.
const BLOCK_BYTES: usize = 1 << 20;

/// Un archivo de terceros o un modelo, con lo que debe medir y el sha256 que debe tener.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pinned {
    /// Nombre del archivo dentro de su directorio (nunca una ruta completa).
    pub name: &'static str,
    /// Tamaño exacto en bytes.
    pub size: u64,
    /// sha256 en hexadecimal minúscula (64 caracteres).
    pub sha256: &'static str,
}

/// Los archivos que la voz está dispuesta a ejecutar o cargar. Un archivo que no esté aquí (o que no
/// coincida con su fila) no se usa.
///
/// Procedencia (R-146): `whisper.cpp` b5907 (`whisper-bin-x64.zip`, sha256
/// `ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b`); `rhasspy/piper`
/// 2023.11.14-2; y los modelos de voz de Hugging Face.
// El nombre es el del archivo sin su carpeta: `Release/` y `piper/` del zip de origen no forman parte
// de la ruta final, así que `verify_named` los encuentra por su nombre suelto.
pub const PINNED: &[Pinned] = &[
    // whisper.cpp b5907 · Release/
    Pinned {
        name: "ggml-base.dll",
        size: 730112,
        sha256: "8d39c07aa87336605b9f635a620dca54717a05ee469a0a8360a98548c13f79f0",
    },
    Pinned {
        name: "ggml-cpu-alderlake.dll",
        size: 1020928,
        sha256: "ad8f82b0844638d32ae3430164253c2959c6ced3df91dfe537bf4a4659a78192",
    },
    Pinned {
        name: "ggml-cpu-cannonlake.dll",
        size: 1064448,
        sha256: "ee77279108cabd969f343d59e1b276cd4865e253fd9a95ff2964a3ffc8deb1e1",
    },
    Pinned {
        name: "ggml-cpu-cascadelake.dll",
        size: 1069056,
        sha256: "5fc36128c3fd4bdd9695a15a6fb107f0ddae8dfdfff5ebeb2c164cb86fab6c44",
    },
    Pinned {
        name: "ggml-cpu-haswell.dll",
        size: 1021952,
        sha256: "4f73242546d21ac9d969d7f0b65b59425b6735f200a282217e4bcdb1241b7412",
    },
    Pinned {
        name: "ggml-cpu-icelake.dll",
        size: 1069056,
        sha256: "0c81fb0c1eb667d16704db6769746452204765948e0acccf5a4ac0c24d48de87",
    },
    Pinned {
        name: "ggml-cpu-sandybridge.dll",
        size: 1051136,
        sha256: "7359322839c10611644a5f4905ae2bf94727f0d75199f7952c0156bbc07428a4",
    },
    Pinned {
        name: "ggml-cpu-skylakex.dll",
        size: 1064448,
        sha256: "1677c24c9dfc47e78af1a23151c39d7275198bc6195c6d3c6b303ab845527d48",
    },
    Pinned {
        name: "ggml-cpu-sse42.dll",
        size: 854016,
        sha256: "12750ca1f363f89aac65897eec07e263f529fd4935d0ee12922663c7904b95e2",
    },
    Pinned {
        name: "ggml-cpu-x64.dll",
        size: 859136,
        sha256: "c693e520294a5c4c664676d32a5adbd4dd4afc737abd7f722299833d46807ad1",
    },
    Pinned {
        name: "ggml.dll",
        size: 62464,
        sha256: "854b3c776bf7b5dfe12dc64206a81fece241582d49adff87346b934e1f006361",
    },
    Pinned {
        name: "whisper-cli.exe",
        size: 500736,
        sha256: "5d6dfed3346283b7deda6059540903c9fcffb438bdb9691dbbef8703215e74ab",
    },
    Pinned {
        name: "whisper.dll",
        size: 1315840,
        sha256: "9b97c86cc0980bf630c673916b2ab7a3f8f591bc8ed59361210d21d111b61e79",
    },
    // rhasspy/piper 2023.11.14-2 · piper/
    Pinned {
        name: "espeak-ng.dll",
        size: 380928,
        sha256: "9588480f8197df62fd8461a8431f8eaec6e8e7749c5ffcbe7fee656fe40a2189",
    },
    Pinned {
        name: "libtashkeel_model.ort",
        size: 10261536,
        sha256: "9f27090af3e0f661913af048a739632a3f577b3233512551d8c90580ccad4aa8",
    },
    Pinned {
        name: "onnxruntime_providers_shared.dll",
        size: 22424,
        sha256: "71705b9bd76baced583eb37fe5ec2101946b4de50f1e9bdb156109f7e8082980",
    },
    Pinned {
        name: "onnxruntime.dll",
        size: 9271704,
        sha256: "a630f67f4a82b6689e4178bf81d362d945522dd907b2a92cb43cebf72c83a06f",
    },
    Pinned {
        name: "piper_phonemize.dll",
        size: 407040,
        sha256: "4b5f344b2f31204a8a94a0bf485f93e4971671e81188a0d67f326e113bfb0b2e",
    },
    Pinned {
        name: "piper.exe",
        size: 509952,
        sha256: "96f3da3811151580073e40bb4dd20eb0fb8115f5f5f76e2fb54282b3edfa5c1f",
    },
    // Modelos · Hugging Face
    Pinned {
        name: "ggml-small-q5_1.bin",
        size: 190085487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
    },
    Pinned {
        name: "es_AR-daniela-high.onnx",
        size: 114199011,
        sha256: "7ceb1fc0dab349418c5b54a639ae9ee595212d7c9ea422220d8419163d5cc985",
    },
    Pinned {
        name: "es_AR-daniela-high.onnx.json",
        size: 7248,
        sha256: "aedbf69647e1d754c62ecf8e0366ca5f16af3e768e3c6b5329af6eb6bde3852b",
    },
];

/// Por qué un archivo no pasó la barrera. Los textos llevan el nombre del archivo, nunca la ruta
/// completa (puede llevar el nombre del usuario).
#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    /// El nombre no está en [`PINNED`]: no se sabe qué debería ser, así que no se usa.
    #[error("el archivo «{0}» no está en la lista de confianza")]
    Unknown(String),
    /// No se pudo abrir o leer el archivo.
    #[error("no se pudo leer «{name}»: {source}")]
    Io {
        /// Nombre del archivo (nunca la ruta).
        name: String,
        /// Causa de la E/S.
        #[source]
        source: std::io::Error,
    },
    /// El archivo existe pero su tamaño no es el esperado: puede estar a medias o manipulado.
    #[error("«{name}» mide {found} bytes y debería medir {expected}")]
    WrongSize {
        /// Nombre del archivo.
        name: String,
        /// Tamaño esperado.
        expected: u64,
        /// Tamaño encontrado.
        found: u64,
    },
    /// El sha256 no coincide: el archivo está dañado o lo cambiaron.
    #[error("«{name}» está dañado o manipulado: el sha256 no coincide")]
    WrongHash {
        /// Nombre del archivo.
        name: String,
    },
    /// El archivo no es un archivo regular (un enlace, una unión o algo sin descargar) o su ruta no
    /// es segura.
    #[error("«{name}» no es un archivo regular: {reason}")]
    NotRegular {
        /// Nombre del archivo.
        name: String,
        /// Motivo (sin la ruta).
        reason: String,
    },
    /// La carpeta de los binarios la puede cambiar otro usuario, o no se puede comprobar.
    #[error("la carpeta «{name}» no es segura: {reason}")]
    UnsafeDir {
        /// Nombre de la carpeta (nunca la ruta).
        name: String,
        /// Motivo (sin la ruta ni el SID).
        reason: String,
    },
}

/// Un archivo ya verificado. Mantiene su descriptor abierto mientras vive, para que no lo cambien
/// por debajo entre la comprobación y su uso. El campo no se lee: existe por el `Drop`.
#[derive(Debug)]
pub struct Verified {
    /// Nombre del archivo (nunca la ruta).
    name: &'static str,
    /// Descriptor abierto que retiene el archivo. Se cierra al soltar el `Verified`.
    _file: File,
}

impl Verified {
    /// Nombre del archivo verificado, para los avisos y el registro.
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.name
    }
}

/// Verifica el archivo `pinned` dentro de `base`: lo abre (reteniendo el descriptor), comprueba que
/// mide lo esperado y que su sha256 coincide, leído por trozos.
///
/// Es la operación en solitario, sin lanzar nada: quien llama solo lanza el niño con el [`Verified`]
/// vivo, de modo que un error aquí significa que el niño NO se lanza (fallo cerrado).
pub fn verify(base: &Path, pinned: &Pinned) -> Result<Verified, VerifyError> {
    let path = base.join(pinned.name);
    let name = pinned.name.to_owned();
    let mut file = open_read_only(&path, &name)?;
    let found = file
        .metadata()
        .map_err(|e| VerifyError::Io {
            name: name.clone(),
            source: e,
        })?
        .len();
    if found != pinned.size {
        return Err(VerifyError::WrongSize {
            name,
            expected: pinned.size,
            found,
        });
    }
    // El hash se lee por trozos: hay que volver al principio (el open de Windows pudo leer metadatos).
    file.seek(std::io::SeekFrom::Start(0))
        .map_err(|e| VerifyError::Io {
            name: name.clone(),
            source: e,
        })?;
    let digest = hash_file(&mut file).map_err(|e| VerifyError::Io {
        name: name.clone(),
        source: e,
    })?;
    if !digest.eq_ignore_ascii_case(pinned.sha256) {
        return Err(VerifyError::WrongHash { name });
    }
    Ok(Verified {
        name: pinned.name,
        _file: file,
    })
}

/// Busca `name` en [`PINNED`] y lo verifica dentro de `base`. Si no está en la lista, no se abre
/// siquiera: [`VerifyError::Unknown`].
///
/// # Errors
/// Devuelve [`VerifyError::Unknown`] si `name` no está en [`PINNED`], o lo que devuelva [`verify`].
pub fn verify_named(base: &Path, name: &str) -> Result<Verified, VerifyError> {
    let pinned = PINNED
        .iter()
        .find(|p| p.name == name)
        .ok_or_else(|| VerifyError::Unknown(name.to_owned()))?;
    verify(base, pinned)
}

/// Profundidad máxima de subcarpetas que se recorren dentro de la carpeta de binarios.
const MAX_DEPTH: usize = 6;
/// Entradas máximas que se miran en total: `espeak-ng-data` tiene unos cientos.
const MAX_ENTRIES: usize = 4096;

/// La carpeta de unos binarios que se van a ejecutar: solo la pueden escribir el usuario y los
/// administradores (D-95; en Unix, sin escritura de grupo ni de otros), y no hay en ella ninguna DLL
/// fuera de [`PINNED`]. Quien pueda crear archivos ahí puede plantar una DLL que se cargaría sin
/// verificar, así que se comprueba antes de lanzar (#112).
///
/// Las subcarpetas (`espeak-ng-data`, los datos de Piper) se recorren enteras: D-95 en cada una y
/// ninguna DLL dentro. Un enlace, un punto de reanálisis o cualquier cosa que no sea carpeta ni
/// archivo regular se rechaza, y pasar de [`MAX_DEPTH`] o [`MAX_ENTRIES`] también (fallo cerrado).
///
/// # Errors
/// [`VerifyError::UnsafeDir`], [`VerifyError::Unknown`] (DLL ajena), [`VerifyError::NotRegular`] o
/// [`VerifyError::Io`]: no se ejecuta nada.
pub fn check_bin_dir(dir: &Path) -> Result<(), VerifyError> {
    let unsafe_dir = |name: String, reason: String| VerifyError::UnsafeDir { name, reason };
    dir_not_writable_by_others(dir).map_err(|reason| {
        unsafe_dir(
            dir.file_name()
                .map_or_else(|| "?".into(), |n| n.to_string_lossy().into_owned()),
            reason,
        )
    })?;
    // Pendientes: (carpeta, nombre relativo con «/», profundidad).
    let mut pending = vec![(dir.to_path_buf(), String::new(), 0_usize)];
    let mut seen = 0_usize;
    while let Some((path, rel, depth)) = pending.pop() {
        let io = |source| VerifyError::Io {
            name: if rel.is_empty() {
                "?".into()
            } else {
                rel.clone()
            },
            source,
        };
        for entry in std::fs::read_dir(&path).map_err(io)? {
            let entry = entry.map_err(io)?;
            seen += 1;
            if seen > MAX_ENTRIES {
                return Err(unsafe_dir(rel, "tiene demasiados archivos".to_owned()));
            }
            let raw = entry.file_name().to_string_lossy().into_owned();
            let name = if rel.is_empty() {
                raw.clone()
            } else {
                format!("{rel}/{raw}")
            };
            let meta = entry.metadata().map_err(|source| VerifyError::Io {
                name: name.clone(),
                source,
            })?;
            if is_link(&meta) {
                return Err(VerifyError::NotRegular {
                    name,
                    reason: "es un enlace".to_owned(),
                });
            }
            if meta.is_dir() {
                if depth + 1 > MAX_DEPTH {
                    return Err(unsafe_dir(name, "tiene demasiadas subcarpetas".to_owned()));
                }
                dir_not_writable_by_others(&entry.path())
                    .map_err(|reason| unsafe_dir(name.clone(), reason))?;
                pending.push((entry.path(), name, depth + 1));
            } else if !meta.is_file() {
                return Err(VerifyError::NotRegular {
                    name,
                    reason: "no es un archivo ni una carpeta".to_owned(),
                });
            } else if is_foreign_dll(&raw, depth) {
                return Err(VerifyError::Unknown(name));
            }
        }
    }
    Ok(())
}

/// Windows ignora mayúsculas y quita los puntos y espacios finales (`evil.DLL.` carga como
/// `evil.dll`). Una DLL vale solo si está en la carpeta raíz y en [`PINNED`].
fn is_foreign_dll(file_name: &str, depth: usize) -> bool {
    let trimmed = file_name.trim_end_matches(['.', ' ']);
    trimmed.to_ascii_lowercase().ends_with(".dll")
        && (depth > 0 || !PINNED.iter().any(|p| p.name.eq_ignore_ascii_case(trimmed)))
}

/// Un enlace simbólico o, en Windows, cualquier punto de reanálisis (unión, OneDrive…).
fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        /// `FILE_ATTRIBUTE_REPARSE_POINT`.
        const REPARSE_POINT: u32 = 0x400;
        meta.file_type().is_symlink() || meta.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

#[cfg(unix)]
fn dir_not_writable_by_others(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;

    let meta = std::fs::metadata(dir).map_err(|e| format!("no se pudo comprobar: {e}"))?;
    crate::voice::tts::check_owner_or_root(meta.uid(), meta.mode()).map_err(str::to_owned)
}

#[cfg(windows)]
fn dir_not_writable_by_others(dir: &Path) -> Result<(), String> {
    dayana_win32::check_not_writable_by_others(dir).map_err(|e| d95_reason(&e))
}

/// Windows: el motivo de un fallo de D-95. `PermissionDenied` es el veredicto (sin el SID que lleva
/// el error); cualquier otro es que no se pudo comprobar.
#[cfg(windows)]
pub(crate) fn d95_reason(e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        "lo puede escribir otro usuario".to_owned()
    } else {
        format!("no se pudo comprobar su seguridad: {e}")
    }
}

/// Verifica `pinned` y, SOLO si pasa, llama a `launch` con el [`Verified`] vivo. Es el patrón que
/// usan el lanzador de hijos y la carga del modelo: nunca se ejecuta nada sin haber verificado antes.
///
/// # Errors
/// Lo que devuelva [`verify`]. Si falla, `launch` no se llama.
pub fn verify_then<F, T>(base: &Path, pinned: &Pinned, launch: F) -> Result<T, VerifyError>
where
    F: FnOnce(&Verified) -> T,
{
    let verified = verify(base, pinned)?;
    Ok(launch(&verified))
}

/// sha256 del contenido entero de `file`, en hexadecimal minúscula, leído por bloques.
fn hash_file(file: &mut File) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; BLOCK_BYTES];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finish_hex())
}

/// Abre `path` en solo lectura, reteniendo el descriptor, con las defensas de cada SO: en Windows no
/// sigue puntos de reanálisis y comparte solo lectura (nadie puede reescribirlo mientras vive el
/// resultado). En Unix, `File::open` basta.
#[cfg(unix)]
fn open_read_only(path: &Path, name: &str) -> Result<File, VerifyError> {
    File::open(path).map_err(|e| VerifyError::Io {
        name: name.to_owned(),
        source: e,
    })
}

#[cfg(windows)]
fn open_read_only(path: &Path, name: &str) -> Result<File, VerifyError> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_SHARE_READ: u32 = 0x1;

    check_input_path(path, name)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .map_err(|e| VerifyError::Io {
            name: name.to_owned(),
            source: e,
        })?;
    // Los metadatos del descriptor abierto: ni punto de reanálisis ni algo que no sea un archivo.
    let meta = file.metadata().map_err(|e| VerifyError::Io {
        name: name.to_owned(),
        source: e,
    })?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(VerifyError::NotRegular {
            name: name.to_owned(),
            reason: "es un enlace, una unión o un archivo de la nube sin descargar".into(),
        });
    }
    if !meta.is_file() {
        return Err(VerifyError::NotRegular {
            name: name.to_owned(),
            reason: "no es un archivo regular".into(),
        });
    }
    dayana_win32::check_local_volume(&file).map_err(|e| VerifyError::NotRegular {
        name: name.to_owned(),
        reason: dayana_common::fsutil::remote_volume_reason(&e),
    })?;
    // D-95 sobre el descriptor: nadie de fuera del usuario puede escribirlo. El motivo no lleva el SID.
    dayana_win32::check_file_not_writable_by_others(&file).map_err(|e| {
        VerifyError::NotRegular {
            name: name.to_owned(),
            reason: d95_reason(&e),
        }
    })?;
    Ok(file)
}

/// Windows: rechaza, antes de abrir, un flujo alternativo (`:`) y una ruta UNC o de dispositivo
/// (abrirla provoca autenticación NTLM contra otro servidor). El mensaje lleva el nombre, no la ruta.
#[cfg(windows)]
fn check_input_path(path: &Path, name: &str) -> Result<(), VerifyError> {
    use std::path::{Component, Prefix};

    for component in path.components() {
        match component {
            Component::Prefix(p)
                if !matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) =>
            {
                return Err(VerifyError::NotRegular {
                    name: name.to_owned(),
                    reason: "solo se admiten rutas de un disco local".into(),
                });
            }
            Component::Normal(c) if c.to_string_lossy().contains(':') => {
                return Err(VerifyError::NotRegular {
                    name: name.to_owned(),
                    reason: "un «:» en el nombre (flujo alternativo) no vale".into(),
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// Pruebas: deja que otros usuarios creen archivos en `dir` (sin tocar los que ya hay).
#[cfg(test)]
#[allow(clippy::expect_used)]
pub(crate) fn open_to_others(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o757)).expect("chmod");
    }
    // `(CI)` sin `(OI)`: los archivos no heredan el permiso; solo la carpeta lo tiene.
    #[cfg(windows)]
    #[allow(clippy::disallowed_methods)]
    // sin `reaper`; solo toca el temporal de la propia prueba
    {
        let status = std::process::Command::new("icacls")
            .arg(dir)
            .args(["/grant", "*S-1-5-32-545:(CI)F"])
            .status()
            .expect("icacls");
        assert!(status.success(), "icacls falló");
    }
}

/// Pruebas: la carpeta de binarios sin escritura ajena, sea cual sea el `umask` (0002 da 0775).
#[cfg(test)]
#[allow(clippy::expect_used)]
pub(crate) fn close_to_others(_dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(_dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    #[cfg(windows)]
    use std::io::Write;

    use dayana_common::sha256::sha256_hex;

    use super::*;

    /// sha256 NIST de `"abc"` (FIPS 180-4).
    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn verifica_un_archivo_que_coincide() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pinned = Pinned {
            name: "abc.bin",
            size: 3,
            sha256: ABC_SHA256,
        };
        std::fs::write(dir.path().join("abc.bin"), b"abc").expect("escribir");
        let verified = verify(dir.path(), &pinned).expect("coincide");
        assert_eq!(verified.name(), "abc.bin");
    }

    #[test]
    fn un_tamano_distinto_es_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pinned = Pinned {
            name: "abc.bin",
            size: 3,
            sha256: ABC_SHA256,
        };
        std::fs::write(dir.path().join("abc.bin"), b"abcd").expect("escribir");
        match verify(dir.path(), &pinned) {
            Err(VerifyError::WrongSize {
                expected, found, ..
            }) => {
                assert_eq!(expected, 3);
                assert_eq!(found, 4);
            }
            other => panic!("se esperaba WrongSize, salió {other:?}"),
        }
    }

    #[test]
    fn un_sha256_distinto_es_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pinned = Pinned {
            name: "abc.bin",
            size: 3,
            // El hash de otro contenido: el archivo no coincide.
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        };
        std::fs::write(dir.path().join("abc.bin"), b"abc").expect("escribir");
        assert!(matches!(
            verify(dir.path(), &pinned),
            Err(VerifyError::WrongHash { .. })
        ));
    }

    #[test]
    fn un_archivo_que_falta_es_error_de_e_s() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pinned = Pinned {
            name: "no-existe.bin",
            size: 3,
            sha256: ABC_SHA256,
        };
        let err = verify(dir.path(), &pinned).expect_err("no existe");
        assert!(matches!(
            err,
            VerifyError::Io { ref source, .. } if source.kind() == std::io::ErrorKind::NotFound
        ));
        // El mensaje lleva el nombre, nunca la ruta.
        assert!(err.to_string().contains("no-existe.bin"));
    }

    #[test]
    fn el_hash_va_por_trozos_y_es_igual_que_en_memoria() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Más de un bloque (1 MiB) y sin múltiplo exacto: ejercita el bloque parcial final.
        let content: Vec<u8> = (0..(BLOCK_BYTES + 123)).map(|i| (i % 251) as u8).collect();
        let name = "grande.bin";
        std::fs::write(dir.path().join(name), &content).expect("escribir");
        // El hash va a `'static` para la tabla: en la prueba viene del mismo código; su corrección la
        // cubren los vectores de NIST de `dayana-common`.
        let hash: &'static str = Box::leak(sha256_hex(&content).into_boxed_str());
        let pinned = Pinned {
            name,
            size: content.len() as u64,
            sha256: hash,
        };
        let verified = verify(dir.path(), &pinned).expect("coincide");
        assert_eq!(verified.name(), "grande.bin");
    }

    #[test]
    fn la_tabla_fijada_es_coherente() {
        let mut names: Vec<&str> = PINNED.iter().map(|p| p.name).collect();
        // Sin nombres repetidos: dos filas con el mismo nombre serían una tabla ambigua.
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), total, "hay nombres repetidos en PINNED");

        for p in PINNED {
            assert_eq!(p.sha256.len(), 64, "«{}» no tiene 64 hex", p.name);
            assert!(
                p.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
                "«{}» tiene un sha256 que no es hexadecimal",
                p.name
            );
            assert!(p.size > 0, "«{}» tiene tamaño 0", p.name);
        }

        // Los cuatro archivos que la unidad fija de verdad están en la tabla.
        for name in [
            "whisper-cli.exe",
            "piper.exe",
            "ggml-small-q5_1.bin",
            "es_AR-daniela-high.onnx",
            "es_AR-daniela-high.onnx.json",
        ] {
            assert!(
                PINNED.iter().any(|p| p.name == name),
                "falta «{name}» en PINNED"
            );
        }
    }

    #[test]
    fn verify_named_desconoce_lo_que_no_esta_en_la_lista() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(matches!(
            verify_named(dir.path(), "cualquiera.bin"),
            Err(VerifyError::Unknown(n)) if n == "cualquiera.bin"
        ));
    }

    #[test]
    fn un_hash_malo_no_lanza_el_hijo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pinned = Pinned {
            name: "malo.bin",
            size: 3,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        };
        std::fs::write(dir.path().join("malo.bin"), b"abc").expect("escribir");
        let mut launched = false;
        let result = verify_then(dir.path(), &pinned, |_verified| {
            launched = true;
        });
        assert!(result.is_err(), "un hash malo no pasa");
        assert!(!launched, "el lanzador no se llama si la barrera falla");
    }

    #[test]
    fn con_todo_bien_el_hijo_recibe_el_archivo_vivo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pinned = Pinned {
            name: "bueno.bin",
            size: 3,
            sha256: ABC_SHA256,
        };
        std::fs::write(dir.path().join("bueno.bin"), b"abc").expect("escribir");
        let seen = verify_then(dir.path(), &pinned, |verified| verified.name()).expect("pasa");
        assert_eq!(seen, "bueno.bin");
    }

    #[test]
    fn una_carpeta_de_binarios_propia_vale() {
        let dir = tempfile::tempdir().expect("tempdir");
        close_to_others(dir.path());
        check_bin_dir(dir.path()).expect("propia y sin escritura ajena");
    }

    #[test]
    fn una_carpeta_de_binarios_que_falta_no_vale_y_no_lleva_la_ruta() {
        let dir = tempfile::tempdir().expect("tempdir");
        let err = check_bin_dir(&dir.path().join("no-existe")).expect_err("falta");
        let text = err.to_string();
        assert!(matches!(err, VerifyError::UnsafeDir { .. }), "{text}");
        assert!(text.contains("no-existe"), "{text}");
        assert!(
            !text.contains(dir.path().to_str().expect("utf-8")),
            "{text}"
        );
    }

    /// #112: la carpeta es la que permite plantar una DLL, aunque cada archivo fijado sea bueno.
    #[cfg_attr(
        windows,
        ignore = "PC real: Wine 10 no guarda las DACL y no tiene `icacls`"
    )]
    #[test]
    fn una_carpeta_de_binarios_que_otros_pueden_escribir_no_vale() {
        let dir = tempfile::tempdir().expect("tempdir");
        close_to_others(dir.path());
        check_bin_dir(dir.path()).expect("control: antes de abrir el permiso pasa");
        open_to_others(dir.path());
        let text = check_bin_dir(dir.path()).expect_err("abierta").to_string();
        assert!(text.contains("no es segura"), "{text}");
        assert!(!text.contains("S-1-"), "el SID no va en el mensaje: {text}");
    }

    // ---- #112: lo que hay DENTRO de la carpeta de binarios ----

    /// Una carpeta propia y cerrada a otros, con un archivo bueno de la tabla dentro (el control).
    fn bin_dir_with_listed_dll() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        close_to_others(dir.path());
        std::fs::write(dir.path().join("ggml.dll"), b"x").expect("escribir");
        dir
    }

    /// #112: una DLL que no está en `PINNED` se cargaría sin verificar (Windows busca primero junto al
    /// `.exe`), aunque la carpeta sea segura. Se rechaza por su nombre, sin la ruta.
    #[test]
    fn una_dll_fuera_de_la_tabla_en_la_carpeta_no_vale() {
        let dir = bin_dir_with_listed_dll();
        check_bin_dir(dir.path()).expect("control: solo hay una DLL de la tabla");
        std::fs::write(dir.path().join("evil.dll"), b"x").expect("plantar");
        let err = check_bin_dir(dir.path()).expect_err("DLL ajena");
        let text = err.to_string();
        assert!(
            matches!(&err, VerifyError::Unknown(n) if n == "evil.dll"),
            "{err:?}"
        );
        assert!(
            !text.contains(dir.path().to_str().expect("utf-8")),
            "sin rutas: {text}"
        );
    }

    /// Windows no distingue mayúsculas: `EVIL.DLL` carga igual que `evil.dll`.
    #[test]
    fn la_extension_dll_se_compara_sin_distinguir_mayusculas() {
        let dir = bin_dir_with_listed_dll();
        std::fs::write(dir.path().join("EVIL.DLL"), b"x").expect("plantar");
        assert!(matches!(
            check_bin_dir(dir.path()),
            Err(VerifyError::Unknown(n)) if n.eq_ignore_ascii_case("evil.dll")
        ));
    }

    /// El cambio no puede romper la carpeta de verdad: datos y archivos que no son DLL conviven.
    #[test]
    fn lo_que_no_es_dll_en_la_carpeta_no_molesta() {
        let dir = bin_dir_with_listed_dll();
        std::fs::write(dir.path().join("LEEME.txt"), b"x").expect("escribir");
        std::fs::write(dir.path().join("piper.exe"), b"x").expect("escribir");
        check_bin_dir(dir.path()).expect("sin DLL ajenas");
    }

    /// `espeak-ng-data/` (datos de Piper) también entra: una DLL plantada dentro no puede quedar sin
    /// mirar, y los datos de verdad (sin DLL) siguen valiendo.
    #[test]
    fn una_dll_fuera_de_la_tabla_dentro_de_espeak_ng_data_no_vale() {
        let dir = bin_dir_with_listed_dll();
        let data = dir.path().join("espeak-ng-data");
        std::fs::create_dir(&data).expect("subcarpeta");
        close_to_others(&data);
        std::fs::write(data.join("es_dict"), b"x").expect("datos");
        check_bin_dir(dir.path()).expect("control: solo datos");
        std::fs::write(data.join("evil.dll"), b"x").expect("plantar");
        assert!(matches!(
            check_bin_dir(dir.path()),
            Err(VerifyError::Unknown(n)) if n.ends_with("evil.dll")
        ));
    }

    /// Una subcarpeta que otros pueden escribir permite plantar archivos tras la comprobación de la
    /// carpeta padre: se le aplica D-95 como a la padre y el mensaje nombra la subcarpeta.
    #[cfg_attr(
        windows,
        ignore = "PC real: Wine 10 no guarda las DACL y no tiene `icacls`"
    )]
    #[test]
    fn una_subcarpeta_que_otros_pueden_escribir_no_vale() {
        let dir = bin_dir_with_listed_dll();
        let data = dir.path().join("espeak-ng-data");
        std::fs::create_dir(&data).expect("subcarpeta");
        close_to_others(&data);
        check_bin_dir(dir.path()).expect("control: la subcarpeta es segura");
        open_to_others(&data);
        let err = check_bin_dir(dir.path()).expect_err("subcarpeta abierta");
        let text = err.to_string();
        assert!(
            matches!(&err, VerifyError::UnsafeDir { name, .. } if name == "espeak-ng-data"),
            "{text}"
        );
        assert!(!text.contains("S-1-"), "el SID no va en el mensaje: {text}");
    }

    /// Un enlace dentro de la carpeta puede apuntar a una DLL o carpeta de otro sitio: fallo cerrado.
    #[cfg(unix)]
    #[test]
    fn un_enlace_dentro_de_la_carpeta_no_vale() {
        let dir = bin_dir_with_listed_dll();
        std::os::unix::fs::symlink("/", dir.path().join("espeak-ng-data")).expect("enlace");
        assert!(matches!(
            check_bin_dir(dir.path()),
            Err(VerifyError::NotRegular { name, .. }) if name == "espeak-ng-data"
        ));
    }

    /// `evil.DLL.` (punto final) carga como DLL en Windows; y una DLL de la tabla en una subcarpeta
    /// no cuenta como de la tabla.
    #[test]
    fn los_puntos_finales_y_las_dll_de_la_tabla_en_subcarpetas_no_valen() {
        assert!(is_foreign_dll("evil.DLL.", 0));
        assert!(is_foreign_dll("evil.dll ", 0));
        assert!(!is_foreign_dll("GGML.dll", 0));
        assert!(is_foreign_dll("ggml.dll", 1));
        assert!(!is_foreign_dll("piper.exe", 0));
    }

    /// Pasarse de profundidad o de entradas es un error, no un recorrido sin fin.
    #[test]
    fn un_arbol_demasiado_hondo_o_grande_se_rechaza() {
        let dir = bin_dir_with_listed_dll();
        let deep = dir.path().join("a/b/c/d/e/f/g");
        std::fs::create_dir_all(&deep).expect("árbol");
        assert!(matches!(
            check_bin_dir(dir.path()),
            Err(VerifyError::UnsafeDir { .. })
        ));
        std::fs::remove_dir_all(dir.path().join("a")).expect("limpiar");
        for i in 0..=MAX_ENTRIES {
            std::fs::write(dir.path().join(format!("f{i}.txt")), b"x").expect("archivo");
        }
        assert!(matches!(
            check_bin_dir(dir.path()),
            Err(VerifyError::UnsafeDir { .. })
        ));
    }

    // ---- fallo cerrado de Windows ----

    /// Una fila que casa con un archivo de contenido `abc`: así solo puede fallar la barrera.
    #[cfg(windows)]
    fn abc(name: &'static str) -> Pinned {
        Pinned {
            name,
            size: 3,
            sha256: ABC_SHA256,
        }
    }

    /// El motivo del `NotRegular` que tiene que dar `verify`; el mensaje no lleva la carpeta.
    #[cfg(windows)]
    fn motivo_no_regular(base: &Path, pinned: &Pinned) -> String {
        match verify(base, pinned) {
            Err(e @ VerifyError::NotRegular { .. }) => {
                let text = e.to_string();
                assert!(
                    !text.contains(base.to_str().expect("utf-8")),
                    "sin rutas: {text}"
                );
                text
            }
            other => panic!("se esperaba NotRegular, salió {other:?}"),
        }
    }

    /// Se rechaza antes de abrir: abrir una ruta UNC ya autentica contra el otro servidor.
    #[cfg(windows)]
    #[test]
    fn verify_rechaza_una_ruta_unc_o_de_dispositivo() {
        for base in [
            r"\\servidor\recurso",
            r"\\?\UNC\servidor\recurso",
            r"\\.\C:\voz",
        ] {
            let text = motivo_no_regular(Path::new(base), &abc("abc.bin"));
            assert!(text.contains("disco local"), "{base}: {text}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn verify_rechaza_un_flujo_alternativo() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("abc.bin"), b"abc").expect("escribir");
        let text = motivo_no_regular(dir.path(), &abc("abc.bin:flujo"));
        assert!(text.contains("flujo alternativo"), "{text}");
    }

    /// D-95: con el tamaño y el hash buenos, un archivo que Users puede escribir no pasa.
    #[cfg(windows)]
    #[ignore = "PC real: Wine 10 no guarda las DACL y no tiene `icacls`; solo sobre un temporal propio"]
    #[test]
    #[allow(clippy::disallowed_methods)] // sin `reaper`; solo toca el temporal de la propia prueba
    fn verify_rechaza_un_archivo_bueno_que_users_puede_escribir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("abc.bin");
        std::fs::write(&path, b"abc").expect("escribir");
        verify(dir.path(), &abc("abc.bin")).expect("control: antes de abrir el permiso pasa");
        let status = std::process::Command::new("icacls")
            .arg(&path)
            .args(["/grant", "*S-1-5-32-545:F"])
            .status()
            .expect("icacls");
        assert!(status.success(), "icacls falló");
        let text = motivo_no_regular(dir.path(), &abc("abc.bin"));
        assert!(text.contains("lo puede escribir otro usuario"), "{text}");
        assert!(!text.contains("S-1-"), "el SID no va en el mensaje: {text}");
    }

    /// El destino es bueno: lo único malo es que el nombre fijado es un enlace.
    #[cfg(windows)]
    #[ignore = "PC real: crear el enlace exige modo desarrollador o administrador; Wine no lo crea"]
    #[test]
    fn verify_rechaza_un_enlace_simbolico_a_un_archivo_bueno() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real.bin");
        std::fs::write(&real, b"abc").expect("escribir");
        let link = dir.path().join("abc.bin");
        // Sin privilegio la prueba FALLA: nunca pasa sin haber probado nada.
        std::os::windows::fs::symlink_file(&real, &link).expect("crear el enlace simbólico");
        assert_eq!(std::fs::read(&link).expect("seguir el enlace"), b"abc");
        let text = motivo_no_regular(dir.path(), &abc("abc.bin"));
        assert!(text.contains("es un enlace"), "{text}");
    }

    /// Una unión es una carpeta: sin `FILE_FLAG_BACKUP_SEMANTICS` ya falla el propio `open` (`Io`).
    /// Vale cualquiera de los dos errores; lo que no puede es pasar.
    #[cfg(windows)]
    #[ignore = "PC real: Wine 10 no crea uniones con `mklink /J`"]
    #[test]
    #[allow(clippy::disallowed_methods)] // sin `reaper`; solo toca el temporal de la propia prueba
    fn verify_rechaza_una_union_en_el_lugar_del_archivo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("destino");
        std::fs::create_dir(&target).expect("mkdir");
        std::fs::write(target.join("dentro.txt"), b"x").expect("escribir");
        let link = dir.path().join("abc.bin");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("cmd");
        assert!(status.success(), "mklink /J falló");
        assert!(
            link.join("dentro.txt").is_file(),
            "la unión no lleva a nada"
        );
        let result = verify(dir.path(), &abc("abc.bin"));
        println!("unión: {result:?}");
        assert!(
            matches!(
                result,
                Err(VerifyError::NotRegular { .. } | VerifyError::Io { .. })
            ),
            "{result:?}"
        );
    }

    /// Windows: mientras el `Verified` vive, el archivo no se puede abrir para escribir ni renombrar:
    /// el descriptor se abrió con `FILE_SHARE_READ` solo. Se prueba sobre `open_read_only` (sin la
    /// comprobación de D-95, que Wine no puede hacer por falta de DACL real).
    #[cfg(windows)]
    #[test]
    fn retiene_el_archivo_contra_escritura_y_renombrado() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pinned.bin");
        {
            let mut f = File::create(&path).expect("crear");
            f.write_all(b"abc").expect("escribir");
        }
        let held = open_read_only(&path, "pinned.bin").expect("abrir para leer");
        assert!(
            std::fs::OpenOptions::new().write(true).open(&path).is_err(),
            "con el descriptor vivo no se puede abrir para escribir"
        );
        assert!(
            std::fs::rename(&path, dir.path().join("otro.bin")).is_err(),
            "con el descriptor vivo no se puede renombrar"
        );
        drop(held);
        // Al soltarlo, ya se puede renombrar: el descriptor era lo que lo bloqueaba.
        std::fs::rename(&path, dir.path().join("otro.bin")).expect("soltarlo lo libera");
    }

    /// La misma comprobación en el PC real (`--include-ignored`): Wine no sigue el bloqueo de
    /// renombrado de la misma forma. `needs real test`.
    #[cfg(windows)]
    #[ignore = "se ejecuta en el PC con --include-ignored"]
    #[test]
    fn retiene_el_archivo_contra_escritura_y_renombrado_en_el_pc() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pinned.bin");
        {
            let mut f = File::create(&path).expect("crear");
            f.write_all(b"abc").expect("escribir");
        }
        let held = open_read_only(&path, "pinned.bin").expect("abrir para leer");
        assert!(std::fs::OpenOptions::new().write(true).open(&path).is_err());
        assert!(std::fs::rename(&path, dir.path().join("otro.bin")).is_err());
        drop(held);
        std::fs::rename(&path, dir.path().join("otro.bin")).expect("soltarlo lo libera");
    }

    // Texto de producción hasta el primer `#[cfg(test)]`, acotado a `open_read_only` de Windows (la
    // última, tras la de Unix); las cadenas buscadas van partidas con `concat!` para que esta prueba
    // no se encuentre a sí misma. El error del volumen tiene que propagarse (`map_err` + `?`), y la
    // llamada abre su línea: ni un comentario ni un `let _ =` pasan.
    #[test]
    fn open_read_only_de_windows_comprueba_el_volumen_local() {
        let src = include_str!("verified.rs");
        let prod = &src[..src
            .find(concat!("#[cfg(", "test)]"))
            .expect("fin del código de producción")];
        let from = prod
            .rfind(concat!("fn open_read_", "only(path: &Path"))
            .expect("open_read_only de Windows");
        let rest = &prod[from..];
        let body = &rest[..rest.find("\n}\n").expect("fin de la función")];
        let code: String = body
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let call = concat!("dayana_win32::check_", "local_volume(&file)");
        let start = code
            .find(call)
            .expect("open_read_only no llama a check_local_volume");
        let line_start = code[..start].rfind('\n').map_or(0, |n| n + 1);
        assert!(
            code[line_start..start].trim().is_empty(),
            "la llamada no abre su línea (¿`let _ =`?)"
        );
        let stmt = &code[start..];
        let stmt = &stmt[..stmt.find(';').expect("fin de la instrucción")];
        assert!(
            stmt.contains(".map_err(") && stmt.trim_end().ends_with('?'),
            "open_read_only no propaga el error de check_local_volume"
        );
    }
}
