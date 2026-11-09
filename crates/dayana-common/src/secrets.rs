//! `secrets.toml`: una API key opcional por proveedor. Se niega a cargar si los permisos no son seguros.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::{File, Metadata};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::config::{ProviderKind, line_note, toml_error_line};

/// Tope de lectura: un `secrets.toml` real ocupa unos cientos de bytes.
const MAX_LEN: u64 = 64 * 1024;

// shortcut: sin zeroize, el texto de la clave queda en memoria hasta que se libera; el demonio pone RLIMIT_CORE=0 (sin volcados); la memoria sigue siendo legible por ptrace del mismo usuario, fuera del modelo de amenazas §10.1.
/// Clave de API. `Debug` imprime `***`; no implementa `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn new(value: String) -> ApiKey {
        ApiKey(value)
    }

    /// Acceso explícito al valor: solo para la cabecera de autenticación (`Authorization` o
    /// `x-api-key`).
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// Ningún mensaje de error puede contener un valor del archivo (los errores de toml
/// incluyen un fragmento del texto, así que no se pueden reenviar tal cual).
#[derive(Debug, thiserror::Error)]
pub enum SecretsError {
    #[error("no se pudo leer {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{} no es un archivo normal (¿una carpeta o un FIFO?)", path.display())]
    NotAFile { path: PathBuf },
    #[error("permisos inseguros en {} (modo {mode:o}): debe ser del usuario y sin acceso de grupo ni de otros (chmod 600)", path.display())]
    InsecurePermissions { path: PathBuf, mode: u32 },
    /// `name` va recortado a 32 caracteres y se muestra escapado (`{:?}`).
    #[error("nombre de clave desconocido {name:?} en {}; válidos: {valid}", path.display())]
    UnknownKey {
        path: PathBuf,
        name: String,
        valid: String,
    },
    #[error("la clave de `{provider}` en {} está vacía o tiene espacios al principio o al final o caracteres de control: vuelve a copiarla", path.display())]
    BadKeyValue {
        path: PathBuf,
        provider: &'static str,
    },
    #[error("{} no es un TOML válido de `nombre = \"clave\"` (valores entre comillas, como mucho 64 KiB){}", path.display(), line_note(.line))]
    Invalid { path: PathBuf, line: Option<usize> },
}

#[derive(Debug, Default)]
pub struct Secrets {
    keys: HashMap<ProviderKind, ApiKey>,
}

impl Secrets {
    /// Comprueba tipo de archivo y modo (sin bits de grupo/otros) ANTES de leer el contenido.
    pub fn load(path: &Path) -> Result<Secrets, SecretsError> {
        let io = |source| SecretsError::Io {
            path: path.to_path_buf(),
            source,
        };
        let invalid = |line| SecretsError::Invalid {
            path: path.to_path_buf(),
            line,
        };
        // Antes de abrir, porque `open` se queda bloqueado en un FIFO.
        // shortcut: queda una carrera entre metadata y open, aceptable porque el atacante sería el mismo usuario; O_NONBLOCK si algún día se usa libc.
        check_file(path, &std::fs::metadata(path).map_err(io)?)?;
        let file = File::open(path).map_err(io)?;
        // Otra vez sobre el archivo ya abierto, que es el que se lee de verdad.
        check_file(path, &file.metadata().map_err(io)?)?;
        let mut bytes = Vec::new();
        file.take(MAX_LEN).read_to_end(&mut bytes).map_err(io)?;
        if bytes.len() as u64 >= MAX_LEN {
            return Err(invalid(None));
        }
        let text = String::from_utf8(bytes).map_err(|_| invalid(None))?;
        // Del error de toml solo se usa la línea: su mensaje cita un fragmento del texto, que puede ser una clave.
        let entries: BTreeMap<String, String> =
            toml::from_str(&text).map_err(|e| invalid(toml_error_line(&text, &e)))?;
        let mut keys = HashMap::new();
        for (name, value) in entries {
            let Some(kind) = ProviderKind::ALL.into_iter().find(|k| k.name() == name) else {
                return Err(SecretsError::UnknownKey {
                    path: path.to_path_buf(),
                    // Recortado: el nombre puede ser una clave pegada al otro lado del `=`.
                    name: name.chars().take(32).collect(),
                    valid: ProviderKind::ALL.map(ProviderKind::name).join(", "),
                });
            };
            // Sin `trim` silencioso: una clave mal copiada se avisa aquí, no como un 401 después.
            if value.is_empty() || value.trim() != value || value.chars().any(char::is_control) {
                return Err(SecretsError::BadKeyValue {
                    path: path.to_path_buf(),
                    provider: kind.name(),
                });
            }
            keys.insert(kind, ApiKey::new(value));
        }
        Ok(Secrets { keys })
    }

