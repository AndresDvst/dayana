//! `secrets.toml`: una API key opcional por proveedor y las tres credenciales de Google Calendar
//! (`gcal_*`, F5-U05a). Se niega a cargar si los permisos no son seguros.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};

use toml::Spanned;

use crate::config::{
    ProviderKind, ReadError, line_at, line_note, read_small_file, toml_error_line,
};
use crate::fsutil::{FileAccess, Written, write_atomic};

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
    #[cfg(unix)]
    #[error("permisos inseguros en {} (modo {mode:o}): debe ser del usuario y sin acceso de grupo ni de otros (chmod 600)", path.display())]
    InsecurePermissions { path: PathBuf, mode: u32 },
    /// `name` es `None` si no parece un nombre (`[a-z_]{1,16}`): puede ser la clave, pegada a la
    /// izquierda del `=`, y entonces solo se da la línea.
    #[error("nombre de clave desconocido en {}{}: {}; válidos: {valid}", path.display(), line_note(.line), shown_name(.name))]
    UnknownKey {
        path: PathBuf,
        name: Option<String>,
        line: Option<usize>,
        valid: String,
    },
    #[error("la clave de `{provider}` en {} está vacía o tiene caracteres no válidos (solo letras y cifras ASCII y `._~+/=-`, sin espacios): vuelve a copiarla", path.display())]
    BadKeyValue {
        path: PathBuf,
        provider: &'static str,
    },
    #[error("{} no es un TOML válido de `nombre = \"clave\"` (valores entre comillas, como mucho 64 KiB){}", path.display(), line_note(.line))]
    Invalid { path: PathBuf, line: Option<usize> },
}

/// Nombres de las credenciales de Google Calendar en `secrets.toml`, en el orden de `render`.
const GCAL_NAMES: [&str; 3] = ["gcal_client_id", "gcal_secret", "gcal_refresh"];
/// Cuándo se conectó la cuenta (segundos Unix, MB-10a). No es un secreto: fuera de `keys()`.
const GCAL_SINCE: &str = "gcal_since";

/// Cliente OAuth de escritorio del usuario y su *refresh token* (ADR-33). `Debug` da `***`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleCreds {
    pub client_id: ApiKey,
    pub secret: ApiKey,
    pub refresh: ApiKey,
}

/// Cómo se guardan los bytes de `secrets` en el disco (W-04a, B1): `protect` al escribir y
/// `unprotect` al leer. Identidad en Unix (`secrets.toml` queda en claro, con modo 600) y DPAPI en
/// Windows. Un `unprotect` que falla es un error, nunca unas claves vacías; los errores del códec no
/// llevan los bytes.
pub(crate) struct Codec {
    pub(crate) protect: fn(&[u8]) -> io::Result<Vec<u8>>,
    pub(crate) unprotect: fn(&[u8]) -> io::Result<Vec<u8>>,
}

#[cfg(unix)]
fn identity(bytes: &[u8]) -> io::Result<Vec<u8>> {
    Ok(bytes.to_vec())
}

#[cfg(unix)]
const PLATFORM: Codec = Codec {
    protect: identity,
    unprotect: identity,
};

#[cfg(windows)]
const PLATFORM: Codec = Codec {
    protect: dayana_win32::dpapi_protect,
    unprotect: dayana_win32::dpapi_unprotect,
};

#[derive(Debug, Default)]
pub struct Secrets {
    keys: HashMap<ProviderKind, ApiKey>,
    /// `Some` solo con las tres `gcal_*`.
    google: Option<GoogleCreds>,
    /// Las `gcal_*` de un trío incompleto (en el orden de [`GCAL_NAMES`]): no activan Calendar, pero
    /// se reescriben tal cual al guardar otra clave, para no perderlas.
    gcal_partial: [Option<ApiKey>; 3],
    gcal_since: Option<u64>,
}

impl Secrets {
    /// Comprueba tipo de archivo y modo (sin bits de grupo/otros) ANTES de leer el contenido.
    pub fn load(path: &Path) -> Result<Secrets, SecretsError> {
        Secrets::load_with(path, &PLATFORM)
    }

