//! Doble de prueba de `CommandRunner`: registra cada `CmdSpec` y devuelve las salidas programadas.
#![allow(dead_code)] // cada archivo de pruebas usa solo una parte

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use dayana::exec::{CmdOutput, CmdSpec, CommandRunner};
use tokio_util::sync::CancellationToken;

/// `Clone` comparte la cola y el registro: una copia va al `Executor` y la otra se queda en la prueba.
#[derive(Clone, Default)]
pub struct FakeRunner {
    queue: Arc<Mutex<VecDeque<CmdOutput>>>,
    calls: Arc<Mutex<Vec<CmdSpec>>>,
}

impl FakeRunner {
    pub fn new(outputs: Vec<CmdOutput>) -> FakeRunner {
        FakeRunner {
            queue: Arc::new(Mutex::new(outputs.into())),
            calls: Arc::default(),
        }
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
    async fn run(&self, spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
        self.calls
            .lock()
            .expect("registro de FakeRunner envenenado")
            .push(spec);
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
        })
    }
}
