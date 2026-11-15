//! Avisos de la isla (F5-U01, RF-08.11, ADR-32): los últimos 5, en memoria (y en un archivo 0600 de
//! `XDG_RUNTIME_DIR` solo durante el re-exec de `ReloadConfig`, D2 del cierre de F5). La propiedad
//! D-Bus `Alerts` los publica y `DismissAlert` los quita. Desde F5-U03 (RF-08.13, D-8), también
//! la batería (UPower), el disco y los recordatorios; desde F5-U04 (D-9), los pipelines fallidos;
//! desde F5-U05b (RF-08.10, D-29), las reuniones de Google Calendar a −10 min.

use std::collections::{HashSet, VecDeque};
use std::convert::Infallible;
use std::ffi::OsStr;
use std::future::{Future, poll_fn};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dayana_common::config::{Forge, ProviderKind, WatchRepo};
use dayana_common::db::{Db, DbError};
use dayana_common::fsutil::write_atomic;
use dayana_common::localtime::utc_from_unix;
use dayana_common::sanitize_line;
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use zbus::export::futures_core::Stream;
use zbus::proxy::CacheProperties;

use crate::calendar::{CALENDAR_RECONNECT, Calendar, CalendarError, Event, When, should_alert};
use crate::daemon::ensure_private_dir;
use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner};
use crate::policy::blacklist::{SYSTEM_PATH, find_in_dirs};
use crate::providers::{SlotState, SlotStatus};

/// Cuántos avisos se guardan: el sexto echa al Info más viejo (o al Warn más viejo si no hay Info).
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

/// Un aviso de la isla. Por D-Bus viaja como `(id, nivel, texto)` (`a(tss)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub id: u64,
    pub level: Level,
    pub text: String,
}

/// Los avisos vivos, del más viejo al más nuevo. El FIFO es el valor del `watch`: su candado de
/// escritura serializa `push` y `dismiss`, así que los ids entran en la lista en orden y cada cambio
/// llega a quien escucha.
#[derive(Debug)]
pub struct AlertStore {
    rows: watch::Sender<Vec<Alert>>,
    /// El próximo id; empieza en 1 (la isla rechaza el 0) y nunca se reutiliza.
    next: AtomicU64,
    /// A quién se le pasa cada aviso nuevo para decirlo en voz alta (F5-U03b).
    announce: Option<mpsc::Sender<String>>,
    /// Solo en las pruebas: se llama en el instante de cada aviso guardado (A4 de PT).
    #[cfg(test)]
    hook: Option<PushHook>,
}

/// Lo que llama `push` al guardar un aviso, en las pruebas de la librería.
#[cfg(test)]
pub(crate) struct PushHook(Box<dyn Fn() + Send + Sync>);

#[cfg(test)]
impl std::fmt::Debug for PushHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PushHook")
    }
}