    /// [`Secrets::load`] con el códec dado (las pruebas pasan dobles).
    pub(crate) fn load_with(path: &Path, codec: &Codec) -> Result<Secrets, SecretsError> {
        let invalid = |line| SecretsError::Invalid {
            path: path.to_path_buf(),
            line,
        };
        let bytes = read_small_file(
            path,
            |meta| check_mode(path, meta),
            |e| match e {
                ReadError::Io(source) => SecretsError::Io {
                    path: path.to_path_buf(),
                    source,
                },
                ReadError::NotAFile => SecretsError::NotAFile {
                    path: path.to_path_buf(),
                },
                ReadError::TooLarge => invalid(None),
            },
        )?;
        // `Other` y no el tipo del códec: un `NotFound` suyo pasaría por «no hay archivo» en `rewrite`.
        // Un archivo vacío no es un sobre del códec: DPAPI lo rechazaría y `save_key` quedaría bloqueado.
        let bytes = if bytes.is_empty() {
            bytes
        } else {
            (codec.unprotect)(&bytes).map_err(|e| SecretsError::Io {
                path: path.to_path_buf(),
                source: io::Error::other(format!("no se pudo desproteger el archivo: {e}")),
            })?
        };
        let text = String::from_utf8(bytes).map_err(|_| invalid(None))?;
        // Del error de toml solo se usa la línea: su mensaje cita un fragmento del texto, que puede ser una clave.
        let entries: BTreeMap<Spanned<String>, String> =
            toml::from_str(&text).map_err(|e| invalid(toml_error_line(&text, &e)))?;
        let mut secrets = Secrets::default();
        let mut gcal: [Option<ApiKey>; 3] = Default::default();
        for (name, value) in entries {
            let entry = name.get_ref().as_str();
            if entry == GCAL_SINCE {
                // CC-03, `.ok()` justificado (decisión 6 de MB-10a): una fecha que no es un número
                // solo deja la cuenta sin «desde»; no es un secreto ni activa nada.
                secrets.gcal_since = value.parse().ok();
                continue;
            }
            let kind = ProviderKind::ALL.into_iter().find(|k| k.name() == entry);
            let google = GCAL_NAMES.iter().position(|n| *n == entry);
            let shown = match (kind, google) {
                (Some(kind), _) => kind.name(),
                (None, Some(i)) => GCAL_NAMES[i],
                (None, None) => {
                    return Err(SecretsError::UnknownKey {
                        path: path.to_path_buf(),
                        line: line_at(&text, name.span().start),
                        name: Some(name.into_inner()).filter(|n| looks_like_name(n)),
                        valid: ProviderKind::ALL
                            .map(ProviderKind::name)
                            .into_iter()
                            .chain(GCAL_NAMES)
                            .chain([GCAL_SINCE])
                            .collect::<Vec<_>>()
                            .join(", "),
                    });
                }
            };
            // Sin `trim` silencioso: una clave mal copiada se avisa aquí, no como un 401 después.
            if !is_valid_key(&value) {
                return Err(SecretsError::BadKeyValue {
                    path: path.to_path_buf(),
                    provider: shown,
                });
            }
            match (kind, google) {
                (Some(kind), _) => secrets.set(kind, ApiKey::new(value)),
                (None, Some(i)) => gcal[i] = Some(ApiKey::new(value)),
                (None, None) => {}
            }
        }
        match gcal {
            [Some(client_id), Some(secret), Some(refresh)] => secrets.set_google(GoogleCreds {
                client_id,
                secret,
                refresh,
            }),
            // Un trío incompleto no activa Calendar; el demonio avisa (`has_partial_google`).
            partial => secrets.gcal_partial = partial,
        }
        Ok(secrets)
    }

    /// Todas las claves cargadas, también las `gcal_*`: el filtro del registro las sustituye por `***`.
    pub fn keys(&self) -> impl Iterator<Item = &ApiKey> {
        self.keys.values().chain(self.gcal().into_iter().flatten())
    }

    /// Las credenciales de Calendar, solo si están las tres (todo o nada).
    pub fn google(&self) -> Option<&GoogleCreds> {
        self.google.as_ref()
    }

    /// El cliente OAuth `(client_id, secret)`, con o sin `gcal_refresh`: para reconectar sin el JSON.
    pub fn google_client(&self) -> Option<(&ApiKey, &ApiKey)> {
        match (&self.google, &self.gcal_partial) {
            (Some(g), _) => Some((&g.client_id, &g.secret)),
            (None, [Some(id), Some(secret), _]) => Some((id, secret)),
            _ => None,
        }
    }

    /// `gcal_since`: cuándo se conectó la cuenta (segundos Unix).
    pub fn gcal_since(&self) -> Option<u64> {
        self.gcal_since
    }

    /// Falta una parte del cliente, o hay `gcal_refresh` sin el cliente entero: hay que avisar. El
    /// cliente solo (sin `gcal_refresh`) es la cuenta desconectada, no un fallo.
    pub fn has_partial_google(&self) -> bool {
        !matches!(self.gcal_partial, [Some(_), Some(_), None])
            && self.gcal_partial.iter().any(Option::is_some)
    }

    /// Pone (o cambia) las tres credenciales de Calendar. Conserva `gcal_since`.
    pub fn set_google(&mut self, creds: GoogleCreds) {
        self.google = Some(creds);
        self.gcal_partial = Default::default();
    }

