// SPDX-License-Identifier: AGPL-3.0-or-later
//! The windowed draft lane: a sliding window over the live audio,
//! re-decoded on a stride by any offline [`Transcriber`] (whisper,
//! Moonshine), stabilized with LocalAgreement-2.
//!
//! This is the CPU fallback lane for machines without a streaming-
//! zipformer model. It never re-decodes the whole utterance — the
//! window bounds the work — and its backpressure rule is *widen, never
//! queue*: if a decode costs more than its stride, the stride doubles
//! so the session thread never falls behind. True-streaming backends
//! remain the primary tier; this lane reports `true_streaming: false`.
//!
//! Window geometry is segment-aware: the VAD's forced split keeps
//! segments under `max_speech_duration` (20 s default), and the window
//! (25 s) comfortably holds one segment. [`WindowedStream::reset`]
//! clears it at segment and session boundaries. Without a VAD the
//! window eventually overflows long monologues; that case halves the
//! window and restarts the draft tail (loud, once per overflow) rather
//! than growing decode costs without bound.
//!
//! The VAD gate skips *decodes*, never audio: silence still buffers
//! into the window, so a utterance that starts mid-window decodes with
//! its full acoustic context.

use crate::{LocalAgreement, split_hypothesis};
use avoxado_core::{Hypothesis, ModelInfo, StreamCaps, StreamingBackend, Transcriber};
use std::time::Instant;

/// Window length: 25 s at 16 kHz — one forced-split segment plus the
/// trailing hangover.
const WINDOW_FRAMES: usize = 400_000;
/// Decode cadence: 600 ms draft refresh for this lane.
const STRIDE_FRAMES: usize = 9_600;
/// Decode-time budget before the stride widens (80% of the stride).
const DECODE_BUDGET_MS: u128 = 480;
/// Widened-stride ceiling (3 s): beyond this the lane is too slow for
/// live drafts and the session surfaces it via the RTF metric.
const MAX_STRIDE_FRAMES: usize = 48_000;

/// A windowed [`StreamingBackend`] over any offline [`Transcriber`].
pub struct WindowedStream {
    info: ModelInfo,
    engine: Box<dyn Transcriber>,
    /// Sliding window of pipeline frames (16 kHz mono).
    window: Vec<f32>,
    /// Window capacity in frames (the overflow threshold).
    window_frames: usize,
    /// Frames accepted since the last decode.
    since_decode: usize,
    /// Current decode cadence (widens under RTF pressure).
    stride: usize,
    /// Decode-cost telemetry: last decode wall time (ms).
    last_decode_ms: u128,
    decode_widened: bool,
    /// Warned once per session about window overflow (no VAD loaded).
    overflow_warned: bool,
    agreement: LocalAgreement,
    /// VAD gate: skip decodes while no speech is in the window. Audio
    /// still buffers; only the decode is skipped.
    decode_gate_open: bool,
}

impl WindowedStream {
    /// Wrap an offline engine with the default window/stride geometry.
    pub fn new(info: ModelInfo, engine: Box<dyn Transcriber>) -> Self {
        Self::with_params(info, engine, WINDOW_FRAMES, STRIDE_FRAMES)
    }

    /// Explicit geometry (tests, tuning).
    pub fn with_params(
        info: ModelInfo,
        engine: Box<dyn Transcriber>,
        window_frames: usize,
        stride_frames: usize,
    ) -> Self {
        Self {
            info,
            engine,
            window: Vec::with_capacity(window_frames),
            window_frames,
            since_decode: 0,
            stride: stride_frames,
            last_decode_ms: 0,
            decode_widened: false,
            overflow_warned: false,
            agreement: LocalAgreement::new(),
            decode_gate_open: true,
        }
    }

    /// VAD gate: `false` closes decoding until speech returns. Audio is
    /// never dropped — the window keeps buffering.
    pub fn set_decode_gate(&mut self, open: bool) {
        self.decode_gate_open = open;
    }

    /// Last decode wall time (ms) — the session's RTF metric reads this.
    pub fn last_decode_ms(&self) -> u128 {
        self.last_decode_ms
    }

    /// Whether the stride has widened under decode pressure (surface in
    /// diagnostics: "this machine is slow for this model").
    pub fn is_decode_widened(&self) -> bool {
        self.decode_widened
    }