    /// Todas las claves cargadas: el filtro del registro las sustituye por `***`.
    pub fn keys(&self) -> impl Iterator<Item = &ApiKey> {
        self.keys.values()
    }

    /// `None` si el proveedor no tiene clave (no es un error: el enrutador lo marca "sin clave").
    pub fn get(&self, kind: ProviderKind) -> Option<&ApiKey> {
        self.keys.get(&kind)
    }
}

fn check_file(path: &Path, meta: &Metadata) -> Result<(), SecretsError> {
    if !meta.is_file() {
        return Err(SecretsError::NotAFile {
            path: path.to_path_buf(),
        });
    }
    let mode = meta.permissions().mode() & 0o7777;
    // Sin comprobar el dueño: con el modo sin bits de grupo/otros, el archivo de otro usuario no se puede abrir (da Io).
    if mode & 0o077 != 0 {
        return Err(SecretsError::InsecurePermissions {
            path: path.to_path_buf(),
            mode,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const VALOR: &str = "sk-SECRETO-12345";

    fn archivo(contenido: &str, modo: u32) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tmp");
        let ruta = dir.path().join("secrets.toml");
        std::fs::write(&ruta, contenido).expect("escribir");
        std::fs::set_permissions(&ruta, std::fs::Permissions::from_mode(modo)).expect("chmod");
        (dir, ruta)
    }

    fn err(contenido: &str) -> String {
        let (_d, ruta) = archivo(contenido, 0o600);
        let e = Secrets::load(&ruta).expect_err("debía fallar").to_string();
        assert!(!e.contains(VALOR), "el mensaje filtra el valor: {e}");
        e
    }

    #[test]
    fn modo_600_carga_las_claves() {
        let (_d, ruta) = archivo(
            &format!("groq = \"{VALOR}\"\nai_studio = \"otra\"\n"),
            0o600,
        );
        let s = Secrets::load(&ruta).expect("carga");
        assert_eq!(s.get(ProviderKind::Groq).map(ApiKey::expose), Some(VALOR));
        assert_eq!(
            s.get(ProviderKind::AiStudio).map(ApiKey::expose),
            Some("otra")
        );
    }

    #[test]
    fn proveedor_sin_clave_es_none() {
        let (_d, ruta) = archivo(&format!("groq = \"{VALOR}\"\n"), 0o600);
        let s = Secrets::load(&ruta).expect("carga");
        assert!(s.get(ProviderKind::Nvidia).is_none());
    }

    #[test]
    fn archivo_vacio_carga_sin_claves() {
        let (_d, ruta) = archivo("", 0o600);
        let s = Secrets::load(&ruta).expect("carga");
        assert!(ProviderKind::ALL.iter().all(|k| s.get(*k).is_none()));
    }

    #[test]
    fn permisos_de_grupo_u_otros_son_error_sin_filtrar_valores() {
        for modo in [0o640, 0o644, 0o604] {
            let (_d, ruta) = archivo(&format!("groq = \"{VALOR}\"\n"), modo);
            let e = Secrets::load(&ruta).expect_err("inseguro").to_string();
            assert!(e.contains("permisos inseguros"), "modo {modo:o}: {e}");
            assert!(!e.contains(VALOR));
        }
    }

    #[test]
    fn archivo_inexistente_es_error_con_la_ruta() {
        let dir = tempfile::tempdir().expect("tmp");
        let ruta = dir.path().join("no-hay.toml");
        let e = Secrets::load(&ruta).expect_err("falta").to_string();
        assert!(e.contains("no-hay.toml"));
    }

    #[test]
    fn debug_de_apikey_imprime_asteriscos() {
        let k = ApiKey::new(VALOR.to_string());
        assert_eq!(format!("{k:?}"), "***");
    }

    #[test]
    fn nombre_desconocido_o_con_otras_mayusculas_lista_los_validos() {
        for nombre in ["IA_STUDIO", "Groq", "gemini"] {
            let e = err(&format!("{nombre} = \"{VALOR}\"\n"));
            assert!(e.contains(nombre), "debe nombrar `{nombre}`: {e}");
            for v in [
                "nvidia",
                "openrouter",
                "ai_studio",
                "vertex",
                "openai",
                "anthropic",
                "groq",
            ] {
                assert!(e.contains(v), "falta `{v}` en: {e}");
            }
        }
    }

    #[test]
    fn valor_sin_comillas_es_error_sin_mostrar_el_valor() {
        err(&format!("groq = {VALOR}\n"));
    }

    #[test]
    fn toml_invalido_es_error_sin_mostrar_el_valor() {
        err(&format!("groq = \"{VALOR}\n"));
        err(&format!("[[[ {VALOR}\n"));
    }

    #[test]
    fn cada_bit_de_grupo_u_otros_es_inseguro_y_devuelve_el_modo() {
        for modo in [0o010, 0o020, 0o040, 0o001, 0o002, 0o004, 0o660, 0o777] {
            let (_d, ruta) = archivo(&format!("groq = \"{VALOR}\"\n"), modo);
            let r = Secrets::load(&ruta);
            assert!(
                matches!(&r, Err(SecretsError::InsecurePermissions { mode, .. }) if *mode == modo),
                "modo {modo:o}: {r:?}"
            );
            assert!(!r.expect_err("inseguro").to_string().contains(VALOR));
        }
    }

    #[test]
    fn modos_solo_del_dueno_cargan() {
        for modo in [0o600, 0o400, 0o700] {
            let (_d, ruta) = archivo(&format!("groq = \"{VALOR}\"\n"), modo);
            let s = Secrets::load(&ruta).expect("carga");
            assert_eq!(s.get(ProviderKind::Groq).map(ApiKey::expose), Some(VALOR));
        }
    }

    #[test]
    fn el_modo_se_mira_antes_de_interpretar_el_contenido() {
        let (_d, ruta) = archivo("esto [[ no es toml", 0o644);
        assert!(matches!(
            Secrets::load(&ruta),
            Err(SecretsError::InsecurePermissions { .. })
        ));
    }

    #[test]
    fn valores_que_no_son_texto_son_invalid_sin_mostrar_el_valor() {
        for contenido in [
            "groq = 12345678\n",
            "groq = true\n",
            "groq = [\"x\"]\n",
            "[groq]\n",
        ] {
            let e = err(contenido);
            assert!(e.contains("no es un TOML válido"), "{contenido}: {e}");
            assert!(!e.contains("12345678"), "{e}");
        }
    }

    #[test]
    fn invalid_indica_la_linea_sin_citar_el_texto() {
        let (_d, ruta) = archivo(&format!("groq = \"bueno-1\"\nai_studio = {VALOR}\n"), 0o600);
        let r = Secrets::load(&ruta);
        assert!(
            matches!(&r, Err(SecretsError::Invalid { line: Some(2), .. })),
            "{r:?}"
        );
        let e = r.expect_err("inválido").to_string();
        assert!(e.contains("línea 2"), "{e}");
        assert!(!e.contains(VALOR), "{e}");
    }

    #[test]
    fn clave_vacia_con_espacios_o_con_control_es_error_que_nombra_el_proveedor() {
        for valor in [
            "",
            "   ",
            " sk-SECRETO-1",
            "sk-SECRETO-1 ",
            "sk-SECRETO\\n1",
            "sk-\\tSECRETO",
            "sk-SECRETO\\u0007",
        ] {
            let (_d, ruta) = archivo(&format!("groq = \"{valor}\"\n"), 0o600);
            let r = Secrets::load(&ruta);
            assert!(
                matches!(
                    &r,
                    Err(SecretsError::BadKeyValue {
                        provider: "groq",
                        ..
                    })
                ),
                "{valor:?}: {r:?}"
            );
            let e = r.expect_err("mala").to_string();
            assert!(e.contains("groq") && e.contains("secrets.toml"), "{e}");
            assert!(!e.contains("SECRETO"), "filtra el valor: {e}");
        }
    }

    #[test]
    fn una_carpeta_no_es_un_archivo_valido() {
        let dir = tempfile::tempdir().expect("tmp");
        assert!(matches!(
            Secrets::load(dir.path()),
            Err(SecretsError::NotAFile { .. })
        ));
    }

    #[test]
    fn archivo_de_64_kib_o_mas_es_invalid() {
        let grande = format!("# {}\n", "x".repeat(64 * 1024));
        let (_d, ruta) = archivo(&grande, 0o600);
        assert!(matches!(
            Secrets::load(&ruta),
            Err(SecretsError::Invalid { line: None, .. })
        ));
    }

    #[test]
    fn nombre_desconocido_se_muestra_escapado_y_recortado() {
        let e = err("\"una\\nlinea\" = \"x\"\n");
        assert!(!e.contains('\n'), "{e:?}");
        assert!(e.contains("una\\nlinea"), "{e}");

        let largo = "abcdefghij".repeat(4);
        let e = err(&format!("{largo} = \"x\"\n"));
        assert!(e.contains(&largo[..32]), "{e}");
        assert!(!e.contains(&largo[..33]), "{e}");
    }

    #[test]
    fn debug_de_secrets_no_muestra_las_claves() {
        let (_d, ruta) = archivo(&format!("groq = \"{VALOR}\"\n"), 0o600);
        let s = Secrets::load(&ruta).expect("carga");
        let d = format!("{s:?}");
        assert!(!d.contains(VALOR), "{d}");
        assert!(d.contains("***"), "{d}");
    }
}