    /// Las `gcal_*` que hay, completas o no, en el orden de [`GCAL_NAMES`].
    fn gcal(&self) -> [Option<&ApiKey>; 3] {
        match &self.google {
            Some(g) => [Some(&g.client_id), Some(&g.secret), Some(&g.refresh)],
            None => self.gcal_partial.each_ref().map(Option::as_ref),
        }
    }

    /// `None` si el proveedor no tiene clave (no es un error: el enrutador lo marca "sin clave").
    pub fn get(&self, kind: ProviderKind) -> Option<&ApiKey> {
        self.keys.get(&kind)
    }

    /// Pone (o cambia) la clave de `kind`.
    pub fn set(&mut self, kind: ProviderKind, key: ApiKey) {
        self.keys.insert(kind, key);
    }

    /// `secrets.toml` entero, `nombre = "clave"` en el orden de [`ProviderKind::ALL`] y después las
    /// `gcal_*`. Las comillas dobles bastan: una clave cargada o guardada solo tiene
    /// [`is_valid_key`], que no escapa.
    pub fn render(&self) -> String {
        let providers = ProviderKind::ALL
            .into_iter()
            .map(|kind| (kind.name(), self.keys.get(&kind)));
        providers
            .chain(GCAL_NAMES.into_iter().zip(self.gcal()))
            .filter_map(|(name, key)| Some(format!("{name} = \"{}\"\n", key?.expose())))
            .chain(self.gcal_since.map(|t| format!("{GCAL_SINCE} = \"{t}\"\n")))
            .collect()
    }
}

/// Por qué [`save_key`] no guardó. Ninguna variante lleva la clave ni otro valor del archivo.
#[derive(Debug, thiserror::Error)]
pub enum SaveKeyError {
    #[error(
        "la clave está vacía o tiene caracteres no válidos (solo letras y cifras ASCII y `._~+/=-`, sin espacios): vuelve a copiarla"
    )]
    BadKey,
    /// El `secrets.toml` que hay no se puede cargar (inválido, permisos inseguros…): no se toca.
    #[error(transparent)]
    Load(#[from] SecretsError),
    #[error("no se pudo escribir {}: {source}", path.display())]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// `true` si `key` puede ir en `secrets.toml`: no vacía y solo con los caracteres que admite la
/// carga (los que ni `Debug` ni JSON escapan).
pub fn is_valid_key(key: &str) -> bool {
    !key.is_empty() && key.chars().all(is_key_char)
}

/// Guarda la clave de `kind` en `secrets.toml` sin tocar las demás (la de `groq` la usa también
/// el Whisper aunque Groq no esté entre los proveedores). El archivo resultante queda en 600.
pub fn save_key(path: &Path, kind: ProviderKind, key: &str) -> Result<Written, SaveKeyError> {
    if !is_valid_key(key) {
        return Err(SaveKeyError::BadKey);
    }
    rewrite(path, |secrets| {
        secrets.set(kind, ApiKey::new(key.to_owned()))
    })
}

/// Guarda las tres credenciales de Google y `gcal_since = since` (cada *login*, MB-10a) en
/// `secrets.toml` sin tocar las demás entradas, en 600.
pub fn save_google_since(
    path: &Path,
    creds: GoogleCreds,
    since: u64,
) -> Result<Written, SaveKeyError> {
    check_google(&creds)?;
    rewrite(path, |secrets| {
        secrets.set_google(creds);
        secrets.gcal_since = Some(since);
    })
}

/// Desconecta la cuenta (§0.2.2 del plan de mejoras): borra `gcal_refresh` y `gcal_since` y conserva
/// el cliente y lo demás. Sin cuenta, deja el archivo igual; sin archivo, no crea ninguno.
pub fn remove_google(path: &Path) -> Result<Written, SaveKeyError> {
    // Otros fallos de `symlink_metadata` los da la carga de `rewrite`, con su texto.
    if matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(Written {
            dir_synced: true,
            unreadable: false,
            tmp_left: false,
        });
    }
    rewrite(path, |secrets| {
        if let Some(g) = secrets.google.take() {
            secrets.gcal_partial = [Some(g.client_id), Some(g.secret), None];
        }
        secrets.gcal_partial[2] = None;
        secrets.gcal_since = None;
    })
}

fn check_google(creds: &GoogleCreds) -> Result<(), SaveKeyError> {
    [&creds.client_id, &creds.secret, &creds.refresh]
        .iter()
        .all(|k| is_valid_key(&k.0))
        .then_some(())
        .ok_or(SaveKeyError::BadKey)
}

/// Carga **todo** `path` (si no existe, vacío), aplica `change` y lo escribe de golpe en 600. Un
/// archivo que no carga (inválido o con permisos inseguros) da error y no se escribe: no se pierde
/// ninguna clave. El temporal se vuelve a cargar antes de reemplazar el original.
fn rewrite(path: &Path, change: impl FnOnce(&mut Secrets)) -> Result<Written, SaveKeyError> {
    rewrite_with(path, &PLATFORM, change)
}

