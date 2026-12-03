// SPDX-License-Identifier: AGPL-3.0-or-later
//! Microphone capture and audio plumbing.
//!
//! Everything enters the pipeline as **f32 / 16 kHz / mono** — the one
//! format every engine backend consumes. This crate owns the conversion:
//! native capture (cpal, per-OS hosts) → channel mixdown → streaming
//! resample. A WAV decoder ([`wav`]) serves the one-shot `transcribe` verb
//! without pulling a codec tree (PCM WAV now; compressed formats later).
//!
//! Buffers are dropped at the source while idle (the capture stream only
//! exists while a session runs), keeping idle cost at ≈0.
//!
//! Mic capture lives behind the `mic` feature (cpal compiles against ALSA
//! dev headers on Linux); resampling and WAV decode build everywhere.

#[cfg(feature = "mic")]
pub mod capture;
#[cfg(all(feature = "mic", target_os = "macos"))]
mod macos;
pub mod resample;
#[cfg(feature = "mic")]
mod ring;
pub mod wav;
#[cfg(feature = "mic")]
mod waveform;

#[cfg(feature = "mic")]
pub use capture::{Capture, input_device_names};
pub use resample::Resampler;
pub use wav::{Wave, parse_wav};
#[cfg(feature = "mic")]
pub use waveform::{WAVEFORM_BARS, WaveformFeed};

/// Audio pipeline failure modes.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Capture configuration or stream creation failed.
    #[error("capture: {0}")]
    Capture(String),

    /// No input device matched the requested name.
    #[error("capture: no input device named `{0}`")]
    NoSuchDevice(String),

    /// The file is not a WAV (or an unsupported PCM flavor of one).
    #[error("wav: {0}")]
    Wav(String),

    /// Plain i/o failure while reading audio files.
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenient result alias for audio operations.
pub type Result<T> = std::result::Result<T, Error>;

/// The pipeline's one audio format: 16 kHz, mono, f32.
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Bridge audio failures into the shared error vocabulary.
impl From<Error> for avoxado_core::Error {
    fn from(error: Error) -> Self {
        match error {
            Error::Capture(message) | Error::NoSuchDevice(message) | Error::Wav(message) => {
                Self::Model(message)
            }
            Error::Io(source) => Self::Io(source),
        }
    }
}
