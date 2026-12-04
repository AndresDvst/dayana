//! Batería y energía (W-10b, ADR-70): `GetSystemPowerStatus`, `LockWorkStation`, `SetSuspendState` y
//! `ExitWindowsEx`. La aprobación de apagar, reiniciar y cerrar sesión (RF-05) vive en `dayana`: aquí
//! solo se ejecuta lo que ya se autorizó.
// STUB de la fase RED: los cuerpos no hacen nada real; la fase GREEN los implementa.

use std::io;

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

/// Traduce los tres campos crudos de `SYSTEM_POWER_STATUS`. Pura, para probarla sin Windows.
pub fn power_status_from(_ac_line: u8, _battery_flag: u8, _percent: u8) -> PowerStatus {
    unimplemented!("W-10b GREEN")
}

/// Lee `GetSystemPowerStatus`.
pub fn power_status() -> io::Result<PowerStatus> {
    Err(io::Error::other("sin implementar"))
}

/// `LockWorkStation`.
pub fn lock_workstation() -> io::Result<()> {
    Err(io::Error::other("sin implementar"))
}

/// Parámetros de `SetSuspendState`: `(hibernar, forzar, sin_eventos_de_despertar)`.
pub fn suspend_args() -> (bool, bool, bool) {
    unimplemented!("W-10b GREEN")
}

/// Suspende el equipo (`SetSuspendState` sin hibernar ni forzar).
pub fn suspend() -> io::Result<()> {
    Err(io::Error::other("sin implementar"))
}

/// Indicadores `EWX_*` de `ExitWindowsEx` para cada caso.
pub fn exit_flags(_end: SessionEnd) -> u32 {
    unimplemented!("W-10b GREEN")
}

/// Motivo de `ExitWindowsEx`: apagado planificado (`SHTDN_REASON_FLAG_PLANNED`), sin otra causa.
pub const EXIT_REASON: u32 = 0;

/// Si hace falta habilitar `SE_SHUTDOWN_NAME` en el token propio antes de llamar.
pub fn needs_shutdown_privilege(_end: SessionEnd) -> bool {
    unimplemented!("W-10b GREEN")
}

/// Apaga, reinicia o cierra la sesión. Nunca fuerza el cierre de las apps (no se pierden datos).
pub fn end_session(_end: SessionEnd) -> io::Result<()> {
    Err(io::Error::other("sin implementar"))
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

    /// Fija las firmas públicas sin ejecutar nada: ninguna prueba bloquea, suspende ni apaga de verdad.
    #[test]
    fn public_signatures_are_fixed() {
        let _: fn() -> io::Result<PowerStatus> = power_status;
        let _: fn() -> io::Result<()> = lock_workstation;
        let _: fn() -> io::Result<()> = suspend;
        let _: fn(SessionEnd) -> io::Result<()> = end_session;
    }

    /// En Wine puede dar `Ok` o `Err`, pero nunca `panic!`; si da `Ok`, el porcentaje es válido.
    #[test]
    fn power_status_does_not_panic() {
        if let Ok(status) = power_status() {
            assert!(status.percent.is_none_or(|p| p <= 100));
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
