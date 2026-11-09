//! `config.toml`: solo `[[providers]]` en F1 (arquitectura §6.5).

use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Tope de lectura de `config.toml` y `secrets.toml`: uno real ocupa unos cientos de bytes.
pub(crate) const MAX_FILE_LEN: u64 = 64 * 1024;

/// Proveedores soportados; el nombre serde es el de `config.toml` y `secrets.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Nvidia,
    #[serde(rename = "openrouter")]
    OpenRouter,
    AiStudio,
    Vertex,
    #[serde(rename = "openai")]
    OpenAi,
    Anthropic,
    Groq,
}

impl ProviderKind {
    /// Todos los proveedores, en el orden de la documentación.
    pub const ALL: [ProviderKind; 7] = [
        ProviderKind::Nvidia,
        ProviderKind::OpenRouter,
        ProviderKind::AiStudio,
        ProviderKind::Vertex,
        ProviderKind::OpenAi,
        ProviderKind::Anthropic,
        ProviderKind::Groq,
    ];

    /// Nombre en minúsculas (`ai_studio`, `openrouter`...).
    pub fn name(self) -> &'static str {
        match self {
            ProviderKind::Nvidia => "nvidia",
            ProviderKind::OpenRouter => "openrouter",
            ProviderKind::AiStudio => "ai_studio",
            ProviderKind::Vertex => "vertex",
            ProviderKind::OpenAi => "openai",
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::Groq => "groq",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub model: String,
    #[serde(default)]
    pub images: bool,
    /// Solo Vertex, que lo exige junto con `location`.
    pub project: Option<String>,
    /// Solo Vertex, que lo exige junto con `project`.
    pub location: Option<String>,
}

/// Solo se construye con [`Config::parse`], así que siempre está validada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    providers: Vec<ProviderConfig>,
}

/// Forma del archivo antes de validar; privada para que nadie se salte la validación.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    providers: Vec<ProviderConfig>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("no se pudo leer {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{} no es un archivo normal (¿una carpeta o un FIFO?)", path.display())]
    NotAFile { path: PathBuf },
    #[error("{} ocupa 64 KiB o más: no parece un config.toml", path.display())]
    TooLarge { path: PathBuf },
    /// TOML inválido, campo desconocido o `kind` desconocido. Solo la línea: el mensaje de
    /// toml/serde cita el valor o el nombre del campo, y podría ser una clave pegada por error.
    #[error("config.toml inválido{}: formato o valor no válido (campos válidos: kind, model, images, project, location)", line_note(.line))]
    Parse { line: Option<usize> },
    #[error("debe haber entre 1 y 3 proveedores, hay {0}")]
    ProviderCount(usize),
    #[error("el proveedor {index} ({kind}) tiene `model` vacío")]
    EmptyModel { index: usize, kind: &'static str },
    #[error("el proveedor {index} (vertex) necesita `project` y `location`, los dos no vacíos")]
    VertexIncomplete { index: usize },
    #[error(
        "el proveedor {index} (vertex) tiene `{field}` con caracteres no válidos: solo minúsculas, cifras y `{signs}`, y empieza por minúscula o cifra"
    )]
    VertexInvalidChars {
        index: usize,
        field: &'static str,
        signs: &'static str,
    },
    #[error("el proveedor {index} ({kind}) no admite `project` ni `location`: son solo de vertex")]
    VertexOnlyField { index: usize, kind: &'static str },
}

