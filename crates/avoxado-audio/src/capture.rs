// SPDX-License-Identifier: AGPL-3.0-or-later
//! Microphone capture via cpal, converted to the pipeline format on the
//! callback thread. One [`Capture`] = one input device streaming f32/16k/mono
//! chunks over a bounded channel; dropping it stops the stream (idle cost 0).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Sample, SampleFormat, SizedSample, Stream, SupportedStreamConfig};
use tracing::{debug, warn};

use crate::{Error, Resampler, Result, TARGET_SAMPLE_RATE, WaveformFeed, resample};

/// Bounded channel capacity in chunks (~16 ms each). A full channel means
/// the consumer stalled; we drop and count rather than stall the audio
/// callback (level metering surfaces the drop count).
const CHANNEL_CHUNKS: usize = 128;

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

/// A live input stream producing pipeline-format chunks.
pub struct Capture {
    /// Kept alive to run the stream; dropping it stops capture.
    _stream: Stream,
    receiver: Receiver<Vec<f32>>,
    /// Chunks dropped because the consumer stalled.
    dropped: Arc<AtomicU64>,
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

    /// Pipeline chunks (16 kHz mono f32, ~16 ms each) — bounded channel.
    pub fn chunks(&self) -> &Receiver<Vec<f32>> {
        &self.receiver
    }

    /// How many chunks were dropped due to a stalled consumer.
    pub fn dropped_chunks(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn start(device: &cpal::Device, name: &str, waveform: Option<WaveformFeed>) -> Result<Self> {
        let config: SupportedStreamConfig = device
            .default_input_config()
            .map_err(|e| Error::Capture(busy_hint(name, &e)))?;
        debug!(device = name, ?config, "opening capture stream");

        let (tx, rx) = sync_channel::<Vec<f32>>(CHANNEL_CHUNKS);
        let dropped = Arc::new(AtomicU64::new(0));
        if let Some(feed) = &waveform {
            feed.clear();
        }
        let output = CaptureOutput {
            tx,
            dropped: Arc::clone(&dropped),
            waveform,
        };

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
            receiver: rx,
            dropped,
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

struct CaptureOutput {
    tx: SyncSender<Vec<f32>>,
    dropped: Arc<AtomicU64>,
    waveform: Option<WaveformFeed>,
}

/// Build an input stream that converts the device format inside the callback.
fn build_stream<T>(
    device: &cpal::Device,
    config: &SupportedStreamConfig,
    output: CaptureOutput,
) -> Result<Stream>
where
    T: SizedSample + Sample,
    f32: cpal::FromSample<T>,
{
    let rate = config.sample_rate();
    let channels = config.channels();
    let mut resampler = Resampler::new(rate);

    let err_fn = move |error| warn!(%error, "capture stream error");
    let stream = device
        .build_input_stream(
            (*config).into(),
            move |samples: &[T], _info| {
                // Convert → mixdown → resample in one pass per callback.
                let f32s: Vec<f32> = samples.iter().map(|s| s.to_sample::<f32>()).collect();
                let mono = resample::to_mono(&f32s, channels);
                let chunk = if rate == TARGET_SAMPLE_RATE {
                    mono
                } else {
                    resampler.push(&mono)
                };
                if chunk.is_empty() {
                    return;
                }
                if let Some(feed) = &output.waveform {
                    feed.publish(&chunk);
                }
                if output.tx.try_send(chunk).is_err() {
                    output.dropped.fetch_add(1, Ordering::Relaxed);
                }
            },
            err_fn,
            Some(Duration::from_millis(500)),
        )
        .map_err(|e| Error::Capture(format!("open stream: {e}")))?;
    Ok(stream)
}
