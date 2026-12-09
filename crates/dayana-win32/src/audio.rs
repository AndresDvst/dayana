//! Volumen y micrófono (W-10b, ADR-70) con `IAudioEndpointVolume` (COM). Ninguna prueba cambia el
//! volumen ni el silencio reales.

use std::io;
use std::ptr;

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    EDataFlow, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};

use crate::com::{ComGuard, com_err};

/// Lo que suben o bajan «subir» y «bajar» el volumen, como `wpctl set-volume 5%+` en Linux.
pub(crate) const VOLUME_STEP: u8 = 5;

/// Sentido del cambio relativo de volumen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeStep {
    Up,
    Down,
}

/// Porcentaje (0 a 100) → escalar de `IAudioEndpointVolume` (0.0 a 1.0). Más de 100 es `InvalidInput`.
pub(crate) fn percent_to_scalar(percent: u8) -> io::Result<f32> {
    if percent > 100 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("el volumen {percent} pasa de 100"),
        ));
    }
    Ok(f32::from(percent) / 100.0)
}

/// Escalar (0.0 a 1.0) → porcentaje, redondeado al más cercano. NaN o fuera de rango es `InvalidData`:
/// el dispositivo no debería darlo, y recortarlo ocultaría un fallo.
pub(crate) fn scalar_to_percent(scalar: f32) -> io::Result<u8> {
    if !(0.0..=1.0).contains(&scalar) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("el dispositivo dio un volumen fuera de 0 a 1: {scalar}"),
        ));
    }
    // Rango ya comprobado: el resultado está entre 0 y 100.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok((scalar * 100.0).round() as u8)
}

/// Porcentaje tras un paso de `VOLUME_STEP`, sin salirse de 0 a 100.
pub(crate) fn step_percent(current: u8, step: VolumeStep) -> u8 {
    match step {
        VolumeStep::Up => current.saturating_add(VOLUME_STEP).min(100),
        VolumeStep::Down => current.saturating_sub(VOLUME_STEP),
    }
}

/// Abre el *endpoint* por defecto de `flow` y le pasa su volumen a `f`. El guardián de COM se declara
/// antes que el objeto, así que se suelta después.
fn with_endpoint<T>(
    flow: EDataFlow,
    f: impl FnOnce(&IAudioEndpointVolume) -> io::Result<T>,
) -> io::Result<T> {
    let _com = ComGuard::init()?;
    // SAFETY: COM está iniciado en este hilo y el CLSID es el de `MMDeviceEnumerator`.
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|e| com_err("CoCreateInstance(MMDeviceEnumerator)", e))?;
    // SAFETY: `enumerator` es un objeto COM vivo; `flow` y `eConsole` son valores válidos.
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
        .map_err(|e| com_err("GetDefaultAudioEndpoint", e))?;
    // SAFETY: `device` es un objeto COM vivo y no se pasan parámetros de activación.
    let volume: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|e| com_err("IMMDevice::Activate", e))?;
    f(&volume)
}

fn get_percent(volume: &IAudioEndpointVolume) -> io::Result<u8> {
    // SAFETY: `volume` es un objeto COM vivo.
    let scalar = unsafe { volume.GetMasterVolumeLevelScalar() }
        .map_err(|e| com_err("GetMasterVolumeLevelScalar", e))?;
    scalar_to_percent(scalar)
}

fn set_percent(volume: &IAudioEndpointVolume, percent: u8) -> io::Result<()> {
    let scalar = percent_to_scalar(percent)?;
    // SAFETY: `volume` es un objeto COM vivo; el contexto de evento nulo es válido.
    unsafe { volume.SetMasterVolumeLevelScalar(scalar, ptr::null()) }
        .map_err(|e| com_err("SetMasterVolumeLevelScalar", e))
}

fn get_mute(volume: &IAudioEndpointVolume) -> io::Result<bool> {
    // SAFETY: `volume` es un objeto COM vivo.
    let muted = unsafe { volume.GetMute() }.map_err(|e| com_err("GetMute", e))?;
    Ok(muted.as_bool())
}

fn set_mute(volume: &IAudioEndpointVolume, muted: bool) -> io::Result<()> {
    // SAFETY: `volume` es un objeto COM vivo; el contexto de evento nulo es válido.
    unsafe { volume.SetMute(muted, ptr::null()) }.map_err(|e| com_err("SetMute", e))
}

