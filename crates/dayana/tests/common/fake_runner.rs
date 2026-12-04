//! Doble de prueba de `CommandRunner`: registra cada `CmdSpec` y devuelve las salidas programadas.
#![allow(dead_code)] // cada archivo de pruebas usa solo una parte

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana::exec::{CmdOutput, CmdSpec, CommandRunner};
use tokio_util::sync::CancellationToken;

/// `Clone` comparte la cola y el registro: una copia va al `Executor` y la otra se queda en la prueba.
#[derive(Clone)]
pub struct FakeRunner {
    queue: Arc<Mutex<VecDeque<CmdOutput>>>,
    calls: Arc<Mutex<Vec<CmdSpec>>>,
    /// Espera antes de devolver la salida; la cancelación la corta con `cancelled: true`.
    delay: Option<Duration>,
    /// Se llama al recibir cada orden, antes de contestarla: deja a la prueba mirar el estado del
    /// mundo (la BD) justo en el momento del lanzamiento.
    probe: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for FakeRunner {
    fn default() -> Self {
        FakeRunner::new(Vec::new())
    }
}

impl FakeRunner {
    pub fn new(outputs: Vec<CmdOutput>) -> FakeRunner {
        #[cfg(windows)]
        super::policy_env::ensure_windows_policy();
        FakeRunner {
            queue: Arc::new(Mutex::new(outputs.into())),
            calls: Arc::default(),
            delay: None,
            probe: None,
        }
    }

    /// `f` se ejecuta en cada lanzamiento, antes de devolver la salida.
    pub fn with_probe(mut self, f: impl Fn() + Send + Sync + 'static) -> FakeRunner {
        self.probe = Some(Arc::new(f));
        self
    }

    /// Cada ejecución tarda `d` (tiempo de `tokio`, pausable) salvo que se cancele.
    pub fn with_delay(mut self, d: Duration) -> FakeRunner {
        self.delay = Some(d);
        self
    }

    /// Salida correcta con ese stdout.
    pub fn ok(stdout: &str) -> CmdOutput {
        CmdOutput {
            stdout: stdout.as_bytes().to_vec(),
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

    /// Todo lo lanzado hasta ahora, en orden.
    pub fn calls(&self) -> Vec<CmdSpec> {
        // Un mutex envenenado no debe pasar por un registro vacío.
        self.calls
            .lock()
            .expect("registro de FakeRunner envenenado")
            .clone()
    }

    pub fn argvs(&self) -> Vec<Vec<String>> {
        self.calls().into_iter().map(|c| c.argv).collect()
    }
}

impl CommandRunner for FakeRunner {
    async fn run(&self, spec: CmdSpec, cancel: &CancellationToken) -> CmdOutput {
        self.calls
            .lock()
            .expect("registro de FakeRunner envenenado")
            .push(spec);
        if let Some(probe) = &self.probe {
            probe();
        }
        if let Some(d) = self.delay {
            tokio::select! {
                () = tokio::time::sleep(d) => {}
                () = cancel.cancelled() => {
                    return CmdOutput {
                        cancelled: true,
                        exit_code: None,
                        ..FakeRunner::ok("")
                    };
                }
            }
        }
        let next = self
            .queue
            .lock()
            .expect("cola de FakeRunner envenenada")
            .pop_front();
        // Cola agotada: error visible (127), que delata lanzamientos de más.
        next.unwrap_or_else(|| CmdOutput {
            stdout: Vec::new(),
            stderr: b"cola vacia".to_vec(),
            discarded_bytes: 0,
            launch_error: None,
            signal: None,
            exit_code: Some(127),
            timed_out: false,
            cancelled: false,
            left_running: false,
        })
    }
}