impl AlertStore {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Self::build(None)
    }

    /// Como `new`, pero cada aviso nuevo va también a `announce` (la voz decide si lo dice).
    #[must_use]
    pub fn with_announcer(announce: mpsc::Sender<String>) -> Arc<Self> {
        Self::build(Some(announce))
    }

    fn build(announce: Option<mpsc::Sender<String>>) -> Arc<Self> {
        Arc::new(Self {
            rows: watch::Sender::new(Vec::new()),
            next: AtomicU64::new(1),
            announce,
            #[cfg(test)]
            hook: None,
        })
    }

    /// Un almacén que llama a `hook` en el instante de guardar cada aviso.
    #[cfg(test)]
    pub(crate) fn with_push_hook(hook: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            rows: watch::Sender::new(Vec::new()),
            next: AtomicU64::new(1),
            announce: None,
            hook: Some(PushHook(Box::new(hook))),
        })
    }

    /// Añade un aviso, saneado con [`sanitize_line`] a 300 caracteres. Uno igual (nivel y texto) se
    /// quita y vuelve al final con un id nuevo: así se publica y se dice otra vez (la segunda
    /// batería baja, el mismo recordatorio, otra captura) sin ocupar dos huecos. Lleno, sale el
    /// Info más viejo; si todos son Warn, sale el Warn más viejo para otro Warn, y un Info que
    /// llega se descarta (M-SF): un Info nunca echa a un Warn. Lo que sale deja un `warn!`.
    pub fn push(&self, level: Level, text: &str) {
        let text = sanitize_line(text, TEXT_MAX);
        let stored = self.rows.send_if_modified(|rows| {
            if let Some(i) = rows.iter().position(|a| a.level == level && a.text == text) {
                rows.remove(i);
            }
            if rows.len() >= CAP {
                let oldest_info = rows.iter().position(|a| a.level == Level::Info);
                let (out_level, out_text) = match oldest_info {
                    Some(i) => {
                        let out = rows.remove(i);
                        (out.level, out.text)
                    }
                    None if level == Level::Info => (level, text.clone()),
                    None => {
                        let out = rows.remove(0);
                        (out.level, out.text)
                    }
                };
                // Sin el texto: puede llevar un título o un repositorio de fuera.
                tracing::warn!(
                    nivel = out_level.as_str(),
                    categoria = category(&out_text),
                    "avisos llenos: se quita uno sin leer"
                );
                if oldest_info.is_none() && level == Level::Info {
                    return false;
                }
            }
            // Dentro del candado: el id y la posición en la lista van a la par.
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            rows.push(Alert {
                id,
                level,
                text: text.clone(),
            });
            true
        });
        if !stored {
            return;
        }
        #[cfg(test)]
        if let Some(hook) = &self.hook {
            (hook.0)();
        }
        tracing::info!(
            nivel = level.as_str(),
            categoria = category(&text),
            "aviso nuevo"
        );
        // `try_send`: `push` nunca espera (se llama sin runtime y desde cualquier tarea). Lo que no
        // cabe o no tiene oyente solo se ve (§0.2, punto 6).
        if let Some(tx) = &self.announce
            && let Err(e) = tx.try_send(text)
        {
            tracing::debug!("aviso sin decir en voz alta: {e}");
        }
    }

    /// Quita el aviso `id`. `false` si no existía (y entonces no publica nada).
    pub fn dismiss(&self, id: u64) -> bool {
        self.rows.send_if_modified(|rows| {
            let before = rows.len();
            rows.retain(|a| a.id != id);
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

    /// D2 (cierre de F5): antes del re-exec de `ReloadConfig`, los avisos sin leer van a `path`
    /// (0600, de golpe con `write_atomic`); la carpeta se crea privada si falta. Sin avisos no
    /// escribe nada.
    pub fn save_unread(&self, path: &Path) -> io::Result<()> {
        let rows: Vec<Saved> = self
            .snapshot()
            .into_iter()
            .map(|a| Saved {
                level: a.level.as_str().to_owned(),
                text: a.text,
            })
            .collect();
        if rows.is_empty() {
            return Ok(());
        }
        if let Some(dir) = path.parent() {
            ensure_private_dir(dir).map_err(io::Error::other)?;
        }
        let bytes = serde_json::to_vec(&rows)?;
        let written = write_atomic(path, &bytes, 0o600, |_| Ok(()))?;
        if !written.dir_synced {
            tracing::debug!("avisos guardados sin sincronizar la carpeta (está en memoria)");
        }
        Ok(())
    }
}

/// Lo que se guarda de un aviso entre el demonio viejo y el nuevo: el id no (el nuevo da otros).
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    level: String,
    text: String,
}

/// Nombre del archivo de los avisos sin leer, dentro de `$XDG_RUNTIME_DIR/dayana`.
const UNREAD_FILE: &str = "alerts-unread.json";
/// Tope del archivo al leerlo: 5 avisos de 300 caracteres caben de sobra.
const UNREAD_MAX_BYTES: u64 = 16 * 1024;
/// Más viejo que esto, el archivo no es de este re-exec y se descarta.
const UNREAD_MAX_AGE: Duration = Duration::from_secs(10 * 60);

/// `$XDG_RUNTIME_DIR/dayana/alerts-unread.json`; `None` si la variable falta o no es absoluta.
#[must_use]
pub fn unread_file(runtime_dir: Option<&OsStr>) -> Option<PathBuf> {
    let dir = Path::new(runtime_dir?);
    dir.is_absolute()
        .then(|| dir.join("dayana").join(UNREAD_FILE))
}

/// Los avisos que dejó el demonio anterior en `path`, del más viejo al más nuevo, y el archivo se
/// borra. Es una frontera de confianza: solo un archivo normal y propio de 16 KiB como mucho, con
/// niveles conocidos, los 5 últimos, y el texto lo vuelve a sanear `push`. Si está mal, `warn!` y
/// nada. Sin archivo, nada.
pub fn take_unread(path: &Path) -> Vec<(Level, String)> {
    let read = read_unread(path);
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(error = %e, "no se pudo borrar el archivo de avisos sin leer"),
    }
    match read {
        Ok(rows) => {
            if !rows.is_empty() {
                tracing::info!(avisos = rows.len(), "avisos sin leer del demonio anterior");
            }
            rows
        }
        Err(e) => {
            tracing::warn!(error = %e, "el archivo de avisos sin leer está mal; se ignora");
            Vec::new()
        }
    }
}

