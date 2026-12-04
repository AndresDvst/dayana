//! Whisper remoto compatible con OpenAI: Groq y OpenRouter (RF-02.1, RF-02.1a, CC-10.1, CC-10.4,
//! ADR-23, R-26). `POST {base}/audio/transcriptions` en multipart; responde `{"text": …}`.
//! OpenRouter usa el mismo formato que Groq (C15): no hay rama de chat.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use dayana_common::config::ProviderKind;
use dayana_common::secrets::ApiKey;
use dayana_voice::stt_wire::MAX_SAMPLES;
use dayana_voice::wav::wav_bytes;
use reqwest::multipart::{Form, Part};
use tokio_util::sync::CancellationToken;

use super::{Heard, SttError, Transcriber, understood};
use crate::providers::ProviderError;
use crate::providers::convert::invalid;
use crate::providers::http::{CONNECT_TIMEOUT, MSG_TIMEOUT, STT_TIMEOUT, http_client, post};

/// Plazo de la petición; vencido, es un fallo transitorio (RF-02.1a).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

/// Frecuencia del audio que llega (16 kHz, mono).
const SAMPLE_RATE: u32 = 16_000;

/// URL base fija y modelo de cada proveedor con Whisper; `None` para el resto (C15, C16).
#[must_use]
pub fn endpoint(kind: ProviderKind) -> Option<(&'static str, &'static str)> {
    match kind {
        ProviderKind::Groq => Some(("https://api.groq.com/openai/v1", "whisper-large-v3")),
        ProviderKind::OpenRouter => Some(("https://openrouter.ai/api/v1", "openai/whisper-1")),
        _ => None,
    }
}

/// Transcriptor remoto. `Debug` no muestra la clave (`ApiKey` imprime `***`).
#[derive(Debug)]
pub struct OpenAiTranscriber {
    kind: ProviderKind,
    model: &'static str,
    key: ApiKey,
    /// `base_url` + `/audio/transcriptions`.
    url: String,
    client: reqwest::Client,
}

impl OpenAiTranscriber {
    /// Con la URL base y el cliente dados (las pruebas hablan en claro con un servidor local).
    /// `None` si `kind` no tiene Whisper remoto.
    #[must_use]
    pub fn new(
        kind: ProviderKind,
        key: ApiKey,
        base_url: &str,
        client: reqwest::Client,
    ) -> Option<OpenAiTranscriber> {
        let (_, model) = endpoint(kind)?;
        Some(OpenAiTranscriber {
            kind,
            model,
            key,
            url: format!("{}/audio/transcriptions", base_url.trim_end_matches('/')),
            client,
        })
    }

    /// Con la URL fija del proveedor y el cliente `https_only` de `providers/http.rs`.
    ///
    /// # Errors
    /// `SttError::Helper` si `kind` no tiene Whisper remoto o el cliente no se puede construir.
    pub fn for_provider(kind: ProviderKind, key: ApiKey) -> Result<OpenAiTranscriber, SttError> {
        let (base, _) = endpoint(kind).ok_or_else(|| {
            SttError::Helper(format!(
                "{} no tiene Whisper compatible con OpenAI",
                kind.name()
            ))
        })?;
        OpenAiTranscriber::new(kind, key, base, production_client()?)
            .ok_or_else(|| SttError::Helper("proveedor sin Whisper".into()))
    }

    async fn request(&self, wav: Vec<u8>, cancel: &CancellationToken) -> Result<Heard, SttError> {
        let file = Part::bytes(wav)
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .map_err(|_| invalid("tipo MIME del audio"))?;
        let form = Form::new()
            .part("file", file)
            .text("model", self.model)
            .text("language", "es")
            .text("response_format", "json")
            .text("temperature", "0");
        // `bearer_auth` marca la cabecera como sensible, como en `openai_compat`.
        let request = self
            .client
            .post(&self.url)
            .bearer_auth(self.key.expose())
            .multipart(form);
        let body =
            tokio::time::timeout(REQUEST_TIMEOUT, post(request, self.kind, &self.key, cancel))
                .await
                .map_err(|_| ProviderError::Transient(MSG_TIMEOUT.into()))??;
        #[derive(serde::Deserialize)]
        struct Reply {
            text: String,
        }
        let reply: Reply = serde_json::from_str(&body)
            .map_err(|_| invalid("la transcripción no trae un `text` de texto"))?;
        understood(Ok(Heard {
            text: reply.text,
            no_speech: None,
        }))
    }
}

