//! Fábrica de proveedores: de la configuración y los secretos a `Box<dyn Provider>` (F1-U05b).

use dayana_common::config::{Config, ProviderKind};
use dayana_common::secrets::Secrets;

use super::Provider;
use super::anthropic::{self, Anthropic};
use super::openai_compat::{
    CONNECT_TIMEOUT, OpenAiCompat, TOTAL_TIMEOUT, base_url, error_chain, http_client,
};

/// Por qué no se pudo construir un proveedor. Los mensajes no llevan datos secretos.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    #[error("falta la clave de API de {}", .0.name())]
    MissingKey(ProviderKind),
    #[error("el proveedor {} aún no está implementado", .0.name())]
    NotYet(ProviderKind),
    #[error("no se pudo crear el cliente HTTP")]
    Client,
}

/// Un resultado por cada entrada de `config.providers()`, con la MISMA longitud y el mismo
/// orden: el enrutador los empareja por posición. Todos comparten un solo cliente HTTP, que solo
/// exige HTTPS.
// shortcut: el `https_only = true` de `build` no tiene prueba directa (no admite un servidor
// local); solo se prueba `build_with`. Probarlo si `build` gana más lógica propia.
pub fn build(config: &Config, secrets: &Secrets) -> Vec<Result<Box<dyn Provider>, BuildError>> {
    let base_for = |kind| match kind {
        ProviderKind::Anthropic => Some(anthropic::BASE_URL),
        kind => base_url(kind),
    };
    build_with(config, secrets, base_for, true)
}

/// `build` con la URL base de cada proveedor y la exigencia de HTTPS como parámetros, para
/// probarla contra un servidor local.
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
            // `None` solo para Vertex, que aún no tiene adaptador (F1-U12).
            let base = base_for(p.kind).ok_or(BuildError::NotYet(p.kind))?;
            let key = secrets.get(p.kind).ok_or(BuildError::MissingKey(p.kind))?;
            let http = client
                .get_or_insert_with(|| new_client(https_only))
                .clone()?;
            if p.kind == ProviderKind::Anthropic {
                let a = Anthropic::new(p.model.clone(), p.images, key.clone(), base, http);
                return Ok(Box::new(a));
            }
            Ok(Box::new(OpenAiCompat::new(
                p.kind,
                p.model.clone(),
                p.images,
                key.clone(),
                base,
                http,
            )))
        })
        .collect()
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

    use std::os::unix::fs::PermissionsExt;

    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::providers::openai_compat::test_server::{RESP1, reply, serve, session};

    const ANTHROPIC_RESP: &str =
        include_str!("../../tests/fixtures/anthropic/respuesta-herramienta.json");

    fn config(toml: &str) -> Config {
        Config::parse(toml).expect("config válida")
    }

    /// `secrets.toml` real con modo 600 (Secrets::load rechaza otros modos).
    fn secrets(dir: &TempDir, content: &str) -> Secrets {
        let path = dir.path().join("secrets.toml");
        std::fs::write(&path, content).expect("escribir");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        Secrets::load(&path).expect("secretos")
    }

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

    #[test]
    fn build_vertex_es_not_yet_y_anthropic_con_clave_es_ok() {
        let dir = TempDir::new().expect("tmp");
        let s = secrets(&dir, "groq = \"k2\"\nanthropic = \"k4\"\n");
        let cfg = config(
            r#"
[[providers]]
kind = "vertex"
model = "gemini-x"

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
        assert!(
            matches!(&built[0], Err(BuildError::NotYet(ProviderKind::Vertex))),
            "{:?}",
            built[0].as_ref().err()
        );
        match &built[1] {
            Ok(p) => assert_eq!(
                (p.kind(), p.model(), p.supports_images()),
                (ProviderKind::Anthropic, "claude-opus-5-5", false)
            ),
            Err(e) => panic!("se esperaba Ok, salió {e:?}"),
        }
        assert!(built[2].is_ok());
    }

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

    #[test]
    fn build_devuelve_tantas_entradas_como_proveedores() {
        let dir = TempDir::new().expect("tmp");
        let s = secrets(&dir, "groq = \"k2\"\n");
        let uno = config("[[providers]]\nkind = \"groq\"\nmodel = \"llama-x\"\n");

        assert_eq!(build(&uno, &s).len(), 1);
        assert_eq!(build(&config(TRES), &s).len(), 3);
    }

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
                BuildError::NotYet(ProviderKind::Vertex),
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