fn read_unread(path: &Path) -> io::Result<Vec<(Level, String)>> {
    // `NOFOLLOW`: un enlace plantado en lugar del archivo no se sigue. `NONBLOCK`: una FIFO
    // plantada no deja el arranque esperando a un escritor (M-PT3).
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let file = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => std::fs::File::from(fd),
        Err(Errno::NOENT) => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("no es un archivo normal"));
    }
    if meta.uid() != rustix::process::getuid().as_raw() {
        return Err(io::Error::other("es de otro usuario"));
    }
    // El re-exec tarda segundos: uno más viejo es de un reinicio que no llegó a leerlo (SF BAJO).
    if meta
        .modified()?
        .elapsed()
        .is_ok_and(|age| age > UNREAD_MAX_AGE)
    {
        tracing::info!("el archivo de avisos sin leer es viejo; se descarta");
        return Ok(Vec::new());
    }
    let mut bytes = Vec::new();
    file.take(UNREAD_MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > UNREAD_MAX_BYTES {
        return Err(io::Error::other("es demasiado grande"));
    }
    // Sin el error de serde, que puede citar trozos del archivo: solo dónde falló.
    let rows: Vec<Saved> = serde_json::from_slice(&bytes).map_err(|e| {
        io::Error::other(format!(
            "no es JSON de avisos (línea {}, columna {})",
            e.line(),
            e.column()
        ))
    })?;
    let mut out = rows
        .into_iter()
        .map(|r| match r.level.as_str() {
            "info" => Ok((Level::Info, r.text)),
            "warn" => Ok((Level::Warn, r.text)),
            _ => Err(io::Error::other("un aviso tiene un nivel desconocido")),
        })
        .collect::<io::Result<Vec<_>>>()?;
    let extra = out.len().saturating_sub(CAP);
    out.drain(..extra);
    Ok(out)
}

/// Lo que el arranque pasa a [`announcing_store`]: los avisos que dejó el demonio anterior en
/// `path` (leídos y borrados ya, con [`take_unread`]), puestos sin anunciarse. Sin `path` (sin
/// `XDG_RUNTIME_DIR`) no hay nada que leer.
pub fn restore_unread(path: Option<&Path>) -> impl Fn(&AlertStore) + use<> {
    let unread = path.map(take_unread).unwrap_or_default();
    move |alerts: &AlertStore| {
        for (level, text) in &unread {
            alerts.push(*level, text);
        }
    }
}

/// D2: antes del re-exec, los avisos sin leer van a `path` para el demonio nuevo. Si no se puede (o
/// no hay `path`), se pierden con un `warn!`: el reinicio no espera por ellos.
pub fn save_unread_for_reexec(alerts: &AlertStore, path: Option<&Path>) {
    let Some(path) = path else {
        tracing::warn!("sin XDG_RUNTIME_DIR: los avisos sin leer no sobreviven al reinicio");
        return;
    };
    if let Err(e) = alerts.save_unread(path) {
        tracing::warn!(error = %e, "no se pudieron guardar los avisos sin leer para el reinicio");
    }
}

