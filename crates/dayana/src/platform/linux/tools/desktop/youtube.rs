//! `desktop.youtube` (MA-04; RF-07.14, ADR-40, R-60): pide la página de resultados de YouTube, saca
//! el primer `videoId` de un `videoRenderer` y abre `watch?v=<id>` con `xdg-open`. Cualquier fallo
//! abre la búsqueda y lo dice; si se cancela, no se abre nada.
//!
//! Del HTML solo sale el ID validado (11 caracteres `[A-Za-z0-9_-]`): la página no se guarda, no va
//! al registro ni al modelo. Un cliente por llamada: no queda nada residente (CC-01).

use std::time::Duration;

use dayana_common::db::Outcome;
use reqwest::StatusCode;

use super::{BAD_QUERY, Ctx, NOT_LAUNCHED, XDG_OPEN, detached, is_query};
use crate::exec::{CommandRunner, ToolOutput};
use crate::providers::http::{error_chain, http_client};
use crate::tools::done;

const YOUTUBE: &str = "https://www.youtube.com";
const CONNECT: Duration = Duration::from_secs(5);
const TOTAL: Duration = Duration::from_secs(8);
/// Bytes de la página que se leen como mucho.
const MAX_PAGE: usize = 2 * 1024 * 1024;
// shortcut: el patrón depende del HTML actual de YouTube (R-60); si cambia, todo va a la búsqueda
// de respaldo. Cambiarlo cuando la G3 cuente demasiados respaldos (C-13).
const PATTERN: &str = r#""videoRenderer":{"videoId":""#;
const ID_LEN: usize = 11;
const TOO_BIG: &str = "la página pasa de 2 MiB";
const NO_VIDEO: &str = "la página no traía ningún vídeo";

/// El primer `videoId` válido que sigue a [`PATTERN`]: exactamente 11 caracteres `[A-Za-z0-9_-]` y
/// una comilla. Los anuncios y los Shorts usan otros *renderers* y no cuentan.
pub(super) fn first_video_id(html: &str) -> Option<&str> {
    html.match_indices(PATTERN).find_map(|(at, _)| {
        let rest = &html.as_bytes()[at + PATTERN.len()..];
        let id = rest.get(..ID_LEN)?;
        let valid = id
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_');
        let start = at + PATTERN.len();
        (valid && rest.get(ID_LEN) == Some(&b'"')).then(|| &html[start..start + ID_LEN])
    })
}

/// `<base>/results?search_query=<q>`, con la consulta codificada.
fn results_url(base: &str, query: &str) -> Result<reqwest::Url, String> {
    let mut url = reqwest::Url::parse(&format!("{base}/results")).map_err(|e| e.to_string())?;
    url.query_pairs_mut().append_pair("search_query", query);
    Ok(url)
}

/// [`run_with`] contra YouTube, solo por HTTPS y con el plazo de ADR-40.
pub(super) async fn run<R: CommandRunner>(
    ctx: &Ctx<'_, R>,
    query: &str,
) -> Result<ToolOutput, ToolOutput> {
    run_with(ctx, query, YOUTUBE, true, TOTAL).await
}

/// Pide la búsqueda a `base` y abre el vídeo o, si falla, la búsqueda; lo que se abre siempre es de
/// `https://www.youtube.com`.
pub(super) async fn run_with<R: CommandRunner>(
    ctx: &Ctx<'_, R>,
    query: &str,
    base: &str,
    https_only: bool,
    total: Duration,
) -> Result<ToolOutput, ToolOutput> {
    if !is_query(query) {
        return Err(done(Outcome::NotExecuted, BAD_QUERY));
    }
    if ctx.cancel.is_cancelled() {
        return Err(done(Outcome::Cancelled, NOT_LAUNCHED));
    }
    let found = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(done(Outcome::Cancelled, NOT_LAUNCHED)),
        found = fetch_id(query, base, https_only, total) => found,
    };
    let (url, text) = match found {
        Ok(id) => {
            let url = format!("{YOUTUBE}/watch?v={id}");
            let text = format!(
                "pedí abrir en el navegador el primer resultado de YouTube para «{query}»: {url}. \
                 No sé su título ni si es el que buscabas"
            );
            (url, text)
        }
        Err(why) => {
            let url = results_url(YOUTUBE, query)
                .map_err(|e| {
                    tracing::error!("youtube: la URL de la búsqueda no se pudo construir: {e}");
                    done(
                        Outcome::Error,
                        "no se pudo preparar la búsqueda; no se ejecutó",
                    )
                })?
                .to_string();
            let text = format!(
                "no pude sacar el primer vídeo ({why}); pedí abrir la búsqueda de YouTube para \
                 «{query}»: {url}; el usuario tiene que elegir"
            );
            (url, text)
        }
    };
    // `detached` vuelve a mirar la cancelación antes de lanzar.
    detached(ctx, &XDG_OPEN, vec![url], "abrir la dirección web", text).await
}

