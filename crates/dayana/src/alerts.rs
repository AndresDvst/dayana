//! Avisos de la isla (F5-U01, RF-08.11, ADR-32): los últimos 5, solo en memoria. La propiedad
//! D-Bus `Alerts` los publica y `DismissAlert` los quita. Desde F5-U03 (RF-08.13, D-8), también
//! la batería (UPower), el disco y los recordatorios.

use std::convert::Infallible;
use std::future::{Future, poll_fn};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use dayana_common::config::ProviderKind;
use dayana_common::db::{Db, DbError};
use dayana_common::{cut_chars, is_unsafe_char};
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;
use zbus::export::futures_core::Stream;
use zbus::proxy::CacheProperties;

use crate::providers::{SlotState, SlotStatus};

/// Cuántos avisos se guardan: el sexto echa al más viejo.
const CAP: usize = 5;
/// Tope del texto entero de un aviso, en caracteres: cabe una ruta larga y la acción que la sigue
/// (p. ej. «chmod 600»). Desvío del 200 del plan, por M2 de la G2.
const TEXT_MAX: usize = 300;
/// Tope del trozo que viene de fuera (título, workflow, repo), en caracteres.
const EXTERNAL_MAX: usize = 80;
/// Avisos pendientes de decir en voz alta; los que no caben solo se ven (F5-U03b, §0.2 punto 6).
pub const ANNOUNCE_CAP: usize = 4;

/// Nivel de un aviso. Por D-Bus viaja como texto (`as_str`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Para saber: no pide nada al usuario.
    Info,
    /// Algo no funciona y el usuario puede arreglarlo (una clave, la configuración, la voz).
    Warn,
}

impl Level {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warn => "warn",
        }
    }
}

/// `(id, nivel, texto)`.
pub type Alert = (u64, Level, String);

/// Los avisos vivos, del más viejo al más nuevo. El FIFO es el valor del `watch`: su candado de
/// escritura serializa `push` y `dismiss`, así que los ids entran en la lista en orden y cada cambio
/// llega a quien escucha.
pub struct AlertStore {
    rows: watch::Sender<Vec<Alert>>,
    /// El próximo id; empieza en 1 (la isla rechaza el 0) y nunca se reutiliza.
    next: AtomicU64,
    /// A quién se le pasa cada aviso nuevo para decirlo en voz alta (F5-U03b).
    announce: Option<mpsc::Sender<String>>,
}

impl AlertStore {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            rows: watch::Sender::new(Vec::new()),
            next: AtomicU64::new(1),
            announce: None,
        })
    }

    /// Como `new`, pero cada aviso nuevo va también a `announce` (la voz decide si lo dice).
    #[must_use]
    pub fn with_announcer(announce: mpsc::Sender<String>) -> Arc<Self> {
        Arc::new(Self {
            rows: watch::Sender::new(Vec::new()),
            next: AtomicU64::new(1),
            announce: Some(announce),
        })
    }

    /// Añade un aviso: sin control, bidi ni ancho cero (los saltos de línea pasan a espacio) y de 300
    /// caracteres como mucho. Si ya hay uno con el mismo nivel y texto, no añade otro: un aviso que
    /// se repite no echa a los demás.
    pub fn push(&self, level: Level, text: &str) {
        let clean = text
            .chars()
            .map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c })
            .filter(|c| !is_unsafe_char(*c));
        let text = cut_chars(clean, TEXT_MAX);
        let inserted = self.rows.send_if_modified(|rows| {
            if rows.iter().any(|(_, l, t)| *l == level && *t == text) {
                return false;
            }
            // Dentro del candado: el id y la posición en la lista van a la par.
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            if rows.len() >= CAP {
                rows.remove(0);
            }
            rows.push((id, level, text.clone()));
            true
        });
        // `try_send`: `push` nunca espera (se llama sin runtime y desde cualquier tarea). Lo que no
        // cabe o no tiene oyente solo se ve (§0.2, punto 6).
        if inserted
            && let Some(tx) = &self.announce
            && let Err(e) = tx.try_send(text)
        {
            tracing::debug!("aviso sin decir en voz alta: {e}");
        }
    }

    /// Quita el aviso `id`. `false` si no existía (y entonces no publica nada).
    pub fn dismiss(&self, id: u64) -> bool {
        self.rows.send_if_modified(|rows| {
            let before = rows.len();
            rows.retain(|(row, _, _)| *row != id);
            rows.len() != before
        })
    }

    /// Los avisos de ahora, sin crear un receptor.
    #[must_use]
    pub fn snapshot(&self) -> Vec<Alert> {
        self.rows.borrow().clone()
    }

    #[must_use]
    pub fn watch(&self) -> watch::Receiver<Vec<Alert>> {
        self.rows.subscribe()
    }
}