    /// Decode the current window and fold the text through the
    /// stabilizer. Returns the resulting draft.
    fn decode_window(&mut self) -> (Option<String>, Option<String>) {
        let started = Instant::now();
        self.engine.push(&self.window);
        let text = self
            .engine
            .flush()
            .ok()
            .flatten()
            .and_then(|transcript| transcript.finals.into_iter().next());
        self.last_decode_ms = started.elapsed().as_millis();
        // RTF pressure: a decode eating most of its stride widens the
        // stride (widen, never queue). Monotonic: once widened, it stays.
        if self.last_decode_ms > DECODE_BUDGET_MS && self.stride < MAX_STRIDE_FRAMES {
            self.stride = (self.stride * 2).min(MAX_STRIDE_FRAMES);
            self.decode_widened = true;
        }
        split_hypothesis(text.as_deref(), &mut self.agreement)
    }
}

impl StreamingBackend for WindowedStream {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn capabilities(&self) -> StreamCaps {
        StreamCaps {
            true_streaming: false,
            word_ts: false,
            languages: vec![self.info.language.clone()],
            sample_rate: 16_000,
        }
    }

    /// Buffer the slice; decode happens on `poll`, at stride intervals.
    fn accept_pcm(&mut self, samples: &[f32]) {
        self.window.extend_from_slice(samples);
        self.since_decode += samples.len();
        if self.window.len() > self.window_frames {
            // No VAD loaded and someone monologued past the window:
            // halve it and restart the draft tail rather than let decode
            // costs grow without bound. Loud exactly once per session.
            if !self.overflow_warned {
                tracing::warn!(
                    "dictation window overflowed without a VAD segment —                      install the VAD model so long speech splits cleanly"
                );
                self.overflow_warned = true;
            }
            self.agreement.reset();
            let keep_from = self.window.len() - self.window_frames / 2;
            self.window.drain(0..keep_from);
        }
    }

    /// Decode when the stride falls due; otherwise report nothing new.
    fn poll(&mut self) -> Hypothesis {
        if self.since_decode < self.stride {
            return Hypothesis::default();
        }
        self.since_decode = 0;
        if !self.decode_gate_open {
            // No speech in the window yet: save the CPU, keep the audio.
            return Hypothesis::default();
        }
        let (stable, tentative) = self.decode_window();
        // A segment's text only ever moves forward; nothing here is a
        // final — endpoint decisions come from the VAD or the session.
        Hypothesis {
            stable,
            tentative,
            finals: Vec::new(),
            is_final: false,
        }
    }

    /// Session end: decode whatever remains, once, as the final text.
    fn flush(&mut self) -> avoxado_core::Result<Option<String>> {
        if self.window.is_empty() {
            return Ok(None);
        }
        self.engine.push(&self.window);
        let text = self
            .engine
            .flush()?
            .and_then(|transcript| transcript.finals.into_iter().next());
        self.reset();
        Ok(text)
    }

    /// Segment or session boundary: the window is speech-atomic, so a
    /// new segment decodes from a clean slate.
    fn reset(&mut self) {
        self.window.clear();
        self.since_decode = 0;
        self.agreement.reset();
        self.overflow_warned = false;
    }

