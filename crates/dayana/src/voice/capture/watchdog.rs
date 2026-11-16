//! Vigilante del hilo de audio (R-30), puro, y el límite de avisos del VAD.

use std::time::{Duration, Instant};

use super::VAD_WARN_EVERY;

/// Plazos del vigilante. Todos deben ser > 0 (`spawn` lo comprueba).
#[derive(Debug, Clone, Copy)]
pub struct WatchdogTiming {
    /// Silencio (sin tramas) que dispara el primer relanzamiento.
    pub silence: Duration,
    /// Espera tras el primer relanzamiento antes del segundo.
    pub second: Duration,
    /// Espera entre los relanzamientos siguientes.
    pub then: Duration,
    /// Tramas seguidas (sin huecos mayores que esto) que dan por recuperada una caída.
    pub recovery: Duration,
}

impl Default for WatchdogTiming {
    /// 3 s, 3 s y 30 s (R-30); 1 s de tramas para darlo por recuperado.
    fn default() -> Self {
        WatchdogTiming {
            silence: Duration::from_secs(3),
            second: Duration::from_secs(3),
            then: Duration::from_secs(30),
            recovery: Duration::from_secs(1),
        }
    }
}

/// Qué debe hacer el hilo tras `Watchdog::check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Aún no toca relanzar.
    Wait,
    /// Relanzar `pw-record`; `restarts` cuenta los de esta caída (desde 1). `log`: toca `error!`
    /// (el 1.º, el 3.º y luego cada 10.º —13, 23…, ≈ 5 min—; los demás no, para no inundar).
    Restart { restarts: u32, log: bool },
}

/// Decide cuándo relanzar. No lee el reloj: recibe los instantes.
///
/// Calendario desde el último instante con tramas o el último relanzamiento: relanzamiento 1 a
/// `silence`; 2 a `second`; del 3 en adelante, cada `then`. Una trama suelta lo pospone, pero la
/// cuenta solo vuelve a 0 tras `recovery` de tramas seguidas: una fuente que manda una trama y muere
/// no reinicia el calendario.
pub struct Watchdog {
    timing: WatchdogTiming,
    since: Instant,
    restarts: u32,
    /// Inicio de la racha de tramas en curso.
    streak: Option<Instant>,
}

impl Watchdog {
    /// Vigilante sin relanzamientos; el primer plazo cuenta desde `now`.
    #[must_use]
    pub fn new(timing: WatchdogTiming, now: Instant) -> Watchdog {
        Watchdog {
            timing,
            since: now,
            restarts: 0,
            streak: None,
        }
    }

    /// Llegó una trama en `now`. `true` si con ella se recupera una caída (había relanzamientos y
    /// ya van `recovery` de tramas seguidas): la cuenta vuelve a 0.
    pub fn frame(&mut self, now: Instant) -> bool {
        let start = match self.streak {
            Some(s) if now.saturating_duration_since(self.since) <= self.timing.recovery => s,
            _ => now,
        };
        self.streak = Some(start);
        self.since = now;
        if self.restarts > 0 && now.saturating_duration_since(start) >= self.timing.recovery {
            self.restarts = 0;
            return true;
        }
        false
    }

    /// `Restart` si toca (y apunta `now` como último relanzamiento); si no, `Wait`.
    pub fn check(&mut self, now: Instant) -> Verdict {
        let wait = match self.restarts {
            0 => self.timing.silence,
            1 => self.timing.second,
            _ => self.timing.then,
        };
        if now.saturating_duration_since(self.since) < wait {
            return Verdict::Wait;
        }
        self.since = now;
        self.streak = None;
        self.restarts = self.restarts.saturating_add(1);
        let n = self.restarts;
        Verdict::Restart {
            restarts: n,
            log: n == 1 || n % 10 == 3,
        }
    }
}

/// Límite de ritmo de los avisos de rachas de fallos del VAD. No lee el reloj: recibe los instantes.
#[derive(Debug, Default)]
pub(super) struct VadReport {
    /// Último aviso (`warn!` de rachas o `error!` de `VadFailed`).
    last: Option<Instant>,
    /// Rachas cerradas y sus tramas desde el último `warn!`.
    streaks: u32,
    frames: u64,
}