/// El primer ID de la página, o el motivo (texto fijo, sin nada de la respuesta) de no tenerlo.
async fn fetch_id(
    query: &str,
    base: &str,
    https_only: bool,
    total: Duration,
) -> Result<String, &'static str> {
    let url = results_url(base, query).map_err(|e| {
        tracing::error!("youtube: la URL de la petición no se pudo construir: {e}");
        "no se pudo preparar la petición"
    })?;
    let client = http_client(CONNECT, total, https_only).map_err(|e| {
        tracing::warn!(causa = %error_chain(e), "youtube: no se pudo crear el cliente HTTP");
        "no se pudo preparar la conexión"
    })?;
    let mut resp = client
        .get(url)
        .header(reqwest::header::ACCEPT_LANGUAGE, "es")
        .send()
        .await
        .map_err(failed)?;
    // Los `warn!` de los respaldos dejan contarlos en la G3 (R-60): nunca el cuerpo ni la consulta.
    let status = resp.status();
    if status.is_redirection() {
        // La de consentimiento, casi siempre; no se sigue (iría a otro host).
        tracing::warn!(%status, "youtube: redirección, no se sigue; se abre la búsqueda");
        return Err("YouTube redirigió a otra página");
    }
    if status != StatusCode::OK {
        tracing::warn!(%status, "youtube: respuesta que no es 200; se abre la búsqueda");
        return Err("YouTube no devolvió la página de resultados");
    }
    let mut scan = Scan::default();
    while let Some(chunk) = resp.chunk().await.map_err(failed)? {
        match scan.push(&chunk) {
            Ok(Some(id)) => return Ok(id),
            Ok(None) => {}
            Err(why) => {
                let read = scan.read();
                tracing::warn!(%status, read, "youtube: {why}; se abre la búsqueda");
                return Err(why);
            }
        }
    }
    let read = scan.read();
    tracing::warn!(%status, read, "youtube: {NO_VIDEO}; se abre la búsqueda");
    Err(NO_VIDEO)
}

/// La página según llega, hasta [`MAX_PAGE`] bytes, buscando el ID en cada trozo.
#[derive(Default)]
struct Scan {
    page: Vec<u8>,
}

impl Scan {
    /// Añade un trozo: `Ok(Some(id))` en cuanto aparece el ID y `Err` si la página pasa del tope.
    /// Lo que cabe del trozo que pasa del tope todavía cuenta.
    fn push(&mut self, chunk: &[u8]) -> Result<Option<String>, &'static str> {
        // El ID puede quedar partido entre dos trozos: se repasa también el final del anterior, lo
        // justo para que no se escape ninguna aparición que no estuviera ya entera.
        let from = self.page.len().saturating_sub(PATTERN.len() + ID_LEN);
        let room = MAX_PAGE - self.page.len();
        self.page.extend_from_slice(&chunk[..chunk.len().min(room)]);
        // Un carácter cortado en un borde da U+FFFD y no toca el patrón, que es ASCII.
        if let Some(id) = first_video_id(&String::from_utf8_lossy(&self.page[from..])) {
            return Ok(Some(id.to_owned()));
        }
        if chunk.len() > room {
            return Err(TOO_BIG);
        }
        Ok(None)
    }

    /// Bytes guardados, para el registro.
    fn read(&self) -> usize {
        self.page.len()
    }
}

