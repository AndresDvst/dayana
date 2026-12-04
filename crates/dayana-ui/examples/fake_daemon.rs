//! Doble del demonio para probar la isla sin Dayana (F4-U01b, F4.8). No se distribuye.
//!
//! Sirve en el bus de sesión lo que usa la isla y se maneja por stdin, una orden por línea:
//! - estados: los de `WireState` (`idle`, `listening`, `thinking`, `approval`, `speaking`, `muted`,
//!   `paused_locked`, `deaf` y `voice_off`);
//! - `approval normal|mail|sudo [segundos]` (plazo de 120 s por defecto) y `approval none`; `mail`
//!   es una normal que la voz no puede contestar (`voice_ok = false`, CC-11.10);
//! - `transcript <texto>` y `closeapp <texto>`;
//! - `alert info|warn <texto>`: un aviso en `Alerts`, con un FIFO de 5 e ids que no se repiten, como
//!   el demonio (F5-U02); `DismissAlert` lo quita;
//! - `meet off|recording|finishing N`: publica `Meet` (F5-U10); `meet fail`: el siguiente `StartMeet`
//!   da el `Failed` de «No encuentro el audio de Microsoft Edge…». `StartMeet` pasa a `recording` y
//!   `StopMeet`, a `off`, como el demonio con la cola vacía;
//! - `cancelfail on|off` (`Cancel` da `false`) y `deny on|off` (`AccessDenied` en `Cancel`,
//!   `SetMuted`, `Approve`, `Reject`, `DismissAlert`, `StartMeet` y `StopMeet`);
//! - `reload ok|invalid|busy|failed|unverified|denied`: lo que contesta `ReloadConfig` (por defecto
//!   `ok`), como el demonio: `Ok`, `InvalidArgs`, `LimitsExceeded`, `Failed`, el `Failed` de «no
//!   pude comprobar quién llama» o `AccessDenied`;
//! - `quit`.
//!
//! Cada llamada recibida sale por stdout.
//!
//! ```text
//! cargo run -p dayana-ui --example fake_daemon
//! ```
//!
//! Si stdin se cierra, el doble sigue sirviendo D-Bus (Ctrl+C para salir). Un trabajo en segundo
//! plano de `sh` tiene stdin en `/dev/null`; para mandarle órdenes ahí, un FIFO:
//!
//! ```text
//! mkfifo /tmp/dayana-fake
//! fake_daemon < /tmp/dayana-fake &
//! echo thinking > /tmp/dayana-fake
//! ```

#[cfg(target_os = "linux")]
use std::io::{BufRead, ErrorKind};
#[cfg(target_os = "linux")]
use std::process::ExitCode;
#[cfg(target_os = "linux")]
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "linux")]
use dayana_common::config::ProviderKind;
#[cfg(target_os = "linux")]
use dayana_common::dbus_api::{
    ApprovalWire, BUS_NAME, KIND_NORMAL, KIND_SUDO, MeetWire, OBJECT_PATH, UNVERIFIED_CALLER,
    WireState,
};
#[cfg(target_os = "linux")]
use dayana_common::{cut_chars, is_unsafe_char};
#[cfg(target_os = "linux")]
use tokio::sync::mpsc;
#[cfg(target_os = "linux")]
use zbus::fdo;
#[cfg(target_os = "linux")]
use zbus::object_server::{InterfaceRef, SignalEmitter};

#[cfg(target_os = "linux")]
const USAGE: &str = "válidas: idle, listening, thinking, approval, speaking, muted, \
    paused_locked, deaf, voice_off, approval normal|mail|sudo [segundos], approval none, \
    transcript <texto>, closeapp <texto>, alert info|warn <texto>, meet off|recording|finishing N|fail, \
    cancelfail on|off, deny on|off, \
    reload ok|invalid|busy|failed|unverified|denied, quit";
