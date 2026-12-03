// SPDX-License-Identifier: AGPL-3.0-or-later
//! Microphone capture via cpal, converted to the pipeline format on the
//! callback thread. One [`Capture`] = one input device streaming
//! f32/16k/mono frames into a lock-free ring ([`SpscRing`]); dropping it
//! stops the stream (idle cost 0).
//!
//! The callback's steady state never allocates, locks or blocks: every
//! scratch buffer it touches is reused across calls, and an overrun
//! (consumer too slow) drops the whole chunk and counts it — surfaced by
//! [`Capture::dropped_chunks`] and the ring-depth read.

use std::sync::Arc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Sample, SampleFormat, SizedSample, Stream, SupportedStreamConfig};
use tracing::{debug, warn};

use crate::ring::SpscRing;
use crate::{Error, Resampler, Result, TARGET_SAMPLE_RATE, WaveformFeed, resample};

/// Ring capacity in frames: 8 s at 16 kHz (512 KB). The consumer is the
/// session thread, and it blocks while a decode runs — in live dictation
/// a windowed decode of a long segment takes seconds on a slow machine —
/// so the ring must hold far more than one poll interval of the loop.
/// (The constant once worked out to 2 048 frames = 128 ms, a 28 ms
/// margin over the loop's 100 ms poll, despite a comment claiming 2 s.)
/// A full ring means the consumer stalled; the push drops and counts
/// rather than ever stalling the audio callback.
const RING_FRAMES: usize = 8 * TARGET_SAMPLE_RATE as usize;

/// List the input device names (GUI picker, `doctor`).
pub fn input_device_names() -> Result<Vec<String>> {
    let host = cpal::default_host();
    let mut names = Vec::new();
    for device in host
        .input_devices()
        .map_err(|e| Error::Capture(format!("enumerate devices: {e}")))?
    {
        if let Ok(description) = device.description() {
            names.push(description.name().to_owned());
        }
    }
    Ok(names)
}

/// A live input stream producing pipeline-format frames.
pub struct Capture {
    /// Kept alive to run the stream; dropping it stops capture.
    _stream: Stream,
    ring: Arc<SpscRing>,
}

impl Capture {
    /// Open the default input device.
    pub fn start_default() -> Result<Self> {
        Self::start_input(None, None)
    }

    /// Open a named input device (exact match, from [`input_device_names`]).
    pub fn start_named(device_name: &str) -> Result<Self> {
        Self::start_input(Some(device_name), None)
    }

    /// Open a named or default input and optionally publish waveform peaks.
    pub fn start_input(device_name: Option<&str>, waveform: Option<WaveformFeed>) -> Result<Self> {
        #[cfg(target_os = "macos")]
        crate::macos::check_microphone_access()?;
        let host = cpal::default_host();
        let Some(device_name) = device_name else {
            let device = host
                .default_input_device()
                .ok_or_else(|| Error::Capture("no default input device".to_owned()))?;
            let name = device
                .description()
                .map(|d| d.name().to_owned())
                .unwrap_or_default();
            return Self::start(&device, &name, waveform);
        };
        for device in host
            .input_devices()
            .map_err(|e| Error::Capture(format!("enumerate devices: {e}")))?
        {
            if device
                .description()
                .map(|d| d.name() == device_name)
                .unwrap_or(false)
            {
                return Self::start(&device, device_name, waveform);
            }
        }
        Err(Error::NoSuchDevice(device_name.to_owned()))
    }

    /// Read up to `out.len()` buffered pipeline frames (16 kHz mono f32).
    /// Returns how many frames were copied (0 = nothing buffered); the
    /// session thread polls this, so chunks never wait for a wakeup.
    pub fn read(&self, out: &mut [f32]) -> usize {
        self.ring.read(out)
    }

    /// Frames buffered and not yet consumed (queue-depth telemetry).
    pub fn available(&self) -> usize {
        self.ring.available()
    }

    /// How many chunks were dropped because the consumer stalled.
    pub fn dropped_chunks(&self) -> u64 {
        self.ring.dropped()
    }

