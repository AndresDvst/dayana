//! Doble de prueba de `Provider`: respuestas programadas, contador de llamadas, espera opcional
//! y el cuerpo compatible con OpenAI que recibiría en cada llamada.
#![allow(dead_code)] // cada archivo de pruebas usa solo una parte

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana::agent::session::Session;
use dayana::agent::{Native, Part};
use dayana::providers::openai_compat::build_request;
use dayana::providers::{AssistantTurn, Provider, ProviderError, Stop};
use dayana_common::config::ProviderKind;
use tokio_util::sync::CancellationToken;

pub struct Fake {
    kind: ProviderKind,
    model: String,
    images: bool,
    /// Si la cola se agota, responde `Transient("cola vacía")`: delata llamadas de más.
    queue: Mutex<VecDeque<Result<AssistantTurn, ProviderError>>>,
    pub calls: Arc<AtomicUsize>,
    delay: Option<Duration>,
    /// Esperas distintas por llamada, en orden; cuando se agotan vale `delay`.
    delays: Mutex<VecDeque<Duration>>,
    /// Cancela el token de la petición al recibirla (antes de responder lo programado).
    cancels: bool,
    /// `build_request` de cada llamada, con su `kind` y su modelo: muestra la conversión del
    /// historial (nativo propio o texto ajeno).
    requests: Arc<Mutex<Vec<serde_json::Value>>>,
}

impl Fake {
    pub fn new(
        kind: ProviderKind,
        images: bool,
        replies: Vec<Result<AssistantTurn, ProviderError>>,
    ) -> Fake {
        Fake {
            kind,
            model: format!("{}-model", kind.name()),
            images,
            queue: Mutex::new(replies.into()),
            calls: Arc::new(AtomicUsize::new(0)),
            delay: None,
            delays: Mutex::new(VecDeque::new()),
            cancels: false,
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Cancela el token durante su `complete`, como si el usuario cancelara a mitad.
    pub fn cancelling(mut self) -> Fake {
        self.cancels = true;
        self
    }

    pub fn requests(&self) -> Arc<Mutex<Vec<serde_json::Value>>> {
        self.requests.clone()
    }

    /// Espera antes de responder (para probar la cancelación).
    pub fn with_delay(mut self, d: Duration) -> Fake {
        self.delay = Some(d);
        self
    }

    /// Una espera por llamada (la 1.ª, la 2.ª…); después, la de `with_delay` si la hay.
    pub fn with_delays(mut self, ds: Vec<Duration>) -> Fake {
        self.delays = Mutex::new(ds.into());
        self
    }

    pub fn counter(&self) -> Arc<AtomicUsize> {
        self.calls.clone()
    }
}

/// Turno de texto cuyo `Native` lleva el `kind` y el modelo del que responde.
pub fn ok_turn(kind: ProviderKind, stop: Stop) -> Result<AssistantTurn, ProviderError> {
    let parts = if stop == Stop::Refusal {
        vec![]
    } else {
        vec![Part::Text("hola".into())]
    };
    AssistantTurn::new(
        parts,
        Native {
            provider: kind,
            model: format!("{}-model", kind.name()),
            raw: serde_json::Value::Null,
        },
        stop,
    )
}

impl Provider for Fake {
    fn kind(&self) -> ProviderKind {
        self.kind
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn supports_images(&self) -> bool {
        self.images
    }
    fn complete<'a>(
        &'a self,
        session: &'a Session,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantTurn, ProviderError>> + Send + 'a>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let body = build_request(session, self.kind, &self.model, self.images)
                .unwrap_or_else(|e| serde_json::json!({"error": e.to_string()}));
            self.requests.lock().expect("mutex").push(body);
            if self.cancels {
                cancel.cancel();
            }
            let scripted = self.delays.lock().expect("mutex").pop_front();
            if let Some(d) = scripted.or(self.delay) {
                tokio::select! {
                    () = tokio::time::sleep(d) => {}
                    () = cancel.cancelled() => return Err(ProviderError::Cancelled),
                }
            }
            self.queue
                .lock()
                .expect("mutex")
                .pop_front()
                .unwrap_or_else(|| Err(ProviderError::Transient("cola vacía".into())))
        })
    }
}