#[cfg(target_os = "linux")]
const DEFAULT_EXPIRY_SECS: u32 = 120;
/// Los mismos que el `AlertStore` del demonio.
#[cfg(target_os = "linux")]
const ALERTS_CAP: usize = 5;
#[cfg(target_os = "linux")]
const ALERT_TEXT_MAX: usize = 300;
/// Los textos del demonio (F5-U08b).
#[cfg(target_os = "linux")]
const MEET_NO_EDGE: &str = "No encuentro el audio de Microsoft Edge: entra en la llamada primero";
#[cfg(target_os = "linux")]
const MEET_BUSY: &str = "Ya estoy transcribiendo";

/// Lo que publica el doble; `approval` por defecto es «ninguna pendiente».
#[cfg(target_os = "linux")]
struct FakeDaemon {
    state: String,
    transcript: String,
    approval: ApprovalWire,
    /// `cancelfail on`: `Cancel` devuelve `false`.
    cancel_fails: bool,
    /// `deny on`: los métodos de la isla dan `AccessDenied`.
    deny: bool,
    /// Lo que contesta `ReloadConfig` (orden `reload`).
    reload: Reload,
    /// El `req` del último `closeapp` aún sin contestar; 0 si ninguno.
    close_req: u64,
    /// `(id, nivel, texto)`, del más viejo al más nuevo.
    alerts: Vec<(u64, String, String)>,
    /// El id del último aviso; empieza en 0, así que el primero es el 1.
    last_alert: u64,
    /// La propiedad `Meet (sxu)`: (estado, started_at en s unix, partes pendientes).
    meet: (String, i64, u32),
    /// `meet fail`: el siguiente `StartMeet` falla como sin Edge.
    meet_fails: bool,
}

/// Qué contesta `ReloadConfig`, como el demonio en cada caso (F4-U10).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reload {
    Ok,
    /// Archivos inválidos (M4 de la G2 de cierre de F4).
    Invalid,
    Busy,
    Failed,
    Unverified,
    Denied,
}

/// Mismo nombre de interfaz que `dbus_api::INTERFACE` (un atributo no admite constantes).
#[cfg(target_os = "linux")]
#[zbus::interface(name = "io.github.andresdvst.Dayana1")]
impl FakeDaemon {
    async fn set_muted(
        &mut self,
        muted: bool,
        #[zbus(signal_emitter)] e: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        println!("llamada: SetMuted {muted}{}", self.denied_suffix());
        self.check_deny()?;
        self.state = if muted { "muted" } else { "idle" }.into();
        if let Err(err) = self.state_changed(&e).await {
            eprintln!("no se pudo publicar State: {err}");
        }
        Ok(())
    }

    fn cancel(&self) -> fdo::Result<bool> {
        println!("llamada: Cancel{}", self.denied_suffix());
        self.check_deny()?;
        Ok(!self.cancel_fails)
    }

    async fn approve(
        &mut self,
        id: u64,
        #[zbus(signal_emitter)] e: SignalEmitter<'_>,
    ) -> fdo::Result<bool> {
        self.answer("Approve", id, &e).await
    }

    async fn reject(
        &mut self,
        id: u64,
        #[zbus(signal_emitter)] e: SignalEmitter<'_>,
    ) -> fdo::Result<bool> {
        self.answer("Reject", id, &e).await
    }

    /// Como el demonio: `true` solo para el `req` en curso, una vez.
    fn close_app_done(&mut self, req: u64, outcome: u32, names: Vec<String>) -> bool {
        let answered = req != 0 && req == self.close_req;
        if answered {
            self.close_req = 0;
        }
        println!("llamada: CloseAppDone {req} {outcome} {names:?} -> {answered}");
        answered
    }

    /// Como el demonio: `true` si el aviso existía, y entonces publica `Alerts`.
    async fn dismiss_alert(
        &mut self,
        id: u64,
        #[zbus(signal_emitter)] e: SignalEmitter<'_>,
    ) -> fdo::Result<bool> {
        println!("llamada: DismissAlert {id}{}", self.denied_suffix());
        self.check_deny()?;
        let before = self.alerts.len();
        self.alerts.retain(|(row, _, _)| *row != id);
        let found = self.alerts.len() != before;
        if found && let Err(err) = self.alerts_changed(&e).await {
            eprintln!("no se pudo publicar Alerts: {err}");
        }
        Ok(found)
    }

