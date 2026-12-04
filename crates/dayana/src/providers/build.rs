//! Fábrica de proveedores: de la configuración y los secretos a `Box<dyn Provider>` (F1-U05b).

use dayana_common::config::{Config, ProviderConfig, ProviderKind};
use dayana_common::secrets::Secrets;

use super::Provider;
use super::anthropic::{self, Anthropic};
use super::http::{CONNECT_TIMEOUT, TOTAL_TIMEOUT, error_chain, http_client};
use super::openai_compat::{OpenAiCompat, base_url, vertex_base_url};

/// Por qué no se pudo construir un proveedor. Los mensajes no llevan datos secretos.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    #[error("falta la clave de API de {}", .0.name())]
    MissingKey(ProviderKind),
    /// No se pudo crear el cliente HTTP compartido, o (no debería pasar) el proveedor no tiene
    /// URL base.
    #[error("no se pudo preparar el proveedor (cliente HTTP o URL base)")]
    Client,
}

/// Un resultado por cada entrada de `config.providers()`, con la MISMA longitud y el mismo
/// orden: el enrutador los empareja por posición. Todos comparten un solo cliente HTTP, que solo
/// exige HTTPS.
// shortcut: el `https_only = true` y la URL fija de Anthropic en `build` no tienen prueba directa
// (no admiten un servidor local); solo se prueba `build_with`. Probarlos si `build` gana más
// lógica propia.
pub fn build(config: &Config, secrets: &Secrets) -> Vec<Result<Box<dyn Provider>, BuildError>> {
    let base_for = |kind| match kind {
        ProviderKind::Anthropic => Some(anthropic::BASE_URL),
        kind => base_url(kind),
    };
    build_with(config, secrets, base_for, true)
}

/// `build` con la URL base fija de cada proveedor y la exigencia de HTTPS como parámetros, para
/// probarla contra un servidor local. Sin URL fija (`None`), la de Vertex sale de su config.
fn build_with<'u>(
    config: &Config,
    secrets: &Secrets,
    base_for: impl Fn(ProviderKind) -> Option<&'u str>,
    https_only: bool,
) -> Vec<Result<Box<dyn Provider>, BuildError>> {
    // Se crea con el primer proveedor que tiene clave: si no hay ninguno, no hace falta.
    let mut client = None;
    config
        .providers()
        .iter()
        .map(|p| -> Result<Box<dyn Provider>, BuildError> {
            // `build` da URL fija a todos menos a Vertex, y `Config` exige a Vertex `project` y
            // `location`: solo se llega al `else` si se rompe eso.
            let Some(base) = resolve_base(p, base_for(p.kind)) else {
                tracing::error!(proveedor = p.kind.name(), "proveedor sin URL base");
                return Err(BuildError::Client);
            };
            let key = secrets.get(p.kind).ok_or(BuildError::MissingKey(p.kind))?;
            let http = client
                .get_or_insert_with(|| new_client(https_only))
                .clone()?;
            if p.kind == ProviderKind::Anthropic {
                let a = Anthropic::new(p.model.clone(), p.images, key.clone(), &base, http);
                return Ok(Box::new(a));
            }
            Ok(Box::new(OpenAiCompat::new(
                p.kind,
                p.model.clone(),
                p.images,
                key.clone(),
                &base,
                http,
            )))
        })
        .collect()
}

/// URL base de `p`: la fija si la hay; si no, solo Vertex la arma con su `project` y `location`.
fn resolve_base(p: &ProviderConfig, fixed: Option<&str>) -> Option<String> {
    match (fixed, p.kind, p.project.as_deref(), p.location.as_deref()) {
        (Some(base), ..) => Some(base.to_owned()),
        (None, ProviderKind::Vertex, Some(project), Some(location)) => {
            Some(vertex_base_url(project, location))
        }
        _ => None,
    }
}

