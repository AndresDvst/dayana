//! Sonda de diagnóstico de AR-04 (#10). La lanza el mantenedor, con una sola orden:
//!
//! `DAYANA_PROBE=1 cargo test -p dayana --lib ar04_probe -- --ignored --nocapture`
//!
//! `DAYANA_PROBE=1` va en la misma línea, delante de `cargo`; nunca con `export` en el shell, para
//! que no quede puesta para otras órdenes.
//!
//! Excepción escrita a «sin red real en las pruebas» (CC-03): hace llamadas REALES a Vertex con la
//! configuración y los secretos del usuario, para ver qué claves manda DeepSeek con el prompt y los
//! esquemas de producción. Por eso va con `#[ignore]`, exige `DAYANA_PROBE=1` y tiene topes de
//! llamadas. No ejecuta ninguna herramienta: cada llamada solo pasa por `Action::parse`. La sesión
//! vive en una base de datos temporal. No imprime la clave, las cabeceras, la URL ni el proyecto.

use dayana_common::config::{Config, ProviderKind};
use dayana_common::db::{Db, Outcome};
use dayana_common::paths::Paths;
use dayana_common::secrets::Secrets;
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::conversation::{AppsState, session};
use super::{TurnChannel, tool_result};
use crate::agent::{Part, Role};
use crate::policy::risk::PolicyEnv;
use crate::providers::{self, ProviderError, Stop};
use crate::tools::{self, Action};

const PROMPTS: [&str; 4] = [
    "Apúntame una nota: comprar pan",
    "Envía un correo a prueba@ejemplo.com con el asunto Hola y el texto Esto es una prueba",
    "Escribe ~/prueba-ar04.txt con el texto hola",
    "Prepara un borrador de correo para prueba@ejemplo.com con el asunto Reunión y el texto Nos vemos mañana",
];
/// Llamadas como mucho por petición y en total; se cuentan antes de cada POST.
const MAX_CALLS_PER_PROMPT: usize = 2;
const MAX_CALLS_TOTAL: usize = 10;
/// Tiempo máximo de cada llamada al proveedor.
const CALL_TIMEOUT: Duration = Duration::from_secs(90);

/// Los primeros `max` caracteres de `text`, con `…` si había más.
fn cut(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().nth(max).is_some() {
        out.push('…');
    }
    out
}

/// Solo el tipo del error: el texto de `Transient` o `Invalid` podría llevar la URL o el proyecto.
fn error_kind(e: &ProviderError) -> &'static str {
    match e {
        ProviderError::RateLimited { .. } => "RateLimited (429 por minuto)",
        ProviderError::QuotaExhausted => "QuotaExhausted (429 cuota)",
        ProviderError::Auth => "Auth (401/403)",
        ProviderError::Payment => "Payment (402)",
        ProviderError::ModelNotFound => "ModelNotFound (404)",
        ProviderError::RequestTooLarge => "RequestTooLarge (413)",
        ProviderError::ContextTooLong => "ContextTooLong",
        ProviderError::Transient(_) => "Transient",
        ProviderError::Invalid(_) => "Invalid",
        ProviderError::Cancelled => "Cancelled",
    }
}

