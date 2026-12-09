//! La pausa de la música al oír «Dayana» (MA-06, RF-08.14, D-33), igual en todos los sistemas: qué se
//! pausa y qué se reanuda (solo lo que pausó Dayana). Cada sistema pone su [`Players`]: MPRIS en Linux
//! (`platform::linux::tools::media`) y SMTC en Windows (`platform::windows::tools::media`).

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaybackStatus {
    Playing,
    Paused,
    Stopped,
    Other,
}

/// Un reproductor tal como lo ve la pausa de MA-06.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    /// Con lo que se le mandan órdenes: nombre de bus (Linux) o `app_id` (Windows).
    pub(crate) id: String,
    pub(crate) status: PlaybackStatus,
    /// Ya saneado.
    pub(crate) title: Option<String>,
    /// Es Microsoft Edge (D-33).
    pub(crate) edge: bool,
}

/// Una orden de la pausa de MA-06.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Order {
    Pause,
    Play,
}

/// Lo que la pausa de MA-06 necesita del sistema: el real y un doble en las pruebas (CC-03).
pub(crate) trait Players: Send + Sync {
    /// Los reproductores que contestan a tiempo.
    fn list(&self) -> impl Future<Output = Vec<Snapshot>> + Send;
    /// El `PlaybackStatus` de `id`; `None` si no se pudo leer.
    fn status(&self, id: &str) -> impl Future<Output = Option<PlaybackStatus>> + Send;
    /// Manda `order`; `false` si no llegó.
    fn send(&self, id: &str, order: Order) -> impl Future<Output = bool> + Send;
}

/// Los reproductores que Dayana pausó al oír «Dayana» (MA-06, RF-08.14).
// shortcut: en Linux la identidad es el nombre de bus y no su propietario único (`:1.N`); si otro proceso del mismo usuario toma el nombre, recibiría el `Play`: cambiar a `GetNameOwner` si se ve en la G3 (SEC M3)
#[derive(Debug, Default)]
pub(crate) struct PausedSet {
    names: Mutex<Vec<String>>,
    /// Sube con cada [`PausedSet::forget_paused`]: una pausa en vuelo que empezó antes no apunta.
    generation: AtomicU64,
}

impl PausedSet {
    // Un candado envenenado no deja una lista de nombres a medias.
    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Pausa los que están en `Playing`. Edge no se pausa con Meet (D-33).
    pub(crate) async fn pause_playing(&self, players: &impl Players, meet: bool) {
        let generation = self.generation.load(Ordering::SeqCst);
        let mut paused = 0;
        for p in players.list().await {
            if p.status != PlaybackStatus::Playing || keeps_playing(&p, meet) {
                continue;
            }
            if players.send(&p.id, Order::Pause).await {
                let mut list = self.lock();
                // Con el candado: `forget_paused` sube la generación también con él.
                if self.generation.load(Ordering::SeqCst) == generation && !list.contains(&p.id) {
                    list.push(p.id);
                }
                paused += 1;
            }
        }
        if paused > 0 {
            tracing::info!(pausados = paused, "media: música pausada al oír «Dayana»");
        } else {
            // Sin nada que pausar no se dice que se pausó música (#149.9).
            tracing::debug!("media: ningún reproductor sonando que pausar");
        }
    }

    /// Reanuda solo los pausados por Dayana que siguen en `Paused`, y olvida la lista.
    pub(crate) async fn resume_paused(&self, players: &impl Players) {
        // Se olvida también lo que no se pueda reanudar: un nombre viejo no debe recibir un `Play`.
        let ours = std::mem::take(&mut *self.lock());
        if ours.is_empty() {
            return;
        }
        let (mut resumed, mut failed) = (0, 0);
        for name in &ours {
            match players.status(name).await {
                Some(PlaybackStatus::Paused) if players.send(name, Order::Play).await => {
                    resumed += 1;
                }
                Some(PlaybackStatus::Paused) | None => failed += 1,
                // Suena o se paró: lo cambió el usuario, no se toca.
                Some(_) => {}
            }
        }
        if failed > 0 {
            tracing::warn!(
                fallidos = failed,
                "media: no se pudo reanudar parte de la música pausada al oír «Dayana»"
            );
        }
        tracing::info!(reanudados = resumed, "media: música reanudada");
    }

    /// Olvida lo pausado: una orden de música del usuario manda sobre la reanudación.
    pub(crate) fn forget_paused(&self) {
        let mut list = self.lock();
        self.generation.fetch_add(1, Ordering::SeqCst);
        list.clear();
    }
}