/// El almacén del demonio y el receptor de su anunciante (F5-U03b). Lo que guarda `quiet` solo se
/// ve: se vacía del canal antes de devolverlo (los avisos del arranque no se dicen).
#[must_use]
pub fn announcing_store(
    quiet: impl FnOnce(&AlertStore),
) -> (Arc<AlertStore>, mpsc::Receiver<String>) {
    let (tx, mut rx) = mpsc::channel(ANNOUNCE_CAP);
    let store = AlertStore::with_announcer(tx);
    quiet(&store);
    while rx.try_recv().is_ok() {}
    (store, rx)
}

/// El trozo de un aviso que viene de fuera: sin control, bidi, saltos ni ancho cero, y de 80
/// caracteres como mucho.
#[must_use]
pub fn clip(external: &str) -> String {
    cut_chars(
        external.chars().filter(|c| !is_unsafe_char(*c)),
        EXTERNAL_MAX,
    )
}

/// Un aviso por cada proveedor que acaba de quedar desactivado por la clave o el saldo. Compara por
/// `kind`, porque la clave es de cada proveedor: uno que ya estaba así no vuelve a avisar, y uno que
/// no estaba en `before` no tiene con qué compararse.
#[must_use]
pub fn provider_alerts(before: &[SlotStatus], after: &[SlotStatus]) -> Vec<String> {
    let user_fix = |s: &SlotStatus| matches!(s.state, SlotState::Disabled { reason, .. } if reason.needs_user_fix());
    let mut kinds: Vec<ProviderKind> = Vec::new();
    for kind in after.iter().filter(|s| user_fix(s)).map(|s| s.kind) {
        let known = before.iter().any(|s| s.kind == kind);
        let already = before.iter().any(|s| s.kind == kind && user_fix(s));
        if known && !already && !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    kinds
        .into_iter()
        .map(|kind| format!("La clave de {} no vale: corrígela en Ajustes", kind.name()))
        .collect()
}

/// Cada cuánto mira el demonio los recordatorios y el disco.
const TICK: Duration = Duration::from_secs(60);
/// Por debajo de este porcentaje, en batería, se avisa.
const BATTERY_LOW: f64 = 30.0;
/// El disco avisa al llegar aquí…
const DISK_FULL: u8 = 90;
/// …y se rearma al bajar de aquí.
const DISK_REARM: u8 = 85;
/// Plazo para conectar con el bus y con UPower: un bus que no contesta no deja la rama colgada.
const UPOWER_TIMEOUT: Duration = Duration::from_secs(5);
/// Esperas entre intentos de seguir a UPower; la última se repite.
const UPOWER_RETRY: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(300),
];
/// Tics seguidos con la BD fallando (sin contar `Busy`) antes de avisar al usuario.
const DB_FAILS_TO_WARN: u32 = 5;
/// Cuántos títulos se nombran en el aviso de varios recordatorios.
const REMINDERS_NAMED: usize = 3;

/// Cargador y batería baja a partir de `OnBattery` y `Percentage` de UPower. Pura.
#[derive(Debug, Default)]
pub struct BatteryWatch {
    /// `None` hasta el primer `update`, que solo fija el estado.
    on_battery: Option<bool>,
    /// Ya se avisó de batería baja en esta descarga.
    low_sent: bool,
}

