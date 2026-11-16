//! Batería: cargador y batería baja con UPower (F5-U03, RF-08.13).

use std::convert::Infallible;
use std::future::{Future, pending, poll_fn};
use std::sync::Arc;
use std::time::Duration;

use zbus::export::futures_core::Stream;
use zbus::proxy::CacheProperties;

use super::{AlertStore, Level};
/// Por debajo de este porcentaje, en batería, se avisa.
const BATTERY_LOW: f64 = 30.0;
/// Por debajo de este, un segundo aviso: batería crítica (D3 del cierre de F5).
const BATTERY_CRITICAL: f64 = 10.0;
/// Plazo para conectar con el bus y con UPower: un bus que no contesta no deja la rama colgada.
const UPOWER_TIMEOUT: Duration = Duration::from_secs(5);
/// Esperas entre intentos de seguir a UPower; la última se repite.
const UPOWER_RETRY: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(300),
];

/// Cargador y batería baja a partir de `OnBattery` y `Percentage` de UPower. Pura.
#[derive(Debug, Default)]
pub struct BatteryWatch {
    /// `None` hasta el primer `update`, que solo fija el estado.
    on_battery: Option<bool>,
    /// Ya se avisó de batería baja en esta descarga.
    low_sent: bool,
    /// Ya se avisó de batería crítica en esta descarga.
    critical_sent: bool,
}

impl BatteryWatch {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Los avisos que tocan con el estado nuevo. Desenchufar por debajo del 30 % da los dos. Por
    /// debajo del 10 %, «Batería crítica» una vez por descarga; si se baja del 30 al 10 de golpe,
    /// solo esa (la del 30 ya no aporta). Enchufar rearma los dos. Un porcentaje no finito se
    /// ignora entero (no cambia el estado); el resto se acota a 0..=100.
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
            self.critical_sent = false;
        } else if pct < BATTERY_CRITICAL && !self.critical_sent {
            self.critical_sent = true;
            self.low_sent = true;
            out.push((Level::Warn, format!("Batería crítica al {shown:.0} %")));
        } else if pct < BATTERY_LOW && !self.low_sent {
            self.low_sent = true;
            out.push((Level::Warn, format!("Batería al {shown:.0} %")));
        }
        self.on_battery = Some(on_battery);
        out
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

/// [`battery_branch`] si `on`; con `[alerts] battery = false` (MB-04) no llama nunca a `connect` y
/// queda pendiente para siempre. NO TERMINA NUNCA.
pub async fn battery_branch_if<C, F>(on: bool, connect: C, alerts: Arc<AlertStore>) -> Infallible
where
    C: FnMut() -> F,
    F: Future<Output = zbus::Result<zbus::Connection>>,
{
    if !on {
        tracing::info!("avisos de la batería apagados en [alerts]");
        return pending().await;
    }
    battery_branch(connect, alerts).await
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
    tracing::info!("se sigue la batería (UPower)");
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