/// Volumen del altavoz por defecto, de 0 a 100. Bloqueante: llamar desde `spawn_blocking`.
pub fn speaker_volume() -> io::Result<u8> {
    with_endpoint(eRender, get_percent)
}

/// Si el altavoz por defecto está silenciado. Bloqueante: llamar desde `spawn_blocking`.
pub fn speaker_muted() -> io::Result<bool> {
    with_endpoint(eRender, get_mute)
}

/// Fija el volumen del altavoz. Más de 100 es `InvalidInput` y no toca el dispositivo.
/// Bloqueante: llamar desde `spawn_blocking`.
pub fn set_speaker_volume(percent: u8) -> io::Result<()> {
    percent_to_scalar(percent)?;
    with_endpoint(eRender, |volume| set_percent(volume, percent))
}

/// Sube o baja el volumen un paso y devuelve el porcentaje resultante.
/// Bloqueante: llamar desde `spawn_blocking`.
pub fn step_speaker_volume(step: VolumeStep) -> io::Result<u8> {
    with_endpoint(eRender, |volume| {
        let next = step_percent(get_percent(volume)?, step);
        set_percent(volume, next)?;
        Ok(next)
    })
}

/// Alterna el silencio del altavoz y devuelve el estado nuevo (`true` = silenciado).
/// Bloqueante: llamar desde `spawn_blocking`.
pub fn toggle_speaker_mute() -> io::Result<bool> {
    with_endpoint(eRender, |volume| {
        let next = !get_mute(volume)?;
        set_mute(volume, next)?;
        Ok(next)
    })
}

/// El id del dispositivo de salida por defecto (`IMMDevice::GetId`): cambia si el usuario elige otros
/// altavoces o auriculares. Solo lectura. Bloqueante: llamar desde `spawn_blocking`.
pub fn default_output_id() -> io::Result<String> {
    let _com = ComGuard::init()?;
    // SAFETY: COM está iniciado en este hilo y el CLSID es el de `MMDeviceEnumerator`.
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|e| com_err("CoCreateInstance(MMDeviceEnumerator)", e))?;
    // SAFETY: `enumerator` es un objeto COM vivo; `eRender` y `eConsole` son valores válidos.
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        .map_err(|e| com_err("GetDefaultAudioEndpoint", e))?;
    // SAFETY: `device` es un objeto COM vivo.
    let raw = unsafe { device.GetId() }.map_err(|e| com_err("IMMDevice::GetId", e))?;
    // SAFETY: `raw` es una cadena terminada en NUL que acaba de dar `GetId`.
    let id = unsafe { raw.to_string() };
    // SAFETY: la reservó `GetId` con `CoTaskMemAlloc` y no se vuelve a usar; se libera también si el
    // texto no era UTF-16 válido.
    unsafe { CoTaskMemFree(Some(raw.0.cast_const().cast())) };
    id.map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("id de dispositivo: {e}"),
        )
    })
}

