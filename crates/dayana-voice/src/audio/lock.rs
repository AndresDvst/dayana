//! Bloqueo de sesión visto desde la voz: `LockState` propio (el de `dayana` va en W-09b) y las
//! reglas de «falla cerrado» (RF-05): todo lo que no se sabe es `Unknown`, nunca `Unlocked`.

use std::io;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// Estado del bloqueo. `Unknown` = la voz no aprueba nada.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LockState {
    Unknown,
    Locked,
    Unlocked,
}

#[cfg(windows)]
impl From<dayana_win32::session_lock::SessionLock> for LockState {
    fn from(s: dayana_win32::session_lock::SessionLock) -> LockState {
        use dayana_win32::session_lock::SessionLock;
        match s {
            SessionLock::Unknown => LockState::Unknown,
            SessionLock::Locked => LockState::Locked,
            SessionLock::Unlocked => LockState::Unlocked,
        }
    }
}

/// Estado inicial: solo es el consultado si el vigilante arrancó Y la consulta salió bien; si
/// no, `Unknown` (nunca `Unlocked`).
#[must_use]
pub fn resolve_initial(watcher_started: bool, query: io::Result<LockState>) -> LockState {
    match query {
        Ok(state) if watcher_started => state,
        _ => LockState::Unknown,
    }
}

/// Consulta el estado de WTS con plazo (#118): una consulta colgada no debe bloquear el arranque de
/// la voz; vencido el plazo, `TimedOut` (y el llamador lo trata como `Unknown`).
pub fn query_with_deadline(
    query: impl FnOnce() -> io::Result<LockState> + Send + 'static,
    deadline: Duration,
) -> io::Result<LockState> {
    let (tx, rx) = std::sync::mpsc::channel();
    // shortcut: si la consulta cuelga, su hilo queda suelto hasta que WTS vuelva; mejorar si
    // llegan a acumularse (hoy se llama una vez al arrancar).
    std::thread::Builder::new()
        .name("dayana-lock-query".into())
        .spawn(move || {
            // El receptor ya puede no estar (plazo vencido): el resultado tardío se descarta.
            tx.send(query()).ok();
        })?;
    match rx.recv_timeout(deadline) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "la consulta del bloqueo de sesión no respondió a tiempo",
        )),
        // El hilo murió sin enviar: la consulta hizo pánico.
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(io::Error::other(
            "la consulta de WTS terminó sin resultado (pánico)",
        )),
    }
}

/// Plazo de la consulta inicial del bloqueo (#118).
#[cfg(windows)]
const INITIAL_QUERY_DEADLINE: Duration = Duration::from_secs(2);

/// Ordena lo que sale: primero el estado inicial y después cada cambio. Se registra el vigilante
/// ANTES de consultar el estado inicial (así no se pierde un bloqueo entre medias), y si un cambio
/// llega antes que el inicial, el inicial (más viejo) se descarta.
pub struct LockFeed<F: Fn(LockState) + Send + Sync> {
    emit: F,
    /// `true` en cuanto salió el inicial o un cambio. Se emite con el cerrojo tomado: así el orden
    /// de salida es el de llegada (`emit` no debe volver a entrar en el feed).
    seen_change: Mutex<bool>,
}

impl<F: Fn(LockState) + Send + Sync> LockFeed<F> {
    #[must_use]
    pub fn new(emit: F) -> LockFeed<F> {
        LockFeed {
            emit,
            seen_change: Mutex::new(false),
        }
    }

    /// Emite el estado inicial, una sola vez y salvo que ya haya salido un cambio.
    pub fn initial(&self, state: LockState) {
        // Un pánico ajeno no cambia lo que guarda el cerrojo (un bool).
        let mut seen = self
            .seen_change
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !*seen {
            *seen = true;
            (self.emit)(state);
        }
    }

    /// Emite un cambio.
    pub fn change(&self, state: LockState) {
        let mut seen = self
            .seen_change
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *seen = true;
        (self.emit)(state);
    }
}

/// Vigilante del bloqueo: `start` registra el aviso de WTS, consulta el estado (con plazo) y emite
/// primero el inicial y luego cada cambio. Si no puede arrancar (también `Err`), o el hilo muere,
/// emite `Unknown`. `Drop` lo para. `dayana::platform::windows::voice::lock_watch` lo conecta con la voz.
#[cfg(windows)]
pub struct LockWatcher {
    _watcher: dayana_win32::session_lock::SessionLockWatcher,
}