impl BatteryWatch {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Los avisos que tocan con el estado nuevo. Desenchufar por debajo del 30 % da los dos. Un
    /// porcentaje no finito se ignora entero (no cambia el estado); el resto se acota a 0..=100.
    pub fn update(&mut self, on_battery: bool, percentage: f64) -> Vec<(Level, String)> {
        let mut out = Vec::new();
        if !percentage.is_finite() {
            return out;
        }
        let pct = percentage.clamp(0.0, 100.0);
        // Hacia abajo, para que nunca diga «30 %» con 29,6.
        let shown = pct.floor();
        if on_battery && self.on_battery == Some(false) {
            out.push((
                Level::Info,
                format!("Se desconectó el cargador ({shown:.0} %)"),
            ));
        }
        if !on_battery {
            self.low_sent = false;
        } else if pct < BATTERY_LOW && !self.low_sent {
            self.low_sent = true;
            out.push((Level::Warn, format!("Batería al {shown:.0} %")));
        }
        self.on_battery = Some(on_battery);
        out
    }
}

/// Una medida de `/home` o de `/`; `fsid` es el `f_fsid` de statvfs y `blocks`, su `f_blocks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskSample {
    pub path: String,
    pub fsid: u64,
    pub blocks: u64,
    pub percent: u8,
}

/// La medida de `path` con los campos de statvfs, con nombre para no cruzarlos. Pura.
#[must_use]
pub fn from_statvfs(path: &str, fsid: u64, blocks: u64, bfree: u64, bavail: u64) -> DiskSample {
    DiskSample {
        path: path.to_string(),
        fsid,
        blocks,
        percent: disk_percent(blocks, bfree, bavail),
    }
}

/// Disco casi lleno, una vez por subida. `update` es pura; `measure` lee el disco.
#[derive(Debug, Default)]
pub struct DiskWatch {
    /// Los sistemas de archivos (`fsid`, `blocks`) que ya avisaron y aún no bajaron del 85 %.
    /// Con `blocks` porque algunos sistemas de archivos dan `f_fsid` 0.
    warned: Vec<(u64, u64)>,
    /// Las rutas que no se pudieron medir y ya dejaron su `warn!`.
    unreadable: Vec<&'static str>,
}

impl DiskWatch {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Los avisos que tocan. Cada sistema de archivos cuenta una vez, con la primera muestra
    /// (`/home`).
    pub fn update(&mut self, samples: &[DiskSample]) -> Vec<(Level, String)> {
        let mut seen = Vec::new();
        let mut out = Vec::new();
        for s in samples {
            let key = (s.fsid, s.blocks);
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            let warned = self.warned.contains(&key);
            if s.percent >= DISK_FULL && !warned {
                self.warned.push(key);
                out.push((
                    Level::Warn,
                    format!("Disco al {} % en {}", s.percent, s.path),
                ));
            } else if s.percent < DISK_REARM && warned {
                self.warned.retain(|k| *k != key);
            }
        }
        out
    }

    /// `/home` y `/`, en ese orden. Una ruta que no se puede medir se salta; su `warn!` sale una
    /// vez, y otra vez si vuelve a fallar después de medirse bien.
    // shortcut: statvfs corre en el único hilo del runtime y sin plazo; pasarlo a `spawn_blocking` con `timeout` (y `on_tick` a async) si `/home` o `/` pasan a ser de red (NFS, SMB, sshfs) o el demonio se congela con un disco colgado.
    pub fn measure(&mut self) -> Vec<DiskSample> {
        let mut out = Vec::new();
        for path in ["/home", "/"] {
            match rustix::fs::statvfs(path) {
                Ok(st) => {
                    self.unreadable.retain(|p| *p != path);
                    out.push(from_statvfs(
                        path,
                        st.f_fsid,
                        st.f_blocks,
                        st.f_bfree,
                        st.f_bavail,
                    ));
                }
                Err(e) if !self.unreadable.contains(&path) => {
                    self.unreadable.push(path);
                    tracing::warn!(ruta = path, error = %e, "no se pudo medir el disco");
                }
                Err(_) => {}
            }
        }
        out
    }
}

/// Porcentaje ocupado como `df`: lo reservado a root no cuenta como libre, y se redondea hacia
/// arriba. `0` si no hay bloques.
#[must_use]
pub fn disk_percent(blocks: u64, bfree: u64, bavail: u64) -> u8 {
    let used = u128::from(blocks.saturating_sub(bfree));
    let total = used + u128::from(bavail);
    if total == 0 {
        return 0;
    }
    // `used <= total`, así que cabe en 0..=100: el 100 del `unwrap_or` nunca se usa.
    u8::try_from((used * 100).div_ceil(total)).unwrap_or(100)
}

