//! Supervisión de un hijo lanzado en Windows (W-07b, tanda 2), sin `cfg` para probarla en Linux con un
//! doble de [`WinChild`]: lee stdout y stderr a la vez (recortados a `cap` bytes por canal), espera con
//! plazo, y mata el árbol con `kill()` al vencer el plazo, al cancelar y siempre tras `wait` (un nieto
//! puede tener las tuberías abiertas). Un fallo de `wait` o de `kill` nunca se da por «terminó bien».

use super::CmdOutput;
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::task::{JoinHandle, spawn_blocking};
use tokio_util::sync::CancellationToken;

/// Bytes que se guardan de cada canal (el mismo valor que `CAP` de `exec/real.rs`, que es de Linux).
// shortcut: duplicado para no tocar el ejecutor de Linux en la tanda 2; unificar en un sitio común.
pub(super) const CAP: usize = 8192;
/// Bytes descartados por canal a partir de los que se mata el árbol (un hijo no puede escribir sin fin).
// shortcut: duplicado de `MAX_DISCARD` de `exec/real.rs`; unificar con `CAP`.
pub(super) const MAX_DISCARD: usize = 64 << 20;
/// Margen para que los lectores lleguen al EOF una vez muerto el árbol; pasado, se sueltan.
#[cfg(not(test))]
const PIPE_GRACE: Duration = Duration::from_secs(1);
/// En pruebas, más largo: con la máquina cargada los lectores de 5 MiB no acaban en 1 s y el aviso
/// «siguen abiertas» se colaba en stderr (#82).
// shortcut: los dobles siempre dan EOF, salvo los que retienen las tuberías a propósito (`GIVE_UP`,
// mayor que esto); subir los dos juntos si algo más los retiene.
#[cfg(test)]
const PIPE_GRACE: Duration = Duration::from_secs(4);
/// Cuánto se espera al hijo tras matarlo sin tener su código; pasado, se da por «sigue vivo».
const KILL_GRACE: Duration = Duration::from_secs(3);
/// `STATUS_DLL_INIT_FAILED`: el proceso murió al arrancar, típico de un escritorio o token que no le valen.
const STATUS_DLL_INIT_FAILED: u32 = 0xC000_0142;
/// Lo que se anota si se paró el comando por volumen de salida.
const FLOODED: &str = "salida demasiado grande: se paró el comando";
const FLOODED_UNSTOPPABLE: &str = "salida demasiado grande y no se pudo parar el comando";
const LEFT_RUNNING: &str = "el comando sigue en segundo plano: no se pudo parar";
const DLL_INIT_FAILED: &str =
    "el programa no pudo iniciarse dentro de la barrera (escritorio o token)";

/// Un hijo ya lanzado, como lo ve la supervisión: es `BarrierChild` en Windows y un doble en las
/// pruebas. `wait` y `kill` se llaman desde hilos distintos.
pub(super) trait WinChild: Send + Sync + 'static {
    /// El extremo de lectura de stdout. Solo la primera vez; después `None`.
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>>;
    /// El extremo de lectura de stderr. Solo la primera vez; después `None`.
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>>;
    /// Espera como mucho `timeout` y da el código de salida; si vence, `Err(TimedOut)`.
    fn wait(&self, timeout: Duration) -> io::Result<u32>;
    /// Mata el árbol entero. Lo que muere así termina con el código 1.
    fn kill(&self) -> io::Result<()>;
}

/// Lo leído de un canal. Se comparte con el hilo lector para no perder lo ya leído si hay que soltarlo.
#[derive(Default)]
struct Chan {
    kept: Mutex<Vec<u8>>,
    discarded: AtomicUsize,
}

/// Si algún lector pasó del tope de volumen y mató el árbol.
#[derive(Default)]
struct Flood {
    flooded: AtomicBool,
    kill_failed: AtomicBool,
}

/// Mata el árbol si la supervisión se suelta antes del `kill()` habitual (`disarm` lo desactiva).
struct TreeGuard<C: WinChild> {
    child: Option<Arc<C>>,
}

impl<C: WinChild> TreeGuard<C> {
    fn new(child: Arc<C>) -> Self {
        Self { child: Some(child) }
    }

    fn disarm(&mut self) {
        self.child = None;
    }
}

impl<C: WinChild> Drop for TreeGuard<C> {
    fn drop(&mut self) {
        if let Some(child) = self.child.take()
            && let Err(e) = child.kill()
        {
            tracing::warn!("ejecutor: kill al soltar la supervisión sin terminar: {e}");
        }
    }
}

