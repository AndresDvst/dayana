//! El ejecutor del controlador de voz (F3-U07b): el `select!` y las órdenes de `voice_loop::step`.

mod exec;
#[cfg(test)]
mod tests;

use std::future::pending;

use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use self::exec::{Exec, SttJob, SttResult, stop_thread};
use super::capture::AudioEvent;
use super::stt::fallback::Fallback;
use super::voice_loop::{Event, LockState, ReplyError, VoiceApproval};
use super::{Controller, TICK, VoiceError, needs_tick};
use crate::meet_win::WHOLE_SYSTEM_TEXT;
use crate::policy::approval::ApprovalView;

/// Lo que despierta al controlador.
enum Got {
    Event(Event),
    Stt(Fallback, SttResult),
    AudioGone,
    Shutdown,
}

/// El cuerpo de `Controller::run`.
pub(super) async fn run(c: Controller) -> Result<(), VoiceError> {
    let (mut x, pieces) = Exec::new(c);
    x.spawn(pieces).map_err(VoiceError::Audio)?;
    // Los valores de partida (TD B3: `Lock` siempre al arrancar).
    let lock = *x.lock.borrow_and_update();
    x.handle(Event::Lock(lock)).await;
    let approval = voice_approval(x.approval.borrow_and_update().as_ref());
    x.handle(Event::Approval(approval)).await;
    let muted = *x.muted.borrow_and_update();
    x.handle(Event::Muted(muted)).await;
    let meet = *x.meet.borrow_and_update();
    x.handle(Event::Meet(meet)).await;
    if x.gone {
        x.stop_voice().await;
        return Ok(());
    }

    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let ticking = needs_tick(x.lp.phase());
        let got = tokio::select! {
            () = x.shutdown.cancelled() => Got::Shutdown,
            ev = recv_audio(&mut x.events) => match ev {
                Some(ev) => Got::Event(audio_event(ev)),
                None => Got::AudioGone,
            },
            (stt, out) = finish(&mut x.stt_job) => Got::Stt(stt, out),
            Some(joined) = x.replies.join_next_with_id(), if !x.replies.is_empty() => match joined {
                Ok((id, (turn, reply))) => {
                    x.reply_turns.remove(&id);
                    Got::Event(x.reply(turn, reply))
                }
                Err(e) => match x.reply_turns.remove(&e.id()) {
                    // La máquina no se queda en `Thinking` esperando un `Reply` que no llegará.
                    Some(turn) => {
                        tracing::error!("voz: la espera de la respuesta del turno cayó: {e}");
                        // Como en `reply`: no queda una petición propia vieja (SF MEDIO, ronda 2).
                        if x.own.as_ref().is_some_and(|(own, _)| *own == turn) {
                            x.own = None;
                        }
                        Got::Event(Event::Reply { turn, result: Err(ReplyError::Cancelled) })
                    }
                    None => {
                        tracing::error!("voz: la espera de una respuesta sin turno cayó: {e}");
                        continue;
                    }
                },
            },
            ev = recv_or_pending(&mut x.speak_events) => match x.speak_event(ev) {
                Some(ev) => Got::Event(ev),
                None => continue,
            },
            text = recv_or_pending(&mut x.announce) => {
                // RF-07.13 (ADR-69): que se graba todo el sistema se dice aunque haya reunión. Antes
                // se aplica el cambio de Meet que aún no llegó, o cortaría este mismo aviso.
                if text == WHOLE_SYSTEM_TEXT {
                    catch_up(&mut x).await;
                    if x.gone {
                        x.stop_voice().await;
                        return Ok(());
                    }
                } else if *x.meet.borrow() {
                    tracing::debug!("voz: aviso sin decir: hay una reunión en curso");
                    continue;
                }
                Got::Event(Event::Announce(text))
            }
            () = changed(&mut x.previews) => {
                let Some(sample) = x.previews.borrow_and_update().clone() else { continue };
                // Como los avisos: con Meet no se dice, y el hueco vuelve a quedar libre.
                if *x.meet.borrow() {
                    tracing::debug!("voz: muestra sin decir: hay una reunión en curso");
                    x.link.finish_preview();
                    continue;
                }
                Got::Event(Event::Preview(sample))
            }
            () = changed(&mut x.say) => {
                // Vaciarla avisa una vez más; en esa vuelta ya está vacía y no avisa (AR-02).
                let Some(text) = x.link.take_say_reply() else { continue };
                if *x.meet.borrow() {
                    tracing::debug!("voz: respuesta «Con voz» sin decir: hay una reunión en curso");
                    continue;
                }
                catch_up(&mut x).await;
                if x.gone {
                    // Sin texto: nunca va al registro.
                    tracing::debug!("voz: respuesta «Con voz» sin decir: la voz se paró");
                    x.stop_voice().await;
                    return Ok(());
                }
                Got::Event(Event::SayReply(text))
            }
            () = changed(&mut x.dictations) => {
                // Vaciarla al recogerla avisa una vez más; en esa vuelta ya está vacía (AR-02).
                let requested = x.dictations.borrow_and_update().is_some();
                if !requested {
                    continue;
                }
                // RF-05.4: como en `say`, antes lo que el `select!` aún no entregó, para no abrir el
                // micrófono con una aprobación ya pendiente, en Meet o con la pantalla bloqueada.
                catch_up(&mut x).await;
                if x.gone {
                    x.stop_voice().await;
                    return Ok(());
                }
                Got::Event(Event::Dictate)
            }
            // Quien dictaba se fue: se corta su dictado, sin cortar la habla ni el turno de nadie.
            () = changed(&mut x.dictation_cancel) => {
                if x.dictation.is_none() {
                    continue;
                }
                Got::Event(Event::Cancel)
            }
            () = changed(&mut x.meet) => Got::Event(Event::Meet(*x.meet.borrow_and_update())),
            () = changed(&mut x.cancel) => Got::Event(Event::Cancel),
            () = changed(&mut x.muted) => Got::Event(Event::Muted(*x.muted.borrow_and_update())),
            () = changed(&mut x.approval) => Got::Event(Event::Approval(voice_approval(
                x.approval.borrow_and_update().as_ref(),
            ))),
            r = x.lock.changed(), if x.lock_open => Got::Event(lock_event(&mut x, r.is_ok())),
            _ = tick.tick(), if ticking => {
                // Sin texto; las pruebas lo cuentan para ver que el reposo no gasta CPU (CC-01).
                tracing::trace!("voz: tick");
                Got::Event(Event::Tick)
            }
        };
        match got {
            Got::Event(ev) => x.handle(ev).await,
            Got::Stt(stt, out) => {
                x.stt_job = None;
                x.stt = Some(stt);
                if let Some((turn, result)) = out {
                    tracing::debug!(marca = "texto", "voz: latencia");
                    x.handle(Event::Heard { turn, result }).await;
                }
            }
            Got::AudioGone => {
                // Un pánico en el detector o en el VAD mata el hilo (SF MEDIO 2 de U02): no es una
                // parada pedida. Se recoge el hilo, ya terminado, para saber la causa.
                x.events = None;
                let cause = match x.thread.take() {
                    Some(thread) => stop_thread(thread)
                        .await
                        .err()
                        .unwrap_or_else(|| "terminó sin pedirlo".to_owned()),
                    None => "sin hilo".to_owned(),
                };
                x.audio_gone(&cause);
            }
            Got::Shutdown => {
                x.close().await;
                return Ok(());
            }
        }
        if x.gone {
            x.stop_voice().await;
            return Ok(());
        }
    }
}