    /// Como el demonio: `Failed` si ya hay una en marcha o, tras `meet fail`, sin Edge (una vez).
    async fn start_meet(
        &mut self,
        #[zbus(signal_emitter)] e: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        println!("llamada: StartMeet{}", self.denied_suffix());
        if let Err(err) = self.try_start_meet() {
            println!("  -> {err}");
            return Err(err);
        }
        if let Err(err) = self.meet_changed(&e).await {
            eprintln!("no se pudo publicar Meet: {err}");
        }
        Ok(())
    }

    /// Como el demonio: `false` si no estaba grabando; si no, `off` (la cola del doble siempre está vacía).
    async fn stop_meet(
        &mut self,
        #[zbus(signal_emitter)] e: SignalEmitter<'_>,
    ) -> fdo::Result<bool> {
        println!("llamada: StopMeet{}", self.denied_suffix());
        if !self.try_stop_meet()? {
            println!("  -> false");
            return Ok(false);
        }
        println!("  -> true");
        if let Err(err) = self.meet_changed(&e).await {
            eprintln!("no se pudo publicar Meet: {err}");
        }
        Ok(true)
    }

    /// No reinicia nada: contesta lo elegido con `reload`.
    fn reload_config(&self) -> fdo::Result<()> {
        println!("llamada: ReloadConfig -> {:?}", self.reload);
        match self.reload {
            Reload::Ok => Ok(()),
            Reload::Invalid => Err(fdo::Error::InvalidArgs(
                "config.toml: línea 1 (doble de prueba)".into(),
            )),
            Reload::Busy => Err(fdo::Error::LimitsExceeded("Dayana está ocupada".into())),
            Reload::Failed => Err(fdo::Error::Failed("ya hay un reinicio en marcha".into())),
            Reload::Unverified => Err(fdo::Error::Failed(UNVERIFIED_CALLER.into())),
            Reload::Denied => Err(fdo::Error::AccessDenied("emisor no autorizado".into())),
        }
    }

    #[zbus(property)]
    fn state(&self) -> String {
        self.state.clone()
    }

    #[zbus(property)]
    fn transcript(&self) -> String {
        self.transcript.clone()
    }

    #[zbus(property)]
    fn approval(&self) -> ApprovalWire {
        self.approval.clone()
    }

    #[zbus(property)]
    fn meet(&self) -> (String, i64, u32) {
        self.meet.clone()
    }

    #[zbus(property)]
    fn alerts(&self) -> Vec<(u64, String, String)> {
        self.alerts.clone()
    }

    /// `(proveedor, modelo, estado legible)`: las tres formas que dibuja la isla.
    #[zbus(property)]
    fn providers(&self) -> Vec<(String, String, String)> {
        [
            (ProviderKind::Nvidia, "minimaxai/minimax-m3.1-flash", "ok"),
            (
                ProviderKind::Vertex,
                "google/gemini-2.5-flash",
                "enfriando (5 min)",
            ),
            (ProviderKind::AiStudio, "gemini-3.6-flash", "sin clave"),
        ]
        .map(|(kind, model, state)| (kind.name().to_owned(), model.to_owned(), state.to_owned()))
        .into()
    }

    #[zbus(signal)]
    async fn close_app_requested(e: &SignalEmitter<'_>, req: u64, query: &str) -> zbus::Result<()>;
}

#[cfg(target_os = "linux")]
impl FakeDaemon {
    fn new() -> Self {
        Self {
            state: "idle".into(),
            transcript: String::new(),
            approval: ApprovalWire::default(),
            cancel_fails: false,
            deny: false,
            reload: Reload::Ok,
            close_req: 0,
            alerts: Vec::new(),
            last_alert: 0,
            meet: (MeetWire::Off.as_str().into(), 0, 0),
            meet_fails: false,
        }
    }