/// Guarda hasta `cap` bytes y lee el resto sin guardarlo, para que el hijo no se bloquee con la
/// tubería llena. Pasados `limit` descartados mata el árbol y deja de leer.
fn read_capped<C: WinChild>(
    mut pipe: Box<dyn Read + Send>,
    chan: &Chan,
    (cap, limit): (usize, usize),
    child: &C,
    flood: &Flood,
) -> io::Result<()> {
    let mut buf = [0u8; 8192];
    loop {
        let n = match pipe.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let lost = {
            let mut kept = chan.kept.lock().unwrap_or_else(PoisonError::into_inner);
            let keep = cap.saturating_sub(kept.len()).min(n);
            kept.extend_from_slice(&buf[..keep]);
            n - keep
        };
        if lost == 0 {
            continue;
        }
        let total = chan
            .discarded
            .fetch_add(lost, Ordering::SeqCst)
            .saturating_add(lost);
        if total > limit && !flood.flooded.swap(true, Ordering::SeqCst) {
            if let Err(e) = child.kill() {
                tracing::warn!("ejecutor: no se pudo matar al hijo inundado: {e}");
                flood.kill_failed.store(true, Ordering::SeqCst);
            }
            return Ok(());
        }
    }
}

/// Supervisa `child` y devuelve su resultado. `timeout` es el plazo del comando; `cap`, los bytes que
/// se guardan por canal (el resto se lee, se tira y se cuenta en `discarded_bytes`).
#[cfg(test)]
pub(super) async fn supervise<C: WinChild>(
    child: C,
    timeout: Duration,
    cap: usize,
    cancel: &CancellationToken,
) -> CmdOutput {
    supervise_with(child, timeout, (cap, MAX_DISCARD), cancel).await
}

