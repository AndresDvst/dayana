//! Radios con WinRT `Windows.Devices.Radios` (W-12b, RF-07): encender, apagar y leer el Wi-Fi o el
//! Bluetooth. La aprobación (CC-12.4) la decide `dayana`, no este crate.

use std::io;
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Devices::Radios::{
    Radio, RadioAccessStatus, RadioKind as WinRadioKind, RadioState as WinRadioState,
};

use crate::com::{ASYNC_TIMEOUT, ComGuard, com_err, wait};

/// Cada cuánto se vuelve a leer `State()` mientras se espera a que cambie.
const SETTLE_POLL: Duration = Duration::from_millis(50);

/// Clase de radio que se puede leer o cambiar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadioKind {
    /// Los adaptadores Wi-Fi.
    Wifi,
    /// Los adaptadores Bluetooth.
    Bluetooth,
}

/// Si `winrt` (un `RadioKind` de WinRT) es de la clase pedida.
pub(crate) fn matches_kind(kind: RadioKind, winrt: i32) -> bool {
    match kind {
        RadioKind::Wifi => winrt == WinRadioKind::WiFi.0,
        RadioKind::Bluetooth => winrt == WinRadioKind::Bluetooth.0,
    }
}

/// Un `RadioState` de WinRT como encendida o no. `Disabled` (apagada por el sistema o un interruptor
/// físico) es apagada. `Unknown` y lo que no existe son `InvalidData`: sin saberlo, no se dice ni
/// «encendida» ni «apagada».
pub(crate) fn radio_on(state: i32) -> io::Result<bool> {
    if state == WinRadioState::On.0 {
        Ok(true)
    } else if state == WinRadioState::Off.0 || state == WinRadioState::Disabled.0 {
        Ok(false)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("estado de radio desconocido ({state})"),
        ))
    }
}

/// Regla de `radio_state` para varias radios de la misma clase: `true` si alguna está encendida
/// (`Disabled` y `Off` cuentan como apagadas), `false` si ninguna lo está (también sin radios), y un
/// estado desconocido hace fallar todo el conjunto con `InvalidData`, aunque otra esté encendida.
pub(crate) fn any_on(states: &[i32]) -> io::Result<bool> {
    let mut any = false;
    for &s in states {
        any |= radio_on(s)?;
    }
    Ok(any)
}

/// Cómo describe `radio_set` una radio `Disabled`; quien llama reconoce el aviso con esta constante.
pub const HARDWARE_OFF: &str = "desactivada por hardware (el interruptor o el modo avión)";

/// El estado de WinRT en palabras, para los mensajes de error.
fn state_label(state: i32) -> String {
    if state == WinRadioState::On.0 {
        "encendida".to_owned()
    } else if state == WinRadioState::Off.0 {
        "apagada".to_owned()
    } else if state == WinRadioState::Disabled.0 {
        HARDWARE_OFF.to_owned()
    } else {
        format!("en estado desconocido ({state})")
    }
}

/// Lee el estado hasta que sea `want`, la radio quede `Disabled` (no cambia sola) o venza `deadline`.
/// `State()` es una propiedad en caché: una sola lectura tras `SetStateAsync` puede ir atrasada.
/// Devuelve el último estado leído.
fn settle(
    mut read: impl FnMut() -> io::Result<i32>,
    want: i32,
    deadline: Instant,
) -> io::Result<i32> {
    loop {
        let s = read()?;
        if s == want || s == WinRadioState::Disabled.0 || Instant::now() >= deadline {
            return Ok(s);
        }
        sleep(SETTLE_POLL);
    }
}

/// Resultado de una radio una vez asentado su estado: `last` es lo que quedó y `on` lo que se pidió.
/// Pedir apagar una radio que quedó `Disabled` es un éxito (está apagada); pedir encenderla, no.
fn verdict(last: i32, on: bool) -> io::Result<()> {
    if last == WinRadioState::Disabled.0 {
        return if on {
            Err(io::Error::other(format!(
                "la radio está {}",
                state_label(last)
            )))
        } else {
            Ok(())
        };
    }
    match radio_on(last) {
        Ok(now) if now == on => Ok(()),
        _ => Err(io::Error::other(format!(
            "la radio no cambió de estado: quedó {}",
            state_label(last)
        ))),
    }
}

/// El error de `radio_set` con varias radios: cuántas se cambiaron y el primer motivo.
fn summarize(total: usize, failures: &[io::Error]) -> io::Result<()> {
    let Some(first) = failures.first() else {
        return Ok(());
    };
    Err(io::Error::new(
        first.kind(),
        format!(
            "{} de {total} radios cambiadas; primer motivo: {first}",
            total.saturating_sub(failures.len())
        ),
    ))
}