#[cfg(windows)]
impl LockWatcher {
    /// `emit` corre en el hilo del vigilante (y el inicial, en el de quien llama).
    ///
    /// # Errors
    /// Si el vigilante de WTS no arranca; `emit` ya recibió `Unknown`.
    pub fn start(emit: impl Fn(LockState) + Send + Sync + 'static) -> io::Result<LockWatcher> {
        use dayana_win32::session_lock::current_session_lock;

        LockWatcher::start_with(
            emit,
            || current_session_lock().map(LockState::from),
            INITIAL_QUERY_DEADLINE,
        )
    }

    fn start_with(
        emit: impl Fn(LockState) + Send + Sync + 'static,
        query: impl FnOnce() -> io::Result<LockState> + Send + 'static,
        deadline: Duration,
    ) -> io::Result<LockWatcher> {
        use dayana_win32::session_lock::SessionLockWatcher;

        let feed = std::sync::Arc::new(LockFeed::new(emit));
        let on_change = std::sync::Arc::clone(&feed);
        // Primero el vigilante y después la consulta: un bloqueo entre las dos no se pierde.
        let watcher = SessionLockWatcher::start(move |s| on_change.change(s.into()));
        let query = query_with_deadline(query, deadline);
        feed.initial(resolve_initial(watcher.is_ok(), query));
        // Este crate no registra (sin `tracing`): el error sale a quien llama.
        watcher.map(|w| LockWatcher { _watcher: w })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::LockState::{Locked, Unknown, Unlocked};
    use super::*;

    type Log = Arc<Mutex<Vec<LockState>>>;

    fn feed() -> (LockFeed<impl Fn(LockState) + Send + Sync>, Log) {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let l = Arc::clone(&log);
        (LockFeed::new(move |s| l.lock().unwrap().push(s)), log)
    }

    #[test]
    fn el_inicial_consultado_vale_si_todo_fue_bien() {
        assert_eq!(resolve_initial(true, Ok(Unlocked)), Unlocked);
        assert_eq!(resolve_initial(true, Ok(Locked)), Locked);
        assert_eq!(resolve_initial(true, Ok(Unknown)), Unknown);
    }

    #[test]
    fn si_la_consulta_falla_es_unknown_nunca_unlocked() {
        assert_eq!(resolve_initial(true, Err(io::Error::other("WTS"))), Unknown);
    }

    #[test]
    fn si_el_vigilante_no_arranco_es_unknown_aunque_la_consulta_diga_unlocked() {
        assert_eq!(resolve_initial(false, Ok(Unlocked)), Unknown);
        assert_eq!(resolve_initial(false, Ok(Locked)), Unknown);
        assert_eq!(
            resolve_initial(false, Err(io::Error::other("WTS"))),
            Unknown
        );
    }

    #[test]
    fn primero_el_inicial_y_despues_cada_cambio() {
        let (f, log) = feed();
        f.initial(Unlocked);
        f.change(Locked);
        f.change(Unlocked);
        assert_eq!(*log.lock().unwrap(), [Unlocked, Locked, Unlocked]);
    }

    #[test]
    fn un_cambio_anterior_al_inicial_descarta_el_inicial_viejo() {
        let (f, log) = feed();
        f.change(Locked);
        f.initial(Unlocked);
        assert_eq!(*log.lock().unwrap(), [Locked]);
    }

    #[test]
    fn el_fallo_del_vigilante_se_emite_como_unknown() {
        let (f, log) = feed();
        f.initial(Unlocked);
        f.change(Unknown);
        assert_eq!(*log.lock().unwrap(), [Unlocked, Unknown]);
    }

    // --- NUEVAS de D2-T2 (#86, #118) ---

    // NUEVA #86: `initial` solo puede salir una vez; el segundo no pisa al primero.
    #[test]
    fn initial_emite_una_sola_vez() {
        let (f, log) = feed();
        f.initial(Unlocked);
        f.initial(Locked);
        assert_eq!(*log.lock().unwrap(), [Unlocked]);
    }

    // NUEVA #86: con hilos, nunca sale un `initial` después de un `change` y el último estado
    // emitido es el del cambio (no se pierde ni se invierte).
    #[test]
    fn orden_con_hilos_el_ultimo_estado_es_el_del_cambio() {
        for _ in 0..200 {
            let (f, log) = feed();
            let f = Arc::new(f);
            let barrier = Arc::new(std::sync::Barrier::new(3));
            let (fa, ba) = (Arc::clone(&f), Arc::clone(&barrier));
            let (fb, bb) = (Arc::clone(&f), Arc::clone(&barrier));
            let (fc, bc) = (Arc::clone(&f), Arc::clone(&barrier));
            let hs = [
                std::thread::spawn(move || {
                    ba.wait();
                    fa.initial(Unlocked);
                }),
                std::thread::spawn(move || {
                    bb.wait();
                    fb.initial(Unlocked);
                }),
                std::thread::spawn(move || {
                    bc.wait();
                    fc.change(Locked);
                }),
            ];
            for h in hs {
                h.join().unwrap();
            }
            let got = log.lock().unwrap().clone();
            assert_eq!(got.last(), Some(&Locked), "{got:?}");
            let first_locked = got.iter().position(|s| *s == Locked).unwrap();
            assert!(
                got[first_locked..].iter().all(|s| *s == Locked),
                "un initial salió tras el cambio: {got:?}"
            );
            assert!(
                got.iter().filter(|s| **s == Unlocked).count() <= 1,
                "initial emitió varias veces: {got:?}"
            );
        }
    }

    // NUEVA #118: una consulta colgada no bloquea; vence el plazo con `TimedOut`.
    #[test]
    fn una_consulta_colgada_vence_el_plazo() {
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = query_with_deadline(
                move || {
                    // Doble que «no vuelve» hasta que la prueba lo suelta.
                    release_rx.recv().ok();
                    Ok(Unlocked)
                },
                Duration::from_millis(200),
            );
            done_tx.send(r).ok();
        });
        let got = done_rx.recv_timeout(Duration::from_secs(3));
        release_tx.send(()).ok();
        let r = got.expect("query_with_deadline no volvió: la consulta colgada bloquea");
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    // NUEVA #118: una consulta rápida pasa tal cual.
    #[test]
    fn una_consulta_rapida_devuelve_su_estado() {
        let r = query_with_deadline(|| Ok(Locked), Duration::from_secs(2));
        assert_eq!(r.unwrap(), Locked);
    }