/// La primera palabra del aviso, sin puntuación: dice de qué es («Batería», «Recordatorio»,
/// «Reunión»…) sin el resto, que puede venir de fuera. Todos los avisos empiezan por texto propio.
fn category(text: &str) -> &str {
    let word = text.split_once(' ').map_or(text, |(word, _)| word);
    word.trim_end_matches([':', ',', '.'])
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

/// El trozo de un aviso que viene de fuera (título, workflow, repo): sin espacios en los bordes y
/// [`sanitize_line`] a 80.
#[must_use]
pub fn clip(external: &str) -> String {
    sanitize_line(external.trim(), EXTERNAL_MAX)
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
/// Por debajo de este, un segundo aviso: batería crítica (D3 del cierre de F5).
const BATTERY_CRITICAL: f64 = 10.0;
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

// ---- Pipelines (F5-U04, RF-08.11, D-9) ----

/// Cada cuántos tics se sondean los pipelines (10 min).
pub const PIPELINE_EVERY: u64 = 10;
/// Plazo de cada `gh` / `glab`.
const PIPELINE_TIMEOUT: Duration = Duration::from_secs(30);
/// Lo que se guarda de su salida: diez ejecuciones en JSON caben de sobra.
const PIPELINE_OUTPUT: usize = 64 * 1024;
/// Ids vistos por repositorio; al entrar uno más sale el más viejo.
const SEEN_CAP: usize = 200;
/// Conclusiones de `gh` que cuentan como fallo.
const GH_FAILED: [&str; 3] = ["failure", "timed_out", "startup_failure"];
/// Estados de `glab` de un pipeline que aún no ha terminado.
const GLAB_PENDING: [&str; 7] = [
    "created",
    "pending",
    "running",
    "preparing",
    "waiting_for_resource",
    "scheduled",
    "manual",
];

/// En qué está una ejecución.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    /// Aún no terminó: no se marca vista y se vuelve a mirar (A1 de la G2).
    Running,
    /// Terminó y no cuenta como fallo (también cancelada u omitida).
    Passed,
    Failed,
}

/// Una ejecución de un pipeline, con los textos tal cual llegan (se limpian al montar el aviso).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub id: u64,
    pub state: RunState,
    pub workflow: String,
    pub branch: String,
}

/// Lo que se lee de `gh run list --json=…`; el resto de campos se ignora.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhRun {
    database_id: u64,
    /// Vacía o `null` mientras está en curso.
    #[serde(default)]
    conclusion: Option<String>,
    workflow_name: String,
    head_branch: String,
}

/// Lo que se lee de `glab ci list --output=json` (C9); `name` puede faltar o venir vacío.
#[derive(serde::Deserialize)]
struct GlabRun {
    id: u64,
    #[serde(default)]
    name: Option<String>,
    #[serde(rename = "ref")]
    branch: String,
    status: String,
}

/// Las ejecuciones de la salida de `gh` / `glab`, en su orden. La salida es ajena: lo que no sea
/// una lista de objetos con esos campos es `Err`.
pub fn parse_runs(forge: Forge, json: &[u8]) -> Result<Vec<Run>, serde_json::Error> {
    Ok(match forge {
        Forge::Github => serde_json::from_slice::<Vec<GhRun>>(json)?
            .into_iter()
            .map(|r| {
                // `None` y `""` son lo mismo: en curso.
                let conclusion = r.conclusion.unwrap_or_default();
                let state = if conclusion.is_empty() {
                    RunState::Running
                } else if GH_FAILED.contains(&conclusion.as_str()) {
                    RunState::Failed
                } else {
                    RunState::Passed
                };
                Run {
                    id: r.database_id,
                    state,
                    workflow: r.workflow_name,
                    branch: r.head_branch,
                }
            })
            .collect(),
        Forge::Gitlab => serde_json::from_slice::<Vec<GlabRun>>(json)?
            .into_iter()
            .map(|r| Run {
                id: r.id,
                state: if GLAB_PENDING.contains(&r.status.as_str()) {
                    RunState::Running
                } else if r.status == "failed" {
                    RunState::Failed
                } else {
                    RunState::Passed
                },
                workflow: r
                    .name
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| format!("pipeline #{}", r.id)),
                branch: r.branch,
            })
            .collect(),
    })
}

/// Los fallos nuevos de un repositorio. Pura.
#[derive(Debug, Default)]
pub struct PipelineWatch {
    /// La primera pasada ya fijó la base.
    based: bool,
    seen: HashSet<u64>,
    /// Los mismos ids que `seen`, por orden de entrada.
    order: VecDeque<u64>,
}