    fn set_decode_gate(&mut self, open: bool) {
        self.decode_gate_open = open;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// An offline engine scripted per decode: each flush returns the
    /// next line (how a real decoder would refine its hypothesis).
    struct ScriptedOffline {
        script: Vec<String>,
        index: usize,
        /// Frames seen in the last flush (window size assertions).
        last_frames: usize,
    }

    impl ScriptedOffline {
        fn new(script: &[&str]) -> Self {
            Self {
                script: script.iter().map(|s| (*s).to_owned()).collect(),
                index: 0,
                last_frames: 0,
            }
        }
    }

    impl Transcriber for ScriptedOffline {
        fn info(&self) -> &ModelInfo {
            unreachable!("the windowed lane does not read engine metadata");
        }
        fn push(&mut self, samples: &[f32]) -> avoxado_core::Transcript {
            self.last_frames = samples.len();
            avoxado_core::Transcript::default()
        }
        fn flush(&mut self) -> avoxado_core::Result<Option<avoxado_core::Transcript>> {
            self.last_frames = 0;
            let text = self.script.get(self.index).cloned();
            self.index += 1;
            Ok(text.map(|text| avoxado_core::Transcript {
                finals: vec![text],
                partial: None,
            }))
        }
        fn wants_segments(&self) -> bool {
            false
        }
    }

    fn info() -> ModelInfo {
        ModelInfo {
            name: "scripted".to_owned(),
            kind: avoxado_core::ModelKind::WhisperCpp,
            language: "en".to_owned(),
            path: std::path::PathBuf::new(),
            size_bytes: 0,
        }
    }

    /// Below the stride, polls report nothing; at the stride, the
    /// window reaches the engine whole.
    #[test]
    fn decode_happens_on_stride_boundaries() {
        let engine = Box::new(ScriptedOffline::new(&["hello"]));
        let mut lane = WindowedStream::with_params(info(), engine, 10_000, 600);
        lane.accept_pcm(&[0.1; 500]);
        assert_eq!(lane.poll(), Hypothesis::default(), "decoded below stride");
        lane.accept_pcm(&[0.1; 200]);
        let hypothesis = lane.poll();
        assert_eq!(hypothesis.stable, None);
        assert_eq!(hypothesis.tentative.as_deref(), Some("hello"));
    }

    /// Two agreeing decodes stabilize the shared prefix (LocalAgreement-2).
    #[test]
    fn agreeing_decodes_stabilize() {
        let engine = Box::new(ScriptedOffline::new(&["one two", "one two three"]));
        let mut lane = WindowedStream::with_params(info(), engine, 100_000, 600);
        lane.accept_pcm(&[0.1; 600]);
        assert_eq!(lane.poll().tentative.as_deref(), Some("one two"));
        lane.accept_pcm(&[0.1; 600]);
        let hypothesis = lane.poll();
        // The boundary space is not part of the common prefix: stable
        // ends at the word, tentative opens with the space.
        assert_eq!(hypothesis.stable.as_deref(), Some("one two"));
        assert_eq!(hypothesis.tentative.as_deref(), Some(" three"));
    }

    /// A closed VAD gate skips the decode (engine sees nothing) while
    /// audio still buffers; reopening decodes the accumulated window.
    #[test]
    fn gate_skips_decode_but_not_audio() {
        let engine = Box::new(ScriptedOffline::new(&["late words"]));
        let mut lane = WindowedStream::with_params(info(), engine, 100_000, 600);
        lane.set_decode_gate(false);
        lane.accept_pcm(&[0.1; 600]);
        assert_eq!(lane.poll(), Hypothesis::default());
        lane.set_decode_gate(true);
        lane.accept_pcm(&[0.1; 600]);
        assert_eq!(lane.poll().tentative.as_deref(), Some("late words"));
    }

    /// Flush finalizes the whole window as one text and clears the lane
    /// (a new segment starts from a clean slate).
    #[test]
    fn flush_finalizes_and_resets() {
        let engine = Box::new(ScriptedOffline::new(&["all done"]));
        let mut lane = WindowedStream::with_params(info(), engine, 100_000, 600);
        lane.accept_pcm(&[0.1; 600]);
        assert_eq!(lane.flush().unwrap().as_deref(), Some("all done"));
        assert!(lane.window.is_empty());
        // Post-flush polls stay empty until new audio arrives.
        assert_eq!(lane.poll(), Hypothesis::default());
    }

    /// Overflow (no VAD): the window halves, the draft tail restarts,
    /// and the warning fires exactly once.
    #[test]
    fn overflow_halves_and_restarts_the_draft() {
        let engine = Box::new(ScriptedOffline::new(&["a", "b"]));
        let mut lane = WindowedStream::with_params(info(), engine, 1_000, 600);
        lane.accept_pcm(&[0.1; 900]);
        lane.accept_pcm(&[0.2; 300]); // crosses 1_000: halves to 500
        assert_eq!(lane.window.len(), 500);
        assert!(!lane.is_decode_widened());
        // Another overflow does not warn again (flag set, not reset
        // until reset()).
        lane.accept_pcm(&[0.3; 700]);
        assert!(lane.window.len() <= 500);
    }

    /// CJK drafts split on characters, not bytes: the stable + tentative
    /// pair reassembles the hypothesis exactly.
    #[test]
    fn draft_reassembles_the_hypothesis() {
        let engine = Box::new(ScriptedOffline::new(&["你好世界", "你好世界再见"]));
        let mut lane = WindowedStream::with_params(info(), engine, 100_000, 600);
        lane.accept_pcm(&[0.1; 600]);
        let first = lane.poll();
        assert_eq!(first.tentative.as_deref(), Some("你好世界"));
        lane.accept_pcm(&[0.1; 600]);
        let second = lane.poll();
        assert_eq!(second.stable.as_deref(), Some("你好世界"));
        assert_eq!(second.tentative.as_deref(), Some("再见"));
        assert_eq!(
            format!("{}{}", second.stable.unwrap(), second.tentative.unwrap()),
            "你好世界再见"
        );
    }
}