/// Los recordatorios vencidos, en UN aviso info: con uno, «Recordatorio: <título>»; con varios,
/// «Recordatorios: a, b, c (+N)». Uno solo para que varios a la vez no echen a los demás avisos ni
/// se fundan dos títulos iguales. Si la BD falla, devuelve el error sin avisar.
///
/// Se avisa COMO MUCHO UNA VEZ: la nota queda marcada al hacer `commit`, antes del `push`; si el
/// demonio cae entre medias, ese aviso se pierde (ADR-32: los avisos viven solo en memoria).
pub fn remind_due(db: &Db, alerts: &AlertStore, now_utc: &str) -> Result<(), DbError> {
    let due = db.take_due_reminders(now_utc)?;
    let text = match due.as_slice() {
        [] => return Ok(()),
        [(_, title)] => format!("Recordatorio: {}", clip(title)),
        many => {
            let named: Vec<&str> = many
                .iter()
                .take(REMINDERS_NAMED)
                .map(|(_, t)| t.as_str())
                .collect();
            let mut text = format!("Recordatorios: {}", clip(&named.join(", ")));
            if many.len() > REMINDERS_NAMED {
                text.push_str(&format!(" (+{})", many.len() - REMINDERS_NAMED));
            }
            text
        }
    };
    let ids: Vec<i64> = due.iter().map(|(id, _)| *id).collect();
    tracing::info!(notas = ?ids, "recordatorios avisados");
    alerts.push(Level::Info, &text);
    Ok(())
}

/// El reloj de los avisos: cada 60 s (el primero al arrancar, así salen los recordatorios que
/// vencieron con el demonio apagado), los recordatorios y luego `on_tick(n)`, con `n` desde 0;
/// `on_tick` se llama también si la BD falla. Tras 5 tics seguidos con la BD fallando (`Busy` no
/// cuenta) avisa una vez, y se rearma al volver a leerla. NO TERMINA NUNCA.
// `n` lo usan U04 («cada 10») y U05b («cada 15»).
// shortcut: `take_due_reminders` bloquea el único hilo del runtime hasta 2 s (busy_timeout) si la ventana tiene la BD; pasarlo a `spawn_blocking` con su propia conexión si la isla se nota congelada en ese rato.
pub async fn run_tick(db: &Db, alerts: &AlertStore, mut on_tick: impl FnMut(u64)) -> Infallible {
    let mut every = tokio::time::interval(TICK);
    every.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut n: u64 = 0;
    let mut fails: u32 = 0;
    loop {
        every.tick().await;
        match db.utc_now().and_then(|now| remind_due(db, alerts, &now)) {
            Ok(()) => fails = 0,
            Err(e) if e.is_busy() => {
                tracing::warn!(error = %e, "la BD está ocupada; los recordatorios esperan al próximo tic");
            }
            Err(e) => {
                fails = fails.saturating_add(1);
                tracing::warn!(error = %e, "no se pudieron leer los recordatorios; se reintenta en el próximo tic");
                if fails == DB_FAILS_TO_WARN {
                    // El `Display` de `DbError` no lleva valores de las notas.
                    alerts.push(Level::Warn, &format!("No pude leer los recordatorios: {e}"));
                }
            }
        }
        on_tick(n);
        n = n.wrapping_add(1);
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower"
)]
trait UPower {
    #[zbus(property)]
    fn on_battery(&self) -> zbus::Result<bool>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower.Device",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower/devices/DisplayDevice"
)]
trait DisplayDevice {
    #[zbus(property)]
    fn percentage(&self) -> zbus::Result<f64>;

    #[zbus(property)]
    fn is_present(&self) -> zbus::Result<bool>;
}

/// Por qué dejó de seguirse la batería.
enum Stop {
    /// `IsPresent = false`.
    NoBattery,
    /// Sin bus, sin UPower o sin respuesta al arrancar.
    Unavailable(zbus::Error),
    /// Ya se seguía y algo falló (un `get`, un flujo que termina).
    Lost(zbus::Error),
}