/// Silencia o activa el micrófono por defecto (el *endpoint* de captura).
/// Bloqueante: llamar desde `spawn_blocking`.
pub fn set_microphone_mute(muted: bool) -> io::Result<()> {
    with_endpoint(eCapture, |volume| set_mute(volume, muted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_to_scalar_maps_the_whole_range() {
        assert_eq!(percent_to_scalar(0).expect("0"), 0.0);
        assert_eq!(percent_to_scalar(50).expect("50"), 0.5);
        assert_eq!(percent_to_scalar(100).expect("100"), 1.0);
        let quarter = percent_to_scalar(25).expect("25");
        assert!((quarter - 0.25).abs() < f32::EPSILON, "{quarter}");
    }

    #[test]
    fn percent_to_scalar_rejects_more_than_100() {
        for p in [101, 200, 255] {
            let err = percent_to_scalar(p).expect_err("más de 100");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{p}");
        }
    }

    #[test]
    fn scalar_to_percent_rounds_to_nearest() {
        assert_eq!(scalar_to_percent(0.0).expect("0"), 0);
        assert_eq!(scalar_to_percent(1.0).expect("1"), 100);
        assert_eq!(scalar_to_percent(0.5).expect("0.5"), 50);
        // Redondeo y no truncado: el dispositivo guarda 0.29 y se ve 29, no 28.
        assert_eq!(scalar_to_percent(0.29).expect("0.29"), 29);
        assert_eq!(scalar_to_percent(0.554).expect("0.554"), 55);
        assert_eq!(scalar_to_percent(0.556).expect("0.556"), 56);
    }

    #[test]
    fn scalar_to_percent_rejects_what_the_device_should_never_give() {
        for s in [f32::NAN, -0.1, 1.1, f32::INFINITY, f32::NEG_INFINITY] {
            let err = scalar_to_percent(s).expect_err("fuera de rango");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{s}");
        }
    }

    #[test]
    fn percent_roundtrips_through_the_scalar() {
        for p in 0..=100u8 {
            let back = scalar_to_percent(percent_to_scalar(p).expect("ida")).expect("vuelta");
            assert_eq!(back, p);
        }
    }

    #[test]
    fn step_moves_five_and_stays_within_0_and_100() {
        assert_eq!(VOLUME_STEP, 5);
        assert_eq!(step_percent(50, VolumeStep::Up), 55);
        assert_eq!(step_percent(50, VolumeStep::Down), 45);
        assert_eq!(step_percent(98, VolumeStep::Up), 100);
        assert_eq!(step_percent(100, VolumeStep::Up), 100);
        assert_eq!(step_percent(3, VolumeStep::Down), 0);
        assert_eq!(step_percent(0, VolumeStep::Down), 0);
        // Un valor ya fuera de rango no se propaga: sube o baja y queda en 100 como mucho.
        assert_eq!(step_percent(255, VolumeStep::Up), 100);
        // Bajar no recorta a 100: desde 255 resta un paso (250). Es un valor que el dispositivo no da.
        assert_eq!(step_percent(255, VolumeStep::Down), 250);
    }

    /// Frontera de confianza: se rechaza antes de abrir COM, así que no toca el dispositivo.
    #[test]
    fn set_speaker_volume_rejects_more_than_100_without_touching_the_device() {
        for p in [101, 255] {
            let err = set_speaker_volume(p).expect_err("más de 100");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{p}");
        }
    }

    /// Fija las firmas públicas sin ejecutar nada: ninguna prueba cambia el volumen ni el silencio.
    #[test]
    fn public_signatures_are_fixed() {
        let _: fn() -> io::Result<u8> = speaker_volume;
        let _: fn() -> io::Result<bool> = speaker_muted;
        let _: fn(u8) -> io::Result<()> = set_speaker_volume;
        let _: fn(VolumeStep) -> io::Result<u8> = step_speaker_volume;
        let _: fn() -> io::Result<bool> = toggle_speaker_mute;
        let _: fn() -> io::Result<String> = default_output_id;
        let _: fn(bool) -> io::Result<()> = set_microphone_mute;
    }

    /// Un fallo de la lectura (sin dispositivo de audio, en Wine) debe nombrar la API que falló.
    #[test]
    fn speaker_reads_do_not_panic_and_name_the_failing_api() {
        const APIS: [&str; 6] = [
            "CoInitializeEx",
            "CoCreateInstance",
            "GetDefaultAudioEndpoint",
            "IMMDevice::Activate",
            "GetMasterVolumeLevelScalar",
            "GetMute",
        ];
        for result in [speaker_volume().map(|_| ()), speaker_muted().map(|_| ())] {
            if let Err(err) = result {
                let msg = err.to_string();
                assert!(APIS.iter().any(|api| msg.contains(api)), "{msg}");
            }
        }
    }

    #[test]
    #[ignore = "lee el volumen real del altavoz (solo lectura); se comprueba en el PC"]
    fn speaker_volume_reads_the_real_device() {
        let volume = speaker_volume().expect("volumen del altavoz");
        assert!(volume <= 100, "{volume}");
        speaker_muted().expect("silencio del altavoz");
    }

    // Solo lectura: nunca `set_*`, `step_*` ni `toggle_*`. Guarda de regresión: no reproduce el 0xC0000005 de
    // `radio` (WinRT), porque el audio usa COM clásico (`CoCreateInstance`) y no la caché ágil de WinRT.
    #[test]
    #[ignore = "lee el volumen real del altavoz (solo lectura); se comprueba en el PC"]
    fn speaker_reads_survive_20_reads_each_on_a_new_thread() {
        for _ in 0..20 {
            std::thread::spawn(|| {
                speaker_volume().expect("volumen del altavoz");
                speaker_muted().expect("silencio del altavoz");
            })
            .join()
            .expect("el hilo no debe caerse");
        }
    }
}