/// Como `supervise`, con `limit` bytes descartados por canal a partir de los que se mata el árbol
/// (`usize::MAX`: nunca; lo aprobado no se corta a medias por volumen).
pub(super) async fn supervise_with<C: WinChild>(
    mut child: C,
    timeout: Duration,
    (cap, limit): (usize, usize),
    cancel: &CancellationToken,
) -> CmdOutput {
    let mut out = CmdOutput {
        stdout: Vec::new(),
        stderr: Vec::new(),
        discarded_bytes: 0,
        launch_error: None,
        signal: None,
        exit_code: None,
        timed_out: false,
        cancelled: false,
        left_running: false,
    };
    let pipes = [
        ("stdout", child.take_stdout()),
        ("stderr", child.take_stderr()),
    ];
    let child = Arc::new(child);
    let mut tree_guard = TreeGuard::new(Arc::clone(&child));
    let flood = Arc::new(Flood::default());
    let mut chans = Vec::new();
    let mut readers: Vec<(&str, JoinHandle<io::Result<()>>)> = Vec::new();
    for (name, pipe) in pipes {
        let chan = Arc::new(Chan::default());
        chans.push(Arc::clone(&chan));
        if let Some(pipe) = pipe {
            let (child, flood) = (Arc::clone(&child), Arc::clone(&flood));
            readers.push((
                name,
                spawn_blocking(move || read_capped(pipe, &chan, (cap, limit), &*child, &flood)),
            ));
        }
    }

    let waiter = {
        let child = Arc::clone(&child);
        spawn_blocking(move || child.wait(timeout))
    };
    let waited = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            out.cancelled = true;
            None
        }
        r = waiter => Some(r.unwrap_or_else(|e| Err(io::Error::other(e)))),
    };
    // Con o sin plazo, siempre se mata el árbol: un nieto puede seguir vivo con las tuberías abiertas.
    tree_guard.disarm();
    let killed = child.kill();
    let mut clean_exit = false;
    match waited {
        Some(Ok(code)) => {
            clean_exit = true;
            out.exit_code = Some(i32::from_ne_bytes(code.to_ne_bytes()));
            if code == STATUS_DLL_INIT_FAILED {
                note(&mut out.stderr, DLL_INIT_FAILED);
            }
        }
        Some(Err(e)) if e.kind() == io::ErrorKind::TimedOut => out.timed_out = true,
        Some(Err(e)) => {
            tracing::warn!("ejecutor: error al esperar al proceso: {e}");
            note(
                &mut out.stderr,
                format!("error al esperar al proceso: {}", cause(&e)),
            );
        }
        None => {}
    }
    // `TerminateJobObject` es asíncrono: sin código de salida (plazo, cancelación o fallo de `wait`)
    // se espera a que el hijo salga antes de volver, porque quien llama borra lo que tenía abierto.
    // shortcut: solo se espera al hijo directo; si un nieto llega a retener algo, esperar a que el
    // *job* quede sin procesos.
    if !clean_exit && killed.is_ok() {
        let child = Arc::clone(&child);
        let gone = spawn_blocking(move || child.wait(KILL_GRACE))
            .await
            .unwrap_or_else(|e| Err(io::Error::other(e)));
        if let Err(e) = gone {
            tracing::warn!("ejecutor: el hijo no salió tras matarlo: {e}");
            out.left_running = true;
            note(&mut out.stderr, LEFT_RUNNING);
        }
    }
    if let Err(e) = &killed {
        tracing::warn!("ejecutor: no se pudo matar el árbol de procesos: {e}");
        note(
            &mut out.stderr,
            format!("no se pudo matar el árbol de procesos: {}", cause(e)),
        );
        // Puede quedar un nieto vivo aunque `wait` diera su código.
        out.left_running = true;
    }

    // Muerto el árbol, los lectores llegan al EOF; si algo los mantiene abiertos, se sueltan.
    let drained = tokio::time::timeout(PIPE_GRACE, async {
        let mut failures = Vec::new();
        for (name, reader) in &mut readers {
            match reader.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!("ejecutor: error al leer {name}: {e}");
                    failures.push(format!("error al leer {name}: {}", cause(&e)));
                }
                Err(e) => {
                    tracing::warn!("ejecutor: error al leer {name}: {e}");
                    failures.push(format!("error al leer {name}: {e}"));
                }
            }
        }
        failures
    })
    .await;
    match drained {
        Ok(failures) => {
            for why in failures {
                note(&mut out.stderr, why);
            }
        }
        Err(_elapsed) if killed.is_ok() => note(
            &mut out.stderr,
            "las tuberías siguen abiertas por un proceso fuera del árbol (no se pudo matar)",
        ),
        Err(_elapsed) => {}
    }

    if flood.flooded.load(Ordering::SeqCst) {
        // El código 1 es el del `kill`, no el del comando.
        out.exit_code = None;
        if flood.kill_failed.load(Ordering::SeqCst) {
            note(&mut out.stderr, FLOODED_UNSTOPPABLE);
        } else {
            note(&mut out.stderr, FLOODED);
        }
    }
    let [stdout, stderr] = [&chans[0], &chans[1]].map(|c| {
        c.kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    });
    out.discarded_bytes = chans.iter().fold(0usize, |sum, c| {
        sum.saturating_add(c.discarded.load(Ordering::SeqCst))
    });
    out.stdout = stdout;
    // Lo que escribió el proceso y, al final, los avisos de Dayana.
    let notes = std::mem::take(&mut out.stderr);
    out.stderr = stderr;
    out.stderr.extend_from_slice(&notes);
    out
}

/// Causa breve de un fallo del sistema, sin rutas ni `os error`: va tal cual al modelo.
fn cause(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::NotFound => "no encontrado",
        io::ErrorKind::PermissionDenied => "sin permiso",
        io::ErrorKind::ArgumentListTooLong => "argumentos demasiado largos",
        io::ErrorKind::InvalidInput => "argumento no válido",
        // `ErrorKind` no es exhaustivo; el detalle crudo va a `tracing` en quien llama.
        _ => "fallo del sistema",
    }
}

/// Registra un aviso en el log y lo deja en `notes`, en su propia línea (`dayana: …`).
fn note(notes: &mut Vec<u8>, msg: impl std::fmt::Display) {
    tracing::warn!("ejecutor: {msg}");
    if !notes.is_empty() && !notes.ends_with(b"\n") {
        notes.push(b'\n');
    }
    notes.extend_from_slice(format!("dayana: {msg}\n").as_bytes());
}