impl PipelineWatch {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Los fallidos con un id que no se había visto, en orden; marca vistos los ids nuevos que ya
    /// terminaron (lo que sigue en curso se vuelve a mirar en el sondeo siguiente). La primera
    /// llamada solo fija la base y no devuelve nada.
    pub fn new_failures(&mut self, runs: &[Run]) -> Vec<Run> {
        let mut out = Vec::new();
        for run in runs {
            if run.state == RunState::Running || !self.seen.insert(run.id) {
                continue;
            }
            self.order.push_back(run.id);
            if self.order.len() > SEEN_CAP
                && let Some(oldest) = self.order.pop_front()
            {
                self.seen.remove(&oldest);
            }
            if self.based && run.state == RunState::Failed {
                out.push(run.clone());
            }
        }
        self.based = true;
        out
    }
}

/// Sondeos seguidos que fallan en un repositorio antes de avisar en la isla (como Calendar).
const PIPELINE_FAILS_TO_WARN: u32 = 3;

/// Un repositorio vigilado y su estado.
struct Watched {
    repo: WatchRepo,
    watch: PipelineWatch,
    /// Sondeos fallidos seguidos; el primero deja su `warn!` y el tercero, un aviso.
    fails: u32,
}

impl Watched {
    /// Un `warn!` por racha de fallos y, al tercero seguido, un aviso «No puedo comprobar <repo>»
    /// (uno por racha) si hay `alerts`; sin él, solo el `warn!` (falta `glab`, que ya avisó).
    fn failed(&mut self, why: &str, alerts: Option<&AlertStore>) {
        self.fails = self.fails.saturating_add(1);
        if self.fails == 1 {
            tracing::warn!(repo = %self.repo, "no se pudieron leer los pipelines: {why}");
        }
        if self.fails == PIPELINE_FAILS_TO_WARN
            && let Some(alerts) = alerts
        {
            alerts.push(
                Level::Warn,
                &format!("No puedo comprobar {}", clip(&self.repo.to_string())),
            );
        }
    }

    /// Un sondeo correcto: cierra la racha (con su `info!` si la había) y lo cuenta en `debug!`.
    fn polled(&mut self, runs: usize) {
        if self.fails > 0 {
            tracing::info!(repo = %self.repo, fallos = self.fails, "los pipelines vuelven a leerse");
        }
        self.fails = 0;
        tracing::debug!(repo = %self.repo, ejecuciones = runs, "pipelines sondeados");
    }
}

/// Sondea `gh run list` / `glab ci list` de `[alerts] watch_repos` cada 10 tics, en serie, y avisa
/// de cada fallo nuevo. No es `run_command`: el argv es fijo y no lleva texto del modelo.
pub struct PipelineMonitor<R: CommandRunner> {
    runner: R,
    repos: Vec<Watched>,
    home: PathBuf,
    /// Donde se buscan `gh` y `glab` (`SYSTEM_PATH` en el demonio), en cada sondeo.
    dirs: Vec<PathBuf>,
    /// El entorno cerrado de los hijos, fijado al crear el monitor.
    env: Vec<(String, String)>,
    /// Ya se avisó de que falta `glab` (una vez en la vida del monitor).
    glab_told: bool,
    /// Propia y nunca cancelada: al cerrar el demonio se suelta el futuro y el ejecutor mata el grupo.
    cancel: CancellationToken,
}