fn new_client(https_only: bool) -> Result<reqwest::Client, BuildError> {
    http_client(CONNECT_TIMEOUT, TOTAL_TIMEOUT, https_only).map_err(|e| {
        tracing::error!(causa = %error_chain(e), "no se pudo crear el cliente HTTP");
        BuildError::Client
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[cfg(target_os = "linux")]
    use tempfile::TempDir;
    #[cfg(target_os = "linux")]
    use tokio_util::sync::CancellationToken;

    use super::*;
    #[cfg(target_os = "linux")]
    use crate::providers::test_server::{RESP1, reply, serve, session};

    #[cfg(target_os = "linux")]
    const ANTHROPIC_RESP: &str =
        include_str!("../../tests/fixtures/anthropic/respuesta-herramienta.json");

    #[cfg(target_os = "linux")]
    fn config(toml: &str) -> Config {
        Config::parse(toml).expect("config válida")
    }

    #[cfg(target_os = "linux")]
    /// `secrets.toml` real con modo 600 (Secrets::load rechaza otros modos).
    fn secrets(dir: &TempDir, content: &str) -> Secrets {
        let path = dir.path().join("secrets.toml");
        std::fs::write(&path, content).expect("escribir");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        Secrets::load(&path).expect("secretos")
    }

    #[cfg(target_os = "linux")]
    const TRES: &str = r#"
[[providers]]
kind = "ai_studio"
model = "gemini-3.6-flash"
images = true

[[providers]]
kind = "groq"
model = "llama-x"

[[providers]]
kind = "openrouter"
model = "or-model"
"#;

    #[cfg(target_os = "linux")]
    #[test]
    fn build_tres_compatibles_con_clave_en_orden() {
        let dir = TempDir::new().expect("tmp");
        let s = secrets(
            &dir,
            "ai_studio = \"k1\"\ngroq = \"k2\"\nopenrouter = \"k3\"\n",
        );

        let built = build(&config(TRES), &s);

        assert_eq!(built.len(), 3);
        let got: Vec<_> = built
            .iter()
            .map(|r| match r {
                Ok(p) => (p.kind(), p.model().to_string(), p.supports_images()),
                Err(e) => panic!("se esperaba Ok, salió {e:?}"),
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (ProviderKind::AiStudio, "gemini-3.6-flash".to_string(), true),
                (ProviderKind::Groq, "llama-x".to_string(), false),
                (ProviderKind::OpenRouter, "or-model".to_string(), false),
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn build_sin_clave_es_missing_key_en_su_posicion() {
        let dir = TempDir::new().expect("tmp");
        let s = secrets(&dir, "ai_studio = \"k1\"\nopenrouter = \"k3\"\n");

        let built = build(&config(TRES), &s);

        assert_eq!(built.len(), 3);
        assert!(built[0].is_ok());
        assert!(
            matches!(&built[1], Err(BuildError::MissingKey(ProviderKind::Groq))),
            "{:?}",
            built[1].as_ref().err()
        );
        assert!(built[2].is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn build_vertex_y_anthropic_con_clave_son_ok() {
        let dir = TempDir::new().expect("tmp");
        let s = secrets(&dir, "vertex = \"k5\"\ngroq = \"k2\"\nanthropic = \"k4\"\n");
        let cfg = config(
            r#"
[[providers]]
kind = "vertex"
model = "gemini-x"
project = "mi-proyecto"
location = "global"

[[providers]]
kind = "anthropic"
model = "claude-opus-5-5"

[[providers]]
kind = "groq"
model = "llama-x"
"#,
        );

        let built = build(&cfg, &s);

        assert_eq!(built.len(), 3);
        match &built[0] {
            Ok(p) => assert_eq!((p.kind(), p.model()), (ProviderKind::Vertex, "gemini-x")),
            Err(e) => panic!("se esperaba Ok, salió {e:?}"),
        }
        match &built[1] {
            Ok(p) => assert_eq!(
                (p.kind(), p.model(), p.supports_images()),
                (ProviderKind::Anthropic, "claude-opus-5-5", false)
            ),
            Err(e) => panic!("se esperaba Ok, salió {e:?}"),
        }
        assert!(built[2].is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn build_anthropic_sin_clave_es_missing_key() {
        let dir = TempDir::new().expect("tmp");
        let s = secrets(&dir, "groq = \"k2\"\n");
        let cfg = config("[[providers]]\nkind = \"anthropic\"\nmodel = \"claude-opus-5-5\"\n");

        let built = build(&cfg, &s);

        assert!(
            matches!(
                &built[0],
                Err(BuildError::MissingKey(ProviderKind::Anthropic))
            ),
            "{:?}",
            built[0].as_ref().err()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn build_devuelve_tantas_entradas_como_proveedores() {
        let dir = TempDir::new().expect("tmp");
        let s = secrets(&dir, "groq = \"k2\"\n");
        let uno = config("[[providers]]\nkind = \"groq\"\nmodel = \"llama-x\"\n");

        assert_eq!(build(&uno, &s).len(), 1);
        assert_eq!(build(&config(TRES), &s).len(), 3);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn build_cada_proveedor_lleva_su_clave_y_su_url() {
        let dir = TempDir::new().expect("tmp");
        let s = secrets(
            &dir,
            "ai_studio = \"k1\"\ngroq = \"k2\"\nopenrouter = \"k3\"\n",
        );
        let (a, srv_a) = serve(reply(200, vec![], RESP1.as_bytes())).await;
        let (g, srv_g) = serve(reply(200, vec![], RESP1.as_bytes())).await;
        let (o, srv_o) = serve(reply(200, vec![], RESP1.as_bytes())).await;
        let base_for = |k| match k {
            ProviderKind::AiStudio => Some(a.as_str()),
            ProviderKind::Groq => Some(g.as_str()),
            ProviderKind::OpenRouter => Some(o.as_str()),
            _ => None,
        };
        let (_db, ses) = session(&dir);

        let built = build_with(&config(TRES), &s, base_for, false);

        for p in &built {
            let p = p.as_ref().expect("se esperaba Ok");
            p.complete(&ses, &CancellationToken::new())
                .await
                .expect("complete");
        }
        for (srv, key) in [(srv_a, "k1"), (srv_g, "k2"), (srv_o, "k3")] {
            let got = srv.await.expect("servidor");
            assert_eq!(got.request_line, "POST /chat/completions HTTP/1.1");
            assert_eq!(
                got.header("authorization"),
                Some(format!("Bearer {key}").as_str())
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn build_anthropic_usa_su_adaptador_con_su_clave_y_su_url() {
        let dir = TempDir::new().expect("tmp");
        let s = secrets(&dir, "anthropic = \"k4\"\n");
        let cfg = config(
            "[[providers]]\nkind = \"anthropic\"\nmodel = \"claude-opus-5-5\"\nimages = true\n",
        );
        let (base, srv) = serve(reply(200, vec![], ANTHROPIC_RESP.as_bytes())).await;
        let (_db, ses) = session(&dir);

        let built = build_with(&cfg, &s, |_| Some(base.as_str()), false);

        let p = built[0].as_ref().expect("se esperaba Ok");
        assert_eq!(
            (p.kind(), p.supports_images()),
            (ProviderKind::Anthropic, true)
        );
        p.complete(&ses, &CancellationToken::new())
            .await
            .expect("complete");
        let got = srv.await.expect("servidor");
        // Si cayera en OpenAiCompat, iría a /chat/completions con `authorization`.
        assert_eq!(got.request_line, "POST /messages HTTP/1.1");
        assert_eq!(got.header("x-api-key"), Some("k4"));
        assert_eq!(
            got.header("anthropic-version"),
            Some(anthropic::API_VERSION)
        );
        assert_eq!(got.header("authorization"), None);
    }

    #[cfg(target_os = "linux")]
    const VERTEX: &str = r#"
[[providers]]
kind = "vertex"
model = "google/gemini-2.5-flash"
project = "mi-proyecto"
location = "global"
"#;

    #[cfg(target_os = "linux")]
    #[test]
    fn build_vertex_sin_clave_es_missing_key() {
        let dir = TempDir::new().expect("tmp");
        let s = secrets(&dir, "groq = \"k2\"\n");

        let built = build(&config(VERTEX), &s);

        assert!(
            matches!(&built[0], Err(BuildError::MissingKey(ProviderKind::Vertex))),
            "{:?}",
            built[0].as_ref().err()
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn build_vertex_usa_x_goog_api_key_y_no_authorization() {
        let dir = TempDir::new().expect("tmp");
        let s = secrets(&dir, "vertex = \"k5\"\n");
        let (base, srv) = serve(reply(200, vec![], RESP1.as_bytes())).await;
        let (_db, ses) = session(&dir);

        let built = build_with(&config(VERTEX), &s, |_| Some(base.as_str()), false);

        let p = built[0].as_ref().expect("se esperaba Ok");
        assert_eq!(
            (p.kind(), p.model()),
            (ProviderKind::Vertex, "google/gemini-2.5-flash")
        );
        p.complete(&ses, &CancellationToken::new())
            .await
            .expect("complete");
        let got = srv.await.expect("servidor");
        assert_eq!(got.request_line, "POST /chat/completions HTTP/1.1");
        assert_eq!(got.header("x-goog-api-key"), Some("k5"));
        assert_eq!(got.header("authorization"), None);
    }

    fn vertex_cfg(kind: ProviderKind) -> ProviderConfig {
        ProviderConfig {
            kind,
            model: "m".into(),
            images: false,
            project: Some("otro-proyecto".into()),
            location: Some("europe-west1".into()),
        }
    }

    #[test]
    fn resolve_base_de_vertex_lleva_project_y_location_en_su_sitio() {
        assert_eq!(
            resolve_base(&vertex_cfg(ProviderKind::Vertex), None).as_deref(),
            Some(
                "https://europe-west1-aiplatform.googleapis.com/v1/projects/otro-proyecto/locations/europe-west1/endpoints/openapi"
            )
        );
    }

    #[test]
    fn resolve_base_prefiere_la_fija_y_no_arma_url_de_vertex_para_otro_kind() {
        let fixed = Some("http://127.0.0.1:1");
        assert_eq!(
            resolve_base(&vertex_cfg(ProviderKind::Vertex), fixed).as_deref(),
            fixed
        );
        assert_eq!(resolve_base(&vertex_cfg(ProviderKind::Groq), None), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn build_with_sin_url_base_fuera_de_vertex_es_client_y_no_entra_en_panico() {
        let dir = TempDir::new().expect("tmp");
        let s = secrets(&dir, "groq = \"k2\"\nvertex = \"k5\"\n");
        let cfg = config(&format!(
            "{VERTEX}\n[[providers]]\nkind = \"groq\"\nmodel = \"llama-x\"\n"
        ));

        let built = build_with(&cfg, &s, |_| None, false);

        // Vertex saca la suya de `project` y `location`; Groq no tiene de dónde.
        assert!(built[0].is_ok(), "{:?}", built[0].as_ref().err());
        assert!(
            matches!(&built[1], Err(BuildError::Client)),
            "{:?}",
            built[1].as_ref().err()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn build_error_no_menciona_claves() {
        const SECRET: &str = "sk-secreta-123";
        let dir = TempDir::new().expect("tmp");
        let s = secrets(&dir, &format!("anthropic = \"{SECRET}\"\n"));
        let cfg = config(
            r#"
[[providers]]
kind = "anthropic"
model = "claude-opus-5-5"

[[providers]]
kind = "openai"
model = "gpt-x"

[[providers]]
kind = "vertex"
model = "gemini-x"
project = "mi-proyecto"
location = "global"
"#,
        );

        let mut errors: Vec<BuildError> = build(&cfg, &s)
            .into_iter()
            .filter_map(Result::err)
            .collect();
        errors.push(BuildError::Client);

        assert_eq!(
            errors,
            vec![
                BuildError::MissingKey(ProviderKind::OpenAi),
                BuildError::MissingKey(ProviderKind::Vertex),
                BuildError::Client,
            ]
        );
        for e in errors {
            let shown = format!("{e} {e:?}");
            assert!(
                !e.to_string().is_empty() && !shown.contains(SECRET),
                "{shown}"
            );
        }
    }
}
