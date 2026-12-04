//! Batería y energía (W-10b, ADR-70): `GetSystemPowerStatus`, `LockWorkStation`, `SetSuspendState` y
//! `ExitWindowsEx`. La aprobación de apagar, reiniciar y cerrar sesión (RF-05) vive en `dayana`: aquí
//! solo se ejecuta lo que ya se autorizó.

use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_NOT_ALL_ASSIGNED, GetLastError, LUID};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
};
use windows_sys::Win32::System::Power::{
    GetSystemPowerStatus, SYSTEM_POWER_STATUS, SetSuspendState,
};
use windows_sys::Win32::System::Shutdown::{
    EWX_LOGOFF, EWX_POWEROFF, EWX_REBOOT, ExitWindowsEx, LockWorkStation, SHTDN_REASON_FLAG_PLANNED,
};

use crate::{last_error, open_own_token};

/// Estado de la corriente y de la batería, ya traducido de los valores crudos de Win32.
/// `None` es «desconocido»: nunca se inventa un valor por defecto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerStatus {
    /// Conectado a la corriente (`ACLineStatus`: 0 = no, 1 = sí, 255 = desconocido).
    pub ac: Option<bool>,
    /// Hay batería (`BatteryFlag` con el bit 128 = no hay; 255 = desconocido).
    pub has_battery: Option<bool>,
    /// La batería se está cargando (`BatteryFlag` con el bit 8).
    pub charging: Option<bool>,
    /// Carga de 0 a 100; `None` si se desconoce (255) o no hay batería.
    pub percent: Option<u8>,
}

/// Cómo termina la sesión (`ExitWindowsEx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    Poweroff,
    Reboot,
    Logoff,
}

/// `BatteryFlag`: valor de «desconocido», bit de «sin batería» y bit de «cargando».
const FLAG_UNKNOWN: u8 = 255;
const FLAG_NO_BATTERY: u8 = 128;
const FLAG_CHARGING: u8 = 8;

