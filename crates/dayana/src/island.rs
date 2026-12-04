//! W-10a, tanda A (#43, RF-06.2, RF-03.4, RF-05, ADR-64 y ADR-65): el ciclo de vida de la isla de
//! Windows. El demonio la lanza al arrancar, la mantiene viva y, si muere, la vuelve a lanzar con una
//! espera creciente y un *nonce* nuevo; si cae en bucle, se rinde y avisa. Todo lo que decide algo está
//! aquí, sin Win32, para probarlo en Linux con un lanzador doble; el lanzador real (`dayana_win32::
//! spawn_child`) lo pone `pipe_server::os`.

use std::future::Future;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana_common::pipe::NonceRole;
use dayana_common::ui_text::ISLAND_FAILED;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::alerts::{AlertStore, Level};
use crate::daemon::lock_recovering;
use crate::pipe_server::NonceTable;

/// Las caídas se cuentan dentro de esta ventana: las de hace más de 10 min ya no cuentan.
pub const CRASH_WINDOW: Duration = Duration::from_secs(600);
/// Con más caídas que estas dentro de la ventana, el demonio deja de relanzar (la 6.ª).
pub const MAX_RESTARTS: usize = 5;

/// Qué hacer tras una caída.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    /// Relanzar tras esta espera.
    After(Duration),
    /// Demasiadas caídas seguidas: no relanzar más.
    GiveUp,
}

/// Las caídas recientes de la isla y la espera que toca tras cada una (ADR-64).
#[derive(Debug, Default)]
pub struct RestartPolicy {
    crashes: Vec<Instant>,
}

impl RestartPolicy {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra una caída en `now`. Tras la n.ª caída dentro de [`CRASH_WINDOW`] (la de hace exactamente
    /// 10 min aún cuenta), espera 1, 2, 4, 8 y 16 s; la 6.ª, [`Restart::GiveUp`]. Con un `now` anterior
    /// a una caída guardada no hay pánico.
    pub fn on_crash(&mut self, now: Instant) -> Restart {
        self.crashes.push(now);
        // `saturating_*`: una caída «del futuro» (reloj atrasado) cuenta como reciente.
        self.crashes
            .retain(|at| now.saturating_duration_since(*at) <= CRASH_WINDOW);
        match u32::try_from(self.crashes.len()) {
            Ok(n @ 1..=5) => Restart::After(Duration::from_secs(1 << (n - 1))),
            _ => Restart::GiveUp,
        }
    }

    /// Vuelve a contar desde cero («Abrir isla»).
    pub fn reset(&mut self) {
        self.crashes.clear();
    }
}

/// El hijo de la isla ya lanzado.
pub trait IslandChild: Send {
    fn pid(&self) -> u32;
    /// Hora de creación del proceso (`GetProcessTimes`): con el PID, a lo que se ata el *nonce*.
    fn creation_time(&self) -> u64;
    /// Da el *nonce* al hijo (en Windows, por su tubería anónima). Nunca va en argv ni en el registro.
    fn give_nonce(&mut self, nonce: &[u8; 32]) -> io::Result<()>;
    /// Espera a que el hijo muera y da su código de salida.
    fn exited(&mut self) -> impl Future<Output = io::Result<u32>> + Send;
}

/// Lanza la isla. El real es `dayana-win-ui --island`; las pruebas lo sustituyen.
pub trait IslandLauncher: Send {
    type Child: IslandChild;
    /// Lanza un hijo, aún sin *nonce*. Si falla, cuenta como una caída.
    fn launch(&mut self) -> io::Result<Self::Child>;
}

/// Las órdenes que recibe el supervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandCommand {
    /// «Abrir isla» de la bandeja: si la isla está viva no hace nada; si no, vuelve a contar desde cero y
    /// la lanza.
    Open,
}

/// Qué toca hacer a continuación.
enum Step {
    Launch,
    Wait(Duration),
    /// Rendida: solo «Abrir isla» la vuelve a lanzar.
    GaveUp,
}

/// Lanza un hijo y le da un *nonce* nuevo, atado a su PID y a su hora de creación. Si falla tras el
/// lanzamiento, el hijo (sin *nonce*) ve el final de su tubería y sale solo.
fn start<L: IslandLauncher>(launcher: &mut L, nonces: &Mutex<NonceTable>) -> io::Result<L::Child> {
    let mut child = launcher.launch()?;
    let nonce = lock_recovering(nonces, "de los nonce de la tubería").issue(
        NonceRole::Island,
        child.pid(),
        child.creation_time(),
    )?;
    child.give_nonce(&nonce)?;
    Ok(child)
}

/// Una caída (o un lanzamiento fallido): la política dice si se espera o se rinde.
fn crashed(policy: &mut RestartPolicy, alerts: &AlertStore) -> Step {
    match policy.on_crash(Instant::now()) {
        Restart::After(wait) => Step::Wait(wait),
        Restart::GiveUp => {
            tracing::error!(
                max = MAX_RESTARTS,
                "la isla cae en bucle: el demonio deja de relanzarla"
            );
            alerts.push(Level::Warn, ISLAND_FAILED);
            Step::GaveUp
        }
    }
}

/// Mantiene viva la isla hasta que `shutdown` se cancela. Orden de cada lanzamiento: `launch`, un
/// *nonce* `NonceRole::Island` atado al PID y la hora del hijo, y `give_nonce`. Cada caída se registra
/// con su código de salida y se relanza tras la espera de [`RestartPolicy`], con un *nonce* nuevo (el
/// anterior ya no vale: va atado al hijo viejo). Al rendirse lo registra con `error` y mete en `alerts`
/// el aviso `ui_text::ISLAND_FAILED`.
pub async fn supervise<L: IslandLauncher>(
    mut launcher: L,
    nonces: Arc<Mutex<NonceTable>>,
    alerts: Arc<AlertStore>,
    mut commands: mpsc::Receiver<IslandCommand>,
    shutdown: CancellationToken,
) {
    let mut policy = RestartPolicy::new();
    let mut step = Step::Launch;
    loop {
        step = match step {
            Step::Launch => match start(&mut launcher, &nonces) {
                Ok(mut child) => {
                    let exited = child.exited();
                    tokio::pin!(exited);
                    let code = loop {
                        tokio::select! {
                            () = shutdown.cancelled() => return,
                            code = &mut exited => break code,
                            // Con la isla viva, «Abrir isla» no hace nada.
                            Some(IslandCommand::Open) = commands.recv() => {}
                        }
                    };
                    match code {
                        Ok(code) => tracing::warn!(
                            code,
                            hex = %format_args!("{code:#x}"),
                            "la isla terminó"
                        ),
                        Err(e) => tracing::warn!(error = %e, "no se pudo esperar a la isla"),
                    }
                    crashed(&mut policy, &alerts)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "no se pudo lanzar la isla");
                    crashed(&mut policy, &alerts)
                }
            },
            Step::Wait(wait) => tokio::select! {
                () = shutdown.cancelled() => return,
                () = tokio::time::sleep(wait) => Step::Launch,
                Some(IslandCommand::Open) = commands.recv() => {
                    policy.reset();
                    Step::Launch
                }
            },
            Step::GaveUp => tokio::select! {
                () = shutdown.cancelled() => return,
                Some(IslandCommand::Open) = commands.recv() => {
                    policy.reset();
                    Step::Launch
                }
            },
        };
    }
}

#[cfg(test)]
mod tests;
