//! Reloj de los avisos, disco y recordatorios (F5-U03, RF-08.13).

use std::convert::Infallible;
use std::time::Duration;

use dayana_common::db::{Db, DbError};
use tokio::time::MissedTickBehavior;

use super::{AlertStore, Level, clip};
/// Cada cuánto mira el demonio los recordatorios y el disco.
const TICK: Duration = Duration::from_secs(60);
/// El disco avisa al llegar aquí…
const DISK_FULL: u8 = 90;
/// …y se rearma al bajar de aquí.
const DISK_REARM: u8 = 85;
/// Tics seguidos con la BD fallando (sin contar `Busy`) antes de avisar al usuario.
const DB_FAILS_TO_WARN: u32 = 5;
/// Cuántos títulos se nombran en el aviso de varios recordatorios.
const REMINDERS_NAMED: usize = 3;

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
    /// `[alerts] disk = false` (MB-04): `measure` no mide nada.
    off: bool,
}

impl DiskWatch {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Apagado: `measure` no hace `statvfs` y no da ninguna muestra.
    #[must_use]
    pub fn off() -> Self {
        Self {
            off: true,
            ..Self::default()
        }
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
        if self.off {
            return out;
        }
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
