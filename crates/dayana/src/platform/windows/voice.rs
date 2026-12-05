//! La parte portable de la voz en Windows (W-09b): la fuente WASAPI cumple el trait `Source` de
//! `crate::voice::capture`, que vive en este crate porque ve tanto a `dayana-voice` como a `Source`.

use std::io;
use std::time::Duration;

use crate::voice::capture::Source;

impl Source for dayana_voice::audio::capture::WasapiSource {
    /// Delega en `WasapiSource::wait_readable`, que ya cumple el contrato de `Source`.
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        dayana_voice::audio::capture::WasapiSource::wait_readable(self, timeout)
    }
}