/// Las radios de esa clase. Sin ninguna, `NotFound`.
fn radios_of(kind: RadioKind, deadline: Instant) -> io::Result<Vec<Radio>> {
    let all = wait(
        "GetRadiosAsync",
        &Radio::GetRadiosAsync().map_err(|e| com_err("GetRadiosAsync", e))?,
        deadline,
    )?;
    let mut found = Vec::new();
    for radio in all {
        if matches_kind(kind, radio.Kind().map_err(|e| com_err("Kind", e))?.0) {
            found.push(radio);
        }
    }
    if found.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no hay radio {kind:?}"),
        ));
    }
    Ok(found)
}

fn denied(api: &str, status: RadioAccessStatus) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "{api}: el sistema no da acceso a la radio (estado {})",
            status.0
        ),
    )
}

fn read_state(radio: &Radio) -> io::Result<i32> {
    radio.State().map(|s| s.0).map_err(|e| com_err("State", e))
}

/// Si la radio está encendida (solo lectura): con varias de la misma clase, basta una encendida (ver
/// [`any_on`]). Sin radio de esa clase, `NotFound`.
///
/// Bloqueante: llamar desde `spawn_blocking`.
pub fn radio_state(kind: RadioKind) -> io::Result<bool> {
    let _com = ComGuard::init()?;
    let deadline = Instant::now() + ASYNC_TIMEOUT;
    let mut states = Vec::new();
    for radio in radios_of(kind, deadline)? {
        states.push(read_state(&radio)?);
    }
    any_on(&states)
}

/// Cambia una radio y espera a que `State()` lo refleje.
fn set_one(radio: &Radio, on: bool, deadline: Instant) -> io::Result<()> {
    let target = if on {
        WinRadioState::On
    } else {
        WinRadioState::Off
    };
    let op = radio
        .SetStateAsync(target)
        .map_err(|e| com_err("SetStateAsync", e))?;
    let done = match wait("SetStateAsync", &op, deadline) {
        Ok(done) => done,
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            // La orden pudo aplicarse: se dice en qué estado quedó.
            let now = match read_state(radio) {
                Ok(s) => state_label(s),
                Err(read) => format!("sin poder leerse ({read})"),
            };
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{e}; la radio quedó {now}"),
            ));
        }
        Err(e) => return Err(e),
    };
    if done != RadioAccessStatus::Allowed {
        return Err(denied("SetStateAsync", done));
    }
    // Plazo propio: `SetStateAsync` pudo gastar el de la llamada y `State()` tarda en reflejarlo.
    let last = settle(
        || read_state(radio),
        target.0,
        Instant::now() + ASYNC_TIMEOUT,
    )?;
    verdict(last, on)
}