/// El cliente de producción: solo HTTPS, sin redirecciones (`providers/http.rs`).
fn production_client() -> Result<reqwest::Client, SttError> {
    http_client(CONNECT_TIMEOUT, STT_TIMEOUT, true)
        .map_err(|_| SttError::Helper("no se pudo crear el cliente HTTP".into()))
}

impl Transcriber for OpenAiTranscriber {
    fn name(&self) -> &'static str {
        self.kind.name()
    }

    fn transcribe<'a>(
        &'a mut self,
        audio: &'a [f32],
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Heard, SttError>> + Send + 'a>> {
        Box::pin(async move {
            // El mismo tope que el local: lo que pasa de ahí no es una orden.
            if audio.len() > MAX_SAMPLES {
                return Err(SttError::TooLong);
            }
            let wav = wav_bytes(audio, SAMPLE_RATE).ok_or(SttError::TooLong)?;
            let bytes = wav.len();
            let start = tokio::time::Instant::now();
            let got = self.request(wav, cancel).await;
            // Solo duración, tamaño y clase: ni el texto ni el mensaje del proveedor.
            tracing::debug!(
                proveedor = self.kind.name(),
                ms = start.elapsed().as_millis(),
                bytes,
                class = class(&got),
                "voz: whisper remoto"
            );
            got
        })
    }
}

/// Nombre fijo de la clase del resultado, para el registro.
pub(super) fn class(got: &Result<Heard, SttError>) -> &'static str {
    match got {
        Ok(_) => "ok",
        Err(SttError::Provider(e)) => match e {
            ProviderError::RateLimited { .. } => "rate_limited",
            ProviderError::QuotaExhausted => "quota",
            ProviderError::Auth => "auth",
            ProviderError::Payment => "payment",
            ProviderError::ModelNotFound => "model_not_found",
            ProviderError::RequestTooLarge => "too_large",
            ProviderError::ContextTooLong => "context",
            ProviderError::Transient(_) => "transient",
            ProviderError::Invalid(_) => "invalid",
            ProviderError::Cancelled => "cancelled",
        },
        Err(SttError::Helper(_)) => "helper",
        Err(SttError::Timeout) => "timeout",
        Err(SttError::Empty) => "empty",
        Err(SttError::TooLong) => "too_long",
        Err(SttError::Cancelled) => "cancelled",
        Err(SttError::Busy) => "busy",
        Err(SttError::NoMemory) => "no_memory",
    }
}

#[cfg(test)]
mod tests {
    // En pruebas, un fallo de preparación debe abortar con mensaje.
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::sync::{Arc, Mutex};

    use dayana_voice::wav::wav_bytes;

    use super::*;
    use crate::providers::ProviderError;
    use crate::providers::http::http_client;
    use crate::providers::test_server::{Captured, Mode, reply, serve};

    const KEY: &str = "sk-test-clave-123";
    const SECRET_TEXT: &str = "mi clave del banco es ocho tres";

    fn client() -> reqwest::Client {
        http_client(Duration::from_secs(2), Duration::from_secs(60), false).expect("cliente")
    }

    fn samples() -> Vec<f32> {
        (0..160).map(|i| ((i % 8) as f32 - 4.0) / 4.0).collect()
    }

    fn transcriber(kind: ProviderKind, base: &str) -> OpenAiTranscriber {
        OpenAiTranscriber::new(kind, ApiKey::new(KEY.into()), base, client())
            .expect("proveedor con Whisper")
    }