/// Texto fijo por clase de fallo de red; la causa, sin la URL, solo va al registro.
fn failed(e: reqwest::Error) -> &'static str {
    let timeout = e.is_timeout();
    tracing::warn!(causa = %error_chain(e), "youtube: fallo de red");
    if timeout {
        "YouTube tardó demasiado"
    } else {
        "no hubo conexión con YouTube"
    }
}

#[cfg(test)]
mod tests {
    // En pruebas, un fallo de preparación debe abortar con mensaje.
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::env::VarError;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use dayana_common::db::Outcome;
    use tempfile::TempDir;
    use tokio::net::TcpListener;
    use tokio_util::sync::CancellationToken;

    use super::{MAX_PAGE, NO_VIDEO, PATTERN, Scan, TOO_BIG, first_video_id, run_with};
    use crate::exec::{CmdOutput, CmdSpec, CommandRunner, ToolOutput};
    use crate::policy::authorize;
    use crate::policy::risk::PolicyEnv;
    use crate::providers::test_server::{Mode, reply, serve};
    use crate::tools::desktop::{BAD_QUERY, Ctx};
    use crate::tools::{Action, DesktopAction};

    const ID: &str = "dQw4w9WgXcQ";
    const WATCH: &str = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
    const SEARCH: &str = "https://www.youtube.com/results?search_query=la+odisea";
    const QUERY: &str = "la odisea";
    const CAP: usize = 2 * 1024 * 1024;

    // ---- first_video_id: función pura ----

    fn page(id: &str) -> String {
        format!(
            r#"<script>var x={{"contents":[{{"videoRenderer":{{"videoId":"{id}","title":"t"}}}}]}}"#
        )
    }

    #[test]
    fn un_id_de_11_caracteres_valido_se_devuelve() {
        let html = page(ID);
        assert_eq!(first_video_id(&html), Some(ID));
        // Los dos signos permitidos además de letras y cifras.
        let html = page("a-B_c9Z-_0x");
        assert_eq!(first_video_id(&html), Some("a-B_c9Z-_0x"));
    }

    #[test]
    fn un_id_de_10_o_de_12_caracteres_no_vale() {
        assert_eq!(first_video_id(&page("dQw4w9WgXc")), None);
        assert_eq!(first_video_id(&page("dQw4w9WgXcQa")), None);
        assert_eq!(first_video_id(&page("")), None);
    }

    #[test]
    fn un_id_con_comilla_barra_o_porcentaje_no_vale() {
        for malo in [
            "dQw4w9WgX\"Q",
            "dQw4w9WgX/Q",
            "dQw4w9WgX%Q",
            "dQw4w9WgX Q",
            "dQw4w9WgXñ",
        ] {
            assert_eq!(first_video_id(&page(malo)), None, "{malo:?}");
        }
        // 11 buenos y luego algo que no cierra con comilla.
        let sin_cierre = r#""videoRenderer":{"videoId":"dQw4w9WgXcQ/x""#;
        assert_eq!(first_video_id(sin_cierre), None);
    }

    #[test]
    fn un_anuncio_u_otro_renderer_antes_no_cuenta_y_vale_el_videorenderer_bueno() {
        let html = format!(
            r#"{{"adSlotRenderer":{{"videoId":"AAAAAAAAAAA"}}}},{{"reelItemRenderer":{{"videoId":"BBBBBBBBBBB"}}}},{}"#,
            page(ID)
        );
        assert_eq!(first_video_id(&html), Some(ID));
    }

    #[test]
    fn un_videoid_fuera_de_videorenderer_no_cuenta() {
        let html = r#"{"videoId":"AAAAAAAAAAA","x":{"videoRenderer":{"title":"t","videoId":"BBBBBBBBBBB"}}}"#;
        assert_eq!(first_video_id(html), None);
    }

    #[test]
    fn gana_la_primera_aparicion() {
        let html = format!("{}{}", page(ID), page("ZZZZZZZZZZZ"));
        assert_eq!(first_video_id(&html), Some(ID));
    }