/// Enciende o apaga las radios de esa clase. `Err` si el sistema no da acceso (`RequestAccessAsync`),
/// si no hay radios o si alguna no cambió: se sigue con todas aunque una falle, y el error dice
/// «n de m radios cambiadas» y el primer motivo. Una radio `Disabled` se informa como desactivada por
/// hardware (el interruptor o el modo avión).
///
/// Tras un `Err`, quien llama vuelve a leer [`radio_state`]: la orden pudo aplicarse a algunas radios.
///
/// Bloqueante: llamar desde `spawn_blocking`.
pub fn radio_set(kind: RadioKind, on: bool) -> io::Result<()> {
    let _com = ComGuard::init()?;
    let deadline = Instant::now() + ASYNC_TIMEOUT;
    let access = wait(
        "RequestAccessAsync",
        &Radio::RequestAccessAsync().map_err(|e| com_err("RequestAccessAsync", e))?,
        deadline,
    )?;
    if access != RadioAccessStatus::Allowed {
        return Err(denied("RequestAccessAsync", access));
    }
    let radios = radios_of(kind, deadline)?;
    let failures: Vec<io::Error> = radios
        .iter()
        .filter_map(|r| set_one(r, on, deadline).err())
        .collect();
    summarize(radios.len(), &failures)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winrt_constants_match_documented_values() {
        // Los números que usan las demás pruebas de este módulo.
        assert_eq!(
            [
                WinRadioKind::WiFi.0,
                WinRadioKind::Bluetooth.0,
                WinRadioState::On.0,
                WinRadioState::Off.0,
                WinRadioState::Disabled.0,
            ],
            [1, 3, 1, 2, 3]
        );
    }

    #[test]
    fn matches_kind_table() {
        use RadioKind::{Bluetooth, Wifi};
        for (kind, winrt, want) in [
            (Wifi, 1, true),
            (Bluetooth, 3, true),
            (Wifi, 3, false),
            (Bluetooth, 1, false),
            (Wifi, 0, false),
            (Wifi, 2, false),
            (Wifi, 4, false),
            (Bluetooth, 0, false),
            (Bluetooth, -1, false),
            (Bluetooth, i32::MAX, false),
        ] {
            assert_eq!(matches_kind(kind, winrt), want, "{kind:?} con {winrt}");
        }
    }

    #[test]
    fn radio_on_table() {
        for (state, want) in [(1, true), (2, false), (3, false)] {
            assert_eq!(
                radio_on(state).expect("estado conocido"),
                want,
                "estado {state}"
            );
        }
        for state in [0, 4, -1, i32::MAX] {
            let e = radio_on(state).expect_err("estado desconocido");
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "estado {state}");
        }
    }

    #[test]
    fn any_on_rule() {
        for (states, want) in [
            (&[][..], false),
            (&[1][..], true),
            (&[2][..], false),
            (&[2, 1][..], true),
            (&[1, 2][..], true),
            (&[2, 3][..], false),
        ] {
            assert_eq!(any_on(states).expect("conocidos"), want, "{states:?}");
        }
        // Un estado desconocido hace fallar el conjunto, esté donde esté y haya o no otra encendida.
        for states in [&[0][..], &[1, 0][..], &[0, 1][..], &[2, 4][..]] {
            let e = any_on(states).expect_err("desconocido");
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{states:?}");
        }
    }

    #[test]
    fn verdict_table() {
        // (último estado, pedido encender, ¿éxito?, texto del error)
        for (last, on, ok, text) in [
            (1, true, true, ""),
            (2, false, true, ""),
            (3, false, true, ""),
            (3, true, false, "hardware"),
            (2, true, false, "apagada"),
            (1, false, false, "encendida"),
            (0, true, false, "desconocido"),
        ] {
            let r = verdict(last, on);
            assert_eq!(r.is_ok(), ok, "{last} {on}");
            if let Err(e) = r {
                assert!(e.to_string().contains(text), "{e}");
            }
        }
    }

    #[test]
    fn summarize_counts_changed_radios() {
        assert!(summarize(2, &[]).is_ok());
        let fails = [io::Error::other("uno"), io::Error::other("dos")];
        let e = summarize(3, &fails).expect_err("fallan 2");
        assert_eq!(e.to_string(), "1 de 3 radios cambiadas; primer motivo: uno");
        let e = summarize(1, &[io::Error::other("uno")]).expect_err("falla 1");
        assert!(e.to_string().starts_with("0 de 1 radios"), "{e}");
    }

    #[test]
    fn settle_polls_until_state_matches_or_deadline() {
        let far = Instant::now() + Duration::from_secs(30);
        let mut reads = [2, 2, 1].into_iter();
        let mut count = 0;
        let last = settle(
            || {
                count += 1;
                Ok(reads.next().expect("no se lee de más"))
            },
            1,
            far,
        )
        .expect("lee");
        assert_eq!((last, count), (1, 3));
        // Vencido el plazo, devuelve lo último leído en vez de esperar.
        assert_eq!(settle(|| Ok(2), 1, Instant::now()).expect("lee"), 2);
        // Disabled no cambia sola: no se espera.
        assert_eq!(settle(|| Ok(3), 1, far).expect("lee"), 3);
        // Un error de lectura se propaga.
        assert!(settle(|| Err(io::Error::other("x")), 1, far).is_err());
    }

    // Nunca se prueba `radio_set`: cambiaría el estado real (apagar el Wi-Fi corta la conexión).
    #[test]
    #[ignore = "Wine no tiene `Windows.Devices.Radios`: `radio_state` da Err(Other, \"GetRadiosAsync: 0x80040154\"); se comprueba en el PC"]
    fn radio_state_reads_real_radios() {
        for kind in [RadioKind::Wifi, RadioKind::Bluetooth] {
            match radio_state(kind) {
                Ok(on) => eprintln!("{kind:?}: {on}"),
                // Un PC sin esa radio no es un fallo.
                Err(e) => assert_eq!(e.kind(), io::ErrorKind::NotFound, "{kind:?}: {e}"),
            }
        }
    }

    /// Cada lectura da `Ok` o `NotFound`; cualquier otra cosa o una caída del proceso es el fallo.
    fn read_both_radios() {
        for kind in [RadioKind::Wifi, RadioKind::Bluetooth] {
            match radio_state(kind) {
                Ok(_) => {}
                Err(e) => assert_eq!(e.kind(), io::ErrorKind::NotFound, "{kind:?}: {e}"),
            }
        }
    }

    // Reproduce 0xC0000005: la caché de fábricas de WinRT sobrevivía al MTA de la llamada anterior.
    #[test]
    #[ignore = "usa el sistema real; solo lee. Se pasa en el PC con --include-ignored"]
    fn radio_state_survives_20_reads_on_the_same_thread() {
        for _ in 0..20 {
            read_both_radios();
        }
    }

    #[test]
    #[ignore = "usa el sistema real; solo lee. Se pasa en el PC con --include-ignored"]
    fn radio_state_survives_20_reads_each_on_a_new_thread() {
        for _ in 0..20 {
            std::thread::spawn(read_both_radios)
                .join()
                .expect("el hilo no debe caerse");
        }
    }
}