    /// Lo que decide `StartMeet`, en el orden del contrato (F5-U08b): quién llama, si ya hay una y
    /// después si hay Edge. `meet fail` solo se gasta en un intento que habría arrancado.
    fn try_start_meet(&mut self) -> fdo::Result<()> {
        self.check_deny()?;
        if self.meet.0 != MeetWire::Off.as_str() {
            return Err(fdo::Error::Failed(MEET_BUSY.into()));
        }
        if std::mem::take(&mut self.meet_fails) {
            return Err(fdo::Error::Failed(MEET_NO_EDGE.into()));
        }
        self.meet = (MeetWire::Recording.as_str().into(), now_secs(), 0);
        Ok(())
    }

    /// Lo que decide `StopMeet`: `false` si no estaba grabando.
    fn try_stop_meet(&mut self) -> fdo::Result<bool> {
        self.check_deny()?;
        if self.meet.0 != MeetWire::Recording.as_str() {
            return Ok(false);
        }
        self.meet = (MeetWire::Off.as_str().into(), 0, 0);
        Ok(true)
    }

    fn check_deny(&self) -> fdo::Result<()> {
        if self.deny {
            return Err(fdo::Error::AccessDenied("emisor no autorizado".into()));
        }
        Ok(())
    }

    fn denied_suffix(&self) -> &'static str {
        if self.deny { " -> AccessDenied" } else { "" }
    }

    /// Como el demonio: `true` y vuelta a `idle` si `id` es la pendiente; un `sudo` solo lo
    /// contesta su ventana, así que da `false` y sigue pendiente. El id 0 nunca es una aprobación.
    async fn answer(&mut self, verb: &str, id: u64, e: &SignalEmitter<'_>) -> fdo::Result<bool> {
        let pending = self.approval.id;
        if self.deny {
            println!("llamada: {verb} {id} -> AccessDenied");
        }
        self.check_deny()?;
        if id == 0 || id != pending {
            println!("llamada: {verb} {id} -> false (pendiente: {pending})");
            return Ok(false);
        }
        if self.approval.kind == KIND_SUDO {
            println!("llamada: {verb} {id} -> false (sudo: solo la ventana de sudo puede)");
            return Ok(false);
        }
        println!("llamada: {verb} {id} -> true");
        self.approval = ApprovalWire::default();
        self.state = "idle".into();
        if let Err(err) = self.publish_approval(e).await {
            eprintln!("no se pudo publicar Approval y State: {err}");
        }
        Ok(true)
    }

    /// `Approval` y `State` cambian juntos, como en el demonio.
    async fn publish_approval(&self, e: &SignalEmitter<'_>) -> zbus::Result<()> {
        self.approval_changed(e).await?;
        self.state_changed(e).await
    }
}