/// La rama de la batería del `select!` de `serve`. `connect` da la conexión al bus del sistema
/// (`main` pasa `Connection::system`) y se llama en cada intento. Si no hay bus, UPower o batería,
/// o se pierde el seguimiento, reintenta tras 30 s, 60 s y luego cada 5 min, con proxies nuevos:
/// así una batería o un UPower que aparecen después se siguen. NO TERMINA NUNCA.
pub async fn battery_branch<C, F>(mut connect: C, alerts: Arc<AlertStore>) -> Infallible
where
    C: FnMut() -> F,
    F: Future<Output = zbus::Result<zbus::Connection>>,
{
    let mut told = false;
    let mut attempt: usize = 0;
    loop {
        let stop = match tokio::time::timeout(UPOWER_TIMEOUT, connect()).await {
            Ok(Ok(conn)) => follow_battery(&conn, &alerts).await,
            Ok(Err(e)) => Stop::Unavailable(e),
            Err(_) => Stop::Unavailable(zbus::Error::Failure(
                "el bus del sistema no contestó a tiempo".into(),
            )),
        };
        match stop {
            // Tras seguirla un rato, se vuelve a empezar por la espera corta.
            Stop::Lost(e) => {
                attempt = 0;
                tracing::warn!(error = %e, "se perdió el seguimiento de la batería; se reintenta");
            }
            Stop::NoBattery if !told => {
                told = true;
                tracing::info!("no hay batería: sin avisos del cargador");
            }
            Stop::Unavailable(e) if !told => {
                told = true;
                tracing::info!(error = %e, "sin UPower: sin avisos del cargador ni de la batería");
            }
            Stop::NoBattery => tracing::debug!("sigue sin haber batería"),
            Stop::Unavailable(e) => tracing::debug!(error = %e, "sigue sin haber UPower"),
        }
        let wait = UPOWER_RETRY[attempt.min(UPOWER_RETRY.len() - 1)];
        attempt = attempt.saturating_add(1);
        tokio::time::sleep(wait).await;
    }
}

/// Sigue la batería hasta que algo falla; nunca acaba bien.
async fn follow_battery(conn: &zbus::Connection, alerts: &AlertStore) -> Stop {
    let start = async {
        let upower = UPowerProxy::builder(conn)
            .cache_properties(CacheProperties::Yes)
            .build()
            .await?;
        let device = DisplayDeviceProxy::builder(conn)
            .cache_properties(CacheProperties::Yes)
            .build()
            .await?;
        // Sin UPower la caché queda vacía y estas lecturas dan el error del bus.
        let present = device.is_present().await?;
        let on = upower.on_battery().await?;
        let pct = device.percentage().await?;
        zbus::Result::Ok((upower, device, present, on, pct))
    };
    let (upower, device, present, mut on, mut pct) =
        match tokio::time::timeout(UPOWER_TIMEOUT, start).await {
            Ok(Ok(started)) => started,
            Ok(Err(e)) => return Stop::Unavailable(e),
            Err(_) => {
                return Stop::Unavailable(zbus::Error::Failure(
                    "UPower no contestó a tiempo al arrancar".into(),
                ));
            }
        };
    if !present {
        return Stop::NoBattery;
    }
    // Cada flujo da primero el valor de ahora y luego los cambios (de la caché del proxy).
    let mut on_changes = upower.receive_on_battery_changed().await;
    let mut pct_changes = device.receive_percentage_changed().await;
    let mut watch = BatteryWatch::new();
    loop {
        for (level, text) in watch.update(on, pct) {
            alerts.push(level, &text);
        }
        let got = tokio::select! {
            change = poll_fn(|cx| std::pin::Pin::new(&mut on_changes).poll_next(cx)) => match change {
                Some(change) => change.get().await.map(|v| on = v),
                None => Err(zbus::Error::Failure("se cortó OnBattery".into())),
            },
            change = poll_fn(|cx| std::pin::Pin::new(&mut pct_changes).poll_next(cx)) => match change {
                Some(change) => change.get().await.map(|v| pct = v),
                None => Err(zbus::Error::Failure("se cortó Percentage".into())),
            },
        };
        if let Err(e) = got {
            return Stop::Lost(e);
        }
    }
}
