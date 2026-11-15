//! Bloqueo de pantalla (F3-U08, D-6, ADR-25): `org.gnome.ScreenSaver` → `LockState`.

use std::convert::Infallible;
use std::future::{Future, pending, poll_fn};
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use zbus::export::futures_core::Stream;
use zbus::proxy::CacheProperties;

use crate::voice::voice_loop::LockState;

/// Plazo del arranque (proxy, suscripción y `GetActive()`): un bus o un servicio que no contesta
/// no deja la voz sin saber el bloqueo.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

#[zbus::proxy(
    interface = "org.gnome.ScreenSaver",
    default_service = "org.gnome.ScreenSaver",
    default_path = "/org/gnome/ScreenSaver"
)]
trait ScreenSaver {
    fn get_active(&self) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn active_changed(&self, active: bool) -> zbus::Result<()>;
}

/// Vigila `org.gnome.ScreenSaver` por `conn` (la conexión de sesión): manda el estado de
/// `GetActive()` al arrancar y uno por cada `ActiveChanged(b)`.
/// Sin el servicio, con un error o con la señal cortada manda `Unknown`, escribe UN `error!` y
/// termina. Termina también, sin avisar, si `tx` se cierra.
// shortcut: sin reintento (queda Unknown hasta reiniciar el demonio) y GetActive solo al arrancar; añadir reintento con espera si se ve en el uso real
pub async fn watch(conn: zbus::Connection, tx: mpsc::Sender<LockState>) {
    let Err(e) = follow(&conn, &tx).await else {
        return;
    };
    // Falla cerrado (D-6): sin saber el bloqueo, la voz no contesta aprobaciones.
    tracing::error!(error = %e, "no se sabe si la pantalla está bloqueada: la voz no aprobará nada");
    if tx.send(LockState::Unknown).await.is_err() {
        tracing::debug!("la voz ya no escucha el estado del bloqueo");
    }
}

/// `watch` hacia lo que lee el controlador (`out`, que empieza en `Unknown`). Cuando `watch` termina
/// se suelta `out` y el controlador, al verlo cerrado, pasa a `Unknown`; sin controlador, `watch` acaba.
// `watch` sigue con `mpsc`: en un `watch::Sender` dos cambios seguidos se funden y sus pruebas no verían cada uno.
pub async fn feed(conn: zbus::Connection, out: watch::Sender<LockState>) {
    let (tx, mut rx) = mpsc::channel(8);
    let copy = async move {
        while let Some(state) = rx.recv().await {
            if out.send(state).is_err() {
                return;
            }
        }
    };
    tokio::join!(watch(conn, tx), copy);
}