/// Una orden de stdin ya validada.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq)]
enum Command<'a> {
    State(&'a str),
    Approval { ask: Ask, secs: u32 },
    NoApproval,
    Transcript(&'a str),
    CloseApp(&'a str),
    Alert { warn: bool, text: &'a str },
    Meet(MeetCmd),
    CancelFail(bool),
    Deny(bool),
    Reload(Reload),
    Quit,
}

/// El tipo de la orden `approval`: `Mail` es una normal que la voz no contesta (MB-15v).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Normal,
    Mail,
    Sudo,
}

/// La orden `meet` (F5-U10).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MeetCmd {
    Off,
    Recording,
    /// `finishing N`: N partes pendientes.
    Finishing(u32),
    /// El siguiente `StartMeet` falla como sin Edge.
    Fail,
}

/// `Err` lleva el aviso para stderr.
#[cfg(target_os = "linux")]
fn parse_command(line: &str) -> Result<Command<'_>, String> {
    // Sin espacio no hay argumento: no es un fallo.
    let (cmd, raw) = line.split_once(' ').unwrap_or((line, ""));
    let arg = raw.trim();
    let on_off = |name: &str| match arg {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("{name} espera on u off, no {arg:?}")),
    };
    match (cmd, arg) {
        ("quit", "") => Ok(Command::Quit),
        (state, "") if WireState::parse(state).is_some() => Ok(Command::State(state)),
        ("approval", "none") => Ok(Command::NoApproval),
        ("approval", rest) => {
            let mut words = rest.split_whitespace();
            let ask = match words.next() {
                Some("normal") => Ask::Normal,
                Some("mail") => Ask::Mail,
                Some("sudo") => Ask::Sudo,
                _ => {
                    return Err(format!(
                        "approval espera normal, mail, sudo o none, no {rest:?}"
                    ));
                }
            };
            let secs = match (words.next(), words.next()) {
                (None, _) => DEFAULT_EXPIRY_SECS,
                (Some(s), None) => s
                    .parse()
                    .map_err(|_| format!("plazo no válido: {s:?} (segundos, entero ≥ 0)"))?,
                (Some(_), Some(_)) => return Err(format!("approval: sobra texto en {rest:?}")),
            };
            Ok(Command::Approval { ask, secs })
        }
        ("transcript", "") => Err("transcript vacío: escribe transcript <texto>".into()),
        ("transcript", text) => Ok(Command::Transcript(text)),
        ("closeapp", "") => Err("closeapp vacío: escribe closeapp <texto>".into()),
        ("closeapp", query) => Ok(Command::CloseApp(query)),
        ("alert", "") => Err("alert vacío: escribe alert info|warn <texto>".into()),
        // Sin recortar: con `alert  info x` el nivel es "" y se dice, no se adivina.
        ("alert", _) => {
            let (level, text) = raw.split_once(' ').unwrap_or((raw, ""));
            let warn = match level {
                "info" => false,
                "warn" => true,
                _ => return Err(format!("alert espera info o warn, no {level:?}")),
            };
            match text.trim() {
                "" => Err("alert vacío: escribe alert info|warn <texto>".into()),
                text => Ok(Command::Alert { warn, text }),
            }
        }
        ("meet", rest) => {
            let mut words = rest.split_whitespace();
            match (words.next(), words.next(), words.next()) {
                (Some("off"), None, _) => Ok(MeetCmd::Off),
                (Some("recording"), None, _) => Ok(MeetCmd::Recording),
                (Some("fail"), None, _) => Ok(MeetCmd::Fail),
                (Some("finishing"), Some(n), None) => n
                    .parse()
                    .map(MeetCmd::Finishing)
                    .map_err(|_| format!("meet espera finishing <partes, entero ≥ 0>, no {n:?}")),
                _ => Err(format!(
                    "meet espera off, recording, finishing <N> o fail, no {rest:?}"
                )),
            }
            .map(Command::Meet)
        }
        ("cancelfail", _) => on_off("cancelfail").map(Command::CancelFail),
        ("deny", _) => on_off("deny").map(Command::Deny),
        ("reload", choice) => match choice {
            "ok" => Ok(Reload::Ok),
            "invalid" => Ok(Reload::Invalid),
            "busy" => Ok(Reload::Busy),
            "failed" => Ok(Reload::Failed),
            "unverified" => Ok(Reload::Unverified),
            "denied" => Ok(Reload::Denied),
            _ => Err(format!(
                "reload espera ok, invalid, busy, failed, unverified o denied, no {choice:?}"
            )),
        }
        .map(Command::Reload),
        _ => Err(format!("orden desconocida: {line:?}; {USAGE}")),
    }
}

