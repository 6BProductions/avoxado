// SPDX-License-Identifier: AGPL-3.0-or-later
//! Silero VAD over the vendored sherpa-onnx detector (MIT-licensed
//! ONNX, per LICENSES.md). The [`Segmenter`] seam the streaming burst
//! was waiting for: speech onset, speech end (with hangover and the
//! forced split at `max_speech_duration`), all in a ~2 MB model.
//!
//! The detector itself is `&self`-driven (sherpa keeps its state
//! internal); the state machine mapping its signals onto
//! [`SegEvent`]s lives here.

use std::path::Path;

use avoxado_core::{SegEvent, Segmenter};
use sherpa_onnx::{
    SileroVadModelConfig, VadModelConfig, VoiceActivityDetector,
};
use tracing::info;

use crate::{Error, Result, find_file, path_string};

/// VAD tuning. The defaults are the design doc's segmentation constants;
/// the GUI's sensitivity preset maps onto `threshold`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VadParams {
    /// Speech probability gate (0–1). Higher = stricter.
    pub threshold: f32,
    /// Minimum speech run (seconds) before onset counts.
    pub min_speech: f32,
    /// Trailing silence (seconds) that closes a segment — the hangover.
    pub min_silence: f32,
    /// Forced split (seconds) at the next low-energy boundary.
    pub max_speech: f32,
}

impl Default for VadParams {
    fn default() -> Self {
        Self {
            threshold: 0.5,
            min_speech: 0.2,
            min_silence: 0.4,
            max_speech: 20.0,
        }
    }
}

/// Silero VAD as a [`Segmenter`]. Load from an auxiliary model folder
/// (hidden from the drop-in registry, same pattern as the punctuator).
pub struct SileroVad {
    detector: VoiceActivityDetector,
    /// Inside a speech run (onset seen, end not yet).
    in_speech: bool,
}

impl SileroVad {
    /// Load `silero_vad.onnx` (or any single ONNX in the folder) with
    /// the default segmentation constants.
    pub fn load(dir: &Path) -> Result<Self> {
        Self::load_with(dir, VadParams::default())
    }

    /// Load with explicit tuning (GUI sensitivity presets map here).
    pub fn load_with(dir: &Path, params: VadParams) -> Result<Self> {
        let started = std::time::Instant::now();
        let model = path_string(find_file(dir, |name| name.ends_with(".onnx"), "*.onnx")?);
        let config = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: Some(model),
                threshold: params.threshold,
                min_silence_duration: params.min_silence,
                min_speech_duration: params.min_speech,
                window_size: 512, // 32 ms at 16 kHz
                max_speech_duration: params.max_speech,
            },
            sample_rate: 16_000,
            num_threads: 1,
            provider: Some("cpu".to_owned()),
            debug: false,
            ten_vad: sherpa_onnx::TenVadModelConfig::default(),
        };
        // Headroom above the forced split: the detector buffers the
        // open speech run until it closes.
        let detector = VoiceActivityDetector::create(&config, params.max_speech + 10.0)
            .ok_or_else(|| Error::Sherpa("vad creation failed".to_owned()))?;
        info!(
            load_ms = started.elapsed().as_millis() as u64,
            "silero vad loaded"
        );
        Ok(Self {
            detector,
            in_speech: false,
        })
    }
}

impl Segmenter for SileroVad {
    /// Feed one chunk (f32, 16 kHz, mono); at most one event per call.
    /// Onset is reported the call after the detector crosses the
    /// threshold; the end fires when a finished speech segment pops out
    /// (hangover `min_silence` elapsed, or the forced split).
    fn process(&mut self, samples: &[f32]) -> Option<SegEvent> {
        self.detector.accept_waveform(samples);
        if !self.in_speech && self.detector.detected() {
            self.in_speech = true;
            return Some(SegEvent::SpeechStart);
        }
        if let Some(segment) = self.detector.front() {
            self.detector.pop();
            self.in_speech = false;
            // A segment is speech-only samples at 16 kHz.
            let speech_ms = (segment.n() as u32) * 1000 / 16_000;
            return Some(SegEvent::SpeechEnd { speech_ms });
        }
        None
    }
}

impl SileroVad {
    /// Forget the current run (session boundary): the next speech is a
    /// fresh utterance, not a continuation.
    pub fn reset(&mut self) {
        self.detector.reset();
        self.in_speech = false;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// A folder without weights is a loud, named error — never a panic
    /// (the session must survive a missing VAD).
    #[test]
    fn missing_weights_are_a_named_error() {
        let dir = std::env::temp_dir().join("avoxado-vad-missing");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(matches!(
            SileroVad::load(&dir),
            Err(Error::MissingFile(_))
        ));
    }

    /// Real-weights check against the catalog's VAD install. Ignored by
    /// default (tests stay hermetic); run with the weights present:
    /// `AVOXADO_VAD_DIR=<aux dir> cargo test vad -- --ignored`
    #[test]
    #[ignore = "needs real weights; set AVOXADO_VAD_DIR to the vad folder"]
    fn vad_detects_speech_in_real_weights() {
        let Some(dir) = std::env::var_os("AVOXADO_VAD_DIR") else {
            panic!("set AVOXADO_VAD_DIR to the silero-vad model folder");
        };
        let mut vad = SileroVad::load(std::path::Path::new(&dir)).unwrap();
        // Half a second of loud noise: onset must fire, and the segment
        // must close once silence (hangover 400 ms) follows.
        let noise: Vec<f32> = (0..8_000)
            .map(|i| ((i as f32 * 0.05).sin() * 0.9).clamp(-1.0, 1.0))
            .collect();
        let silence = vec![0.0f32; 16_000];
        let mut events = Vec::new();
        for chunk in noise.chunks(512).chain(silence.chunks(512)) {
            if let Some(event) = vad.process(chunk) {
                events.push(event);
            }
        }
        assert!(
            events.iter().any(|e| matches!(e, SegEvent::SpeechStart)),
            "no SpeechStart in {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, SegEvent::SpeechEnd { speech_ms } if *speech_ms >= 300)),
            "no SpeechEnd in {events:?}"
        );
    }
}