/// D-33: Edge sigue sonando si hay una reunión o su pestaña es la de Meet. Sin título no se sabe:
/// sigue sonando (falla cerrado).
// shortcut: Edge lo reconoce cada sistema por su id (Linux: `label` «edge», error 17) y Meet por «Meet» en el título; comprobar ambos en la G3 en el PC (C-12)
fn keeps_playing(p: &Snapshot, meet: bool) -> bool {
    if !p.edge {
        return false;
    }
    if meet {
        return true;
    }
    match p.title.as_deref() {
        Some(t) => t.contains("Meet"),
        None => {
            tracing::debug!("media: Edge sin título legible; no se pausa (D-33)");
            true
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
mod tests {
    use super::*;

    // ---- MA-06: pausar y reanudar con un doble de `Players` (sin D-Bus real, CC-03) ----

    const SPOTIFY: &str = "org.mpris.MediaPlayer2.spotify";
    const VLC: &str = "org.mpris.MediaPlayer2.vlc";
    const MPD: &str = "org.mpris.MediaPlayer2.mpd";
    const EDGE: &str = "org.mpris.MediaPlayer2.edge";

    fn snap(id: &str, status: PlaybackStatus, title: &str) -> Snapshot {
        Snapshot {
            id: id.to_owned(),
            status,
            title: Some(title.to_owned()),
            edge: id == EDGE,
        }
    }

    /// Reproductores en memoria: `Pause` los deja en `Paused` y `Play` en `Playing`.
    #[derive(Default)]
    struct Fake {
        players: Mutex<Vec<Snapshot>>,
        sent: Mutex<Vec<(String, Order)>>,
        /// `list` devuelve vacío, como la `Session` de MPRIS sin `ListNames`.
        list_fails: bool,
        /// `send` no llega (y no cambia el estado).
        send_fails: bool,
        /// Se llama dentro de cada `send`, antes de contestar.
        on_send: Option<Box<dyn Fn() + Send + Sync>>,
    }

    impl Fake {
        fn with(players: Vec<Snapshot>) -> Fake {
            Fake {
                players: Mutex::new(players),
                ..Fake::default()
            }
        }
        /// Lo que hace el usuario a mano, fuera de Dayana.
        fn set(&self, bus_name: &str, status: PlaybackStatus) {
            for p in self.players.lock().expect("mutex").iter_mut() {
                if p.id == bus_name {
                    p.status = status;
                }
            }
        }
        fn sent(&self) -> Vec<(String, Order)> {
            self.sent.lock().expect("mutex").clone()
        }
    }

    impl Players for Fake {
        async fn list(&self) -> Vec<Snapshot> {
            if self.list_fails {
                return Vec::new();
            }
            self.players.lock().expect("mutex").clone()
        }
        /// `None` si ya no está, como un reproductor que se cerró.
        async fn status(&self, bus_name: &str) -> Option<PlaybackStatus> {
            let players = self.players.lock().expect("mutex");
            players.iter().find(|p| p.id == bus_name).map(|p| p.status)
        }
        async fn send(&self, bus_name: &str, order: Order) -> bool {
            if let Some(hook) = &self.on_send {
                hook();
            }
            self.sent
                .lock()
                .expect("mutex")
                .push((bus_name.to_owned(), order));
            if self.send_fails {
                return false;
            }
            let status = match order {
                Order::Pause => PlaybackStatus::Paused,
                Order::Play => PlaybackStatus::Playing,
            };
            self.set(bus_name, status);
            true
        }
    }

    fn order(bus_name: &str, order: Order) -> (String, Order) {
        (bus_name.to_owned(), order)
    }

    #[tokio::test]
    async fn pause_playing_only_pauses_what_is_playing() {
        let fake = Fake::with(vec![
            snap(SPOTIFY, PlaybackStatus::Playing, "a"),
            snap(VLC, PlaybackStatus::Paused, "b"),
            snap(MPD, PlaybackStatus::Stopped, "c"),
        ]);
        PausedSet::default().pause_playing(&fake, false).await;
        assert_eq!(fake.sent(), vec![order(SPOTIFY, Order::Pause)]);
    }

    #[tokio::test]
    async fn resume_only_plays_what_dayana_paused_and_is_still_paused() {
        let fake = Fake::with(vec![
            snap(SPOTIFY, PlaybackStatus::Playing, "a"),
            snap(VLC, PlaybackStatus::Playing, "b"),
            snap(MPD, PlaybackStatus::Playing, "c"),
        ]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        // El usuario retoma uno a mano y para otro: Dayana no los toca.
        fake.set(VLC, PlaybackStatus::Playing);
        fake.set(MPD, PlaybackStatus::Stopped);
        let before = fake.sent().len();
        paused.resume_paused(&fake).await;
        assert_eq!(fake.sent()[before..], [order(SPOTIFY, Order::Play)]);
    }

    #[tokio::test]
    async fn what_the_user_paused_before_is_never_resumed() {
        let fake = Fake::with(vec![
            snap(SPOTIFY, PlaybackStatus::Playing, "a"),
            snap(VLC, PlaybackStatus::Paused, "b"),
        ]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        paused.resume_paused(&fake).await;
        assert_eq!(
            fake.sent(),
            vec![order(SPOTIFY, Order::Pause), order(SPOTIFY, Order::Play)]
        );
    }

    #[tokio::test]
    async fn after_forget_paused_nothing_is_resumed() {
        let fake = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        paused.forget_paused();
        paused.resume_paused(&fake).await;
        assert_eq!(fake.sent(), vec![order(SPOTIFY, Order::Pause)]);
    }

    #[tokio::test]
    async fn resume_without_a_previous_pause_does_nothing() {
        let fake = Fake::with(vec![snap(VLC, PlaybackStatus::Paused, "b")]);
        PausedSet::default().resume_paused(&fake).await;
        assert!(fake.sent().is_empty());
    }

    #[tokio::test]
    async fn a_second_resume_does_nothing() {
        let fake = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        paused.resume_paused(&fake).await;
        // Otro `Pause` a mano y un `resume` de más: la lista ya se olvidó.
        fake.set(SPOTIFY, PlaybackStatus::Paused);
        paused.resume_paused(&fake).await;
        assert_eq!(
            fake.sent(),
            vec![order(SPOTIFY, Order::Pause), order(SPOTIFY, Order::Play)]
        );
    }

    #[tokio::test]
    async fn edge_is_not_paused_while_meet_is_on() {
        let fake = Fake::with(vec![snap(EDGE, PlaybackStatus::Playing, "Música")]);
        PausedSet::default().pause_playing(&fake, true).await;
        assert!(fake.sent().is_empty());
    }

    #[tokio::test]
    async fn edge_with_meet_in_the_title_is_not_paused() {
        let fake = Fake::with(vec![snap(
            EDGE,
            PlaybackStatus::Playing,
            "Reunión - Meet - abc-defg",
        )]);
        PausedSet::default().pause_playing(&fake, false).await;
        assert!(fake.sent().is_empty());
    }

    #[tokio::test]
    async fn edge_playing_music_without_meet_is_paused() {
        let fake = Fake::with(vec![snap(EDGE, PlaybackStatus::Playing, "Una canción")]);
        PausedSet::default().pause_playing(&fake, false).await;
        assert_eq!(fake.sent(), vec![order(EDGE, Order::Pause)]);
    }

    #[tokio::test]
    async fn only_edge_gets_the_meet_exception() {
        let fake = Fake::with(vec![snap(
            SPOTIFY,
            PlaybackStatus::Playing,
            "Meet me halfway",
        )]);
        PausedSet::default().pause_playing(&fake, true).await;
        assert_eq!(fake.sent(), vec![order(SPOTIFY, Order::Pause)]);
    }

    /// El registro de lo que pasa dentro de `f`, con un despachador fijo para que el interés de un
    /// `tracing::…!` no quede en caché como «nunca» por otra prueba (lección de F5,
    /// `pin_dispatchers` en `tests/alerts.rs`).
    async fn capture<F: Future<Output = ()>>(f: F) -> String {
        static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
        OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
        let buf = std::sync::Arc::new(Mutex::new(Vec::<u8>::new()));
        let writer = {
            let buf = buf.clone();
            move || LogWriter(buf.clone())
        };
        let subscriber = tracing_subscriber::fmt()
            .with_writer(writer)
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        f.await;
        drop(guard);
        String::from_utf8_lossy(&buf.lock().expect("mutex")).into_owned()
    }

    /// El título lo escribe una app ajena: no sale por el registro (ni al pausar ni al reanudar).
    #[tokio::test]
    async fn the_log_never_has_titles() {
        let fake = Fake::with(vec![snap(
            SPOTIFY,
            PlaybackStatus::Playing,
            "TITULO-SECRETO-123",
        )]);
        let paused = PausedSet::default();
        let text = capture(async {
            paused.pause_playing(&fake, false).await;
            paused.resume_paused(&fake).await;
        })
        .await;
        assert_eq!(fake.sent().len(), 2, "se pausó y se reanudó");
        assert!(!text.contains("TITULO-SECRETO-123"), "{text}");
    }

    /// #149.9: «música pausada» solo se registra si de verdad se pausó algo.
    #[tokio::test]
    async fn the_log_only_says_paused_when_something_was_paused() {
        let nothing = Fake::with(vec![snap(VLC, PlaybackStatus::Paused, "b")]);
        let text = capture(async {
            PausedSet::default().pause_playing(&nothing, false).await;
        })
        .await;
        assert!(!text.contains("música pausada"), "{text}");

        let playing = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        let text = capture(async {
            PausedSet::default().pause_playing(&playing, false).await;
        })
        .await;
        assert!(text.contains("música pausada"), "{text}");
    }

    struct LogWriter(std::sync::Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogWriter {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("mutex").extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Punto 3 (G2): reanudar ya no depende de listar el bus entero; basta leer cada estado.
    #[tokio::test]
    async fn resume_does_not_need_the_list() {
        let mut fake = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        fake.list_fails = true;
        paused.resume_paused(&fake).await;
        assert_eq!(
            fake.sent(),
            vec![order(SPOTIFY, Order::Pause), order(SPOTIFY, Order::Play)]
        );
    }

    /// Punto 3 (G2): si no se puede leer el estado (el reproductor se cerró), un `warn` con el
    /// número, sin nombres, y la lista se olvida igualmente.
    #[tokio::test]
    async fn an_unreadable_status_warns_and_is_forgotten() {
        let fake = Fake::with(vec![
            snap(SPOTIFY, PlaybackStatus::Playing, "a"),
            snap(VLC, PlaybackStatus::Playing, "b"),
        ]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        fake.players
            .lock()
            .expect("mutex")
            .retain(|p| p.id != SPOTIFY);
        let text = capture(paused.resume_paused(&fake)).await;
        assert!(text.contains("WARN"), "{text}");
        assert!(text.contains("fallidos=1"), "{text}");
        assert!(!text.contains(SPOTIFY), "sin nombres: {text}");
        assert!(paused.lock().is_empty(), "la lista se olvida");
        assert_eq!(fake.sent().last(), Some(&order(VLC, Order::Play)));
    }

    /// Punto 3 (G2): un `Play` que no llega también da el `warn` y se olvida.
    #[tokio::test]
    async fn a_failed_play_warns_and_is_forgotten() {
        let mut fake = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        fake.send_fails = true;
        let text = capture(paused.resume_paused(&fake)).await;
        assert!(text.contains("fallidos=1"), "{text}");
        assert!(paused.lock().is_empty());
    }

    /// Punto 4 (G2): una orden del usuario que llega mientras se manda el `Pause` gana: esa pausa
    /// no se apunta y luego no se reanuda.
    #[tokio::test]
    async fn forget_during_a_pause_in_flight_wins() {
        let paused = std::sync::Arc::new(PausedSet::default());
        let mut fake = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        let during = std::sync::Arc::clone(&paused);
        fake.on_send = Some(Box::new(move || during.forget_paused()));
        paused.pause_playing(&fake, false).await;
        assert!(paused.lock().is_empty(), "la pausa en vuelo no se apunta");
        fake.on_send = None;
        paused.resume_paused(&fake).await;
        assert_eq!(fake.sent(), vec![order(SPOTIFY, Order::Pause)]);
    }

    /// Punto 5 (G2): sin título no se sabe si es Meet: Edge sigue sonando (falla cerrado).
    #[tokio::test]
    async fn edge_without_a_title_is_not_paused() {
        let fake = Fake::with(vec![Snapshot {
            id: EDGE.to_owned(),
            status: PlaybackStatus::Playing,
            title: None,
            edge: true,
        }]);
        PausedSet::default().pause_playing(&fake, false).await;
        assert!(fake.sent().is_empty());
    }

    /// Punto 6 (G2): un `Pause` que no llega no entra en la lista: luego no hay `Play`.
    #[tokio::test]
    async fn a_failed_pause_is_not_remembered() {
        let mut fake = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        fake.send_fails = true;
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        assert!(paused.lock().is_empty());
        // El usuario lo pausa a mano: no es de Dayana.
        fake.set(SPOTIFY, PlaybackStatus::Paused);
        fake.send_fails = false;
        paused.resume_paused(&fake).await;
        assert_eq!(fake.sent(), vec![order(SPOTIFY, Order::Pause)]);
    }
}