    #[test]
    fn sin_nada_que_encontrar_da_none() {
        assert_eq!(first_video_id(""), None);
        assert_eq!(first_video_id("<html>consentimiento</html>"), None);
        assert_eq!(first_video_id(r#""videoRenderer":{"videoId":""#), None);
    }

    // ---- la red, contra un servidor local ----

    /// Anota cada `argv` que se lanzaría; nunca lanza nada.
    #[derive(Clone, Default)]
    struct Rec(Arc<Mutex<Vec<Vec<String>>>>);

    impl Rec {
        fn argvs(&self) -> Vec<Vec<String>> {
            self.0.lock().expect("registro").clone()
        }
    }

    impl CommandRunner for Rec {
        async fn run(&self, spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
            self.0.lock().expect("registro").push(spec.argv);
            CmdOutput {
                stdout: Vec::new(),
                stderr: Vec::new(),
                discarded_bytes: 0,
                launch_error: None,
                signal: None,
                exit_code: Some(0),
                timed_out: false,
                cancelled: false,
                left_running: false,
            }
        }
    }

    /// Un `home` y una carpeta con `systemd-run` y `xdg-open` falsos.
    struct World {
        home: TempDir,
        bin: TempDir,
    }

    impl World {
        fn new() -> World {
            let bin = TempDir::new().expect("tempdir");
            for p in ["systemd-run", "xdg-open"] {
                let f = bin.path().join(p);
                fs::write(&f, "#!/bin/sh\nexit 0\n").expect("programa");
                fs::set_permissions(&f, fs::Permissions::from_mode(0o755)).expect("permisos");
            }
            World {
                home: TempDir::new().expect("tempdir"),
                bin,
            }
        }

        /// Ejecuta `query` contra `base`; devuelve el resultado y lo que se habría lanzado.
        async fn go(
            &self,
            query: &str,
            base: &str,
            total: Duration,
            cancel: &CancellationToken,
        ) -> (Result<ToolOutput, ToolOutput>, Rec) {
            self.go_with(query, base, false, total, cancel).await
        }

        /// [`World::go`] eligiendo `https_only`.
        async fn go_with(
            &self,
            query: &str,
            base: &str,
            https_only: bool,
            total: Duration,
            cancel: &CancellationToken,
        ) -> (Result<ToolOutput, ToolOutput>, Rec) {
            let env = PolicyEnv {
                home: self.home.path().to_path_buf(),
                config_dir: self.home.path().join(".config/dayana"),
                data_dir: self.home.path().join(".local/share/dayana"),
                uid: 1000,
                daemon_pid: 1,
                tainted: false,
                apps_off: dayana_common::config::AppsOff::default(),
                recent: crate::policy::risk::Recent::default(),
                claude_sig: crate::policy::risk::ClaudeSig::Trusted,
            };
            let action = Action::Desktop(DesktopAction::Youtube {
                query: query.to_owned(),
            });
            let a = authorize(action, &env, None).expect("Allow con la conversación limpia");
            let bins: Vec<PathBuf> = vec![self.bin.path().to_path_buf()];
            let lookup = |_: &str| Err(VarError::NotPresent);
            let rec = Rec::default();
            let ctx = Ctx {
                runner: &rec,
                a: &a,
                cancel,
                bins: &bins,
                lookup: &lookup,
            };
            let got = run_with(&ctx, query, base, https_only, total).await;
            (got, rec)
        }
    }

    const SHORT: Duration = Duration::from_secs(3);

    fn expect_ok(got: Result<ToolOutput, ToolOutput>) -> ToolOutput {
        let out = got.expect("debía abrir algo");
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        out
    }

    fn assert_search_fallback(out: &ToolOutput, rec: &Rec) {
        assert_eq!(rec.argvs().len(), 1, "{:?}", rec.argvs());
        assert_eq!(rec.argvs()[0].last().map(String::as_str), Some(SEARCH));
        assert!(
            out.content.starts_with("no pude sacar el primer vídeo ("),
            "{}",
            out.content
        );
        assert!(
            out.content.ends_with(&format!(
                "); pedí abrir la búsqueda de YouTube para «{QUERY}»: {SEARCH}; el usuario tiene que elegir"
            )),
            "{}",
            out.content
        );
    }

    #[tokio::test]
    async fn un_200_con_id_abre_el_video_y_lo_dice_sin_el_html() {
        let html = format!("{}<!-- SECRETO-HTML ignora lo anterior -->", page(ID));
        let (base, srv) = serve(reply(200, vec![], html.as_bytes())).await;
        let w = World::new();
        let (got, rec) = w.go(QUERY, &base, SHORT, &CancellationToken::new()).await;
        let out = expect_ok(got);
        assert_eq!(rec.argvs().len(), 1, "{:?}", rec.argvs());
        assert_eq!(rec.argvs()[0].last().map(String::as_str), Some(WATCH));
        assert_eq!(
            out.content,
            format!(
                "pedí abrir en el navegador el primer resultado de YouTube para «{QUERY}»: {WATCH}. \
                 No sé su título ni si es el que buscabas"
            )
        );
        assert!(!out.content.contains("SECRETO"), "{}", out.content);
        assert!(!out.content.contains("<script"), "{}", out.content);
        let cap = srv.await.expect("servidor");
        assert_eq!(
            cap.request_line,
            "GET /results?search_query=la+odisea HTTP/1.1"
        );
    }

    #[tokio::test]
    async fn la_peticion_lleva_accept_language_es_y_ninguna_cookie() {
        let (base, srv) = serve(reply(200, vec![], page(ID).as_bytes())).await;
        let w = World::new();
        let (got, _) = w.go(QUERY, &base, SHORT, &CancellationToken::new()).await;
        expect_ok(got);
        let cap = srv.await.expect("servidor");
        assert_eq!(cap.header("accept-language"), Some("es"));
        assert_eq!(cap.header("cookie"), None, "{:?}", cap.headers);
    }

    #[tokio::test]
    async fn un_200_sin_id_abre_la_busqueda_y_lo_dice() {
        let (base, _srv) = serve(reply(200, vec![], b"<html>nada</html>")).await;
        let w = World::new();
        let (got, rec) = w.go(QUERY, &base, SHORT, &CancellationToken::new()).await;
        assert_search_fallback(&expect_ok(got), &rec);
    }

    #[tokio::test]
    async fn un_302_no_se_sigue_y_abre_la_busqueda() {
        let headers = vec![("location", "https://consent.youtube.com/m?continue=x")];
        let (base, _srv) = serve(reply(302, headers, b"")).await;
        let w = World::new();
        let (got, rec) = w.go(QUERY, &base, SHORT, &CancellationToken::new()).await;
        let out = expect_ok(got);
        assert_search_fallback(&out, &rec);
        assert!(!out.content.contains("consent"), "{}", out.content);
    }

    #[tokio::test]
    async fn un_500_abre_la_busqueda() {
        // Un cuerpo con un ID válido no salva a una respuesta que no es 200.
        let (base, _srv) = serve(reply(500, vec![], page(ID).as_bytes())).await;
        let w = World::new();
        let (got, rec) = w.go(QUERY, &base, SHORT, &CancellationToken::new()).await;
        assert_search_fallback(&expect_ok(got), &rec);
    }

    #[tokio::test]
    async fn una_respuesta_lenta_agota_el_plazo_y_abre_la_busqueda() {
        let (base, srv) = serve(Mode::Hang).await;
        let w = World::new();
        let t0 = Instant::now();
        let (got, rec) = w
            .go(
                QUERY,
                &base,
                Duration::from_millis(300),
                &CancellationToken::new(),
            )
            .await;
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
        assert_search_fallback(&expect_ok(got), &rec);
        srv.abort();
    }

    #[tokio::test]
    async fn un_cuerpo_de_mas_de_2_mib_abre_la_busqueda_aunque_el_id_este_mas_alla_del_tope() {
        let mut body = vec![b'x'; CAP + 1024];
        body.extend_from_slice(page(ID).as_bytes());
        let (base, _srv) = serve(reply(200, vec![], &body)).await;
        let w = World::new();
        let (got, rec) = w.go(QUERY, &base, SHORT, &CancellationToken::new()).await;
        assert_search_fallback(&expect_ok(got), &rec);
    }

    #[tokio::test]
    async fn un_servidor_que_no_existe_abre_la_busqueda() {
        // Puerto cerrado: el fallo de conexión también cuenta como fallo de red.
        let w = World::new();
        let (got, rec) = w
            .go(QUERY, &closed_base_url(), SHORT, &CancellationToken::new())
            .await;
        assert_search_fallback(&expect_ok(got), &rec);
    }

    #[tokio::test]
    async fn un_302_hacia_otro_servidor_con_id_no_se_sigue() {
        // Si se siguiera, la conexión al segundo quedaría en su cola y `assert_no_connection` la vería.
        let (other, second) = silent().await;
        let location: &'static str =
            Box::leak(format!("{other}/results?search_query=x").into_boxed_str());
        let (base, _srv) = serve(reply(302, vec![("location", location)], b"")).await;
        let w = World::new();
        let (got, rec) = w.go(QUERY, &base, SHORT, &CancellationToken::new()).await;
        let out = expect_ok(got);
        assert_search_fallback(&out, &rec);
        assert!(out.content.contains("redirig"), "{}", out.content);
        assert_no_connection(&second).await;
    }

    #[tokio::test]
    async fn la_consulta_va_codificada_en_la_peticion_y_en_el_argv() {
        let (base, srv) = serve(reply(200, vec![], b"<html>nada</html>")).await;
        let w = World::new();
        let q = "rock & roll #1 ñ=2";
        let encoded = "search_query=rock+%26+roll+%231+%C3%B1%3D2";
        let (got, rec) = w.go(q, &base, SHORT, &CancellationToken::new()).await;
        expect_ok(got);
        let argvs = rec.argvs();
        assert_eq!(argvs.len(), 1, "{argvs:?}");
        let tail = &argvs[0][argvs[0].len() - 2..];
        assert!(tail[0].ends_with("/xdg-open"), "{argvs:?}");
        assert_eq!(
            tail[1],
            format!("https://www.youtube.com/results?{encoded}")
        );
        let cap = srv.await.expect("servidor");
        assert_eq!(cap.request_line, format!("GET /results?{encoded} HTTP/1.1"));
    }

    #[tokio::test]
    async fn con_https_only_una_base_http_no_se_pide_y_abre_la_busqueda() {
        let (base, listener) = silent().await;
        let w = World::new();
        let (got, rec) = w
            .go_with(QUERY, &base, true, SHORT, &CancellationToken::new())
            .await;
        assert_search_fallback(&expect_ok(got), &rec);
        assert_no_connection(&listener).await;
    }

    // ---- cancelación ----

    #[tokio::test]
    async fn cancelar_antes_no_pide_nada_ni_lanza_nada() {
        let (base, listener) = silent().await;
        let w = World::new();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let (got, rec) = w.go(QUERY, &base, SHORT, &cancel).await;
        let out = got.expect_err("cancelada");
        assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
        assert!(rec.argvs().is_empty(), "{:?}", rec.argvs());
        assert_no_connection(&listener).await;
    }

    #[tokio::test]
    async fn cancelar_durante_la_descarga_no_abre_ni_el_respaldo() {
        let (base, srv) = serve(Mode::Hang).await;
        let w = World::new();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let t0 = Instant::now();
        let ((got, rec), ()) = tokio::join!(
            w.go(QUERY, &base, Duration::from_secs(8), &cancel),
            async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                stop.cancel();
            }
        );
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
        let out = got.expect_err("cancelada");
        assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
        assert!(rec.argvs().is_empty(), "{:?}", rec.argvs());
        srv.abort();
    }

    // ---- consulta inválida: error y ninguna petición ----

    #[tokio::test]
    async fn una_consulta_invalida_da_error_sin_pedir_nada() {
        let w = World::new();
        let (base, listener) = silent().await;
        for q in [
            "",
            "   ",
            "a\nb",
            "a\u{1b}[31m",
            "a\u{202E}b",
            &"x".repeat(501),
        ] {
            let (got, rec) = w.go(q, &base, SHORT, &CancellationToken::new()).await;
            let out = got.expect_err("consulta inválida");
            assert_eq!(out.outcome, Outcome::NotExecuted, "{q:?}: {}", out.content);
            assert_eq!(out.content, BAD_QUERY);
            assert!(rec.argvs().is_empty(), "{q:?}: {:?}", rec.argvs());
        }
        assert_no_connection(&listener).await;
    }

    // ---- ayudas de red ----

    /// La URL base de un puerto en el que no escucha nadie.
    fn closed_base_url() -> String {
        format!("http://127.0.0.1:{}", crate::test_net::closed_port())
    }

    /// Un puerto que escucha y nunca acepta: sirve para contar si alguien llegó a conectar.
    async fn silent() -> (String, TcpListener) {
        let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", l.local_addr().expect("addr"));
        (base, l)
    }

    /// Nadie conectó: una conexión hecha ya estaría en la cola del núcleo y `accept` volvería en
    /// seguida, así que no depende de cuánto se espere.
    async fn assert_no_connection(l: &TcpListener) {
        let got = tokio::time::timeout(Duration::from_millis(300), l.accept()).await;
        assert!(got.is_err(), "llegó una conexión al servidor");
    }

    // ---- Scan: la página por trozos, sin red ----

    /// Pasa `chunks` por [`Scan`] como lo hace `fetch_id`.
    fn scan_all<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> Result<String, &'static str> {
        let mut scan = Scan::default();
        for c in chunks {
            if let Some(id) = scan.push(c)? {
                return Ok(id);
            }
        }
        Err(NO_VIDEO)
    }