impl<R: CommandRunner> PipelineMonitor<R> {
    pub fn new(
        runner: R,
        repos: &[WatchRepo],
        home: PathBuf,
        dirs: &[PathBuf],
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Self {
        // F5.2: solo esto, en este orden. `PATH` es siempre el del sistema (nunca el heredado) y no
        // pasa ninguna clave, ni `GH_TOKEN`, ni `TERM` ni `LD_*`.
        // shortcut: una `home` que no es UTF-8 llega cambiada a `gh`, que no hallará su sesión y el
        // sondeo fallará con su `warn!`; pasar `CmdEnv` a `OsString` si alguna vez hace falta.
        let mut env = vec![
            ("HOME".to_owned(), home.to_string_lossy().into_owned()),
            ("PATH".to_owned(), SYSTEM_PATH.join(":")),
        ];
        for name in ["LANG", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
            if let Some(value) = lookup(name) {
                env.push((name.to_owned(), value));
            }
        }
        for name in ["GH_PROMPT_DISABLED", "GH_NO_UPDATE_NOTIFIER", "NO_COLOR"] {
            env.push((name.to_owned(), "1".to_owned()));
        }
        Self {
            runner,
            repos: repos
                .iter()
                .map(|repo| Watched {
                    repo: repo.clone(),
                    watch: PipelineWatch::new(),
                    fails: 0,
                })
                .collect(),
            home,
            dirs: dirs.to_vec(),
            env,
            glab_told: false,
            cancel: CancellationToken::new(),
        }
    }

    /// El tic `n` de [`run_tick`]: cada 10, un sondeo de cada repositorio, en serie y en orden.
    pub async fn on_tick(&mut self, n: u64, alerts: &AlertStore) {
        if !n.is_multiple_of(PIPELINE_EVERY) {
            return;
        }
        for w in &mut self.repos {
            let (program, args): (&str, [&str; 4]) = match w.repo.forge() {
                Forge::Github => (
                    "gh",
                    [
                        "run",
                        "list",
                        "--limit=10",
                        "--json=databaseId,conclusion,workflowName,headBranch",
                    ],
                ),
                Forge::Gitlab => ("glab", ["ci", "list", "--per-page=10", "--output=json"]),
            };
            let found = match find_in_dirs(program, &self.dirs) {
                // Una ruta que no es UTF-8 no puede ir en el argv: cuenta como si no estuviera.
                Ok(found) => found.iter().find_map(|p| p.to_str()).map(str::to_owned),
                Err(e) => {
                    w.failed(&format!("no se pudo buscar {program}: {e}"), Some(alerts));
                    continue;
                }
            };
            let Some(path) = found else {
                let gitlab = w.repo.forge() == Forge::Gitlab;
                if gitlab && !self.glab_told {
                    self.glab_told = true;
                    alerts.push(Level::Info, "No puedo vigilar gitlab:…: falta glab");
                }
                w.failed(&format!("falta {program}"), (!gitlab).then_some(alerts));
                continue;
            };
            let [verb, list, limit, format] = args;
            let spec = CmdSpec {
                argv: [
                    path.as_str(),
                    verb,
                    list,
                    &format!("--repo={}", w.repo.path()),
                    limit,
                    format,
                ]
                .map(str::to_owned)
                .to_vec(),
                arg0: None,
                pipe: Vec::new(),
                env: CmdEnv::Clean(self.env.clone()),
                workdir: self.home.clone(),
                timeout: PIPELINE_TIMEOUT,
                mode: CmdMode::CaptureUpTo(PIPELINE_OUTPUT),
            };
            let out = self.runner.run(spec, &self.cancel).await;
            // Sin el error de serde, que puede citar trozos de la salida: solo dónde falló.
            let runs = match poll_failure(&out) {
                Some(why) => Err(why),
                None => parse_runs(w.repo.forge(), &out.stdout).map_err(|e| {
                    format!(
                        "la salida no es la esperada (línea {}, columna {})",
                        e.line(),
                        e.column()
                    )
                }),
            };
            match runs {
                Ok(runs) => {
                    w.polled(runs.len());
                    if let Some(text) = failure_text(w.repo.path(), &w.watch.new_failures(&runs)) {
                        alerts.push(Level::Warn, &text);
                    }
                }
                Err(why) => w.failed(&why, Some(alerts)),
            }
        }
    }
}

/// Como mucho un aviso por repositorio y sondeo (M4 de la G2): una tanda de fallos no echa del
/// almacén los de la batería, el disco o los recordatorios. `gh` y `glab` dan primero lo más nuevo.
fn failure_text(repo: &str, failures: &[Run]) -> Option<String> {
    let newest = failures.first()?;
    let (workflow, repo, branch) = (clip(&newest.workflow), clip(repo), clip(&newest.branch));
    Some(match failures.len() {
        1 => format!("Falló «{workflow}» en {repo} ({branch})"),
        n => format!("Fallaron {n} pipelines en {repo}; el último, «{workflow}» ({branch})"),
    })
}

/// Por qué un sondeo no sirve, en el orden de [`CmdOutput`]; `None` si salió con 0. El stderr de
/// `gh` / `glab` no se registra (M1 de la G2): recortado, una clave a medias escaparía al filtro.
fn poll_failure(out: &CmdOutput) -> Option<String> {
    if let Some(e) = &out.launch_error {
        Some(e.clone())
    } else if out.cancelled {
        Some("cancelado".to_owned())
    } else if out.timed_out {
        Some(format!("plazo de {} s vencido", PIPELINE_TIMEOUT.as_secs()))
    } else if let Some(sig) = out.signal {
        Some(format!("señal {sig}"))
    } else if out.exit_code != Some(0) {
        let code = out
            .exit_code
            .map_or_else(|| "?".to_owned(), |c| c.to_string());
        Some(format!("código {code}"))
    } else if out.discarded_bytes > 0 {
        Some(format!(
            "salida recortada (más de {} KiB)",
            PIPELINE_OUTPUT / 1024
        ))
    } else {
        None
    }
}

/// Lo que `run_tick` le pasa a [`pipeline_branch`]: solo los tics múltiplos de 10. Así, un sondeo
/// largo no funde el tic que toca con los siguientes en el `watch` (M2 de R en la G2).
pub fn send_pipeline_tick(tx: &watch::Sender<u64>, n: u64) {
    if n.is_multiple_of(PIPELINE_EVERY) {
        tx.send_replace(n);
    }
}

/// La rama de los pipelines del `select!` de `serve`: cada tic que llega por `ticks`, un
/// [`PipelineMonitor::on_tick`], en serie. Sin `watch_repos` no hace nada. NO TERMINA NUNCA.
pub async fn pipeline_branch<R: CommandRunner>(
    mut ticks: watch::Receiver<u64>,
    mut monitor: PipelineMonitor<R>,
    alerts: Arc<AlertStore>,
) -> Infallible {
    if !monitor.repos.is_empty() {
        tracing::info!(
            repositorios = monitor.repos.len(),
            "se vigilan los pipelines"
        );
        while ticks.changed().await.is_ok() {
            let n = *ticks.borrow_and_update();
            monitor.on_tick(n, &alerts).await;
        }
    }
    // Sin repositorios, o si se soltara el emisor (vive en `run_tick`, que no termina).
    std::future::pending().await
}

// ---- Google Calendar (F5-U05b, RF-08.10, D-29) ----

/// Cada cuántos segundos se refresca la caché de eventos (15 min). Por la hora y no por tics: tras
/// una suspensión, `run_tick` solo avanza un tic (`MissedTickBehavior::Skip`).
pub const CALENDAR_EVERY_SECS: i64 = 15 * 60;
/// Tras un sondeo fallido se reintenta antes (2 min): al arrancar con la red aún caída, la caché
/// está vacía y una reunión de los próximos 15 min no avisaría.
pub const CALENDAR_RETRY_SECS: i64 = 2 * 60;
/// Lo que mira cada sondeo hacia delante: los 11 min del aviso más los 15 hasta el siguiente, con
/// margen para un sondeo que falle.
const CALENDAR_AHEAD: i64 = 40 * 60;
/// Sondeos seguidos que fallan (por causas que pueden arreglarse solas) antes de avisar.
const CALENDAR_FAILS_TO_WARN: u32 = 3;

/// Sondea Google Calendar cada 15 minutos a una caché y, en cada tic, avisa de lo que empieza en
/// los próximos 11 minutos (una vez por `(id, inicio)`).
pub struct CalendarMonitor {
    calendar: Arc<Calendar>,
    /// Lo del último sondeo que fue bien: un fallo no la vacía.
    cache: Vec<Event>,
    /// La hora Unix del último sondeo; `None` antes del primero.
    polled_at: Option<i64>,
    /// Sondeos fallidos seguidos.
    fails: u32,
    /// Ya avisó «No puedo leer Google Calendar» en esta racha de fallos.
    told_failing: bool,
    /// Permiso revocado: ya avisó y no pide nada más a Google hasta reiniciar.
    off: bool,
    /// `(id, inicio)` ya avisados, por orden de entrada; al pasar de 200 sale el más viejo.
    // shortcut: solo en memoria; un reinicio o un ReloadConfig dentro de los 11 min previos repite el aviso; persistirlo si molesta.
    warned: VecDeque<(String, i64)>,
}

impl CalendarMonitor {
    #[must_use]
    pub fn new(calendar: Arc<Calendar>) -> Self {
        Self {
            calendar,
            cache: Vec::new(),
            polled_at: None,
            fails: 0,
            told_failing: false,
            off: false,
            warned: VecDeque::new(),
        }
    }