#[cfg(target_os = "linux")]
#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let conn = match connect(FakeDaemon::new()).await {
        Ok(c) => c,
        Err(zbus::Error::NameTaken) => {
            eprintln!("el nombre ya tiene dueño (¿Dayana en marcha?)");
            return ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("no se pudo entrar en el bus de sesión: {e}");
            return ExitCode::FAILURE;
        }
    };
    let iface = match conn
        .object_server()
        .interface::<_, FakeDaemon>(OBJECT_PATH)
        .await
    {
        Ok(i) => i,
        Err(e) => {
            eprintln!("no se encontró el objeto servido: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("fake_daemon en marcha como {BUS_NAME}");

    let (tx, mut rx) = mpsc::channel::<std::io::Result<String>>(16);
    // Hilo aparte: leer stdin bloquea y el runtime tiene un solo hilo (§0.2, punto 8).
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            if let Err(e) = &line
                && e.kind() == ErrorKind::InvalidData
            {
                eprintln!("línea ignorada: no es UTF-8");
                continue;
            }
            let failed = line.is_err();
            // Falla si el runtime ya cerró el canal: no hay a quién avisar.
            if tx.blocking_send(line).is_err() || failed {
                return;
            }
        }
        eprintln!("stdin cerrado: sigo sirviendo; Ctrl+C o `quit` para salir");
    });

    let mut next_req = 0u64;
    let mut next_id = 0u64;
    loop {
        let line = match rx.recv().await {
            Some(Ok(line)) => line,
            Some(Err(e)) => {
                eprintln!("no se pudo leer stdin: {e}");
                return ExitCode::FAILURE;
            }
            // Fin de stdin: se sigue sirviendo D-Bus hasta Ctrl+C.
            None => return std::future::pending().await,
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let command = match parse_command(line) {
            Ok(Command::Quit) => return ExitCode::SUCCESS,
            Ok(c) => c,
            Err(msg) => {
                eprintln!("{msg}");
                continue;
            }
        };
        if let Err(e) = apply(command, &iface, &mut next_id, &mut next_req).await {
            eprintln!("no se pudo publicar el cambio: {e}");
        }
    }
}

/// `name` usa siempre `DO_NOT_QUEUE` y, sin reemplazos, nunca le quita el nombre al demonio real.
#[cfg(target_os = "linux")]
async fn connect(fake: FakeDaemon) -> zbus::Result<zbus::Connection> {
    zbus::connection::Builder::session()
        .name(BUS_NAME)
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .serve_at(OBJECT_PATH, fake)
        .build()
        .await
}

/// Aplica una orden y emite su `PropertiesChanged` o su señal.
#[cfg(target_os = "linux")]
async fn apply(
    command: Command<'_>,
    iface: &InterfaceRef<FakeDaemon>,
    next_id: &mut u64,
    next_req: &mut u64,
) -> zbus::Result<()> {
    let e = iface.signal_emitter();
    let mut fake = iface.get_mut().await;
    match command {
        Command::State(state) => {
            fake.state = state.to_owned();
            fake.state_changed(e).await?;
        }
        Command::Transcript(text) => {
            fake.transcript = text.to_owned();
            fake.transcript_changed(e).await?;
        }
        Command::Approval { ask, secs } => {
            *next_id += 1;
            fake.approval = approval(*next_id, ask, secs);
            fake.state = "approval".into();
            fake.publish_approval(e).await?;
        }
        Command::NoApproval => {
            fake.approval = ApprovalWire::default();
            fake.state = "idle".into();
            fake.publish_approval(e).await?;
        }
        Command::CloseApp(query) => {
            *next_req += 1;
            fake.close_req = *next_req;
            FakeDaemon::close_app_requested(e, *next_req, query).await?;
        }
        Command::Alert { warn, text } => {
            let level = if warn { "warn" } else { "info" };
            let text = clean_alert(text);
            // Como el demonio: uno igual (nivel y texto, ya limpio) no se repite ni echa a los demás.
            if fake.alerts.iter().any(|(_, l, t)| l == level && *t == text) {
                eprintln!("aviso repetido, ignorado");
                return Ok(());
            }
            fake.last_alert += 1;
            if fake.alerts.len() >= ALERTS_CAP {
                fake.alerts.remove(0);
            }
            let id = fake.last_alert;
            fake.alerts.push((id, level.to_owned(), text));
            fake.alerts_changed(e).await?;
        }
        Command::Meet(cmd) => {
            let started = fake.meet.1;
            fake.meet = match cmd {
                MeetCmd::Off => (MeetWire::Off.as_str().into(), 0, 0),
                MeetCmd::Recording => (MeetWire::Recording.as_str().into(), now_secs(), 0),
                MeetCmd::Finishing(n) => (MeetWire::Finishing.as_str().into(), started, n),
                MeetCmd::Fail => {
                    fake.meet_fails = true;
                    return Ok(());
                }
            };
            fake.meet_changed(e).await?;
        }
        Command::CancelFail(on) => fake.cancel_fails = on,
        Command::Deny(on) => fake.deny = on,
        Command::Reload(reload) => fake.reload = reload,
        // `main` sale antes de llegar aquí.
        Command::Quit => {}
    }
    Ok(())
}