/// Traduce los tres campos crudos de `SYSTEM_POWER_STATUS`. Pura, para probarla sin Windows.
pub(crate) fn power_status_from(ac_line: u8, battery_flag: u8, percent: u8) -> PowerStatus {
    let ac = match ac_line {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    let has_battery = (battery_flag != FLAG_UNKNOWN).then_some(battery_flag & FLAG_NO_BATTERY == 0);
    PowerStatus {
        ac,
        has_battery,
        charging: has_battery.map(|has| has && battery_flag & FLAG_CHARGING != 0),
        // 255 es «desconocido» y más de 100 no es un porcentaje: ninguno se recorta a un valor falso.
        percent: (has_battery != Some(false) && percent <= 100).then_some(percent),
    }
}

/// Lee `GetSystemPowerStatus`. Bloqueante: llamar desde `spawn_blocking`.
pub fn power_status() -> io::Result<PowerStatus> {
    let mut raw = SYSTEM_POWER_STATUS {
        ACLineStatus: 0,
        BatteryFlag: 0,
        BatteryLifePercent: 0,
        SystemStatusFlag: 0,
        BatteryLifeTime: 0,
        BatteryFullLifeTime: 0,
    };
    // SAFETY: `raw` es un `SYSTEM_POWER_STATUS` válido y escribible durante la llamada.
    let ok = unsafe { GetSystemPowerStatus(&mut raw) };
    if ok == 0 {
        return Err(last_error("GetSystemPowerStatus"));
    }
    Ok(power_status_from(
        raw.ACLineStatus,
        raw.BatteryFlag,
        raw.BatteryLifePercent,
    ))
}

/// `LockWorkStation`. Bloqueante: llamar desde `spawn_blocking`.
pub fn lock_workstation() -> io::Result<()> {
    // SAFETY: `LockWorkStation` no tiene precondiciones ni parámetros.
    let ok = unsafe { LockWorkStation() };
    if ok == 0 {
        return Err(last_error("LockWorkStation"));
    }
    Ok(())
}

/// Parámetros de `SetSuspendState`: `(hibernar, forzar, sin_eventos_de_despertar)`.
pub(crate) fn suspend_args() -> (bool, bool, bool) {
    (false, false, false)
}

/// Suspende el equipo (`SetSuspendState` sin hibernar ni forzar). Necesita `SeShutdownPrivilege`. Bloqueante:
/// llamar desde `spawn_blocking`; bloquea hasta que el equipo se despierta.
// shortcut: con la hibernación activada Windows puede hibernar en vez de suspender (limitación conocida de
// la API); si molesta en el PC, pasar a `SetThreadExecutionState` o a la API de energía de WinRT.
pub fn suspend() -> io::Result<()> {
    with_shutdown_privilege(|| {
        let (hibernate, force, no_wake_events) = suspend_args();
        // SAFETY: `SetSuspendState` solo recibe tres indicadores; no hay punteros.
        let ok = unsafe { SetSuspendState(hibernate, force, no_wake_events) };
        if ok {
            Ok(())
        } else {
            Err(last_error("SetSuspendState"))
        }
    })
}

/// Indicadores `EWX_*` de `ExitWindowsEx` para cada caso. Ninguno lleva `EWX_FORCE`: cerrar a la fuerza
/// pierde los datos sin guardar.
pub(crate) fn exit_flags(end: SessionEnd) -> u32 {
    match end {
        SessionEnd::Poweroff => EWX_POWEROFF,
        SessionEnd::Reboot => EWX_REBOOT,
        SessionEnd::Logoff => EWX_LOGOFF,
    }
}

/// Motivo de `ExitWindowsEx`: apagado planificado (`SHTDN_REASON_FLAG_PLANNED`), sin otra causa.
pub(crate) const EXIT_REASON: u32 = SHTDN_REASON_FLAG_PLANNED;

/// Si hace falta habilitar `SE_SHUTDOWN_NAME` en el token propio antes de llamar.
pub(crate) fn needs_shutdown_privilege(end: SessionEnd) -> bool {
    matches!(end, SessionEnd::Poweroff | SessionEnd::Reboot)
}

/// Habilita o deshabilita `SeShutdownPrivilege` en el token propio. `AdjustTokenPrivileges` devuelve
/// éxito aunque no asigne el privilegio, así que se mira `ERROR_NOT_ALL_ASSIGNED`.
fn set_shutdown_privilege(token: &OwnedHandle, enable: bool) -> io::Result<()> {
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    // SAFETY: `SE_SHUTDOWN_NAME` es una cadena ancha estática terminada en NUL, el nombre del sistema es
    // nulo (equipo local) y `luid` es un puntero de salida válido.
    let ok = unsafe { LookupPrivilegeValueW(ptr::null(), SE_SHUTDOWN_NAME, &mut luid) };
    if ok == 0 {
        return Err(last_error("LookupPrivilegeValueW"));
    }
    let state = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: if enable { SE_PRIVILEGE_ENABLED } else { 0 },
        }],
    };
    // SAFETY: `token` se abrió con TOKEN_ADJUST_PRIVILEGES; `state` es válido durante la llamada y los
    // punteros de estado previo y de longitud son nulos, que la API admite.
    let ok = unsafe {
        AdjustTokenPrivileges(
            token.as_raw_handle(),
            0,
            &state,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(last_error("AdjustTokenPrivileges"));
    }
    // SAFETY: `GetLastError` no tiene precondiciones; se lee justo tras la llamada anterior.
    if unsafe { GetLastError() } == ERROR_NOT_ALL_ASSIGNED {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "AdjustTokenPrivileges: el token no tiene SeShutdownPrivilege",
        ));
    }
    Ok(())
}

/// Une el resultado de la llamada con el de restaurar el privilegio. Si la llamada fue bien, el resultado es
/// `Ok` aunque falle la restauración (el apagado o la suspensión ya empezó). Si fallan las dos, un solo error
/// del tipo del primero con los dos mensajes.
fn merge_results(call: io::Result<()>, restore: io::Result<()>) -> io::Result<()> {
    match (call, restore) {
        (Ok(()), _) => Ok(()),
        (Err(call), Ok(())) => Err(call),
        (Err(call), Err(restore)) => Err(io::Error::new(
            call.kind(),
            format!("{call}; además, al restaurar el privilegio: {restore}"),
        )),
    }
}

