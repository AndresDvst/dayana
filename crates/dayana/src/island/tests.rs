#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-10a, tanda A (#43, ADR-64, ADR-65), fase RED: la política de relanzamiento y el supervisor de la
//! isla, con un lanzador doble y el reloj pausado. Sin Windows, sin procesos y sin ventana.
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`), en `crate::island`:
//! - `RestartPolicy::{new, on_crash(&mut self, Instant) -> Restart, reset}` y
//!   `Restart::{After(Duration), GiveUp}`: tras la caída n.º 1 a 5 dentro de 10 min, `After` 1, 2, 4, 8 y
//!   16 s; la 6.ª, `GiveUp`. La caída de hace exactamente 10 min cuenta; la de hace más, no.
//! - `supervise(launcher, nonces, alerts, commands, shutdown)`: lanza al empezar (sin espera), emite un
//!   `NonceRole::Island` atado al PID y la hora del hijo y se lo da con `give_nonce`; si el hijo muere
//!   (o `launch` falla), registra, espera lo de la política y relanza con un *nonce* nuevo; tras
//!   rendirse deja de lanzar, registra con `error` y mete `ui_text::ISLAND_FAILED` como aviso `Warn`;
//!   `IslandCommand::Open` con la isla viva no hace nada y, si no, pone el contador a cero y lanza;
//!   con `shutdown` cancelado termina (también con la isla viva o en plena espera).

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana_common::pipe::NonceRole;
use dayana_common::ui_text::ISLAND_FAILED;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{
    CRASH_WINDOW, IslandChild, IslandCommand, IslandLauncher, Restart, RestartPolicy, supervise,
};
use crate::alerts::{AlertStore, Level};
use crate::pipe_server::NonceTable;

const SECS: fn(u64) -> Duration = Duration::from_secs;

// ---- la política (función pura) ----

#[test]
fn the_waits_are_1_2_4_8_16_seconds_and_the_sixth_crash_gives_up() {
    let mut policy = RestartPolicy::new();
    let t0 = Instant::now();
    let got: Vec<Restart> = (0..6).map(|n| policy.on_crash(t0 + SECS(n))).collect();
    assert_eq!(
        got,
        [
            Restart::After(SECS(1)),
            Restart::After(SECS(2)),
            Restart::After(SECS(4)),
            Restart::After(SECS(8)),
            Restart::After(SECS(16)),
            Restart::GiveUp,
        ]
    );
    // Una vez rendida, una caída más dentro de la ventana sigue siendo rendirse.
    assert_eq!(policy.on_crash(t0 + SECS(7)), Restart::GiveUp);
}

#[test]
fn crashes_older_than_ten_minutes_do_not_count() {
    let mut policy = RestartPolicy::new();
    let t0 = Instant::now();
    // Una caída suelta cada 11 min: siempre la primera de su ventana, 1 s para siempre.
    for n in 0..20 {
        assert_eq!(
            policy.on_crash(t0 + SECS(11 * 60 * n)),
            Restart::After(SECS(1)),
            "caída {n}"
        );
    }
}

#[test]
fn the_ten_minute_boundary_is_inclusive_and_one_second_more_is_out() {
    let t0 = Instant::now();
    let mut inside = RestartPolicy::new();
    assert_eq!(inside.on_crash(t0), Restart::After(SECS(1)));
    // Hace exactamente 10 min: aún cuenta, es la 2.ª.
    assert_eq!(inside.on_crash(t0 + CRASH_WINDOW), Restart::After(SECS(2)));
    let mut outside = RestartPolicy::new();
    assert_eq!(outside.on_crash(t0), Restart::After(SECS(1)));
    assert_eq!(
        outside.on_crash(t0 + CRASH_WINDOW + SECS(1)),
        Restart::After(SECS(1)),
        "hace más de 10 min: ya no cuenta"
    );
}

#[test]
fn a_crash_spread_over_the_window_gives_up_only_when_six_fit_inside() {
    let mut policy = RestartPolicy::new();
    let t0 = Instant::now();
    // 5 caídas separadas por 100 s (la 5.ª a 400 s): caben en 10 min y esperan 1, 2, 4, 8 y 16.
    for (n, wait) in [1, 2, 4, 8, 16].into_iter().enumerate() {
        let at = t0 + SECS(100 * n as u64);
        assert_eq!(policy.on_crash(at), Restart::After(SECS(wait)), "caída {n}");
    }
    // La 6.ª a 500 s: las seis caben en 10 min.
    assert_eq!(policy.on_crash(t0 + SECS(500)), Restart::GiveUp);
}

#[test]
fn reset_starts_counting_again() {
    let mut policy = RestartPolicy::new();
    let t0 = Instant::now();
    for n in 0..6 {
        policy.on_crash(t0 + SECS(n));
    }
    policy.reset();
    assert_eq!(policy.on_crash(t0 + SECS(7)), Restart::After(SECS(1)));
}

#[test]
fn a_clock_before_a_stored_crash_does_not_panic() {
    let mut policy = RestartPolicy::new();
    let t0 = Instant::now() + SECS(1000);
    assert_eq!(policy.on_crash(t0), Restart::After(SECS(1)));
    // El reloj «va hacia atrás»: sin pánico (la caída anterior cuenta, no se resta un `Instant` mayor).
    assert_eq!(policy.on_crash(t0 - SECS(500)), Restart::After(SECS(2)));
    assert_eq!(policy.on_crash(t0 - SECS(900)), Restart::After(SECS(4)));
}

// ---- el lanzador doble ----

/// Lo que el doble sabe de cada hijo que lanzó.
struct Launched {
    pid: u32,
    born: u64,
    nonce: Option<[u8; 32]>,
    at: Instant,
    die: Option<oneshot::Sender<u32>>,
}

#[derive(Clone, Default)]
struct Fake {
    launched: Arc<Mutex<Vec<Launched>>>,
    /// Cada llamada a `launch`, con éxito o sin él.
    attempts: Arc<AtomicUsize>,
    /// Los resultados de los próximos `launch`: `false` = falla. Vacío = lanza bien.
    script: Arc<Mutex<VecDeque<bool>>>,
}

struct FakeChild {
    index: usize,
    pid: u32,
    born: u64,
    launched: Arc<Mutex<Vec<Launched>>>,
    died: Option<oneshot::Receiver<u32>>,
}

impl IslandChild for FakeChild {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn creation_time(&self) -> u64 {
        self.born
    }

    fn give_nonce(&mut self, nonce: &[u8; 32]) -> io::Result<()> {
        self.launched.lock().expect("candado")[self.index].nonce = Some(*nonce);
        Ok(())
    }

    async fn exited(&mut self) -> io::Result<u32> {
        match self.died.take() {
            Some(rx) => rx
                .await
                .map_err(|_| io::Error::other("el doble soltó al hijo")),
            None => std::future::pending().await,
        }
    }
}

impl IslandLauncher for Fake {
    type Child = FakeChild;

    fn launch(&mut self) -> io::Result<FakeChild> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        let works = self.script.lock().expect("candado").pop_front() != Some(false);
        if !works {
            return Err(io::Error::other("sin memoria para la isla"));
        }
        let (die, died) = oneshot::channel();
        let mut launched = self.launched.lock().expect("candado");
        let index = launched.len();
        let (pid, born) = (100 + index as u32, 5000 + index as u64);
        launched.push(Launched {
            pid,
            born,
            nonce: None,
            at: Instant::now(),
            die: Some(die),
        });
        Ok(FakeChild {
            index,
            pid,
            born,
            launched: Arc::clone(&self.launched),
            died: Some(died),
        })
    }
}

impl Fake {
    fn count(&self) -> usize {
        self.launched.lock().expect("candado").len()
    }

    fn nonce(&self, index: usize) -> [u8; 32] {
        self.launched.lock().expect("candado")[index]
            .nonce
            .expect("el hijo recibió su nonce")
    }

    fn ids(&self, index: usize) -> (u32, u64) {
        let launched = self.launched.lock().expect("candado");
        (launched[index].pid, launched[index].born)
    }

    fn launched_at(&self, index: usize) -> Instant {
        self.launched.lock().expect("candado")[index].at
    }

    /// Mata al hijo `index` con `code` y devuelve el instante.
    fn kill(&self, index: usize, code: u32) -> Instant {
        let die = self.launched.lock().expect("candado")[index]
            .die
            .take()
            .expect("el hijo no había muerto ya");
        die.send(code)
            .expect("el supervisor sigue esperando al hijo");
        Instant::now()
    }
}

struct Rig {
    fake: Fake,
    nonces: Arc<Mutex<NonceTable>>,
    alerts: Arc<AlertStore>,
    commands: mpsc::Sender<IslandCommand>,
    shutdown: CancellationToken,
    task: JoinHandle<()>,
}

fn counter_table() -> Arc<Mutex<NonceTable>> {
    let mut n = 0u8;
    Arc::new(Mutex::new(NonceTable::new(move || {
        n = n.wrapping_add(1);
        Ok([n; 32])
    })))
}

impl Rig {
    fn start(fake: Fake) -> Self {
        let nonces = counter_table();
        let alerts = AlertStore::new();
        let (commands, rx) = mpsc::channel(4);
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(supervise(
            fake.clone(),
            Arc::clone(&nonces),
            Arc::clone(&alerts),
            rx,
            shutdown.clone(),
        ));
        Self {
            fake,
            nonces,
            alerts,
            commands,
            shutdown,
            task,
        }
    }

    /// Espera (en tiempo virtual) a que el doble haya lanzado `n` hijos; falla con mensaje si no.
    async fn launched(&self, n: usize) {
        let waiting = async {
            while self.fake.count() < n {
                assert!(
                    !self.task.is_finished(),
                    "el supervisor terminó (¿todo!()?) con {} lanzamientos de {n}",
                    self.fake.count()
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(3600), waiting)
            .await
            .unwrap_or_else(|_| panic!("no se llegó a {n} lanzamientos: {}", self.fake.count()));
    }

    /// Deja pasar mucho tiempo virtual y comprueba que no se lanzó nada más.
    async fn assert_no_more_than(&self, n: usize) {
        tokio::time::sleep(SECS(3600)).await;
        assert_eq!(self.fake.count(), n, "se lanzó de más");
    }

    fn redeem(&self, nonce: &[u8; 32], pid: u32, born: u64) -> Option<NonceRole> {
        self.nonces
            .lock()
            .expect("candado")
            .redeem(nonce, pid, born)
    }

    async fn finished(self) {
        tokio::time::timeout(SECS(3600), self.task)
            .await
            .expect("el supervisor tenía que terminar")
            .expect("el supervisor no entró en pánico");
    }
}

/// Mata el hijo `index` y espera al siguiente lanzamiento.
async fn crash(rig: &Rig, index: usize, code: u32) -> Instant {
    let died = rig.fake.kill(index, code);
    rig.launched(index + 2).await;
    died
}

// ---- el registro (como en `pipe_server/tests.rs`) ----

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("candado")).into_owned()
    }
}

impl io::Write for Log {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("candado").extend_from_slice(buf);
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

/// Un despachador fijo para todo el binario (lección del 2026-11-16): sin él, con un solo despachador
/// vivo, el interés de un evento se guarda en caché con el del primer hilo que lo toca.
fn pin_dispatchers() {
    static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
}

fn capture_log() -> (Log, tracing::subscriber::DefaultGuard) {
    pin_dispatchers();
    let log = Log::default();
    let sub = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .finish();
    (log, tracing::subscriber::set_default(sub))
}

// ---- el supervisor ----

#[tokio::test(start_paused = true)]
async fn it_launches_the_island_once_at_start_with_an_island_nonce_tied_to_the_child() {
    let rig = Rig::start(Fake::default());
    let started = Instant::now();
    rig.launched(1).await;
    rig.assert_no_more_than(1).await;
    assert!(
        rig.fake.launched_at(0) - started < SECS(1),
        "el primer lanzamiento no espera"
    );
    let (pid, born) = rig.fake.ids(0);
    let nonce = rig.fake.nonce(0);
    // Atado al rol, al PID y a la hora del hijo: con esos datos y solo con esos, se canjea.
    assert_eq!(
        rig.redeem(&nonce, pid, born),
        Some(NonceRole::Island),
        "el nonce es de la isla y del hijo lanzado"
    );
    assert_eq!(rig.redeem(&nonce, pid, born), None, "de un solo uso");
}

#[tokio::test(start_paused = true)]
async fn a_nonce_for_another_pid_or_time_does_not_redeem() {
    let rig = Rig::start(Fake::default());
    rig.launched(1).await;
    let (pid, born) = rig.fake.ids(0);
    let nonce = rig.fake.nonce(0);
    assert_eq!(rig.redeem(&nonce, pid + 1, born), None);
    // Quemado: ni el hijo de verdad lo puede usar ya.
    assert_eq!(rig.redeem(&nonce, pid, born), None);
}

#[tokio::test(start_paused = true)]
async fn when_the_child_dies_it_logs_the_exit_code_and_relaunches_after_the_wait_with_a_new_nonce()
{
    let (log, _guard) = capture_log();
    let rig = Rig::start(Fake::default());
    rig.launched(1).await;
    let waits = [1, 2, 4, 8, 16];
    for (n, wait) in waits.into_iter().enumerate() {
        let died = crash(&rig, n, 0xC000_0005 + n as u32).await;
        assert_eq!(
            rig.fake.launched_at(n + 1) - died,
            SECS(wait),
            "espera tras la caída {}",
            n + 1
        );
    }
    let text = log.text();
    for n in 0..waits.len() {
        let code = (0xC000_0005_u32 + n as u32).to_string();
        assert!(text.contains(&code), "falta el código {code} en:\n{text}");
    }
    // Cada hijo tiene su propio nonce.
    let all: Vec<[u8; 32]> = (0..6).map(|i| rig.fake.nonce(i)).collect();
    for (i, a) in all.iter().enumerate() {
        assert!(all[i + 1..].iter().all(|b| a != b), "nonce repetido");
    }
    // El nonce no se escribe en el registro.
    for secret in [
        all.iter()
            .map(|n| format!("{:02x}", n[0]).repeat(32))
            .collect::<Vec<_>>(),
        all.iter()
            .map(|n| format!("{:?}", &n[..8]))
            .collect::<Vec<_>>(),
    ]
    .concat()
    {
        assert!(!text.contains(&secret), "el nonce no puede ir al registro");
    }
}

#[tokio::test(start_paused = true)]
async fn the_previous_nonce_stops_working_when_the_island_is_relaunched() {
    let rig = Rig::start(Fake::default());
    rig.launched(1).await;
    let old = rig.fake.nonce(0);
    crash(&rig, 0, 1).await;
    let (pid, born) = rig.fake.ids(1);
    assert_ne!((pid, born), rig.fake.ids(0));
    assert_eq!(
        rig.redeem(&old, pid, born),
        None,
        "el nonce viejo no vale para la isla nueva"
    );
    let new = rig.fake.nonce(1);
    assert_ne!(old, new);
    assert_eq!(rig.redeem(&new, pid, born), Some(NonceRole::Island));
}

#[tokio::test(start_paused = true)]
async fn after_giving_up_it_stops_launching_logs_an_error_and_pushes_one_alert() {
    let (log, _guard) = capture_log();
    let rig = Rig::start(Fake::default());
    rig.launched(1).await;
    for n in 0..5 {
        crash(&rig, n, 7).await;
    }
    // Sexta caída: se rinde. Seis lanzamientos en total (el primero y cinco reintentos).
    rig.fake.kill(5, 7);
    rig.assert_no_more_than(6).await;
    let alerts = rig.alerts.snapshot();
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert_eq!(alerts[0].text, ISLAND_FAILED);
    assert_eq!(alerts[0].level, Level::Warn);
    assert!(
        log.text().contains("ERROR"),
        "se registra con error:\n{}",
        log.text()
    );
}

#[tokio::test(start_paused = true)]
async fn a_crash_every_eleven_minutes_is_relaunched_forever_after_one_second() {
    let rig = Rig::start(Fake::default());
    rig.launched(1).await;
    for n in 0..8 {
        tokio::time::sleep(SECS(11 * 60)).await;
        let died = crash(&rig, n, 3).await;
        assert_eq!(rig.fake.launched_at(n + 1) - died, SECS(1), "caída {n}");
    }
    assert!(rig.alerts.snapshot().is_empty(), "nunca se rindió");
}

#[tokio::test(start_paused = true)]
async fn open_island_with_the_island_alive_does_nothing() {
    let rig = Rig::start(Fake::default());
    rig.launched(1).await;
    rig.commands.send(IslandCommand::Open).await.expect("orden");
    rig.assert_no_more_than(1).await;
}

#[tokio::test(start_paused = true)]
async fn open_island_after_giving_up_launches_again_with_the_counter_at_zero() {
    let rig = Rig::start(Fake::default());
    rig.launched(1).await;
    for n in 0..5 {
        crash(&rig, n, 7).await;
    }
    rig.fake.kill(5, 7);
    tokio::time::sleep(SECS(60)).await;
    assert_eq!(rig.fake.count(), 6, "rendida");
    rig.commands.send(IslandCommand::Open).await.expect("orden");
    rig.launched(7).await;
    // El contador está a cero: la caída siguiente espera 1 s y no se rinde.
    let died = crash(&rig, 6, 7).await;
    assert_eq!(rig.fake.launched_at(7) - died, SECS(1));
    // Y el nonce del hijo nuevo vale para él.
    let (pid, born) = rig.fake.ids(7);
    assert_eq!(
        rig.redeem(&rig.fake.nonce(7), pid, born),
        Some(NonceRole::Island)
    );
}

#[tokio::test(start_paused = true)]
async fn cancelling_the_token_while_the_island_is_alive_ends_the_supervisor() {
    let rig = Rig::start(Fake::default());
    rig.launched(1).await;
    rig.shutdown.cancel();
    let fake = rig.fake.clone();
    rig.finished().await;
    assert_eq!(fake.count(), 1);
}

#[tokio::test(start_paused = true)]
async fn cancelling_the_token_during_the_wait_stops_the_relaunch_and_ends() {
    let rig = Rig::start(Fake::default());
    rig.launched(1).await;
    rig.fake.kill(0, 9);
    // El supervisor ya vio la caída y espera 1 s: se cancela antes de que acabe.
    tokio::time::sleep(Duration::from_millis(300)).await;
    rig.shutdown.cancel();
    let fake = rig.fake.clone();
    rig.finished().await;
    tokio::time::sleep(SECS(3600)).await;
    assert_eq!(fake.count(), 1, "no se relanza con el demonio cerrándose");
}

#[tokio::test(start_paused = true)]
async fn a_failing_launcher_counts_as_a_crash_and_is_logged() {
    let (log, _guard) = capture_log();
    let fake = Fake::default();
    // Las dos primeras veces falla; la tercera lanza.
    *fake.script.lock().expect("candado") = VecDeque::from([false, false, true]);
    let rig = Rig::start(fake);
    let started = Instant::now();
    rig.launched(1).await;
    // Fallo 1 → espera 1 s; fallo 2 → espera 2 s; lanza a los 3 s.
    assert_eq!(rig.fake.launched_at(0) - started, SECS(3));
    assert_eq!(rig.fake.attempts.load(Ordering::SeqCst), 3);
    assert!(
        log.text().contains("sin memoria para la isla"),
        "el error del lanzador se registra:\n{}",
        log.text()
    );
    // El hijo que sí salió tiene su nonce.
    let (pid, born) = rig.fake.ids(0);
    assert_eq!(
        rig.redeem(&rig.fake.nonce(0), pid, born),
        Some(NonceRole::Island)
    );
}

#[tokio::test(start_paused = true)]
async fn a_launcher_that_always_fails_gives_up_after_six_attempts_with_one_alert() {
    let fake = Fake::default();
    *fake.script.lock().expect("candado") = VecDeque::from([false; 20]);
    let rig = Rig::start(fake);
    tokio::time::sleep(SECS(3600)).await;
    assert_eq!(rig.fake.attempts.load(Ordering::SeqCst), 6);
    assert_eq!(rig.fake.count(), 0);
    let alerts = rig.alerts.snapshot();
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert_eq!(alerts[0].text, ISLAND_FAILED);
}
