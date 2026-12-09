//! Voz: captura y reproducción de audio, VAD, detector de activación, Whisper y Piper.

pub mod audio;
pub mod mel;
pub(crate) mod mfcc;
pub mod oww;
pub mod segment;
pub mod stt_wire;
pub mod vad;
pub mod wake;
pub mod wav;
