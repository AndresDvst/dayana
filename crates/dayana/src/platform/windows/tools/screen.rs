//! `desktop{screenshot}` en Windows (W-10c; RF-08.12, D-13, ADR-70): como mucho una captura en vuelo,
//! siempre con aviso, y el PNG (8 MiB como mucho) solo en memoria.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use dayana_common::db::Outcome;
use tokio::sync::{Semaphore, oneshot};
use tokio_util::sync::CancellationToken;

use super::Os;
use crate::alerts::{AlertStore, Level, SCREEN_TAKEN};
use crate::exec::{ToolOutput, unavailable};
use crate::tools::done;
use crate::tools::validate::clean_field;

/// Lo más que pesa una captura que se adjunta, como en Linux.
const MAX_CAPTURE: usize = 8 * 1024 * 1024;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Lo que espera el turno. `dayana_win32::capture` tiene además su plazo en cada espera, pero una
/// llamada suelta a Windows podría no volver.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(15);

/// El turno ya dejó de esperar a la captura en vuelo (venció o se canceló) y su hilo sigue con el
/// permiso: si Windows no la devuelve nunca, todas las siguientes salen «ocupada» y hay que verlo.
// shortcut: una sola marca para todo el proceso (hay una captura en vuelo como mucho por ejecutor y
// uno por demonio); solo cambia el nivel del registro.
static STALE_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

const NO_NOTICE: &str = "no puedo avisarte de la captura; no se hizo";
const NOT_ANNOUNCED: &str = "no pude avisarte de la captura; no se adjuntó nada";
const BUSY: &str = "todavía estoy esperando la captura anterior; no se hizo otra";
const NOT_TAKEN: &str = "cancelado; no se adjuntó ninguna captura";
const FAILED: &str = "no se pudo hacer la captura; no se adjuntó nada";
const SLOW: &str = "Windows no entregó la captura a tiempo; no se adjuntó nada";
const INVALID: &str = "la captura no es un PNG de 8 MiB como mucho; no se adjuntó nada";

/// El PNG del monitor principal. `Err`: lo que recibe el modelo. `in_flight` (un permiso) es del
/// ejecutor y lo suelta el hilo de la captura cuando acaba, no el turno.
pub(crate) async fn capture(
    os: Option<&Arc<dyn Os>>,
    alerts: Option<&Arc<AlertStore>>,
    in_flight: &Arc<Semaphore>,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, ToolOutput> {
    let Some(os) = os else {
        return Err(unavailable());
    };
    let Some(alerts) = alerts else {
        tracing::error!("captura: sin almacén de avisos");
        return Err(done(Outcome::NotExecuted, NO_NOTICE));
    };
    if cancel.is_cancelled() {
        return Err(done(Outcome::Cancelled, NOT_TAKEN));
    }
    let Ok(busy) = Arc::clone(in_flight).try_acquire_owned() else {
        if STALE_IN_FLIGHT.load(Ordering::SeqCst) {
            tracing::warn!("captura: la anterior venció y su hilo sigue sin devolver el permiso");
        } else {
            tracing::info!("captura: ya hay otra en vuelo");
        }
        return Err(done(Outcome::NotExecuted, BUSY));
    };
    if !alerts.accepts(Level::Info) {
        tracing::warn!("captura: no cabe su aviso");
        return Err(done(Outcome::NotExecuted, NO_NOTICE));
    }
    // Se cancela con el turno, y también al vencer el plazo.
    let stop = cancel.child_token();
    let (tx, rx) = oneshot::channel();
    let (os, alerts, stopped) = (Arc::clone(os), Arc::clone(alerts), stop.clone());
    // Un hilo propio y sin `join`: si Windows se cuelga, ni el turno ni el cierre del demonio esperan.
    let spawned = thread::Builder::new()
        .name("dayana-captura".to_owned())
        .spawn(move || {
            let out = take(&*os, &alerts, &stopped);
            // Antes de soltar el permiso: quien lo coja después no debe ver una marca vieja.
            STALE_IN_FLIGHT.store(false, Ordering::SeqCst);
            drop(busy);
            if tx.send(out).is_err() {
                tracing::info!("captura: llegó tarde y se descarta");
            }
        });
    if let Err(e) = spawned {
        tracing::error!("captura: no se pudo crear su hilo: {e}");
        return Err(done(Outcome::Error, FAILED));
    }
    tokio::select! {
        biased;
        () = cancel.cancelled() => {
            STALE_IN_FLIGHT.store(true, Ordering::SeqCst);
            Err(done(Outcome::Cancelled, NOT_TAKEN))
        }
        got = tokio::time::timeout(CAPTURE_TIMEOUT, rx) => match got {
            Ok(Ok(out)) => out,
            Ok(Err(e)) => {
                tracing::error!("captura: su hilo acabó sin contestar: {e}");
                Err(done(Outcome::Error, FAILED))
            }
            Err(_) => {
                STALE_IN_FLIGHT.store(true, Ordering::SeqCst);
                stop.cancel();
                tracing::warn!("captura: Windows no contestó a tiempo");
                Err(done(Outcome::Error, SLOW))
            }
        },
    }
}

/// La captura en su hilo. El aviso se da aquí para que salga aunque el turno ya no espere.
fn take(os: &dyn Os, alerts: &AlertStore, stop: &CancellationToken) -> Result<Vec<u8>, ToolOutput> {
    let failed = |e: std::io::Error| {
        tracing::warn!("captura: falló: {}", clean_field(&e.to_string()));
        done(Outcome::Error, FAILED)
    };
    let grabbed = os.screenshot(&|| stop.is_cancelled()).map_err(failed)?;
    // D-13: la pantalla ya se leyó. Si el aviso no queda, la imagen no sale de aquí.
    if !alerts.try_push(Level::Info, SCREEN_TAKEN) {
        tracing::warn!("captura: el aviso no cupo; se descarta la imagen");
        return Err(done(Outcome::Error, NOT_ANNOUNCED));
    }
    let png = grabbed.map_err(failed)?;
    if !png.starts_with(PNG_SIGNATURE) || png.len() > MAX_CAPTURE {
        tracing::warn!(bytes = png.len(), "captura: no es un PNG adjuntable");
        return Err(done(Outcome::Error, INVALID));
    }
    Ok(png)
}
