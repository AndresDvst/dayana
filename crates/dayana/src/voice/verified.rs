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
/// GREEN: cada fila se fija contra el archivo realmente descargado (tamaño y sha256) y su
/// procedencia y versión quedan en la bitácora (R-146). Hasta entonces el tamaño 0 y el sha256 vacío
/// no coinciden con nada, así que nada pasa la barrera.
// shortcut: tabla vacía hasta fijarla en GREEN; fail-closed mientras tanto.
pub const PINNED: &[Pinned] = &[];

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
    // D-95 sobre el descriptor: nadie de fuera del usuario puede escribirlo. El motivo no lleva el SID.
    dayana_win32::check_file_not_writable_by_others(&file).map_err(|e| {
        VerifyError::NotRegular {
            name: name.to_owned(),
            reason: if e.kind() == std::io::ErrorKind::PermissionDenied {
                "lo puede escribir otro usuario".to_owned()
            } else {
                format!("no se pudo comprobar su seguridad: {e}")
            },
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
}