    /// El tic con la hora `now_unix`: sondea si es el primero, si han pasado 15 min desde el último
    /// (2 si falló) o si el reloj fue hacia atrás, y después avisa desde la caché.
    pub async fn on_tick(&mut self, now_unix: i64, alerts: &AlertStore) {
        if self.off {
            return;
        }
        let wait = if self.fails == 0 {
            CALENDAR_EVERY_SECS
        } else {
            CALENDAR_RETRY_SECS
        };
        if self
            .polled_at
            .is_none_or(|last| now_unix < last || now_unix - last >= wait)
        {
            self.polled_at = Some(now_unix);
            self.poll(now_unix, alerts).await;
            if self.off {
                return;
            }
        }
        for event in &self.cache {
            let When::At { unix: start, hhmm } = &event.start else {
                continue;
            };
            let key = (event.id.clone(), *start);
            if !should_alert(event, now_unix) || self.warned.contains(&key) {
                continue;
            }
            if self.warned.len() >= SEEN_CAP {
                self.warned.pop_front();
            }
            self.warned.push_back(key);
            // Hacia arriba y 10 como mucho: el primer tic de la ventana cae entre 10 y 11 min.
            let minutes = ((start - now_unix + 59) / 60).min(10);
            let unit = if minutes == 1 { "minuto" } else { "minutos" };
            let text = format!(
                "Reunión en {minutes} {unit} ({hhmm}): {}",
                clip(&event.title)
            );
            // Uno igual de otro día (un «Standup» diario sin descartar) lo reemplaza `push`.
            alerts.push(Level::Info, &text);
        }
    }