    // --- Wine (sin sesión real) ---

    // NUEVA #118: una consulta que hace pánico no es un plazo vencido.
    #[test]
    fn una_consulta_con_panico_no_es_timeout() {
        let r = query_with_deadline(|| panic!("WTS"), Duration::from_secs(2));
        let e = r.unwrap_err();
        assert_ne!(e.kind(), io::ErrorKind::TimedOut);
        assert!(e.to_string().contains("pánico"));
    }

    // NUEVA #118: `start` no espera a una consulta colgada: el inicial sale `Unknown` dentro del plazo.
    #[cfg(windows)]
    #[test]
    fn start_con_consulta_colgada_emite_unknown_dentro_del_plazo() {
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let l = Arc::clone(&log);
        let t0 = std::time::Instant::now();
        // Con o sin WTS en Wine, el inicial es `Unknown`; solo importa que no cuelgue.
        let w = LockWatcher::start_with(
            move |s| l.lock().unwrap().push(s),
            move || {
                release_rx.recv().ok();
                Ok(Unlocked)
            },
            Duration::from_millis(200),
        );
        let took = t0.elapsed();
        release_tx.send(()).ok();
        assert!(
            took < Duration::from_secs(3),
            "start esperó a la consulta: {took:?}"
        );
        assert_eq!(log.lock().unwrap().first(), Some(&Unknown));
        drop(w);
    }

    #[cfg(windows)]
    #[test]
    fn el_vigilante_emite_un_estado_inicial_y_se_para_limpio() {
        let (tx, rx) = std::sync::mpsc::channel();
        let w = LockWatcher::start(move |s| {
            // El receptor puede haber desaparecido ya al parar; no es un fallo.
            tx.send(s).ok();
        });
        // Siempre sale UN estado inicial, aunque WTS falle (entonces, `Unknown`).
        rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        drop(w);
    }

    // --- PC real (sin elevar; no bloquea la sesión) ---

    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: WTS de la sesión interactiva desbloqueada"]
    fn el_vigilante_real_emite_unlocked_al_empezar() {
        let (tx, rx) = std::sync::mpsc::channel();
        let w = LockWatcher::start(move |s| {
            tx.send(s).ok();
        })
        .expect("el vigilante arranca");
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap(),
            Unlocked
        );
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(500))
                .is_err(),
            "nadie bloqueó"
        );
        drop(w);
    }
}