/// Lo que se anota (y llega al modelo) si la barrera no pudo lanzar el comando: la categoría del
/// fallo, sin rutas ni `os error`, y que no se ejecutó nada (fallo cerrado).
pub(super) fn barrier_failed(e: &io::Error) -> String {
    tracing::warn!("ejecutor: la barrera de Windows no lanzó el comando: {e}");
    format!(
        "la barrera de seguridad no se pudo preparar ({}); no se ejecutó nada",
        cause(e)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::time::Instant;

    /// Lo que se mira desde fuera del doble una vez movido a `supervise`.
    #[derive(Default)]
    struct Shared {
        killed: AtomicBool,
        killed_at: OnceLock<Instant>,
        exited: AtomicBool,
        kills: AtomicUsize,
        stderr_done: AtomicBool,
    }

    /// Condición que un lector espera antes de seguir.
    #[derive(Clone, Copy)]
    enum Cond {
        /// Se llamó a `kill()`.
        Killed,
        /// El lector de stderr llegó a su final.
        StderrDone,
    }

    /// Un canal falso: genera `len` bytes (`i % 251`) sin guardarlos, con esperas opcionales. Si la
    /// condición no llega, se rinde tras `GIVE_UP` y da EOF, para que una implementación mala falle por
    /// tiempo y no cuelgue la prueba.
    struct Pipe {
        left: usize,
        sent: usize,
        before_first_read: Option<Cond>,
        before_eof: Option<Cond>,
        is_stderr: bool,
        shared: Arc<Shared>,
    }

    const GIVE_UP: Duration = Duration::from_secs(6);
    /// Bytes de cada canal falso que llevan el patrón (el resto es relleno sin valor).
    const FILL: usize = 1 << 20;

    fn reached(shared: &Shared, cond: Cond) -> bool {
        match cond {
            Cond::Killed => shared.killed.load(Ordering::SeqCst),
            Cond::StderrDone => shared.stderr_done.load(Ordering::SeqCst),
        }
    }

    fn wait_for(shared: &Shared, cond: Cond) {
        let start = Instant::now();
        while !reached(shared, cond) && start.elapsed() < GIVE_UP {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    impl Read for Pipe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if let Some(cond) = self.before_first_read.take() {
                wait_for(&self.shared, cond);
            }
            if self.left == 0 {
                if let Some(cond) = self.before_eof.take() {
                    wait_for(&self.shared, cond);
                }
                if self.is_stderr {
                    self.shared.stderr_done.store(true, Ordering::SeqCst);
                }
                return Ok(0);
            }
            let n = buf.len().min(self.left);
            // Solo se rellena el principio: ninguna prueba guarda más de `CAP` y rellenar 64 MiB byte a
            // byte en depuración pasaba de 10 s con la máquina cargada (#82).
            // shortcut: pasado `FILL` el contenido es basura; subirlo si una prueba guarda más.
            if self.sent < FILL {
                for (i, b) in buf.iter_mut().take(n).enumerate() {
                    *b = pattern(self.sent + i);
                }
            }
            self.left -= n;
            self.sent += n;
            Ok(n)
        }
    }

    /// El byte número `i` de lo que escribe un canal falso.
    fn pattern(i: usize) -> u8 {
        u8::try_from(i % 251).unwrap_or(0)
    }

    fn expected(len: usize) -> Vec<u8> {
        (0..len).map(pattern).collect()
    }

    /// Cómo contesta `wait`.
    #[derive(Clone, Copy)]
    enum Wait {
        /// Sale ya con este código.
        Exit(u32),
        /// No sale hasta `dies_after` tras `kill()` (entonces da 1); si no, `TimedOut` al vencer su
        /// plazo.
        Hang,
        /// Falla con este error (que no es `TimedOut`).
        Fail(ErrorKind),
    }

    struct Fake {
        shared: Arc<Shared>,
        stdout: Option<Pipe>,
        stderr: Option<Pipe>,
        wait: Wait,
        kill_fails: bool,
        /// Lo que tarda en salir tras `kill()`: `TerminateJobObject` es asíncrono.
        dies_after: Duration,
    }

    impl Fake {
        fn new(wait: Wait) -> (Fake, Arc<Shared>) {
            let shared = Arc::new(Shared::default());
            let fake = Fake {
                shared: Arc::clone(&shared),
                stdout: None,
                stderr: None,
                wait,
                kill_fails: false,
                dies_after: Duration::ZERO,
            };
            (fake, shared)
        }

        fn pipe(&self, left: usize, is_stderr: bool) -> Pipe {
            Pipe {
                left,
                sent: 0,
                before_first_read: None,
                before_eof: None,
                is_stderr,
                shared: Arc::clone(&self.shared),
            }
        }

        fn out(mut self, len: usize) -> Fake {
            self.stdout = Some(self.pipe(len, false));
            self
        }

        fn err(mut self, len: usize) -> Fake {
            self.stderr = Some(self.pipe(len, true));
            self
        }

        fn out_before_first_read(mut self, cond: Cond) -> Fake {
            if let Some(p) = self.stdout.as_mut() {
                p.before_first_read = Some(cond);
            }
            self
        }

        /// Los dos canales dan EOF solo tras `kill()`: un nieto los mantiene abiertos.
        fn eof_only_after_kill(mut self) -> Fake {
            for p in self.stdout.iter_mut().chain(self.stderr.iter_mut()) {
                p.before_eof = Some(Cond::Killed);
            }
            self
        }

        fn dying_after(mut self, delay: Duration) -> Fake {
            self.dies_after = delay;
            self
        }

        fn failing_kill(mut self) -> Fake {
            self.kill_fails = true;
            self
        }
    }

    impl WinChild for Fake {
        fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
            self.stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>)
        }

        fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
            self.stderr
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>)
        }

        fn wait(&self, timeout: Duration) -> io::Result<u32> {
            match self.wait {
                Wait::Exit(code) => Ok(code),
                Wait::Fail(kind) => Err(io::Error::new(kind, "fallo simulado de wait")),
                Wait::Hang => {
                    let start = Instant::now();
                    while start.elapsed() < timeout {
                        let killed_at = self.shared.killed_at.get();
                        if killed_at.is_some_and(|t| t.elapsed() >= self.dies_after) {
                            self.shared.exited.store(true, Ordering::SeqCst);
                            return Ok(1);
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(io::Error::new(ErrorKind::TimedOut, "plazo del wait"))
                }
            }
        }

        fn kill(&self) -> io::Result<()> {
            self.shared.kills.fetch_add(1, Ordering::SeqCst);
            if self.kill_fails {
                return Err(io::Error::new(ErrorKind::PermissionDenied, "kill simulado"));
            }
            self.shared.killed_at.get_or_init(Instant::now);
            self.shared.killed.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    /// Ejecuta `supervise` con un tope duro: una supervisión que se cuelga falla la prueba, no la cuelga.
    async fn run(
        child: Fake,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> (CmdOutput, Duration) {
        let start = Instant::now();
        match tokio::time::timeout(
            Duration::from_secs(10),
            supervise(child, timeout, CAP, cancel),
        )
        .await
        {
            Ok(out) => (out, start.elapsed()),
            Err(_) => panic!("la supervisión se colgó (más de 10 s)"),
        }
    }

    fn stderr_text(out: &CmdOutput) -> String {
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    const LONG: Duration = Duration::from_secs(60);

    #[tokio::test]
    async fn a_normal_exit_keeps_the_channels_apart_and_gives_the_code() {
        let (fake, shared) = Fake::new(Wait::Exit(7));
        let (out, _) = run(fake.out(5).err(3), LONG, &CancellationToken::new()).await;
        assert_eq!(out.launch_error, None);
        assert_eq!(out.stdout, expected(5));
        assert_eq!(out.stderr, expected(3));
        assert_eq!(out.exit_code, Some(7));
        assert_eq!(out.signal, None);
        assert_eq!(out.discarded_bytes, 0);
        assert!(!out.timed_out && !out.cancelled && !out.left_running);
        // Tras `wait` siempre se mata el árbol, aunque haya salido bien (un nieto puede seguir vivo).
        assert_eq!(shared.kills.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn an_exit_code_that_does_not_fit_in_i32_wraps_and_is_not_lost() {
        let (fake, _) = Fake::new(Wait::Exit(0xC000_0005));
        let (out, _) = run(fake, LONG, &CancellationToken::new()).await;
        // Los códigos de Windows son `u32` (p. ej. un fallo de acceso): se conservan bit a bit.
        let wrapped = i32::from_ne_bytes(0xC000_0005_u32.to_ne_bytes());
        assert_eq!(out.exit_code, Some(wrapped));
    }

    #[tokio::test]
    async fn stdout_over_the_cap_keeps_the_prefix_and_counts_the_rest() {
        let total = 3 * CAP + 17;
        let (fake, _) = Fake::new(Wait::Exit(0));
        let (out, _) = run(fake.out(total).err(2), LONG, &CancellationToken::new()).await;
        assert_eq!(out.stdout, expected(CAP));
        assert_eq!(out.stderr, expected(2));
        assert_eq!(out.discarded_bytes, total - CAP);
    }

    #[tokio::test]
    async fn stderr_over_the_cap_keeps_the_prefix_and_counts_the_rest() {
        let total = CAP + 1;
        let (fake, _) = Fake::new(Wait::Exit(0));
        let (out, _) = run(fake.out(1).err(total), LONG, &CancellationToken::new()).await;
        assert_eq!(out.stderr, expected(CAP));
        assert_eq!(out.stdout, expected(1));
        assert_eq!(out.discarded_bytes, 1);
    }

    #[tokio::test]
    async fn both_channels_over_the_cap_add_up_their_discarded_bytes() {
        let (fake, _) = Fake::new(Wait::Exit(0));
        let (out, _) = run(
            fake.out(CAP + 100).err(2 * CAP + 5),
            LONG,
            &CancellationToken::new(),
        )
        .await;
        assert_eq!((out.stdout.len(), out.stderr.len()), (CAP, CAP));
        assert_eq!(out.discarded_bytes, 100 + CAP + 5);
    }

    #[tokio::test]
    async fn exactly_the_cap_discards_nothing() {
        let (fake, _) = Fake::new(Wait::Exit(0));
        let (out, _) = run(fake.out(CAP), LONG, &CancellationToken::new()).await;
        assert_eq!(out.stdout, expected(CAP));
        assert_eq!(out.discarded_bytes, 0);
    }

    #[tokio::test]
    async fn a_big_flood_neither_blocks_nor_is_kept() {
        let total = 5 << 20;
        let (fake, _) = Fake::new(Wait::Exit(0));
        let (out, _) = run(fake.out(total).err(total), LONG, &CancellationToken::new()).await;
        assert_eq!((out.stdout.len(), out.stderr.len()), (CAP, CAP));
        assert!(!stderr_text(&out).contains("tuberías siguen abiertas"));
        assert_eq!(out.discarded_bytes, 2 * (total - CAP));
    }

    #[tokio::test]
    async fn both_pipes_are_read_at_the_same_time() {
        // stdout no da su primer byte hasta que stderr llega al final: leer una tras otra se cuelga.
        let (fake, _) = Fake::new(Wait::Exit(0));
        let fake = fake
            .out(3)
            .err(200_000)
            .out_before_first_read(Cond::StderrDone);
        let (out, took) = run(fake, LONG, &CancellationToken::new()).await;
        assert_eq!(out.stdout, expected(3));
        assert_eq!(out.stderr.len(), CAP);
        assert!(
            took < Duration::from_secs(2),
            "esperó a una tubería: {took:?}"
        );
    }

    #[tokio::test]
    async fn a_timeout_kills_the_tree_and_is_reported() {
        let (fake, shared) = Fake::new(Wait::Hang);
        let (out, took) = run(
            fake.out(4).err(0),
            Duration::from_millis(100),
            &CancellationToken::new(),
        )
        .await;
        assert!(out.timed_out);
        assert!(!out.cancelled && !out.left_running);
        assert_eq!(shared.kills.load(Ordering::SeqCst), 1);
        // El código 1 es el del `kill`, no el del comando.
        assert_eq!(out.exit_code, None);
        assert_eq!(out.stdout, expected(4));
        assert!(
            took < Duration::from_secs(3),
            "no volvió a tiempo: {took:?}"
        );
    }

    #[tokio::test]
    async fn a_cancel_during_the_run_kills_the_tree_and_is_reported() {
        let (fake, shared) = Fake::new(Wait::Hang);
        let cancel = CancellationToken::new();
        let later = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            later.cancel();
        });
        let (out, took) = run(fake.out(1), LONG, &cancel).await;
        assert!(out.cancelled);
        assert!(!out.timed_out && !out.left_running);
        assert_eq!(shared.kills.load(Ordering::SeqCst), 1);
        assert_eq!(out.exit_code, None);
        assert!(
            took < Duration::from_secs(3),
            "no volvió a tiempo: {took:?}"
        );
    }

    /// Quien llama borra al volver lo que el hijo tenía abierto: no se vuelve antes de que salga.
    #[tokio::test]
    async fn a_timeout_or_a_cancel_returns_only_after_the_killed_child_has_exited() {
        for by_cancel in [false, true] {
            let (fake, shared) = Fake::new(Wait::Hang);
            let cancel = CancellationToken::new();
            let timeout = if by_cancel {
                let later = cancel.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    later.cancel();
                });
                LONG
            } else {
                Duration::from_millis(100)
            };
            let fake = fake.dying_after(Duration::from_millis(300));
            let (out, _) = run(fake, timeout, &cancel).await;
            assert_eq!((out.cancelled, out.timed_out), (by_cancel, !by_cancel));
            assert!(
                shared.exited.load(Ordering::SeqCst),
                "volvió con el hijo aún vivo (cancelado: {by_cancel})"
            );
            assert!(!out.left_running);
        }
    }

    #[tokio::test]
    async fn a_child_that_outlives_the_kill_is_left_running_in_bounded_time() {
        let (fake, _) = Fake::new(Wait::Hang);
        let fake = fake.dying_after(LONG);
        let (out, took) = run(fake, Duration::from_millis(100), &CancellationToken::new()).await;
        assert!(out.timed_out && out.left_running);
        assert!(
            stderr_text(&out).contains("sigue en segundo plano"),
            "{}",
            stderr_text(&out)
        );
        assert!(took < Duration::from_secs(6), "espera sin tope: {took:?}");
    }

    #[tokio::test]
    async fn an_already_cancelled_token_still_kills_what_was_launched() {
        let (fake, shared) = Fake::new(Wait::Hang);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let (out, took) = run(fake, LONG, &cancel).await;
        assert!(out.cancelled);
        assert_eq!(shared.kills.load(Ordering::SeqCst), 1);
        assert_eq!(out.exit_code, None);
        assert!(took < Duration::from_secs(3), "{took:?}");
    }

    #[tokio::test]
    async fn after_wait_the_tree_is_killed_before_waiting_for_the_pipes_to_end() {
        // Un nieto mantiene las tuberías abiertas: solo dan EOF tras `kill()`.
        let (fake, shared) = Fake::new(Wait::Exit(0));
        let fake = fake.out(2).err(2).eof_only_after_kill();
        let (out, took) = run(fake, LONG, &CancellationToken::new()).await;
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(out.stdout, expected(2));
        assert_eq!(out.stderr, expected(2));
        assert_eq!(shared.kills.load(Ordering::SeqCst), 1);
        assert!(!out.timed_out && !out.left_running);
        assert!(
            took < Duration::from_secs(2),
            "esperó el EOF sin matar: {took:?}"
        );
    }

    #[tokio::test]
    async fn a_wait_error_is_an_error_never_a_clean_exit() {
        let (fake, shared) = Fake::new(Wait::Fail(ErrorKind::PermissionDenied));
        let (out, _) = run(fake.out(1), LONG, &CancellationToken::new()).await;
        assert_eq!(out.exit_code, None);
        assert!(!out.timed_out && !out.cancelled);
        assert!(
            stderr_text(&out).contains("dayana:"),
            "{}",
            stderr_text(&out)
        );
        assert!(
            stderr_text(&out).contains("esperar"),
            "{}",
            stderr_text(&out)
        );
        // Sin saber si sigue vivo, se mata el árbol igualmente.
        assert_eq!(shared.kills.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_kill_error_after_a_timeout_leaves_it_running_and_returns_in_bounded_time() {
        // `kill` falla: nadie cierra las tuberías (el doble se rinde a los 6 s, tras `PIPE_GRACE`) y no
        // hay código.
        let (fake, shared) = Fake::new(Wait::Hang);
        let fake = fake.out(1).err(1).eof_only_after_kill().failing_kill();
        let (out, took) = run(fake, Duration::from_millis(100), &CancellationToken::new()).await;
        assert!(out.timed_out);
        assert!(out.left_running);
        assert_eq!(out.exit_code, None);
        assert!(
            stderr_text(&out).contains("no se pudo matar"),
            "{}",
            stderr_text(&out)
        );
        assert!(shared.kills.load(Ordering::SeqCst) >= 1);
        assert!(
            took < Duration::from_millis(5500),
            "no soltó las tuberías: {took:?}"
        );
    }

    #[tokio::test]
    async fn a_kill_error_after_a_clean_exit_is_noted_and_keeps_the_real_code() {
        let (fake, _) = Fake::new(Wait::Exit(0));
        let fake = fake.out(1).failing_kill();
        let (out, _) = run(fake, LONG, &CancellationToken::new()).await;
        assert_eq!(out.exit_code, Some(0));
        assert!(
            stderr_text(&out).contains("no se pudo matar"),
            "{}",
            stderr_text(&out)
        );
        assert!(out.left_running);
        assert_eq!(out.launch_error, None);
    }

    /// Si alguien suelta la supervisión sin cancelar, el árbol se mata una sola vez (guarda `Drop`).
    #[tokio::test]
    async fn dropping_the_future_before_kill_calls_kill_once() {
        let (fake, shared) = Fake::new(Wait::Hang);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(async move { supervise(fake.out(1), LONG, CAP, &cancel).await });
        tokio::time::sleep(Duration::from_millis(150)).await;
        task.abort();
        match task.await {
            Err(e) if e.is_cancelled() => {}
            Ok(_) => panic!("la supervisión abortada no debería terminar bien"),
            Err(e) => panic!("join inesperado al abortar: {e}"),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(shared.kills.load(Ordering::SeqCst), 1);
    }

    /// En plazo y cancelación el árbol se mata las mismas veces que antes (una por vía normal).
    #[tokio::test]
    async fn timeout_and_cancel_still_kill_the_tree_once_each() {
        for by_cancel in [false, true] {
            let (fake, shared) = Fake::new(Wait::Hang);
            let cancel = CancellationToken::new();
            let timeout = if by_cancel {
                let later = cancel.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    later.cancel();
                });
                LONG
            } else {
                Duration::from_millis(100)
            };
            let (out, _) = run(fake.out(1), timeout, &cancel).await;
            assert_eq!(
                shared.kills.load(Ordering::SeqCst),
                1,
                "cancelado: {by_cancel}, salida: {out:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_flood_over_max_discard_kills_the_tree_and_is_noted() {
        // El hijo no sale solo (`Hang`): lo para el lector al pasar del tope, no el plazo.
        let (fake, shared) = Fake::new(Wait::Hang);
        let (out, _) = run(
            fake.out(MAX_DISCARD + 2 * CAP),
            LONG,
            &CancellationToken::new(),
        )
        .await;
        assert!(shared.killed.load(Ordering::SeqCst));
        assert!(!out.timed_out && !out.cancelled && !out.left_running);
        // El código 1 es el del `kill`, no el del comando.
        assert_eq!(out.exit_code, None);
        assert!(out.discarded_bytes > MAX_DISCARD);
        assert_eq!(out.stdout, expected(CAP));
        assert!(!stderr_text(&out).contains("tuberías siguen abiertas"));
        assert!(
            stderr_text(&out).contains("salida demasiado grande"),
            "{}",
            stderr_text(&out)
        );
    }

    #[tokio::test]
    async fn an_unlimited_flood_limit_never_kills_for_volume() {
        // `Approved`: sin tope de volumen (`usize::MAX`); solo manda el plazo. Con un tope finito de
        // `CAP` el lector habría matado el árbol; aquí el único `kill` es el del plazo.
        let (fake, shared) = Fake::new(Wait::Hang);
        let out = supervise_with(
            fake.out(10 * CAP),
            Duration::from_millis(300),
            (CAP, usize::MAX),
            &CancellationToken::new(),
        )
        .await;
        assert!(out.timed_out);
        assert_eq!(out.discarded_bytes, 9 * CAP);
        assert_eq!(shared.kills.load(Ordering::SeqCst), 1);
        assert!(!stderr_text(&out).contains("salida demasiado grande"));
    }

    #[tokio::test]
    async fn status_dll_init_failed_gets_a_clear_note_and_keeps_the_code() {
        let (fake, _) = Fake::new(Wait::Exit(0xC000_0142));
        let (out, _) = run(fake, LONG, &CancellationToken::new()).await;
        let wrapped = i32::from_ne_bytes(0xC000_0142_u32.to_ne_bytes());
        assert_eq!(out.exit_code, Some(wrapped));
        assert!(
            stderr_text(&out).contains("dentro de la barrera"),
            "{}",
            stderr_text(&out)
        );
        assert!(stderr_text(&out).contains("dayana:"));
    }

    #[tokio::test]
    async fn an_ordinary_exit_code_adds_no_note() {
        let (fake, _) = Fake::new(Wait::Exit(3));
        let (out, _) = run(fake, LONG, &CancellationToken::new()).await;
        assert!(out.stderr.is_empty(), "{}", stderr_text(&out));
    }

    #[test]
    fn the_barrier_failure_message_says_nothing_ran_and_names_the_category_only() {
        let e = io::Error::new(
            ErrorKind::PermissionDenied,
            r"C:\Users\alguien\secreto\x.exe: acceso denegado (os error 5)",
        );
        let why = barrier_failed(&e);
        assert!(why.contains("barrera"), "{why:?}");
        assert!(why.contains("no se ejecutó"), "{why:?}");
        assert!(why.contains("sin permiso"), "{why:?}");
        assert!(
            !why.contains("secreto") && !why.contains("os error"),
            "{why:?}"
        );
    }

    #[test]
    fn the_barrier_failure_message_covers_unknown_errors_without_leaking_them() {
        let e = io::Error::other(r"CreateProcessAsUserW falló en D:\privado\a.exe");
        let why = barrier_failed(&e);
        assert!(
            why.contains("barrera") && why.contains("no se ejecutó"),
            "{why:?}"
        );
        assert!(why.contains("fallo del sistema"), "{why:?}");
        assert!(
            !why.contains("privado") && !why.contains("CreateProcess"),
            "{why:?}"
        );
    }
}