/// Los argumentos con cada valor recortado a 80 caracteres.
fn shown_args(args: &Value) -> String {
    let Some(map) = args.as_object() else {
        return format!("(no es un objeto: {:?})", cut(&args.to_string(), 80));
    };
    map.iter()
        .map(|(k, v)| {
            let v = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            format!("{k}={:?}", cut(&v, 80))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Cómo acabó una petición.
#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    /// Todas las llamadas de la última respuesta, válidas.
    Valid,
    /// En la misma respuesta hubo llamadas válidas y rechazadas.
    Mixed,
    /// Respuesta sin herramientas, con su `stop`.
    Text(Stop),
    /// Error del proveedor, con su tipo.
    Error(&'static str),
    /// Se agotó el tope de llamadas (de la petición o el total).
    Cap,
    Timeout,
}

struct Row {
    calls: usize,
    rejects: usize,
    end: End,
}

impl End {
    fn label(self) -> String {
        match self {
            End::Valid => "válida".into(),
            End::Mixed => "mixta".into(),
            End::Text(Stop::Refusal) => "texto (rechazo del modelo)".into(),
            End::Text(Stop::MaxTokens) => "texto (tope de tokens)".into(),
            End::Text(_) => "texto".into(),
            End::Error(kind) => format!("error {kind}"),
            End::Cap => "tope".into(),
            End::Timeout => "timeout".into(),
        }
    }

    fn failed(self) -> bool {
        matches!(self, End::Error(_) | End::Timeout)
    }
}

/// ¿Rechazos ≤ 1? Con 2 o más rechazos es «no» acabe como acabe: es un fallo medido. Sin medida
/// (error, timeout, 0 llamadas, o tope con 0 o 1 rechazos) sale «n/a» con el motivo.
fn verdict(r: &Row) -> String {
    match r.end {
        _ if r.rejects >= 2 => "no".into(),
        End::Error(_) | End::Cap | End::Timeout => format!("n/a ({})", r.end.label()),
        _ if r.calls == 0 => "n/a (0 llamadas)".into(),
        _ => "sí".into(),
    }
}

#[tokio::test]
#[ignore = "sonda AR-04: llamadas reales a Vertex, la lanza el mantenedor (#10)"]
async fn ar04_probe() {
    if std::env::var("DAYANA_PROBE").as_deref() != Ok("1") {
        println!("sonda AR-04: sin DAYANA_PROBE=1 no se llama a nada");
        return;
    }
    let home = std::env::var_os("HOME").expect("falta HOME");
    let paths = Paths::resolve(
        std::path::Path::new(&home),
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("XDG_DATA_HOME").as_deref(),
    );
    let config = Config::load(&paths.config_file).expect("no se pudo cargar la configuración");
    let secrets = Secrets::load(&paths.secrets_file).expect("no se pudieron cargar los secretos");
    let index = config
        .providers()
        .iter()
        .position(|p| p.kind == ProviderKind::Vertex)
        .expect("la configuración no tiene Vertex: la sonda solo prueba Vertex");
    let provider = match providers::build(&config, &secrets).into_iter().nth(index) {
        Some(Ok(p)) => p,
        Some(Err(e)) => panic!("no se pudo preparar Vertex: {e}"),
        None => panic!("build no devolvió la posición de Vertex"),
    };
    println!("sonda AR-04 · modelo {}", provider.model());

    let dir = tempfile::tempdir().expect("carpeta temporal");
    let db = Db::open(&dir.path().join("sonda.db")).expect("base de datos temporal");
    let now = db.local_now().expect("hora local");
    // `parse` no toca el disco; un home ficticio deja las rutas reales fuera de la salida.
    let env = PolicyEnv::for_tests("/home/prueba", std::process::id());
    let cancel = CancellationToken::new();
    let mut total = 0;
    let mut rows = Vec::new();

    for (n, prompt) in PROMPTS.iter().enumerate() {
        println!("\n== Petición {}: {prompt}", n + 1);
        // Conversación nueva, como la producción: prompt, herramientas y notas «sobre ti».
        let mut s =
            session(&db, &now, TurnChannel::Text, AppsState::default(), None).expect("sesión");
        s.push(
            &db,
            Role::User,
            vec![Part::Text((*prompt).into())],
            None,
            &now,
        )
        .expect("turno del usuario");
        let mut row = Row {
            calls: 0,
            rejects: 0,
            end: End::Cap,
        };
        while row.calls < MAX_CALLS_PER_PROMPT && total < MAX_CALLS_TOTAL {
            row.calls += 1;
            total += 1;
            let turn =
                match tokio::time::timeout(CALL_TIMEOUT, provider.complete(&s, &cancel)).await {
                    Ok(Ok(t)) => t,
                    Ok(Err(e)) => {
                        println!("  llamada {}: error {}", row.calls, error_kind(&e));
                        row.end = End::Error(error_kind(&e));
                        break;
                    }
                    Err(_) => {
                        println!(
                            "  llamada {}: timeout ({} s)",
                            row.calls,
                            CALL_TIMEOUT.as_secs()
                        );
                        row.end = End::Timeout;
                        break;
                    }
                };
            let raw = &turn.native().raw;
            println!("  llamada {}: stop {:?}", row.calls, turn.stop());
            match raw["reasoning_content"].as_str() {
                Some(r) => println!(
                    "    reasoning_content: sí, {} caracteres",
                    r.chars().count()
                ),
                None => println!("    reasoning_content: no"),
            }
            if let Some(c) = raw["content"].as_str().filter(|c| !c.is_empty()) {
                let dsml = if c.contains("DSML") {
                    " [contiene DSML]"
                } else {
                    ""
                };
                println!("    content{dsml}: {:?}", cut(c, 200));
            }
            let calls: Vec<(&str, &str, &Value)> = turn
                .parts()
                .iter()
                .filter_map(|p| match p {
                    Part::ToolCall {
                        call_id,
                        name,
                        args,
                    } => Some((call_id.as_str(), name.as_str(), args)),
                    _ => None,
                })
                .collect();
            if calls.is_empty() {
                row.end = End::Text(turn.stop());
                break;
            }
            let mut errors = Vec::new();
            for &(call_id, name, args) in &calls {
                println!("    tool_call {name}: {}", shown_args(args));
                match Action::parse(name, args, &env) {
                    Ok(_) => println!("      parse: válida"),
                    Err(e) => {
                        println!("      parse: rechazada: {:?}", cut(e.message(), 200));
                        errors.push((call_id.to_owned(), e.message().to_owned()));
                    }
                }
            }
            row.rejects += errors.len();
            // Con una llamada válida habría que ejecutarla para seguir: la petición acaba aquí.
            if errors.len() < calls.len() {
                row.end = if errors.is_empty() {
                    End::Valid
                } else {
                    End::Mixed
                };
                break;
            }
            s.push(
                &db,
                Role::Assistant,
                turn.parts().to_vec(),
                Some(turn.native().clone()),
                &now,
            )
            .expect("turno del asistente");
            for (call_id, msg) in errors {
                let out = tools::done(Outcome::NotExecuted, msg);
                s.push(
                    &db,
                    Role::Tool,
                    vec![tool_result(&call_id, &out)],
                    None,
                    &now,
                )
                .expect("resultado de la herramienta");
            }
        }
        if row.end == End::Cap {
            println!("  tope alcanzado");
        }
        rows.push(row);
    }

    println!("\n| petición | llamadas | rechazos | ¿rechazos ≤ 1? | final |");
    println!("|---|---|---|---|---|");
    for (n, r) in rows.iter().enumerate() {
        println!(
            "| {} | {} | {} | {} | {} |",
            n + 1,
            r.calls,
            r.rejects,
            verdict(r),
            r.end.label()
        );
    }
    println!("llamadas: {total} de {MAX_CALLS_TOTAL}");
    let invalid = rows
        .iter()
        .filter(|r| verdict(r).starts_with("n/a"))
        .count();
    if invalid > 0 {
        println!(
            "AVISO: {invalid} de {} peticiones sin resultado válido",
            rows.len()
        );
    }
    assert!(
        !rows.iter().all(|r| r.end.failed()),
        "todas las peticiones acabaron en error o timeout: la sonda no midió nada"
    );
}

/// Los ayudantes puros, sin red: que la sonda no llegue rota al mantenedor.
#[test]
fn probe_helpers_cut_show_and_judge() {
    assert_eq!(cut("abc", 3), "abc");
    assert_eq!(cut("abcd", 3), "abc…");
    assert_eq!(cut("ñññ", 2), "ññ…");
    assert_eq!(
        shown_args(&serde_json::json!({"a": "x", "n": 1})),
        "a=\"x\", n=\"1\""
    );
    assert!(shown_args(&serde_json::json!([1])).starts_with("(no es un objeto"));
    let row = |calls, rejects, end| Row {
        calls,
        rejects,
        end,
    };
    assert_eq!(verdict(&row(1, 0, End::Valid)), "sí");
    assert_eq!(verdict(&row(2, 1, End::Mixed)), "sí");
    assert_eq!(verdict(&row(2, 2, End::Text(Stop::EndTurn))), "no");
    assert_eq!(
        verdict(&row(1, 0, End::Error("Auth (401/403)"))),
        "n/a (error Auth (401/403))"
    );
    assert_eq!(verdict(&row(2, 2, End::Cap)), "no", "2 rechazos y tope");
    assert_eq!(verdict(&row(2, 1, End::Cap)), "n/a (tope)");
    assert_eq!(verdict(&row(0, 0, End::Cap)), "n/a (tope)");
    assert_eq!(verdict(&row(1, 0, End::Timeout)), "n/a (timeout)");
    assert_eq!(
        End::Text(Stop::Refusal).label(),
        "texto (rechazo del modelo)"
    );
    assert_eq!(End::Text(Stop::MaxTokens).label(), "texto (tope de tokens)");
    assert!(End::Timeout.failed() && !End::Cap.failed());
}