    fn start(device: &cpal::Device, name: &str, waveform: Option<WaveformFeed>) -> Result<Self> {
        let config: SupportedStreamConfig = device
            .default_input_config()
            .map_err(|e| Error::Capture(busy_hint(name, &e)))?;
        debug!(device = name, ?config, "opening capture stream");

        let ring = Arc::new(SpscRing::new(RING_FRAMES));
        if let Some(feed) = &waveform {
            feed.clear();
        }
        let output = CaptureOutput::new(Arc::clone(&ring), waveform, config.sample_rate());

        // Every cpal sample format converts to f32 inside the callback
        // (`build_stream` is generic over `SizedSample`); rejecting a
        // device because its default config is I32 (common for Intel
        // HDA/ALC codecs) made working microphones look broken.
        let stream = match config.sample_format() {
            SampleFormat::F32 => build_stream::<f32>(device, &config, output)?,
            SampleFormat::F64 => build_stream::<f64>(device, &config, output)?,
            SampleFormat::I8 => build_stream::<i8>(device, &config, output)?,
            SampleFormat::I16 => build_stream::<i16>(device, &config, output)?,
            SampleFormat::I32 => build_stream::<i32>(device, &config, output)?,
            SampleFormat::I64 => build_stream::<i64>(device, &config, output)?,
            SampleFormat::U8 => build_stream::<u8>(device, &config, output)?,
            SampleFormat::U16 => build_stream::<u16>(device, &config, output)?,
            SampleFormat::U32 => build_stream::<u32>(device, &config, output)?,
            SampleFormat::U64 => build_stream::<u64>(device, &config, output)?,
            // Packed formats arrive in i32/u32-sized containers (cpal has
            // no distinct Rust type for them).
            SampleFormat::I24 => build_stream::<i32>(device, &config, output)?,
            SampleFormat::U24 => build_stream::<u32>(device, &config, output)?,
            other => {
                // DSD bitstreams are not PCM: converting them would be
                // wrong, so they stay a named, loud error.
                return Err(Error::Capture(format!(
                    "{name}: unsupported sample format {other:?}"
                )));
            }
        };
        stream
            .play()
            .map_err(|e| Error::Capture(busy_hint(name, &e)))?;

        Ok(Self {
            _stream: stream,
            ring,
        })
    }
}

/// ALSA capture devices are exclusive: when the OS reports the device
/// busy, say what usually holds it (another app, or this app's own audio
/// settings meter) so the error carries its fix.
fn busy_hint(name: &str, e: &dyn std::fmt::Display) -> String {
    let text = e.to_string();
    if text.contains("busy") {
        format!(
            "{name}: {text}. Another app (or Avoxado's own audio settings \
             meter) is using the microphone; close it and retry"
        )
    } else {
        format!("{name}: {text}")
    }
}

/// Callback-side state. Everything is preallocated here and reused across
/// calls, so a settled callback runs allocation-free; the ring push is
/// the only shared write, and it never blocks.
struct CaptureOutput {
    ring: Arc<SpscRing>,
    waveform: Option<WaveformFeed>,
    /// Device-rate interleaved scratch (one per callback, reused).
    raw: Vec<f32>,
    /// Mono scratch at the device rate.
    mono: Vec<f32>,
    /// Resampled output scratch (device rate ≠ 16 kHz only).
    resampled: Vec<f32>,
    resampler: Resampler,
}

impl CaptureOutput {
    fn new(ring: Arc<SpscRing>, waveform: Option<WaveformFeed>, rate: u32) -> Self {
        Self {
            ring,
            waveform,
            raw: Vec::new(),
            mono: Vec::new(),
            resampled: Vec::new(),
            resampler: Resampler::new(rate),
        }
    }
}

/// Build an input stream that converts the device format inside the
/// callback and lands the pipeline frames in the ring.
fn build_stream<T>(
    device: &cpal::Device,
    config: &SupportedStreamConfig,
    mut output: CaptureOutput,
) -> Result<Stream>
where
    T: SizedSample + Sample,
    f32: cpal::FromSample<T>,
{
    let rate = config.sample_rate();
    let channels = config.channels();

    let err_fn = move |error| warn!(%error, "capture stream error");
    let stream = device
        .build_input_stream(
            (*config).into(),
            move |samples: &[T], _info| {
                // Convert → mixdown → resample in one pass per callback,
                // reusing the scratch buffers (steady state: no alloc).
                output.raw.clear();
                output
                    .raw
                    .extend(samples.iter().map(|s| s.to_sample::<f32>()));
                resample::to_mono_into(&output.raw, channels, &mut output.mono);
                let chunk = if rate == TARGET_SAMPLE_RATE {
                    &output.mono
                } else {
                    output
                        .resampler
                        .push_into(&output.mono, &mut output.resampled);
                    &output.resampled
                };
                if chunk.is_empty() {
                    return;
                }
                if let Some(feed) = &output.waveform {
                    feed.publish(chunk);
                }
                // Drop-and-count on overrun lives inside the ring push.
                let _ = output.ring.push(chunk);
            },
            err_fn,
            Some(Duration::from_millis(500)),
        )
        .map_err(|e| Error::Capture(format!("open stream: {e}")))?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// The ring must outlast a slow decode by a wide margin: the session
    /// thread blocks for the whole decode and every frame that arrives
    /// meanwhile waits in the ring. At its old 128 ms it dropped audio
    /// whenever a windowed decode ran long.
    #[test]
    fn capture_ring_holds_eight_seconds() {
        let ring = SpscRing::new(RING_FRAMES);
        assert!(
            ring.capacity() >= 8 * TARGET_SAMPLE_RATE as usize,
            "ring holds {} frames = {} ms",
            ring.capacity(),
            ring.capacity() * 1000 / TARGET_SAMPLE_RATE as usize
        );
    }
}