impl VadReport {
    /// Se cerró en `now` una racha de `frames` tramas. `Some((rachas, tramas))` acumuladas, esta
    /// incluida, si ya pasó `VAD_WARN_EVERY` desde el último aviso (o no lo hubo); si no, `None`.
    pub(super) fn closed(&mut self, frames: u32, now: Instant) -> Option<(u32, u64)> {
        self.streaks = self.streaks.saturating_add(1);
        self.frames = self.frames.saturating_add(u64::from(frames));
        if self
            .last
            .is_some_and(|t| now.saturating_duration_since(t) < VAD_WARN_EVERY)
        {
            return None;
        }
        self.last = Some(now);
        self.flush()
    }

    /// Salió otro aviso en `now`: los `warn!` siguientes esperan su plazo.
    pub(super) fn alerted(&mut self, now: Instant) {
        self.last = Some(now);
    }

    /// Lo acumulado sin avisar, sin mirar el plazo (al terminar el hilo, para no perderlo).
    pub(super) fn flush(&mut self) -> Option<(u32, u64)> {
        if self.streaks == 0 {
            return None;
        }
        let pending = (self.streaks, self.frames);
        (self.streaks, self.frames) = (0, 0);
        Some(pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::capture::{AudioConfig, EVENT_CHANNEL};

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }
    fn restart(restarts: u32, log: bool) -> Verdict {
        Verdict::Restart { restarts, log }
    }

    #[test]
    fn plazos_por_defecto_son_3_3_30_y_1_s_para_recuperarse() {
        let t = WatchdogTiming::default();
        assert_eq!(
            (t.silence.as_secs(), t.second.as_secs(), t.then.as_secs()),
            (3, 3, 30)
        );
        assert_eq!(t.recovery, Duration::from_secs(1));
    }

    #[test]
    fn poll_por_defecto_100_ms_y_canal_de_8() {
        assert_eq!(AudioConfig::default().poll, Duration::from_millis(100));
        assert_eq!(EVENT_CHANNEL, 8);
    }

    #[test]
    fn con_2_9_s_sin_tramas_no_pasa_nada_y_con_3_s_se_relanza() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert_eq!(w.check(at(t0, 0)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 2_900)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 3_000)), restart(1, true));
    }

    #[test]
    fn tras_relanzar_se_espera_otra_vez_sin_repetir_el_aviso_inmediato() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert_eq!(w.check(at(t0, 3_000)), restart(1, true));
        assert_eq!(w.check(at(t0, 3_001)), Verdict::Wait);
    }

    #[test]
    fn calendario_3_3_30_con_aviso_en_el_1_el_3_y_cada_10_despues() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert_eq!(w.check(at(t0, 2_900)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 3_000)), restart(1, true));
        assert_eq!(w.check(at(t0, 5_900)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 6_000)), restart(2, false), "3 s después");
        let mut t = 6_000;
        for n in 3..=40u32 {
            assert_eq!(
                w.check(at(t0, t + 29_999)),
                Verdict::Wait,
                "antes del {n}.º"
            );
            t += 30_000;
            let log = matches!(n, 3 | 13 | 23 | 33);
            assert_eq!(w.check(at(t0, t)), restart(n, log), "{n}.º relanzamiento");
        }
    }

    #[test]
    fn tabla_con_plazos_distintos_para_cada_tramo() {
        let timing = WatchdogTiming {
            silence: Duration::from_millis(1_000),
            second: Duration::from_millis(2_000),
            then: Duration::from_millis(5_000),
            recovery: Duration::from_millis(500),
        };
        let t0 = Instant::now();
        let mut w = Watchdog::new(timing, t0);
        let table = [
            (999, Verdict::Wait),
            (1_000, restart(1, true)), // silence
            (2_999, Verdict::Wait),
            (3_000, restart(2, false)), // second
            (7_999, Verdict::Wait),
            (8_000, restart(3, true)), // then
            (12_999, Verdict::Wait),
            (13_000, restart(4, false)), // then
        ];
        for (ms, want) in table {
            assert_eq!(w.check(at(t0, ms)), want, "a los {ms} ms");
        }
    }

    #[test]
    fn tras_1_s_de_tramas_seguidas_se_recupera_y_el_calendario_vuelve_a_empezar() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert_eq!(w.check(at(t0, 3_000)), restart(1, true));
        assert_eq!(w.check(at(t0, 6_000)), restart(2, false));
        // Tramas cada 32 ms desde los 7 s: a los 8 s ya va 1 s seguido.
        let mut recovered = Vec::new();
        for ms in (7_000..=8_100).step_by(32) {
            if w.frame(at(t0, ms)) {
                recovered.push(ms);
            }
        }
        assert_eq!(
            recovered,
            vec![8_024],
            "una sola recuperación, al cumplir 1 s"
        );
        // Última trama a los 8 088 ms. Vuelve a ser el 1.er relanzamiento de una caída nueva.
        assert_eq!(w.check(at(t0, 11_087)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 11_088)), restart(1, true));
    }

    #[test]
    fn una_fuente_que_manda_una_trama_y_muere_no_reinicia_el_calendario() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert_eq!(w.check(at(t0, 3_000)), restart(1, true));
        assert!(!w.frame(at(t0, 3_100)), "una trama no es recuperarse");
        // Pospone (3 s desde la trama) pero cuenta como el 2.º, sin `error!`.
        assert_eq!(w.check(at(t0, 6_099)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 6_100)), restart(2, false));
        assert!(!w.frame(at(t0, 6_200)));
        assert_eq!(w.check(at(t0, 36_200)), restart(3, true));
    }

    #[test]
    fn un_hueco_en_las_tramas_reinicia_la_racha() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert_eq!(w.check(at(t0, 3_000)), restart(1, true));
        assert!(!w.frame(at(t0, 3_100)));
        assert!(!w.frame(at(t0, 3_900)));
        // 1,2 s sin tramas: la racha empieza de nuevo a los 5,1 s.
        assert!(!w.frame(at(t0, 5_100)));
        assert!(!w.frame(at(t0, 6_000)));
        assert!(w.frame(at(t0, 6_100)));
    }

    #[test]
    fn una_trama_posterga_el_primer_relanzamiento() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert!(!w.frame(at(t0, 2_000)), "sin caída no hay recuperación");
        assert_eq!(w.check(at(t0, 4_999)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 5_000)), restart(1, true));
    }

    // ---- límite de avisos del VAD ----

    #[test]
    fn el_primer_cierre_avisa_y_los_de_los_30_s_siguientes_se_suman_al_siguiente_aviso() {
        let t0 = Instant::now();
        let mut r = VadReport::default();
        assert_eq!(r.closed(1, at(t0, 0)), Some((1, 1)));
        // Fallo sí, fallo no, cada 64 ms: ningún aviso hasta cumplirse el plazo.
        let mut warned = Vec::new();
        for k in 1..=468u64 {
            if let Some(lost) = r.closed(2, at(t0, k * 64)) {
                warned.push((k * 64, lost));
            }
        }
        assert_eq!(warned, vec![], "como mucho 1 aviso cada 30 s");
        assert_eq!(
            r.closed(3, at(t0, 30_000)),
            Some((469, 939)),
            "lleva el total"
        );
        assert_eq!(r.closed(1, at(t0, 30_001)), None);
        assert_eq!(r.flush(), Some((1, 1)), "lo pendiente sale al terminar");
        assert_eq!(r.flush(), None);
    }

    #[test]
    fn el_error_de_vad_failed_tambien_abre_el_plazo() {
        let t0 = Instant::now();
        let mut r = VadReport::default();
        r.alerted(at(t0, 0));
        assert_eq!(r.closed(40, at(t0, 29_999)), None);
        assert_eq!(r.closed(1, at(t0, 30_000)), Some((2, 41)));
    }
}