/// Lo mismo que `AlertStore::push` del demonio: `\n`/`\r` a espacio, fuera lo que no se ve y 300 como mucho.
#[cfg(target_os = "linux")]
fn clean_alert(text: &str) -> String {
    let clean = text
        .chars()
        .map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c })
        .filter(|c| !is_unsafe_char(*c));
    cut_chars(clean, ALERT_TEXT_MAX)
}

/// Segundos unix. Un reloj anterior a 1970 da 0: solo es un dato de muestra para la isla.
#[cfg(target_os = "linux")]
fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Una aprobación de ejemplo que caduca en `secs` segundos.
// shortcut: no caduca de verdad (el plan lo descarta), solo anuncia `expires_at`; si la isla necesita ver la caducidad, vaciarla con un temporizador.
#[cfg(target_os = "linux")]
fn approval(id: u64, ask: Ask, secs: u32) -> ApprovalWire {
    let now = now_secs();
    let (kind, title, detail) = match ask {
        Ask::Sudo => (KIND_SUDO, "Instalar un paquete", "sudo apt install htop"),
        Ask::Mail => (
            KIND_NORMAL,
            "Enviar un correo",
            "Para: ana@example.com · Asunto: Reunión del lunes",
        ),
        Ask::Normal => (
            KIND_NORMAL,
            "Borrar un archivo",
            "gio trash ~/Descargas/prueba.txt",
        ),
    };
    ApprovalWire {
        id,
        kind: kind.into(),
        title: title.into(),
        detail: detail.into(),
        expires_at: now.saturating_add(i64::from(secs)),
        voice_ok: ask == Ask::Normal,
    }
}