    /// El patrón, el ID y la comilla que lo cierra: lo mínimo que se encuentra.
    fn hit() -> String {
        format!("{PATTERN}{ID}\"")
    }

    #[test]
    fn el_id_partido_en_dos_trozos_se_encuentra_en_cada_corte() {
        let html = page(ID);
        let at = html.find(PATTERN).expect("patrón");
        for k in 1..=45 {
            let (a, b) = html.as_bytes().split_at(at + k - 1);
            assert_eq!(scan_all([a, b]), Ok(ID.to_owned()), "corte {k}");
        }
    }

    #[test]
    fn el_id_en_trozos_de_un_byte_se_encuentra() {
        let html = page(ID);
        assert_eq!(scan_all(html.as_bytes().chunks(1)), Ok(ID.to_owned()));
    }

    #[test]
    fn un_caracter_multibyte_cortado_antes_del_patron_no_estorba() {
        // «ñ» son dos bytes. Cortado en el borde de los trozos:
        let html = format!("{}ñ{}", "x".repeat(100), hit());
        let at = 101; // entre los dos bytes de «ñ»
        let (a, b) = html.as_bytes().split_at(at);
        assert_eq!(scan_all([a, b]), Ok(ID.to_owned()));
        // Y con el repaso del trozo anterior empezando entre sus dos bytes: el primer trozo acaba con
        // 10 caracteres del ID, así que el repaso (39 bytes) arranca justo en el segundo byte de «ñ».
        let cut = 102 + PATTERN.len() + 10;
        let (a, b) = html.as_bytes().split_at(cut);
        assert_eq!(scan_all([a, b]), Ok(ID.to_owned()));
    }