/// El cambio de bloqueo que trae `x.lock`; `open = false` si su fuente se cerró.
fn lock_event(x: &mut Exec, open: bool) -> Event {
    if open {
        return Event::Lock(*x.lock.borrow_and_update());
    }
    // Falla cerrado (SF ALTO 1): sin fuente no se sabe si la pantalla sigue desbloqueada, así que
    // no se aprueba por voz.
    tracing::warn!("voz: la fuente de bloqueo se cerró; aprobaciones por voz desactivadas");
    x.lock_open = false;
    Event::Lock(LockState::Unknown)
}

/// MB-17e: antes de una respuesta «Con voz», los cambios de Meet, bloqueo y aprobación que el
/// `select!` (aleatorio) aún no entregó al bucle. Si no, la diría con la pantalla ya bloqueada, con
/// una aprobación pendiente o descartaría una tras el fin de una reunión.
/// `handle` no devuelve nada que comprobar: un fallo suyo acaba en `x.gone`, que mira quien llama.
async fn catch_up(x: &mut Exec) {
    // Sin emisor (`Err`), Meet y la aprobación no traen nada nuevo: `changed` ya espera para siempre.
    if matches!(x.meet.has_changed(), Ok(true)) {
        let meet = *x.meet.borrow_and_update();
        x.handle(Event::Meet(meet)).await;
    }
    if x.gone {
        return;
    }
    if x.lock_open {
        // La fuente cerrada da `Err`: como en el `select!`, falla cerrado con `Unknown`.
        let open = match x.lock.has_changed() {
            Ok(false) => None,
            Ok(true) => Some(true),
            Err(_) => Some(false),
        };
        if let Some(open) = open {
            let ev = lock_event(x, open);
            x.handle(ev).await;
        }
    }
    if x.gone {
        return;
    }
    if matches!(x.approval.has_changed(), Ok(true)) {
        let approval = voice_approval(x.approval.borrow_and_update().as_ref());
        x.handle(Event::Approval(approval)).await;
    }
}

/// El evento del hilo, con las marcas de latencia (sin texto ni audio).
fn audio_event(ev: AudioEvent) -> Event {
    match &ev {
        AudioEvent::Wake { .. } => tracing::debug!(marca = "detección", "voz: latencia"),
        AudioEvent::Phrase(_) => tracing::debug!(marca = "fin de frase", "voz: latencia"),
        _ => {}
    }
    Event::from(ev)
}

/// La parte de la aprobación que ve la voz: `action` es la parte del demonio, nunca el `why`. Si la
/// voz no puede contestarla (un correo, CC-11.10), no se copia nada de lo que se aprueba: la voz
/// solo dirá que abrió una ventana.
fn voice_approval(view: Option<&ApprovalView>) -> Option<VoiceApproval> {
    view.map(|v| VoiceApproval {
        id: v.id,
        kind: v.kind,
        title: if v.voice_ok {
            v.title.clone()
        } else {
            String::new()
        },
        action_line: if v.voice_ok {
            v.action.clone()
        } else {
            String::new()
        },
        voice_ok: v.voice_ok,
    })
}

async fn recv_audio(rx: &mut Option<mpsc::Receiver<AudioEvent>>) -> Option<AudioEvent> {
    match rx {
        Some(rx) => rx.recv().await,
        None => pending().await,
    }
}

async fn finish(job: &mut Option<(CancellationToken, SttJob)>) -> (Fallback, SttResult) {
    match job {
        Some((_, job)) => job.as_mut().await,
        None => pending().await,
    }
}

/// Un canal cerrado ya no trae nada: queda en espera para siempre en vez de girar en vacío.
async fn recv_or_pending<T>(rx: &mut mpsc::Receiver<T>) -> T {
    match rx.recv().await {
        Some(v) => v,
        None => pending().await,
    }
}

async fn changed<T>(rx: &mut watch::Receiver<T>) {
    if rx.changed().await.is_err() {
        pending::<()>().await;
    }
}