#[cfg(target_os = "linux")]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_normal_approval_can_be_answered_by_voice() {
        assert!(approval(1, Ask::Normal, 5).voice_ok);
        assert!(!approval(2, Ask::Mail, 5).voice_ok, "un correo (CC-11.10)");
        assert!(!approval(3, Ask::Sudo, 5).voice_ok);
        assert_eq!(approval(2, Ask::Mail, 5).kind, KIND_NORMAL);
    }

    #[test]
    fn parse_command_table() {
        use Command::*;
        let ok = [
            ("quit", Quit),
            ("thinking", State("thinking")),
            ("approval", State("approval")),
            ("paused_locked", State("paused_locked")),
            ("deaf", State("deaf")),
            ("voice_off", State("voice_off")),
            (
                "approval normal",
                Approval {
                    ask: Ask::Normal,
                    secs: 120,
                },
            ),
            (
                "approval mail 30",
                Approval {
                    ask: Ask::Mail,
                    secs: 30,
                },
            ),
            (
                "approval sudo 5",
                Approval {
                    ask: Ask::Sudo,
                    secs: 5,
                },
            ),
            ("approval none", NoApproval),
            ("transcript hola  mundo", Transcript("hola  mundo")),
            ("closeapp gedit", CloseApp("gedit")),
            ("cancelfail on", CancelFail(true)),
            ("deny off", Deny(false)),
            ("reload ok", Reload(super::Reload::Ok)),
            ("reload invalid", Reload(super::Reload::Invalid)),
            ("reload busy", Reload(super::Reload::Busy)),
            ("reload failed", Reload(super::Reload::Failed)),
            ("reload unverified", Reload(super::Reload::Unverified)),
            ("reload denied", Reload(super::Reload::Denied)),
            // F5-U02. Contrato: `Command::Alert { warn: bool, text: &str }`; el texto conserva sus espacios.
            (
                "alert warn x",
                Alert {
                    warn: true,
                    text: "x",
                },
            ),
            (
                "alert info Batería  al 29 %",
                Alert {
                    warn: false,
                    text: "Batería  al 29 %",
                },
            ),
            // F5-U10. Contrato: `Command::Meet(MeetCmd)` con MeetCmd::{Off, Recording, Finishing(u32), Fail}.
            ("meet off", Meet(MeetCmd::Off)),
            ("meet recording", Meet(MeetCmd::Recording)),
            ("meet finishing 3", Meet(MeetCmd::Finishing(3))),
            ("meet fail", Meet(MeetCmd::Fail)),
        ];
        for (line, want) in ok {
            assert_eq!(parse_command(line), Ok(want), "{line}");
        }
        // Todos los valores de `State` del contrato, y solo ellos.
        for state in WireState::ALL.map(WireState::as_str) {
            assert_eq!(parse_command(state), Ok(State(state)), "{state}");
        }
        let bad = [
            ("bogus", "orden desconocida"),
            ("thinking ya", "orden desconocida"),
            ("quit ya", "orden desconocida"),
            ("transcript", "transcript vacío"),
            ("closeapp", "closeapp vacío"),
            ("approval raro", "approval espera"),
            ("approval normal -1", "plazo no válido"),
            ("approval sudo 5 6", "sobra texto"),
            ("deny quizá", "deny espera on u off"),
            ("reload", "reload espera"),
            ("reload raro", "reload espera"),
            ("voice-off", "orden desconocida"),
            ("alert", "alert vacío"),
            ("alert raro x", "alert espera info o warn"),
            ("alert warn", "alert vacío"),
            ("alert  info x", "alert espera info o warn"),
            ("meet", "meet espera"),
            ("meet raro", "meet espera"),
            ("meet finishing", "meet espera"),
            ("meet finishing x", "meet espera"),
            ("meet off 1", "meet espera"),
            ("meet finishing 3 4", "meet espera"),
            ("meet finishing -1", "meet espera"),
        ];
        for (line, want) in bad {
            let got = parse_command(line);
            assert!(
                matches!(&got, Err(msg) if msg.contains(want)),
                "{line}: {got:?}"
            );
        }
    }

    /// G2 de U10 (M5): el orden del contrato de `StartMeet` y `StopMeet`, y `deny`.
    #[test]
    fn meet_follows_the_contract() {
        let failed = |r: fdo::Result<()>| match r {
            Err(fdo::Error::Failed(msg)) => msg,
            other => format!("{other:?}"),
        };
        let mut fake = FakeDaemon::new();
        assert_eq!(fake.try_stop_meet(), Ok(false), "StopMeet en off");
        fake.meet_fails = true;
        assert_eq!(failed(fake.try_start_meet()), MEET_NO_EDGE);
        assert!(!fake.meet_fails, "meet fail vale para un intento");
        assert_eq!(fake.try_start_meet(), Ok(()));
        assert_eq!(fake.meet.0, "recording");
        assert!(fake.meet.1 > 0, "started_at > 0");
        // Ya en marcha gana a `meet fail`, que sigue armado para el siguiente intento.
        fake.meet_fails = true;
        assert_eq!(failed(fake.try_start_meet()), MEET_BUSY);
        assert!(fake.meet_fails);
        fake.deny = true;
        assert!(matches!(
            fake.try_stop_meet(),
            Err(fdo::Error::AccessDenied(_))
        ));
        assert!(matches!(
            fake.try_start_meet(),
            Err(fdo::Error::AccessDenied(_))
        ));
        assert_eq!(fake.meet.0, "recording", "deny no para la grabación");
        fake.deny = false;
        assert_eq!(fake.try_stop_meet(), Ok(true));
        assert_eq!(fake.meet, ("off".to_owned(), 0, 0));
    }

    /// G2 de U02 (M3): el doble limpia como el demonio, así la G3 ve lo mismo.
    #[test]
    fn clean_alert_matches_the_daemon() {
        assert_eq!(clean_alert("a\rb\u{202E}c\u{200B}d"), "a bcd");
        let long = clean_alert(&"x".repeat(400));
        assert_eq!(long.chars().count(), 300);
        assert!(long.ends_with('…'));
        assert_eq!(clean_alert(&"x".repeat(300)), "x".repeat(300));
    }
}

// El doble sirve D-Bus, que solo existe en Linux (ADR-62).
#[cfg(not(target_os = "linux"))]
fn main() {}
