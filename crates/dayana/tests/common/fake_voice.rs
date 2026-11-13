//! Doble de prueba de `Transcriber`: respuestas programadas, contador de llamadas y espera opcional.
#![allow(dead_code)] // cada archivo de pruebas usa solo una parte

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use dayana::voice::stt::{Heard, SttError, Transcriber};
use tokio_util::sync::CancellationToken;

pub struct FakeTranscriber {
    /// Si la cola se agota, responde `Helper("cola vacía")`: delata llamadas de más.
    queue: VecDeque<Result<Heard, SttError>>,
    pub calls: Arc<AtomicUsize>,
    delay: Option<Duration>,
    /// Esperas distintas por llamada, en orden; cuando se agotan vale `delay`.
    delays: VecDeque<Duration>,
}

impl FakeTranscriber {
    pub fn new(replies: Vec<Result<Heard, SttError>>) -> FakeTranscriber {
        FakeTranscriber {
            queue: replies.into(),
            calls: Arc::new(AtomicUsize::new(0)),
            delay: None,
            delays: VecDeque::new(),
        }
    }

    /// Siempre responde lo mismo, las veces que haga falta.
    pub fn saying(text: &str, times: usize) -> FakeTranscriber {
        FakeTranscriber::new((0..times).map(|_| Ok(heard(text))).collect())
    }

    pub fn with_delay(mut self, d: Duration) -> FakeTranscriber {
        self.delay = Some(d);
        self
    }

    /// Una espera por llamada (la 1.ª, la 2.ª...); después, la de `with_delay` si la hay.
    pub fn with_delays(mut self, ds: Vec<Duration>) -> FakeTranscriber {
        self.delays = ds.into();
        self
    }

    pub fn counter(&self) -> Arc<AtomicUsize> {
        self.calls.clone()
    }
}

pub fn heard(text: &str) -> Heard {
    Heard {
        text: text.to_string(),
        no_speech: Some(0.1),
    }
}

impl Transcriber for FakeTranscriber {
    fn transcribe<'a>(
        &'a mut self,
        _audio: &'a [f32],
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Heard, SttError>> + Send + 'a>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(d) = self.delays.pop_front().or(self.delay) {
                tokio::select! {
                    () = tokio::time::sleep(d) => {}
                    () = cancel.cancelled() => return Err(SttError::Cancelled),
                }
            }
            self.queue
                .pop_front()
                .unwrap_or_else(|| Err(SttError::Helper("cola vacía".into())))
        })
    }
}