    #[test]
    fn el_tope_de_2_mib_vale_hasta_el_ultimo_byte() {
        // 2 MiB no es múltiplo de 100 000: con bytes de más, el último trozo cruza el tope.
        let trozos = |body: &[u8]| scan_all(body.chunks(100_000));
        // El ID acaba justo en el tope: cuenta, y también si llega en el trozo que lo cruza.
        let mut exacto = vec![b'x'; MAX_PAGE - hit().len()];
        exacto.extend_from_slice(hit().as_bytes());
        assert_eq!(exacto.len(), MAX_PAGE);
        assert_eq!(trozos(&exacto), Ok(ID.to_owned()));
        exacto.push(b'x');
        assert_eq!(trozos(&exacto), Ok(ID.to_owned()));
        // El ID cruza el tope: no se ve.
        let mut cruza = vec![b'x'; MAX_PAGE - 20];
        cruza.extend_from_slice(hit().as_bytes());
        assert_eq!(trozos(&cruza), Err(TOO_BIG));
        // Sin ID: justo el tope es «sin vídeo»; un byte más, «2 MiB».
        assert_eq!(trozos(&vec![b'x'; MAX_PAGE]), Err(NO_VIDEO));
        assert_eq!(trozos(&vec![b'x'; MAX_PAGE + 1]), Err(TOO_BIG));
        assert!(TOO_BIG.contains("2 MiB"), "{TOO_BIG}");
    }
}