/// La rama del `select!` de `serve`: con `Some`, `source` (`feed`) en su propia tarea, para que un
/// pánico no tumbe el modo texto; el pánico suelta `out` (el controlador pasa a `Unknown`) y deja un
/// `error!`. NO TERMINA NUNCA.
pub async fn run_branch<F>(source: Option<F>) -> Infallible
where
    F: Future<Output = ()> + Send + 'static,
{
    if let Some(source) = source {
        let task = tokio::spawn(source);
        // Soltar la rama (fin del `select!` de `serve`) aborta la tarea: si no, su clon de la
        // conexión haría esperar en vano a `graceful_shutdown` antes del re-exec (F4-U10).
        let _abort = AbortOnDrop(task.abort_handle());
        if let Err(e) = task.await {
            tracing::error!(error = %e, "la vigilancia del bloqueo de pantalla cayó: la voz no aprobará nada");
        }
    }
    pending().await
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// `Ok` solo cuando `tx` se cierra; cualquier otra salida es un fallo.
async fn follow(conn: &zbus::Connection, tx: &mpsc::Sender<LockState>) -> zbus::Result<()> {
    let start = async {
        let proxy = ScreenSaverProxy::builder(conn)
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        // Suscrito antes de preguntar: un cambio entre medias no se pierde.
        let changes = proxy.receive_active_changed().await?;
        let active = proxy.get_active().await?;
        zbus::Result::Ok((changes, active))
    };
    let (mut changes, active) =
        tokio::time::timeout(CALL_TIMEOUT, start)
            .await
            .map_err(|_| {
                zbus::Error::Failure(
                    "org.gnome.ScreenSaver no contestó a tiempo al arrancar".into(),
                )
            })??;
    if tx.send(state(active)).await.is_err() {
        return Ok(());
    }
    loop {
        let signal = tokio::select! {
            () = tx.closed() => return Ok(()),
            signal = poll_fn(|cx| std::pin::Pin::new(&mut changes).poll_next(cx)) => signal,
        };
        let Some(signal) = signal else {
            return Err(zbus::Error::Failure(
                "la señal ActiveChanged se cortó".into(),
            ));
        };
        // Una señal ilegible pudo ser un bloqueo: falla cerrado en vez de ignorarla.
        let active = signal.args()?.active;
        if tx.send(state(active)).await.is_err() {
            return Ok(());
        }
    }
}

fn state(active: bool) -> LockState {
    if active {
        LockState::Locked
    } else {
        LockState::Unlocked
    }
}

#[cfg(test)]
mod tests {
    //! Un `org.gnome.ScreenSaver` falso servido por zbus de verdad sobre `UnixStream::pair()`,
    //! sin bus de sesión (CLAUDE.md §4).
    use std::io;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tokio::net::UnixStream;

    use super::*;
    use crate::test_pipe::{GUID, Pipe};
    use LockState::{Locked, Unknown, Unlocked};

    const PATH: &str = "/org/gnome/ScreenSaver";
    const OWNER: &str = ":1.1";
    const WAIT: Duration = Duration::from_secs(5);

    struct FakeScreenSaver {
        active: bool,
    }

    #[zbus::interface(name = "org.gnome.ScreenSaver")]
    impl FakeScreenSaver {
        fn get_active(&self) -> bool {
            self.active
        }
    }

    /// Con la conexión de pares el proxy pregunta por el dueño del nombre y pide el `AddMatch` al
    /// bus; este finge ser ese bus.
    struct FakeBus;

    #[zbus::interface(name = "org.freedesktop.DBus")]
    impl FakeBus {
        fn add_match(&self, _rule: &str) {}
        fn remove_match(&self, _rule: &str) {}
        fn get_name_owner(&self, _name: &str) -> String {
            OWNER.to_owned()
        }
    }

    /// (servidor, cliente). Con `active` el servidor sirve el falso; con `None`, nada en `PATH`.
    async fn connect(active: Option<bool>) -> (zbus::Connection, zbus::Connection) {
        let (a, b) = UnixStream::pair().expect("par de sockets");
        let mut server = zbus::connection::Builder::authenticated_socket(Pipe(a), GUID)
            .serve_at("/org/freedesktop/DBus", FakeBus);
        if let Some(active) = active {
            server = server.serve_at(PATH, FakeScreenSaver { active });
        }
        let client = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID).build();
        tokio::try_join!(server.build(), client).expect("conexiones")
    }

    /// La señal lleva el emisor del servicio, como la pone un bus de verdad.
    async fn emit(server: &zbus::Connection, active: bool) {
        emit_from(server, OWNER, active).await;
    }

    async fn emit_from(server: &zbus::Connection, sender: &str, active: bool) {
        let signal = zbus::Message::signal(PATH, "org.gnome.ScreenSaver", "ActiveChanged")
            .sender(sender)
            .build(&(active,))
            .expect("mensaje");
        server.send(&signal).await.expect("emitir");
    }

    async fn next(rx: &mut mpsc::Receiver<LockState>) -> Option<LockState> {
        tokio::time::timeout(WAIT, rx.recv())
            .await
            .expect("no llegó ningún estado")
    }

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Log {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("mutex").extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl tracing_subscriber::fmt::MakeWriter<'_> for Log {
        type Writer = Log;
        fn make_writer(&self) -> Log {
            self.clone()
        }
    }

    impl Log {
        fn errors(&self) -> usize {
            let text = String::from_utf8_lossy(&self.0.lock().expect("mutex")).into_owned();
            text.lines().filter(|l| l.contains("ERROR")).count()
        }
    }

    /// Registro de esta prueba (hilo actual: `#[tokio::test]` corre todo en un hilo). El
    /// despachador fijo evita la caché de interés de tracing-core entre pruebas en paralelo.
    fn capture() -> (Log, tracing::subscriber::DefaultGuard) {
        static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
        OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
        let log = Log::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(log.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .finish();
        (log, tracing::subscriber::set_default(subscriber))
    }

    async fn changed(rx: &mut watch::Receiver<LockState>) -> Option<LockState> {
        tokio::time::timeout(WAIT, rx.changed())
            .await
            .expect("no cambió el bloqueo")
            .ok()
            .map(|()| *rx.borrow_and_update())
    }

    #[tokio::test]
    async fn feed_lleva_cada_estado_al_watch_y_al_cortarse_lo_cierra_tras_unknown() {
        let (server, client) = connect(Some(true)).await;
        let (out, mut rx) = watch::channel(Unknown);
        let task = tokio::spawn(feed(client, out));
        assert_eq!(changed(&mut rx).await, Some(Locked));
        emit(&server, false).await;
        assert_eq!(changed(&mut rx).await, Some(Unlocked));
        server.graceful_shutdown().await;
        assert_eq!(changed(&mut rx).await, Some(Unknown));
        // El emisor se suelta: el controlador ve la fuente cerrada.
        assert_eq!(changed(&mut rx).await, None);
        tokio::time::timeout(WAIT, task)
            .await
            .expect("feed debía terminar")
            .expect("feed no debía entrar en pánico");
    }

    #[tokio::test]
    async fn feed_termina_cuando_nadie_lee_el_watch() {
        let (server, client) = connect(Some(true)).await;
        let (out, rx) = watch::channel(Unknown);
        drop(rx);
        let task = tokio::spawn(feed(client, out));
        emit(&server, false).await;
        tokio::time::timeout(WAIT, task)
            .await
            .expect("feed debía terminar")
            .expect("feed no debía entrar en pánico");
    }

    #[tokio::test]
    async fn run_branch_deja_un_error_si_la_fuente_entra_en_panico_y_no_termina() {
        let (log, _guard) = capture();
        let (out, mut rx) = watch::channel(Unknown);
        let source = async move {
            let _out = out;
            panic!("fuente rota");
        };
        let branch = tokio::spawn(run_branch(Some(source)));
        // El pánico suelta el emisor.
        assert_eq!(changed(&mut rx).await, None);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!branch.is_finished(), "la rama no termina nunca");
        assert_eq!(log.errors(), 1);
        branch.abort();
    }

    /// F4-U10: al soltar la rama (fin del `select!` de `serve`), la tarea de la fuente se aborta y
    /// suelta lo que guarda (en producción, un clon de la conexión).
    #[tokio::test]
    async fn soltar_la_rama_aborta_la_tarea_de_la_fuente() {
        let (out, mut rx) = watch::channel(Unknown);
        let source = async move {
            let _out = out;
            pending::<()>().await;
        };
        let branch = tokio::spawn(run_branch(Some(source)));
        tokio::time::sleep(Duration::from_millis(50)).await;
        branch.abort();
        assert!(branch.await.is_err_and(|e| e.is_cancelled()));
        // El emisor cae con la tarea abortada.
        let closed = tokio::time::timeout(WAIT, changed(&mut rx)).await;
        assert_eq!(closed.expect("la fuente debía soltarse"), None);
    }

    #[tokio::test]
    async fn get_active_true_al_arrancar_da_locked() {
        let (_server, client) = connect(Some(true)).await;
        let (tx, mut rx) = mpsc::channel(8);
        tokio::spawn(watch(client, tx));
        assert_eq!(next(&mut rx).await, Some(Locked));
    }

    #[tokio::test]
    async fn get_active_false_al_arrancar_da_unlocked() {
        let (_server, client) = connect(Some(false)).await;
        let (tx, mut rx) = mpsc::channel(8);
        tokio::spawn(watch(client, tx));
        assert_eq!(next(&mut rx).await, Some(Unlocked));
    }

    #[tokio::test]
    async fn active_changed_manda_cada_cambio_en_orden() {
        let (server, client) = connect(Some(true)).await;
        let (tx, mut rx) = mpsc::channel(8);
        tokio::spawn(watch(client, tx));
        assert_eq!(next(&mut rx).await, Some(Locked));
        emit(&server, false).await;
        assert_eq!(next(&mut rx).await, Some(Unlocked));
        emit(&server, true).await;
        assert_eq!(next(&mut rx).await, Some(Locked));
        emit(&server, false).await;
        assert_eq!(next(&mut rx).await, Some(Unlocked));
    }

    #[tokio::test]
    async fn sin_el_servicio_da_unknown_con_un_solo_error() {
        let (log, _guard) = capture();
        let (_server, client) = connect(None).await;
        let (tx, mut rx) = mpsc::channel(8);
        let task = tokio::spawn(watch(client, tx));
        assert_eq!(next(&mut rx).await, Some(Unknown));
        // Termina: no reintenta ni vuelve a escribir en el registro.
        tokio::time::timeout(WAIT, task)
            .await
            .expect("watch debía terminar")
            .expect("watch no debía entrar en pánico");
        assert_eq!(next(&mut rx).await, None);
        assert_eq!(log.errors(), 1);
    }

    #[tokio::test]
    async fn la_senal_cortada_da_unknown_con_un_solo_error() {
        let (log, _guard) = capture();
        let (server, client) = connect(Some(false)).await;
        let (tx, mut rx) = mpsc::channel(8);
        let task = tokio::spawn(watch(client, tx));
        assert_eq!(next(&mut rx).await, Some(Unlocked));
        server.graceful_shutdown().await;
        assert_eq!(next(&mut rx).await, Some(Unknown));
        tokio::time::timeout(WAIT, task)
            .await
            .expect("watch debía terminar")
            .expect("watch no debía entrar en pánico");
        assert_eq!(next(&mut rx).await, None);
        assert_eq!(log.errors(), 1);
    }

    #[tokio::test]
    async fn sin_receptor_termina_sin_error() {
        let (log, _guard) = capture();
        let (server, client) = connect(Some(true)).await;
        let (tx, rx) = mpsc::channel(8);
        drop(rx);
        let task = tokio::spawn(watch(client, tx));
        // Una señal por si el primer envío llegó antes del cierre.
        emit(&server, false).await;
        tokio::time::timeout(WAIT, task)
            .await
            .expect("watch debía terminar")
            .expect("watch no debía entrar en pánico");
        assert_eq!(log.errors(), 0);
    }

    // SEC BAJO (G2 de U08): solo cuenta la señal del dueño de `org.gnome.ScreenSaver`.
    #[tokio::test]
    async fn una_senal_de_otro_emisor_se_ignora() {
        let (server, client) = connect(Some(true)).await;
        let (tx, mut rx) = mpsc::channel(8);
        tokio::spawn(watch(client, tx));
        assert_eq!(next(&mut rx).await, Some(Locked));
        emit_from(&server, ":1.99", false).await;
        // La del dueño, después: si la falsa hubiera pasado, llegaría antes un `Unlocked`.
        emit(&server, true).await;
        assert_eq!(next(&mut rx).await, Some(Locked));
    }

    // R MEDIO (G2 de U08): un bus que no contesta a `AddMatch` / `GetNameOwner` no cuelga el
    // arranque: `Unknown` y un `error!` al cumplirse el plazo.
    #[tokio::test(start_paused = true)]
    async fn un_bus_que_no_contesta_da_unknown_al_cumplirse_el_plazo() {
        let (log, _guard) = capture();
        // Nadie lee el otro extremo: ninguna llamada recibe respuesta.
        let (_silent, b) = UnixStream::pair().expect("par de sockets");
        let client = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID)
            .build()
            .await
            .expect("conexión");
        let (tx, mut rx) = mpsc::channel(8);
        let started = tokio::time::Instant::now();
        let task = tokio::spawn(watch(client, tx));
        let got = tokio::time::timeout(CALL_TIMEOUT + WAIT, rx.recv())
            .await
            .expect("watch se colgó");
        assert_eq!(got, Some(Unknown));
        assert!(started.elapsed() >= CALL_TIMEOUT, "{:?}", started.elapsed());
        tokio::time::timeout(WAIT, task)
            .await
            .expect("watch debía terminar")
            .expect("watch no debía entrar en pánico");
        assert_eq!(log.errors(), 1);
    }
}