    /// Una petición contra un servidor que responde `mode`; devuelve el resultado y lo recibido.
    async fn run(kind: ProviderKind, mode: Mode) -> (Result<Heard, SttError>, Captured) {
        let (base, srv) = serve(mode).await;
        let mut t = transcriber(kind, &base);
        let got = t.transcribe(&samples(), &CancellationToken::new()).await;
        drop(t);
        (got, srv.await.expect("servidor"))
    }

    fn json_reply(status: u16, headers: Vec<(&'static str, &'static str)>, body: &str) -> Mode {
        let mut h = vec![("content-type", "application/json")];
        h.extend(headers);
        reply(status, h, body.as_bytes())
    }

    fn ok(text: &str) -> Mode {
        json_reply(200, vec![], &format!(r#"{{"text":"{text}"}}"#))
    }

    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    /// Valor de un campo de texto del multipart.
    fn field(body: &[u8], name: &str) -> Option<String> {
        let head = format!("name=\"{name}\"\r\n\r\n");
        let start = find(body, head.as_bytes())? + head.len();
        let len = find(&body[start..], b"\r\n--")?;
        Some(String::from_utf8_lossy(&body[start..start + len]).into_owned())
    }

    #[test]
    fn las_constantes_son_las_del_plan() {
        assert_eq!(REQUEST_TIMEOUT, Duration::from_secs(8));
        assert_eq!(
            endpoint(ProviderKind::Groq),
            Some(("https://api.groq.com/openai/v1", "whisper-large-v3"))
        );
        assert_eq!(
            endpoint(ProviderKind::OpenRouter),
            Some(("https://openrouter.ai/api/v1", "openai/whisper-1"))
        );
        for kind in [
            ProviderKind::Nvidia,
            ProviderKind::OpenAi,
            ProviderKind::AiStudio,
            ProviderKind::Vertex,
            ProviderKind::Anthropic,
        ] {
            assert_eq!(endpoint(kind), None, "{kind:?}");
        }
    }

    #[test]
    fn for_provider_solo_vale_para_groq_y_openrouter() {
        for kind in [ProviderKind::Groq, ProviderKind::OpenRouter] {
            let t = OpenAiTranscriber::for_provider(kind, ApiKey::new(KEY.into()))
                .expect("con Whisper");
            assert!(!format!("{t:?}").contains(KEY), "Debug no enseña la clave");
        }
        let e = OpenAiTranscriber::for_provider(ProviderKind::Nvidia, ApiKey::new(KEY.into()))
            .expect_err("NVIDIA va por Riva, no por aquí");
        assert!(matches!(e, SttError::Helper(_)), "{e:?}");
        assert!(
            OpenAiTranscriber::new(
                ProviderKind::Vertex,
                ApiKey::new(KEY.into()),
                "http://x",
                client()
            )
            .is_none()
        );
    }

    async fn assert_request(kind: ProviderKind, model: &str) {
        let (got, cap) = run(kind, ok("hola")).await;
        got.expect("200 con texto");
        assert_eq!(cap.request_line, "POST /audio/transcriptions HTTP/1.1");
        assert_eq!(
            cap.header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
        let ctype = cap.header("content-type").expect("content-type");
        assert!(ctype.starts_with("multipart/form-data"), "{ctype}");
        assert_eq!(field(&cap.body, "model").as_deref(), Some(model));
        assert_eq!(field(&cap.body, "language").as_deref(), Some("es"));
        assert_eq!(field(&cap.body, "temperature").as_deref(), Some("0"));
        assert_eq!(field(&cap.body, "response_format").as_deref(), Some("json"));
        assert!(
            find(&cap.body, b"name=\"file\"; filename=\"audio.wav\"").is_some(),
            "falta el archivo audio.wav"
        );
        assert!(
            String::from_utf8_lossy(&cap.body)
                .to_ascii_lowercase()
                .contains("filename=\"audio.wav\"\r\ncontent-type: audio/wav\r\n"),
            "`file` va como audio/wav"
        );
        let wav = wav_bytes(&samples(), 16_000).expect("wav");
        assert!(
            find(&cap.body, &wav).is_some(),
            "el WAV (16 kHz, mono, 16 bits, cabecera de 44 bytes) va entero en `file`"
        );
    }

    #[tokio::test]
    async fn la_peticion_de_groq_lleva_todo() {
        assert_request(ProviderKind::Groq, "whisper-large-v3").await;
    }

    #[tokio::test]
    async fn la_peticion_de_openrouter_lleva_todo() {
        assert_request(ProviderKind::OpenRouter, "openai/whisper-1").await;
    }

    #[tokio::test]
    async fn un_200_con_texto_da_el_texto_sin_no_speech() {
        let (got, _) = run(ProviderKind::Groq, ok("hola Dayana")).await;
        assert_eq!(
            got,
            Ok(Heard {
                text: "hola Dayana".into(),
                no_speech: None
            })
        );
    }

    #[tokio::test]
    async fn un_200_con_texto_vacio_o_en_blanco_es_error() {
        for text in ["", "   ", " \\n "] {
            let (got, _) = run(ProviderKind::Groq, ok(text)).await;
            assert_eq!(got, Err(SttError::Empty), "{text:?}");
        }
    }

    #[tokio::test]
    async fn un_200_sin_json_o_sin_text_es_invalido() {
        for body in ["no es json", r#"{"otro":1}"#, r#"{"text":5}"#] {
            let (got, _) = run(ProviderKind::Groq, json_reply(200, vec![], body)).await;
            assert!(
                matches!(got, Err(SttError::Provider(ProviderError::Invalid(_)))),
                "{body}: {got:?}"
            );
        }
    }

    #[tokio::test]
    async fn cada_estado_de_error_tiene_su_clase() {
        let per_min = r#"{"error":{"message":"Rate limit reached for model `whisper-large-v3` on requests per minute (RPM): Limit 20","type":"requests","code":"rate_limit_exceeded"}}"#;
        let per_day = r#"{"error":{"message":"Rate limit reached for model `whisper-large-v3` on requests per day (RPD): Limit 2000","type":"requests","code":"rate_limit_exceeded"}}"#;
        let msg = r#"{"error":{"message":"denegado"}}"#;
        type Case = (
            u16,
            Vec<(&'static str, &'static str)>,
            &'static str,
            ProviderError,
        );
        let cases: Vec<Case> = vec![
            (
                429,
                vec![("retry-after", "7")],
                per_min,
                ProviderError::RateLimited {
                    retry_after: Some(Duration::from_secs(7)),
                },
            ),
            (429, vec![], per_day, ProviderError::QuotaExhausted),
            (401, vec![], msg, ProviderError::Auth),
            (403, vec![], msg, ProviderError::Auth),
            (402, vec![], msg, ProviderError::Payment),
        ];
        for (status, headers, body, want) in cases {
            let (got, _) = run(ProviderKind::Groq, json_reply(status, headers, body)).await;
            assert_eq!(got, Err(SttError::Provider(want)), "estado {status}");
        }
        for status in [500, 502, 503] {
            let (got, _) = run(ProviderKind::Groq, json_reply(status, vec![], msg)).await;
            assert!(
                matches!(got, Err(SttError::Provider(ProviderError::Transient(_)))),
                "estado {status}: {got:?}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn sin_respuesta_en_8_s_es_un_fallo_transitorio() {
        // El servidor puede morir con la conexión cortada: no se espera su tarea.
        let (base, _srv) = serve(Mode::Hang).await;
        let mut t = transcriber(ProviderKind::Groq, &base);
        let start = tokio::time::Instant::now();
        let got = t.transcribe(&samples(), &CancellationToken::new()).await;
        assert!(
            matches!(got, Err(SttError::Provider(ProviderError::Transient(_)))),
            "{got:?}"
        );
        assert_eq!(start.elapsed(), REQUEST_TIMEOUT);
    }

    #[tokio::test]
    async fn con_el_token_cancelado_no_hay_peticion_y_da_cancelled() {
        let (base, _srv) = serve(Mode::Hang).await;
        let mut t = transcriber(ProviderKind::Groq, &base);
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert_eq!(
            t.transcribe(&samples(), &cancel).await,
            Err(SttError::Cancelled)
        );
    }

    #[tokio::test]
    async fn la_clase_del_error_va_al_registro() {
        let (log, _guard) = capture();
        let (got, _) = run(ProviderKind::Groq, json_reply(401, vec![], "{}")).await;
        assert_eq!(got, Err(SttError::Provider(ProviderError::Auth)));
        let text = log.text();
        assert!(
            text.contains("class=\"auth\"") || text.contains("class=auth"),
            "{text:?}"
        );
    }

    #[tokio::test]
    async fn mas_de_max_samples_es_too_long_sin_peticion() {
        let (base, _srv) = serve(Mode::Hang).await;
        let mut t = transcriber(ProviderKind::Groq, &base);
        let audio = vec![0.0; MAX_SAMPLES + 1];
        assert_eq!(
            t.transcribe(&audio, &CancellationToken::new()).await,
            Err(SttError::TooLong)
        );
    }

    #[tokio::test]
    async fn el_cliente_de_produccion_no_habla_en_claro() {
        // Un puerto local que escucha: si el cliente conectara, habría una conexión pendiente.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let client = production_client().expect("cliente");
        let mut t =
            OpenAiTranscriber::new(ProviderKind::Groq, ApiKey::new(KEY.into()), &base, client)
                .expect("Groq");
        let got = t.transcribe(&samples(), &CancellationToken::new()).await;
        assert!(
            matches!(got, Err(SttError::Provider(ProviderError::Transient(_)))),
            "{got:?}"
        );
        assert_eq!(
            listener.accept().map_err(|e| e.kind()).err(),
            Some(std::io::ErrorKind::WouldBlock),
            "con `https_only` no se conecta a una URL http://"
        );
    }

    // ---- Registro: sin clave, sin texto; con duración y bytes ----

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Log {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("mutex").extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl tracing_subscriber::fmt::MakeWriter<'_> for Log {
        type Writer = Log;
        fn make_writer(&self) -> Log {
            self.clone()
        }
    }

    /// Registro de esta prueba (hilo actual) al nivel más verboso.
    fn capture() -> (Log, tracing::subscriber::DefaultGuard) {
        // Como en tests/voice_stt.rs: un segundo despachador fijo evita que el interés de un
        // `debug!` quede en caché como «nunca» por otra prueba sin registro.
        static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
        OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
        let log = Log::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(log.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        (log, tracing::subscriber::set_default(subscriber))
    }

    impl Log {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("mutex")).into_owned()
        }
    }

    #[tokio::test]
    async fn el_registro_lleva_duracion_y_bytes_pero_nunca_el_texto_ni_la_clave() {
        let (log, _guard) = capture();
        let (got, _) = run(ProviderKind::Groq, ok(SECRET_TEXT)).await;
        assert_eq!(got.expect("texto").text, SECRET_TEXT);
        let text = log.text();
        // Campos fijos del registro de GREEN: `ms=<duración>` y `bytes=<tamaño del WAV>`.
        assert!(text.contains("ms=") && text.contains("bytes="), "{text:?}");
        let wav = wav_bytes(&samples(), 16_000).expect("wav");
        assert!(
            text.contains(&format!("bytes={}", wav.len())),
            "bytes= es el tamaño del WAV: {text:?}"
        );
        assert!(
            text.contains("class=\"ok\"") || text.contains("class=ok"),
            "{text:?}"
        );
        assert!(
            !text.contains(SECRET_TEXT),
            "el texto transcrito no se registra"
        );
        assert!(!text.contains(KEY), "la clave no se registra");
    }

    #[tokio::test]
    async fn la_clave_no_sale_ni_en_el_error_ni_en_el_registro() {
        let (log, _guard) = capture();
        let body = format!(r#"{{"error":{{"message":"clave {KEY} no vale"}}}}"#);
        for status in [400, 401, 429, 500] {
            let (got, _) = run(ProviderKind::Groq, json_reply(status, vec![], &body)).await;
            let e = got.expect_err("error");
            assert!(!format!("{e} {e:?}").contains(KEY), "estado {status}");
        }
        assert!(!log.text().contains(KEY), "la clave no se registra");
    }
}