/// Habilita `SeShutdownPrivilege` mientras dura `call` y lo deja como estaba, para no dejarlo habilitado en
/// el token del demonio.
fn with_shutdown_privilege(call: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let token = open_own_token(TOKEN_ADJUST_PRIVILEGES)?;
    set_shutdown_privilege(&token, true)?;
    let result = call();
    merge_results(result, set_shutdown_privilege(&token, false))
}

fn exit_windows(end: SessionEnd) -> io::Result<()> {
    // SAFETY: `ExitWindowsEx` solo recibe indicadores; no hay punteros.
    let ok = unsafe { ExitWindowsEx(exit_flags(end), EXIT_REASON) };
    if ok == 0 {
        return Err(last_error("ExitWindowsEx"));
    }
    Ok(())
}

/// Apaga, reinicia o cierra la sesión. Nunca fuerza el cierre de las apps (no se pierden datos).
/// Bloqueante: llamar desde `spawn_blocking`.
pub fn end_session(end: SessionEnd) -> io::Result<()> {
    if needs_shutdown_privilege(end) {
        with_shutdown_privilege(|| exit_windows(end))
    } else {
        exit_windows(end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AC_UNKNOWN: u8 = 255;
    const NO_BATTERY: u8 = 128;
    const CHARGING: u8 = 8;

    /// `(ac, flag, percent) → esperado`, un caso por regla del contrato.
    #[test]
    fn power_status_from_translates_raw_values() {
        let cases = [
            // En batería, nivel normal (flag 1 = alto): no se carga.
            (
                (0, 1, 80),
                PowerStatus {
                    ac: Some(false),
                    has_battery: Some(true),
                    charging: Some(false),
                    percent: Some(80),
                },
            ),
            // Enchufado y cargando (bit 8).
            (
                (1, CHARGING, 55),
                PowerStatus {
                    ac: Some(true),
                    has_battery: Some(true),
                    charging: Some(true),
                    percent: Some(55),
                },
            ),
            // Crítica (flag 4) y 0 %: 0 es un dato real, no «desconocido».
            (
                (0, 4, 0),
                PowerStatus {
                    ac: Some(false),
                    has_battery: Some(true),
                    charging: Some(false),
                    percent: Some(0),
                },
            ),
            // 100 es el máximo válido.
            (
                (1, 1, 100),
                PowerStatus {
                    ac: Some(true),
                    has_battery: Some(true),
                    charging: Some(false),
                    percent: Some(100),
                },
            ),
            // Sin batería (bit 128): sobremesa. El porcentaje se ignora aunque venga con un valor.
            (
                (1, NO_BATTERY, 77),
                PowerStatus {
                    ac: Some(true),
                    has_battery: Some(false),
                    charging: Some(false),
                    percent: None,
                },
            ),
            // Todo desconocido (255): nada de valores por defecto.
            (
                (AC_UNKNOWN, 255, 255),
                PowerStatus {
                    ac: None,
                    has_battery: None,
                    charging: None,
                    percent: None,
                },
            ),
            // Porcentaje 255 con batería conocida: solo el porcentaje es desconocido.
            (
                (0, 2, 255),
                PowerStatus {
                    ac: Some(false),
                    has_battery: Some(true),
                    charging: Some(false),
                    percent: None,
                },
            ),
            // Sin batería (128) y cargando (8) a la vez: no hay batería, así que no se carga.
            (
                (1, NO_BATTERY | CHARGING, 50),
                PowerStatus {
                    ac: Some(true),
                    has_battery: Some(false),
                    charging: Some(false),
                    percent: None,
                },
            ),
            // `ACLineStatus` fuera de 0, 1 y 255 (2 y 254) es desconocido, no «enchufado».
            (
                (2, 1, 50),
                PowerStatus {
                    ac: None,
                    has_battery: Some(true),
                    charging: Some(false),
                    percent: Some(50),
                },
            ),
            (
                (254, 1, 50),
                PowerStatus {
                    ac: None,
                    has_battery: Some(true),
                    charging: Some(false),
                    percent: Some(50),
                },
            ),
            // Frontera: 101 no es un porcentaje válido.
            (
                (0, 1, 101),
                PowerStatus {
                    ac: Some(false),
                    has_battery: Some(true),
                    charging: Some(false),
                    percent: None,
                },
            ),
        ];
        for ((ac, flag, percent), expected) in cases {
            assert_eq!(
                power_status_from(ac, flag, percent),
                expected,
                "ac={ac} flag={flag} percent={percent}"
            );
        }
    }

    #[test]
    fn exit_flags_per_case_never_force() {
        // Valores de winuser.h escritos a mano: EWX_LOGOFF 0, EWX_REBOOT 2, EWX_POWEROFF 8.
        assert_eq!(exit_flags(SessionEnd::Logoff), 0x0);
        assert_eq!(exit_flags(SessionEnd::Reboot), 0x2);
        assert_eq!(exit_flags(SessionEnd::Poweroff), 0x8);
        // Ni EWX_FORCE (4) ni EWX_FORCEIFHUNG (0x10): cerrar a la fuerza pierde datos sin avisar.
        for end in [SessionEnd::Poweroff, SessionEnd::Reboot, SessionEnd::Logoff] {
            assert_eq!(exit_flags(end) & (0x4 | 0x10), 0, "{end:?}");
        }
    }

    #[test]
    fn exit_reason_is_planned() {
        // SHTDN_REASON_FLAG_PLANNED (0x8000_0000) con causa mayor y menor «otra» (0).
        assert_eq!(EXIT_REASON, 0x8000_0000);
    }

    #[test]
    fn only_poweroff_and_reboot_need_the_shutdown_privilege() {
        assert!(needs_shutdown_privilege(SessionEnd::Poweroff));
        assert!(needs_shutdown_privilege(SessionEnd::Reboot));
        assert!(!needs_shutdown_privilege(SessionEnd::Logoff));
    }

    #[test]
    fn suspend_neither_hibernates_nor_forces() {
        assert_eq!(suspend_args(), (false, false, false));
    }

    #[test]
    fn merge_results_keeps_a_successful_call_ok() {
        assert!(merge_results(Ok(()), Ok(())).is_ok());
        // La llamada ya empezó el apagado: que falle la restauración no lo convierte en error.
        assert!(merge_results(Ok(()), Err(io::Error::other("restaurar"))).is_ok());
    }

    #[test]
    fn merge_results_reports_the_call_error_when_only_it_fails() {
        let err = merge_results(
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ExitWindowsEx",
            )),
            Ok(()),
        )
        .expect_err("falla la llamada");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(err.to_string(), "ExitWindowsEx");
    }

    #[test]
    fn merge_results_joins_both_errors_with_the_kind_of_the_call() {
        let err = merge_results(
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ExitWindowsEx",
            )),
            Err(io::Error::other("AdjustTokenPrivileges")),
        )
        .expect_err("fallan las dos");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        let msg = err.to_string();
        assert!(
            msg.contains("ExitWindowsEx") && msg.contains("AdjustTokenPrivileges"),
            "{msg}"
        );
    }

    /// Fija las firmas públicas sin ejecutar nada: ninguna prueba bloquea, suspende ni apaga de verdad.
    #[test]
    fn public_signatures_are_fixed() {
        let _: fn() -> io::Result<PowerStatus> = power_status;
        let _: fn() -> io::Result<()> = lock_workstation;
        let _: fn() -> io::Result<()> = suspend;
        let _: fn(SessionEnd) -> io::Result<()> = end_session;
    }

    /// En Wine puede dar `Ok` o `Err`, pero nunca `panic!`; si da `Ok`, el porcentaje es válido, y si da
    /// `Err`, nombra la API que falló.
    #[test]
    fn power_status_does_not_panic() {
        match power_status() {
            Ok(status) => assert!(status.percent.is_none_or(|p| p <= 100)),
            Err(err) => {
                let msg = err.to_string();
                assert!(msg.contains("GetSystemPowerStatus"), "{msg}");
            }
        }
    }

    #[test]
    #[ignore = "lee la batería real; se comprueba en el PC"]
    fn power_status_reads_the_real_machine() {
        let status = power_status().expect("GetSystemPowerStatus");
        assert!(status.ac.is_some() || status.has_battery.is_some());
        assert!(status.percent.is_none_or(|p| p <= 100));
    }
}