impl Config {
    /// Parsea y valida el contenido de un `config.toml`.
    pub fn parse(text: &str) -> Result<Config, ConfigError> {
        let raw: RawConfig = toml::from_str(text).map_err(|e| ConfigError::Parse {
            line: toml_error_line(text, &e),
        })?;
        let config = Config {
            providers: raw.providers,
        };
        if !(1..=3).contains(&config.providers.len()) {
            return Err(ConfigError::ProviderCount(config.providers.len()));
        }
        for (i, p) in config.providers.iter().enumerate() {
            // Desde 1, como cuenta el usuario las entradas del archivo.
            let index = i + 1;
            let kind = p.kind.name();
            if p.model.trim().is_empty() {
                return Err(ConfigError::EmptyModel { index, kind });
            }
            if p.kind != ProviderKind::Vertex {
                if p.project.is_some() || p.location.is_some() {
                    return Err(ConfigError::VertexOnlyField { index, kind });
                }
                continue;
            }
            let filled = |v: &str| !v.trim().is_empty();
            match (p.project.as_deref(), p.location.as_deref()) {
                (Some(project), Some(location)) if filled(project) && filled(location) => {
                    // Van en la URL de Vertex (`/projects/{project}/locations/{location}`).
                    check_vertex_chars(index, "project", project, ".:-")?;
                    check_vertex_chars(index, "location", location, "-")?;
                }
                _ => return Err(ConfigError::VertexIncomplete { index }),
            }
        }
        Ok(config)
    }

    /// De 1 a 3 entradas, en orden de prioridad.
    pub fn providers(&self) -> &[ProviderConfig] {
        &self.providers
    }

    /// Lee el archivo (normal y de menos de 64 KiB) y lo valida con [`Config::parse`].
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let path_buf = || path.to_path_buf();
        let bytes = read_small_file(
            path,
            |_| Ok(()),
            |e| match e {
                ReadError::Io(source) => ConfigError::Io {
                    path: path_buf(),
                    source,
                },
                ReadError::NotAFile => ConfigError::NotAFile { path: path_buf() },
                ReadError::TooLarge => ConfigError::TooLarge { path: path_buf() },
            },
        )?;
        let text = String::from_utf8(bytes).map_err(|_| ConfigError::Parse { line: None })?;
        Config::parse(&text)
    }
}

fn check_vertex_chars(
    index: usize,
    field: &'static str,
    value: &str,
    signs: &'static str,
) -> Result<(), ConfigError> {
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    // Empezar por un signo permitiría `.` o `..`, que cambian la ruta de la URL.
    if value.starts_with(alnum) && value.chars().all(|c| alnum(c) || signs.contains(c)) {
        Ok(())
    } else {
        Err(ConfigError::VertexInvalidChars {
            index,
            field,
            signs,
        })
    }
}

/// Por qué [`read_small_file`] no leyó el archivo.
pub(crate) enum ReadError {
    Io(io::Error),
    NotAFile,
    TooLarge,
}

/// Lee un archivo normal (ni carpeta, ni FIFO, ni dispositivo) de menos de [`MAX_FILE_LEN`]
/// bytes. El tipo y `check` se miran antes de abrir, porque `open` se queda bloqueado en un
/// FIFO, y otra vez sobre el archivo ya abierto, que es el que se lee de verdad.
pub(crate) fn read_small_file<E>(
    path: &Path,
    check: impl Fn(&Metadata) -> Result<(), E>,
    fail: impl Fn(ReadError) -> E,
) -> Result<Vec<u8>, E> {
    let checked = |meta: io::Result<Metadata>| {
        let meta = meta.map_err(|e| fail(ReadError::Io(e)))?;
        if !meta.is_file() {
            return Err(fail(ReadError::NotAFile));
        }
        check(&meta)
    };
    // shortcut: queda una carrera entre metadata y open, aceptable porque el atacante sería el mismo usuario; O_NONBLOCK si algún día se usa libc.
    checked(std::fs::metadata(path))?;
    let file = File::open(path).map_err(|e| fail(ReadError::Io(e)))?;
    checked(file.metadata())?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_LEN)
        .read_to_end(&mut bytes)
        .map_err(|e| fail(ReadError::Io(e)))?;
    if bytes.len() as u64 >= MAX_FILE_LEN {
        return Err(fail(ReadError::TooLarge));
    }
    Ok(bytes)
}

/// Línea (desde 1) donde toml sitúa el error, sin citar el texto.
pub(crate) fn toml_error_line(text: &str, error: &toml::de::Error) -> Option<usize> {
    line_at(text, error.span()?.start)
}

/// Línea (desde 1) del byte `offset` de `text`.
pub(crate) fn line_at(text: &str, offset: usize) -> Option<usize> {
    let before = text.as_bytes().get(..offset)?;
    Some(before.iter().filter(|b| **b == b'\n').count() + 1)
}