/// [`rewrite`] con el códec dado: lo que se escribe pasa por `protect`, y el temporal se vuelve a
/// cargar con el mismo códec antes de reemplazar.
fn rewrite_with(
    path: &Path,
    codec: &Codec,
    change: impl FnOnce(&mut Secrets),
) -> Result<Written, SaveKeyError> {
    let mut secrets = match Secrets::load_with(path, codec) {
        Ok(secrets) => secrets,
        Err(SecretsError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            Secrets::default()
        }
        Err(e) => return Err(e.into()),
    };
    change(&mut secrets);
    let text = secrets.render();
    let write_err = |source| SaveKeyError::Write {
        path: path.to_path_buf(),
        source,
    };
    let protected = (codec.protect)(text.as_bytes()).map_err(write_err)?;
    write_atomic(path, &protected, FileAccess::Private, |tmp| {
        // El mensaje de `SecretsError` no lleva valores: puede ir en el `io::Error`.
        let written =
            Secrets::load_with(tmp, codec).map_err(|e| std::io::Error::other(e.to_string()))?;
        // Las mismas claves que se querían (las de antes con el cambio), ni una más ni una menos.
        let same = ProviderKind::ALL
            .into_iter()
            .all(|kind| written.get(kind) == secrets.get(kind))
            && written.gcal() == secrets.gcal()
            && written.gcal_since == secrets.gcal_since;
        if same {
            Ok(())
        } else {
            Err(std::io::Error::other(
                "el secrets.toml escrito no tiene las claves esperadas",
            ))
        }
    })
    .map_err(write_err)
}

/// Solo `[a-z_]{1,16}`, la forma de los nombres válidos: algo distinto puede ser una clave.
fn looks_like_name(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

fn shown_name(name: &Option<String>) -> String {
    match name {
        Some(name) => format!("`{name}`"),
        None => "nombre ilegible (¿pegaste la clave a la izquierda del `=`?)".to_owned(),
    }
}

/// ASCII visible que ni `Debug` ni JSON escapan (salvo `/`, ver `openai_compat/http.rs`): así
/// la sustitución textual por `***` del registro y de los errores HTTP siempre encuentra la clave.
fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._~+/=-".contains(c)
}

/// En Windows no hay modo: el archivo nace con la DACL privada y los bytes van con DPAPI (ADR-67).
/// La ACL de un archivo que ya existe no se lee hasta W-04c (D-95).
#[cfg(windows)]
fn check_mode(_path: &Path, _meta: &Metadata) -> Result<(), SecretsError> {
    Ok(())
}

