//! Bloqueo de sesión visto desde la voz: `LockState` propio (el de `dayana` va en W-09b) y las
//! reglas de «falla cerrado» (RF-05): todo lo que no se sabe es `Unknown`, nunca `Unlocked`.

use std::io;
use std::sync::{Mutex, PoisonError};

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

/// Ordena lo que sale: primero el estado inicial y después cada cambio. Se registra el vigilante
/// ANTES de consultar el estado inicial (así no se pierde un bloqueo entre medias), y si un cambio
/// llega antes que el inicial, el inicial (más viejo) se descarta.
pub struct LockFeed<F: Fn(LockState) + Send + Sync> {
    emit: F,
    /// Se emite con el cerrojo tomado: así el orden de salida es el de llegada (`emit` no debe
    /// volver a entrar en el feed).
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

    /// Emite el estado inicial, salvo que ya haya salido un cambio.
    pub fn initial(&self, state: LockState) {
        // Un pánico ajeno no cambia lo que guarda el cerrojo (un bool).
        let seen = self
            .seen_change
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !*seen {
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

/// Vigilante del bloqueo: `start` registra el aviso de WTS, consulta el estado y emite primero el
/// inicial y luego cada cambio. Si no puede arrancar, o el hilo muere, emite `Unknown`.
/// `Drop` lo para. Se queda en `dayana-voice`; W-09b lo conecta con `dayana::voice`.
#[cfg(windows)]
pub struct LockWatcher {
    _watcher: Option<dayana_win32::session_lock::SessionLockWatcher>,
}

#[cfg(windows)]
impl LockWatcher {
    /// `emit` corre en el hilo del vigilante (y el inicial, en el de quien llama).
    pub fn start(emit: impl Fn(LockState) + Send + Sync + 'static) -> LockWatcher {
        use dayana_win32::session_lock::{SessionLockWatcher, current_session_lock};

        let feed = std::sync::Arc::new(LockFeed::new(emit));
        let on_change = std::sync::Arc::clone(&feed);
        // Primero el vigilante y después la consulta: un bloqueo entre las dos no se pierde.
        let watcher = SessionLockWatcher::start(move |s| on_change.change(s.into()));
        let query = current_session_lock().map(LockState::from);
        feed.initial(resolve_initial(watcher.is_ok(), query));
        // shortcut: sin reintentos si WTS no arranca (Linux usa 2/5/15/30 s); W-09b decide al conectarlo al bucle de voz
        match watcher {
            Ok(w) => LockWatcher { _watcher: Some(w) },
            // El fallo ya salió como `Unknown`; este crate no registra (sin `tracing`).
            Err(_) => LockWatcher { _watcher: None },
        }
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

    // --- Wine (sin sesión real) ---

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
        });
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