    async fn poll(&mut self, now_unix: i64, alerts: &AlertStore) {
        let listed = match utc_from_unix(now_unix).zip(utc_from_unix(now_unix + CALENDAR_AHEAD)) {
            Some((min, max)) => self.calendar.events(&min, &max).await,
            None => Err(CalendarError::Invalid(
                "no se pudo escribir la hora de ahora",
            )),
        };
        match listed {
            Ok(events) => {
                tracing::debug!(eventos = events.len(), "Google Calendar sondeado");
                self.cache = events;
                self.fails = 0;
                self.told_failing = false;
            }
            Err(CalendarError::Revoked) => {
                self.off = true;
                self.cache.clear();
                alerts.push(Level::Warn, CALENDAR_RECONNECT);
            }
            // Lo que no se arregla solo (`invalid_client`…) avisa al primer fallo; lo demás, al
            // tercero seguido. Se sigue sondeando: el usuario puede arreglarlo sin reiniciar.
            Err(e) => {
                self.fails = self.fails.saturating_add(1);
                // El `Display` de `CalendarError` no lleva secretos, URL ni cuerpos de Google.
                tracing::warn!(error = %e, fallos = self.fails, "no se pudo leer Google Calendar");
                if !self.told_failing && (self.fails >= CALENDAR_FAILS_TO_WARN || !e.is_transient())
                {
                    self.told_failing = true;
                    alerts.push(Level::Warn, "No puedo leer Google Calendar");
                }
            }
        }
    }
}

/// Lo que `run_tick` le pasa a [`calendar_branch`] en cada tic: la hora Unix.
pub fn send_calendar_tick(tx: &watch::Sender<i64>) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()));
    match now {
        Ok(Ok(now)) => {
            tx.send_replace(now);
        }
        // Un reloj antes de 1970 (o pasado el año 292 mil millones): sin hora no se avisa de nada.
        _ => tracing::warn!(
            "el reloj del sistema no da una hora válida; Calendar espera al próximo tic"
        ),
    }
}

/// La rama de Calendar del `select!` de `serve`: cada hora que llega por `ticks`, un
/// [`CalendarMonitor::on_tick`], en serie. Si un sondeo tarda, los tics de entretanto se funden en
/// el último, y no se pierde nada: el monitor sondea y avisa por la hora. Sin monitor (sin
/// `gcal_*`) no hace nada (CC-01). NO TERMINA NUNCA.
pub async fn calendar_branch(
    mut ticks: watch::Receiver<i64>,
    monitor: Option<CalendarMonitor>,
    alerts: Arc<AlertStore>,
) -> Infallible {
    if let Some(mut monitor) = monitor {
        tracing::info!("se vigila Google Calendar");
        while ticks.changed().await.is_ok() {
            let now = *ticks.borrow_and_update();
            monitor.on_tick(now, &alerts).await;
        }
    }
    // Sin monitor, o si se soltara el emisor (vive en `run_tick`, que no termina).
    std::future::pending().await
}