#[cfg(unix)]
fn check_mode(path: &Path, meta: &Metadata) -> Result<(), SecretsError> {
    use std::os::unix::fs::PermissionsExt;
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

// Las pruebas de modos (`chmod`) llevan `cfg(unix)`; el resto, y las del códec en `codec_tests`, corren en todas partes.
// clippy solo reconoce `cfg(test)` a secas para `allow-expect-in-tests`.
#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    const VALOR: &str = "sk-SECRETO-12345";

    // En Windows no hay modo (ADR-67): el archivo se queda con la DACL de la carpeta.
    #[cfg_attr(windows, allow(unused_variables))]
    fn archivo(contenido: &str, modo: u32) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tmp");
        let ruta = dir.path().join("secrets.toml");
        std::fs::write(&ruta, contenido).expect("escribir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ruta, std::fs::Permissions::from_mode(modo)).expect("chmod");
        }
        (dir, ruta)
    }

    // `Secrets::load` en Windows pasa por DPAPI y estos archivos van en claro: se carga con la identidad.
    // `PLATFORM` (DPAPI) se prueba en `codec_tests` y en `settings_write`.
    fn cargar(ruta: &Path) -> Result<Secrets, SecretsError> {
        #[cfg(unix)]
        return Secrets::load(ruta);
        #[cfg(windows)]
        Secrets::load_with(
            ruta,
            &Codec {
                protect: |b| Ok(b.to_vec()),
                unprotect: |b| Ok(b.to_vec()),
            },
        )
    }

    fn err(contenido: &str) -> String {
        let (_d, ruta) = archivo(contenido, 0o600);
        let e = cargar(&ruta).expect_err("debía fallar").to_string();
        assert!(!e.contains(VALOR), "el mensaje filtra el valor: {e}");
        e
    }

    #[test]
    fn modo_600_carga_las_claves() {
        let (_d, ruta) = archivo(
            &format!("groq = \"{VALOR}\"\nai_studio = \"otra\"\n"),
            0o600,
        );
        let s = cargar(&ruta).expect("carga");
        assert_eq!(s.get(ProviderKind::Groq).map(ApiKey::expose), Some(VALOR));
        assert_eq!(
            s.get(ProviderKind::AiStudio).map(ApiKey::expose),
            Some("otra")
        );
    }

    #[test]
    fn proveedor_sin_clave_es_none() {
        let (_d, ruta) = archivo(&format!("groq = \"{VALOR}\"\n"), 0o600);
        let s = cargar(&ruta).expect("carga");
        assert!(s.get(ProviderKind::Nvidia).is_none());
    }

    #[test]
    fn archivo_vacio_carga_sin_claves() {
        let (_d, ruta) = archivo("", 0o600);
        let s = cargar(&ruta).expect("carga");
        assert!(ProviderKind::ALL.iter().all(|k| s.get(*k).is_none()));
    }

    #[cfg(unix)]
    #[test]
    fn permisos_de_grupo_u_otros_son_error_sin_filtrar_valores() {
        for modo in [0o640, 0o644, 0o604] {
            let (_d, ruta) = archivo(&format!("groq = \"{VALOR}\"\n"), modo);
            let e = cargar(&ruta).expect_err("inseguro").to_string();
            assert!(e.contains("permisos inseguros"), "modo {modo:o}: {e}");
            assert!(!e.contains(VALOR));
        }
    }

    #[test]
    fn archivo_inexistente_es_error_con_la_ruta() {
        let dir = tempfile::tempdir().expect("tmp");
        let ruta = dir.path().join("no-hay.toml");
        let e = cargar(&ruta).expect_err("falta").to_string();
        assert!(e.contains("no-hay.toml"));
    }

    #[test]
    fn debug_de_apikey_imprime_asteriscos() {
        let k = ApiKey::new(VALOR.to_string());
        assert_eq!(format!("{k:?}"), "***");
    }

    #[test]
    fn nombre_desconocido_lista_los_validos_y_solo_muestra_los_que_parecen_nombres() {
        for (nombre, visible) in [
            ("gemini", true),
            ("ia_studio_", true),
            ("IA_STUDIO", false),
            ("Groq", false),
        ] {
            let e = err(&format!("groq = \"bueno\"\n{nombre} = \"{VALOR}\"\n"));
            assert_eq!(e.contains(nombre), visible, "`{nombre}`: {e}");
            assert_eq!(e.contains("nombre ilegible"), !visible, "`{nombre}`: {e}");
            assert!(e.contains("línea 2"), "{e}");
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

    #[cfg(unix)]
    #[test]
    fn cada_bit_de_grupo_u_otros_es_inseguro_y_devuelve_el_modo() {
        for modo in [0o010, 0o020, 0o040, 0o001, 0o002, 0o004, 0o660, 0o777] {
            let (_d, ruta) = archivo(&format!("groq = \"{VALOR}\"\n"), modo);
            let r = cargar(&ruta);
            assert!(
                matches!(&r, Err(SecretsError::InsecurePermissions { mode, .. }) if *mode == modo),
                "modo {modo:o}: {r:?}"
            );
            assert!(!r.expect_err("inseguro").to_string().contains(VALOR));
        }
    }

    #[cfg(unix)]
    #[test]
    fn modos_solo_del_dueno_cargan() {
        for modo in [0o600, 0o400, 0o700] {
            let (_d, ruta) = archivo(&format!("groq = \"{VALOR}\"\n"), modo);
            let s = cargar(&ruta).expect("carga");
            assert_eq!(s.get(ProviderKind::Groq).map(ApiKey::expose), Some(VALOR));
        }
    }

    #[cfg(unix)]
    #[test]
    fn el_modo_se_mira_antes_de_interpretar_el_contenido() {
        let (_d, ruta) = archivo("esto [[ no es toml", 0o644);
        assert!(matches!(
            cargar(&ruta),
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
        let r = cargar(&ruta);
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
            let r = cargar(&ruta);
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
            cargar(dir.path()),
            Err(SecretsError::NotAFile { .. })
        ));
    }

    #[test]
    fn archivo_de_64_kib_o_mas_es_invalid() {
        let grande = format!("# {}\n", "x".repeat(64 * 1024));
        let (_d, ruta) = archivo(&grande, 0o600);
        assert!(matches!(
            cargar(&ruta),
            Err(SecretsError::Invalid { line: None, .. })
        ));
    }

    #[test]
    fn una_clave_pegada_como_nombre_no_sale_en_el_error() {
        // Con la forma de una clave real (TOML admite `-` en un nombre sin comillas), y entre
        // comillas con caracteres que no lo son.
        for nombre in [
            "sk-or-v1-0123456789abcdef0123456789abcdef",
            "AIzaSyFAKE0123456789",
            "\"gsk_FAKE 0123456789\"",
            "\"una\\nlinea\"",
        ] {
            let e = err(&format!("{nombre} = \"x\"\n"));
            let crudo = nombre.trim_matches('"');
            assert!(!e.contains(&crudo[..6]), "filtra el nombre `{nombre}`: {e}");
            assert!(
                e.contains("nombre ilegible") && e.contains("línea 1"),
                "{e}"
            );
            assert!(!e.contains('\n'), "{e:?}");
        }
    }

    #[test]
    fn un_nombre_de_17_letras_ya_no_se_muestra() {
        let e = err("abcdefghijklmnop = \"x\"\n");
        assert!(e.contains("`abcdefghijklmnop`"), "16 letras: {e}");
        let e = err("abcdefghijklmnopq = \"x\"\n");
        assert!(!e.contains("abcdefghijklmnop"), "17 letras: {e}");
        assert!(e.contains("nombre ilegible"), "{e}");
    }

    #[test]
    fn la_clave_solo_admite_ascii_visible_seguro() {
        // En TOML: `\"` es una comilla, `\\` una barra invertida y `\t` un tabulador.
        for valor in [
            "sk-a\\\"b",
            "sk-a\\\\b",
            "sk-a b",
            "sk-añb",
            "sk-a\\tb",
            "sk-a€b",
        ] {
            let (_d, ruta) = archivo(&format!("groq = \"{valor}\"\n"), 0o600);
            let r = cargar(&ruta);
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
            assert!(!r.expect_err("mala").to_string().contains("sk-a"));
        }
    }

    #[test]
    fn las_claves_con_la_forma_de_los_proveedores_son_validas() {
        let claves = [
            ("ai_studio", "AIzaSyD-fake_Key0123456789abcdefghijklm"),
            ("groq", "gsk_FAKEabcdef0123456789ABCDEFghijkl"),
            ("openrouter", "sk-or-v1-0123456789abcdef0123456789abcdef"),
            ("nvidia", "nvapi-FAKE_abc-0123456789xyz"),
            ("anthropic", "sk-ant-api03-FAKE_abc-0123456789-xyzAA"),
            ("vertex", "AQ.Ab8RN6FAKE_key-0123.456789/abc+def=="),
            ("openai", "sk-proj-FAKE~abc_0123456789"),
        ];
        let texto: String = claves
            .iter()
            .map(|(n, v)| format!("{n} = \"{v}\"\n"))
            .collect();
        let (_d, ruta) = archivo(&texto, 0o600);
        let s = cargar(&ruta).expect("carga");
        for (nombre, valor) in claves {
            let kind = ProviderKind::ALL
                .into_iter()
                .find(|k| k.name() == nombre)
                .expect("proveedor");
            assert_eq!(s.get(kind).map(ApiKey::expose), Some(valor), "{nombre}");
        }
    }

    #[test]
    fn debug_de_secrets_no_muestra_las_claves() {
        let (_d, ruta) = archivo(&format!("groq = \"{VALOR}\"\n"), 0o600);
        let s = cargar(&ruta).expect("carga");
        let d = format!("{s:?}");
        assert!(!d.contains(VALOR), "{d}");
        assert!(d.contains("***"), "{d}");
    }
}

/// W-04a: el códec `protect`/`unprotect` de `secrets` (identidad en Linux, DPAPI en Windows). Aquí se
/// prueba con dobles, así que corren en la G1 de Linux y en Wine: un `unprotect` que falla es `Err`
/// (nunca claves vacías), los bytes de disco no llevan la clave en claro y ningún error la cita.
#[cfg(test)]
mod codec_tests {
    use super::*;
    use std::io;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const KEY: &str = "sk-SECRETO-12345";

    fn xor(bytes: &[u8]) -> io::Result<Vec<u8>> {
        Ok(bytes.iter().map(|b| b ^ 0x5A).collect())
    }

    /// Otro «cifrado»: lo que protege `xor` no lo deshace este.
    fn other_xor(bytes: &[u8]) -> io::Result<Vec<u8>> {
        Ok(bytes.iter().map(|b| b ^ 0x33).collect())
    }

    fn broken(_: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::Error::other("el códec falló"))
    }

    const XOR: Codec = Codec {
        protect: xor,
        unprotect: xor,
    };

    fn set_groq(secrets: &mut Secrets) {
        secrets.set(ProviderKind::Groq, ApiKey::new(KEY.to_owned()));
    }

    fn set_other(secrets: &mut Secrets) {
        secrets.set(ProviderKind::AiStudio, ApiKey::new("otra".to_owned()));
    }

    fn leaks(bytes: &[u8]) -> bool {
        bytes.windows(KEY.len()).any(|w| w == KEY.as_bytes())
    }

    /// Ni el `Display` ni el `Debug` del error citan la clave ni su nombre pegado.
    fn assert_no_key<E: fmt::Display + fmt::Debug>(e: &E) {
        for shown in [e.to_string(), format!("{e:?}")] {
            assert!(
                !shown.contains("SECRETO"),
                "el error filtra la clave: {shown}"
            );
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("leer la carpeta")
            .map(|e| {
                e.expect("entrada")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    /// Deja en `secrets.toml` el texto ya protegido con `xor`, con el modo que `load_with` exige en Unix.
    fn sealed(dir: &Path, plain: &str) -> PathBuf {
        let path = dir.join("secrets.toml");
        std::fs::write(&path, xor(plain.as_bytes()).expect("xor")).expect("escribir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        }
        path
    }

    #[test]
    fn a_failing_unprotect_is_an_error_not_empty_secrets() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = sealed(dir.path(), &format!("groq = \"{KEY}\"\n"));
        let r = Secrets::load_with(
            &path,
            &Codec {
                protect: xor,
                unprotect: broken,
            },
        );
        let e = r.expect_err("un unprotect que falla no puede dar un Secrets");
        assert_no_key(&e);
        // Un NotFound pasaría por «no hay archivo» en `rewrite_with` y se sobrescribirían las claves.
        assert!(
            !matches!(&e, SecretsError::Io { source, .. } if source.kind() == io::ErrorKind::NotFound),
            "el fallo del códec no puede parecer un archivo ausente: {e:?}"
        );
        // El mismo archivo con un códec sano sí carga: el fallo era del códec, no del archivo.
        let s = Secrets::load_with(&path, &XOR).expect("carga con el códec sano");
        assert_eq!(s.get(ProviderKind::Groq).map(ApiKey::expose), Some(KEY));
    }

    #[test]
    fn content_that_is_invalid_after_unprotect_never_shows_the_key() {
        // La entrada mala va en la línea 2: así se ve que el error sale del contenido ya
        // desprotegido y no de los bytes cifrados (que son una sola línea).
        type Is = fn(&SecretsError) -> bool;
        let cases: [(String, Is); 5] = [
            (format!("ai_studio = \"bueno-1\"\ngroq = \"{KEY}\n"), |e| {
                matches!(e, SecretsError::Invalid { line: Some(2), .. })
            }),
            (format!("ai_studio = \"bueno-1\"\ngroq = {KEY}\n"), |e| {
                matches!(e, SecretsError::Invalid { line: Some(2), .. })
            }),
            (format!("groq = \"{KEY} con espacio\"\n"), |e| {
                matches!(
                    e,
                    SecretsError::BadKeyValue {
                        provider: "groq",
                        ..
                    }
                )
            }),
            (format!("ai_studio = \"bueno-1\"\n{KEY} = \"x\"\n"), |e| {
                matches!(
                    e,
                    SecretsError::UnknownKey {
                        name: None,
                        line: Some(2),
                        ..
                    }
                )
            }),
            (
                format!("gemini = \"{KEY}\"\n"),
                |e| matches!(e, SecretsError::UnknownKey { name: Some(n), .. } if n == "gemini"),
            ),
        ];
        let dir = tempfile::tempdir().expect("tmp");
        for (plain, expected) in cases {
            let path = sealed(dir.path(), &plain);
            let e = Secrets::load_with(&path, &XOR).expect_err(&plain);
            assert!(expected(&e), "{plain:?}: {e:?}");
            assert_no_key(&e);
        }
    }

    #[test]
    fn rewrite_with_writes_protected_bytes_and_load_with_recovers_the_keys() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("secrets.toml");
        rewrite_with(&path, &XOR, set_groq).expect("guardar");
        let on_disk = std::fs::read(&path).expect("leer");
        assert!(!on_disk.is_empty());
        assert!(!leaks(&on_disk), "la clave está en claro en el disco");
        let s = Secrets::load_with(&path, &XOR).expect("cargar");
        assert_eq!(s.get(ProviderKind::Groq).map(ApiKey::expose), Some(KEY));
        // Un segundo guardado carga lo de antes con el mismo códec y no pierde la primera clave.
        rewrite_with(&path, &XOR, set_other).expect("guardar otra");
        let on_disk = std::fs::read(&path).expect("leer");
        assert!(!leaks(&on_disk));
        let s = Secrets::load_with(&path, &XOR).expect("cargar");
        assert_eq!(s.get(ProviderKind::Groq).map(ApiKey::expose), Some(KEY));
        assert_eq!(
            s.get(ProviderKind::AiStudio).map(ApiKey::expose),
            Some("otra")
        );
        assert_eq!(names(dir.path()), ["secrets.toml"], "queda algún temporal");
    }

    #[test]
    fn a_failing_protect_is_an_error_and_keeps_the_previous_file() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("secrets.toml");
        rewrite_with(&path, &XOR, set_groq).expect("guardar");
        let before = std::fs::read(&path).expect("leer");
        let r = rewrite_with(
            &path,
            &Codec {
                protect: broken,
                unprotect: xor,
            },
            set_other,
        );
        let e = r.expect_err("un protect que falla no puede guardar");
        assert_no_key(&e);
        assert_eq!(std::fs::read(&path).expect("leer"), before);
        assert_eq!(names(dir.path()), ["secrets.toml"], "queda algún temporal");
    }

    /// Falla solo con el archivo sellado por `xor` (empieza por `groq`); lo que sella `other_xor`
    /// (el temporal del gancho) sí lo desprotege. Así, si un fallo de lectura se tomara por
    /// «no hay archivo», el gancho no lo atraparía y se perderían las claves.
    fn rejects_the_old_seal(bytes: &[u8]) -> io::Result<Vec<u8>> {
        if bytes.first() == Some(&(b'g' ^ 0x5A)) {
            return Err(io::Error::other("el códec falló"));
        }
        other_xor(bytes)
    }

    #[test]
    fn a_failing_unprotect_in_rewrite_never_touches_the_previous_file() {
        let codecs = [
            Codec {
                protect: xor,
                unprotect: broken,
            },
            Codec {
                protect: other_xor,
                unprotect: rejects_the_old_seal,
            },
        ];
        for codec in codecs {
            let dir = tempfile::tempdir().expect("tmp");
            let path = sealed(dir.path(), &format!("groq = \"{KEY}\"\n"));
            let before = std::fs::read(&path).expect("leer");
            let r = rewrite_with(&path, &codec, set_other);
            assert_no_key(&r.expect_err("no se puede reescribir lo que no se pudo leer"));
            assert_eq!(std::fs::read(&path).expect("leer"), before);
            assert_eq!(
                names(dir.path()),
                ["secrets.toml"],
                "no debe quedar ningún temporal"
            );
        }
    }

    #[test]
    fn an_empty_file_skips_the_codec_and_can_be_overwritten() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("secrets.toml");
        std::fs::write(&path, b"").expect("escribir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        }
        let broken_codec = Codec {
            protect: xor,
            unprotect: broken,
        };
        let s = Secrets::load_with(&path, &broken_codec).expect("vacío = sin claves");
        assert!(s.get(ProviderKind::Groq).is_none());
        rewrite_with(&path, &XOR, set_groq).expect("guardar sobre el vacío");
        let s = Secrets::load_with(&path, &XOR).expect("recargar");
        assert_eq!(s.get(ProviderKind::Groq).map(ApiKey::expose), Some(KEY));
    }

    #[test]
    fn the_hook_reloads_the_temp_with_the_codec_and_a_failure_replaces_nothing() {
        // Sin archivo previo, la carga inicial no llama a `unprotect`: solo falla el gancho.
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("secrets.toml");
        let r = rewrite_with(
            &path,
            &Codec {
                protect: xor,
                unprotect: broken,
            },
            set_groq,
        );
        assert_no_key(&r.expect_err("el gancho debe fallar"));
        assert!(!path.exists(), "se reemplazó pese al fallo del gancho");
        assert!(names(dir.path()).is_empty(), "queda el temporal");
    }

    /// Cuenta las llamadas de `flaky`: solo la primera sale bien.
    static CALLS: AtomicUsize = AtomicUsize::new(0);

    fn flaky(bytes: &[u8]) -> io::Result<Vec<u8>> {
        if CALLS.fetch_add(1, Ordering::SeqCst) == 0 {
            xor(bytes)
        } else {
            broken(bytes)
        }
    }

    #[test]
    fn a_failing_hook_keeps_the_previous_file() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = sealed(dir.path(), &format!("groq = \"{KEY}\"\n"));
        let before = std::fs::read(&path).expect("leer");
        CALLS.store(0, Ordering::SeqCst);
        // Llamada 1: la carga del archivo de antes. Llamada 2: el gancho sobre el temporal.
        let r = rewrite_with(
            &path,
            &Codec {
                protect: xor,
                unprotect: flaky,
            },
            set_other,
        );
        assert_no_key(&r.expect_err("el gancho debe fallar"));
        assert_eq!(CALLS.load(Ordering::SeqCst), 2, "el gancho no usó el códec");
        assert_eq!(std::fs::read(&path).expect("leer"), before);
        assert_eq!(names(dir.path()), ["secrets.toml"], "queda algún temporal");
    }

    #[test]
    fn a_codec_that_does_not_round_trip_replaces_nothing() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("secrets.toml");
        let r = rewrite_with(
            &path,
            &Codec {
                protect: xor,
                unprotect: other_xor,
            },
            set_groq,
        );
        assert_no_key(&r.expect_err("lo escrito no se puede releer"));
        assert!(!path.exists());
        assert!(names(dir.path()).is_empty(), "queda el temporal");
    }
}