pub(crate) fn line_note(line: &Option<usize>) -> String {
    line.map_or_else(String::new, |n| format!(" (línea {n})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prov(kind: &str) -> String {
        format!("[[providers]]\nkind = \"{kind}\"\nmodel = \"m-{kind}\"\n")
    }

    fn err(text: &str) -> String {
        Config::parse(text).expect_err("debía fallar").to_string()
    }

    #[test]
    fn carga_1_2_y_3_proveedores_conservando_el_orden() {
        let orden = ["groq", "ai_studio", "openrouter"];
        for n in 1..=3 {
            let texto: String = orden[..n].iter().map(|k| prov(k)).collect();
            let c = Config::parse(&texto).expect("válida");
            assert_eq!(c.providers().len(), n);
            let esperados = [
                ProviderKind::Groq,
                ProviderKind::AiStudio,
                ProviderKind::OpenRouter,
            ];
            for (p, e) in c.providers().iter().zip(esperados) {
                assert_eq!(p.kind, e);
            }
        }
    }

    #[test]
    fn images_es_false_por_defecto_y_se_respeta_si_se_indica() {
        let c = Config::parse(&format!(
            "{}images = true\n{}",
            prov("groq"),
            prov("nvidia")
        ))
        .expect("válida");
        assert!(c.providers()[0].images);
        assert!(!c.providers()[1].images);
    }

    #[test]
    fn los_siete_nombres_de_kind_son_validos() {
        for k in ProviderKind::ALL {
            let texto = if k == ProviderKind::Vertex {
                format!("{}project = \"p\"\nlocation = \"l\"\n", prov(k.name()))
            } else {
                prov(k.name())
            };
            let c = Config::parse(&texto).expect("válida");
            assert_eq!(c.providers()[0].kind, k);
        }
        assert_eq!(ProviderKind::AiStudio.name(), "ai_studio");
    }

    #[test]
    fn cero_proveedores_es_error() {
        assert!(err("providers = []\n").contains("entre 1 y 3"));
    }

    #[test]
    fn cuatro_proveedores_es_error() {
        let texto: String = ["groq", "nvidia", "openai", "anthropic"]
            .iter()
            .map(|k| prov(k))
            .collect();
        assert!(err(&texto).contains("entre 1 y 3"));
    }

    #[test]
    fn campo_desconocido_es_error_y_da_su_linea() {
        let texto = format!("{}colour = \"rojo\"\n", prov("groq"));
        assert!(err(&texto).contains("línea 4"));
    }

    #[test]
    fn seccion_de_nivel_superior_desconocida_es_error() {
        let texto = format!("{}\n[voice]\nwake_threshold = 0.5\n", prov("groq"));
        assert!(matches!(
            Config::parse(&texto),
            Err(ConfigError::Parse { line: Some(5) })
        ));
    }

    #[test]
    fn kind_desconocido_es_error_y_da_su_linea() {
        assert!(err(&prov("gemini")).contains("línea 2"));
    }

    #[test]
    fn model_vacio_es_error() {
        let texto = "[[providers]]\nkind = \"groq\"\nmodel = \"\"\n";
        assert!(matches!(
            Config::parse(texto),
            Err(ConfigError::EmptyModel { .. })
        ));
    }

    #[test]
    fn vertex_con_project_y_location_es_valido() {
        let con = format!(
            "{}project = \"p\"\nlocation = \"us-central1\"\n",
            prov("vertex")
        );
        let c = Config::parse(&con).expect("válida");
        assert_eq!(c.providers()[0].project.as_deref(), Some("p"));
        assert_eq!(c.providers()[0].location.as_deref(), Some("us-central1"));
    }

    #[test]
    fn vertex_sin_project_sin_location_o_sin_ninguno_es_error() {
        // La URL de Vertex lleva los dos (F1-U12): ya no se admite "ninguno".
        for extra in ["", "project = \"p\"\n", "location = \"l\"\n"] {
            let texto = format!("{}{extra}", prov("vertex"));
            assert!(
                matches!(
                    Config::parse(&texto),
                    Err(ConfigError::VertexIncomplete { index: 1 })
                ),
                "{extra:?}"
            );
        }
    }

    #[test]
    fn project_o_location_fuera_de_vertex_es_error() {
        for extra in ["project = \"p\"\n", "location = \"l\"\n"] {
            let texto = format!("{}{extra}", prov("groq"));
            assert!(matches!(
                Config::parse(&texto),
                Err(ConfigError::VertexOnlyField { .. })
            ));
        }
    }

    #[test]
    fn load_lee_un_archivo_y_si_no_existe_el_error_lleva_la_ruta() {
        let dir = tempfile::tempdir().expect("tmp");
        let ruta = dir.path().join("config.toml");
        std::fs::write(&ruta, prov("groq")).expect("escribir");
        assert_eq!(Config::load(&ruta).expect("carga").providers().len(), 1);

        let falta = dir.path().join("no-existe.toml");
        let e = Config::load(&falta).expect_err("falta").to_string();
        assert!(e.contains("no-existe.toml"));
    }

    #[test]
    fn load_rechaza_un_archivo_de_64_kib_o_mas() {
        let dir = tempfile::tempdir().expect("tmp");
        let ruta = dir.path().join("config.toml");
        for (relleno, cabe) in [(64 * 1024 - 100, true), (64 * 1024, false)] {
            let texto = format!("{}# {}\n", prov("groq"), "x".repeat(relleno));
            std::fs::write(&ruta, &texto).expect("escribir");
            let r = Config::load(&ruta);
            if cabe {
                assert!(r.is_ok(), "{} bytes: {r:?}", texto.len());
            } else {
                assert!(
                    matches!(&r, Err(ConfigError::TooLarge { .. })),
                    "{} bytes: {r:?}",
                    texto.len()
                );
            }
        }
    }

    #[test]
    fn load_rechaza_una_carpeta_o_un_dispositivo() {
        let dir = tempfile::tempdir().expect("tmp");
        for ruta in [dir.path(), Path::new("/dev/null")] {
            let r = Config::load(ruta);
            assert!(
                matches!(&r, Err(ConfigError::NotAFile { .. })),
                "{}: {r:?}",
                ruta.display()
            );
        }
    }

    #[test]
    fn load_de_un_archivo_que_no_es_utf8_es_parse_sin_linea() {
        let dir = tempfile::tempdir().expect("tmp");
        let ruta = dir.path().join("config.toml");
        std::fs::write(&ruta, b"kind = \"\xff\"\n").expect("escribir");
        assert!(matches!(
            Config::load(&ruta),
            Err(ConfigError::Parse { line: None })
        ));
    }

    #[test]
    fn clave_pegada_en_config_da_error_con_la_linea_sin_el_valor() {
        let texto = format!("{}api_key = \"sk-SECRETO\"\n", prov("groq"));
        let e = err(&texto);
        assert!(e.contains("línea 4"), "{e}");
        assert!(!e.contains("sk-SECRETO"), "filtra el valor: {e}");
    }

    #[test]
    fn una_clave_en_cualquier_sitio_del_config_no_sale_en_el_error() {
        let k = "sk-secreta-123";
        for texto in [
            // Tipo incorrecto: serde citaría `invalid type: string "sk-…"`.
            format!("{}images = \"{k}\"\n", prov("groq")),
            // Variante desconocida: `unknown variant `sk-…``.
            format!("[[providers]]\nkind = \"{k}\"\nmodel = \"m\"\n"),
            // Como nombre de campo: `unknown field `sk-…``.
            format!("{}{k} = 1\n", prov("groq")),
        ] {
            let e = err(&texto);
            assert!(!e.contains(k), "filtra la clave: {e}");
            assert!(e.contains("línea"), "{e}");
        }
    }

    #[test]
    fn model_solo_con_espacios_o_tabulador_es_vacio() {
        for model in ["   ", "\\t"] {
            let texto = format!("[[providers]]\nkind = \"groq\"\nmodel = \"{model}\"\n");
            assert!(
                matches!(Config::parse(&texto), Err(ConfigError::EmptyModel { .. })),
                "model = {model:?}"
            );
        }
    }

    #[test]
    fn el_error_senala_el_indice_y_el_kind_de_la_entrada_culpable() {
        let texto = format!("{}{}project = \"p\"\n", prov("groq"), prov("vertex"));
        assert!(matches!(
            Config::parse(&texto),
            Err(ConfigError::VertexIncomplete { index: 2 })
        ));
        let texto = format!(
            "{}{}[[providers]]\nkind = \"nvidia\"\nmodel = \"\"\n",
            prov("groq"),
            prov("ai_studio")
        );
        assert!(matches!(
            Config::parse(&texto),
            Err(ConfigError::EmptyModel {
                index: 3,
                kind: "nvidia"
            })
        ));
    }

    #[test]
    fn vertex_con_project_o_location_en_blanco_es_incompleto() {
        for extra in [
            "project = \"  \"\nlocation = \"l\"\n",
            "project = \"p\"\nlocation = \"\"\n",
            "project = \"\"\nlocation = \" \"\n",
        ] {
            let texto = format!("{}{extra}", prov("vertex"));
            assert!(
                matches!(
                    Config::parse(&texto),
                    Err(ConfigError::VertexIncomplete { index: 1 })
                ),
                "{extra}"
            );
        }
    }

    #[test]
    fn vertex_rechaza_caracteres_que_romperian_la_url_y_nombra_el_campo() {
        for malo in ["x/../y", "a?b"] {
            for (campo, texto) in [
                (
                    "project",
                    format!("project = \"{malo}\"\nlocation = \"us-central1\"\n"),
                ),
                (
                    "location",
                    format!("project = \"p\"\nlocation = \"{malo}\"\n"),
                ),
            ] {
                let texto = format!("{}{}{texto}", prov("groq"), prov("vertex"));
                let r = Config::parse(&texto);
                assert!(
                    matches!(&r, Err(ConfigError::VertexInvalidChars { index: 2, field, .. }) if *field == campo),
                    "{campo} = {malo:?}: {r:?}"
                );
                let e = r.expect_err("debía fallar").to_string();
                assert!(e.contains(campo) && e.contains("proveedor 2"), "{e}");
            }
        }
        // Un ID de proyecto con dominio es válido.
        let bueno = format!(
            "{}project = \"ejemplo.com:mi-proyecto-1\"\nlocation = \"europe-west4\"\n",
            prov("vertex")
        );
        assert!(Config::parse(&bueno).is_ok());
    }

    #[test]
    fn vertex_rechaza_project_o_location_que_empiezan_por_un_signo() {
        let casos = [
            ("project", ".."),
            ("project", "."),
            ("project", "-x"),
            ("project", ":x"),
            ("location", "-x"),
        ];
        for (campo, malo) in casos {
            let (project, location) = if campo == "project" {
                (malo, "us-central1")
            } else {
                ("p", malo)
            };
            let texto = format!(
                "{}project = \"{project}\"\nlocation = \"{location}\"\n",
                prov("vertex")
            );
            let r = Config::parse(&texto);
            assert!(
                matches!(&r, Err(ConfigError::VertexInvalidChars { index: 1, field, .. }) if *field == campo),
                "{campo} = {malo:?}: {r:?}"
            );
        }
    }

    #[test]
    fn all_esta_sincronizado_con_las_variantes() {
        // `match` exhaustivo sin `_`: una variante nueva no compila hasta darle aquí su
        // posición, que debe ser la misma que en `ProviderKind::ALL` (añádela allí también).
        fn posicion(k: ProviderKind) -> usize {
            match k {
                ProviderKind::Nvidia => 0,
                ProviderKind::OpenRouter => 1,
                ProviderKind::AiStudio => 2,
                ProviderKind::Vertex => 3,
                ProviderKind::OpenAi => 4,
                ProviderKind::Anthropic => 5,
                ProviderKind::Groq => 6,
            }
        }
        for (i, k) in ProviderKind::ALL.into_iter().enumerate() {
            assert_eq!(posicion(k), i, "{k:?}");
        }
    }
}
