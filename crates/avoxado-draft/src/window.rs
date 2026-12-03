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
//! clears it at segment and session boundaries. Without a VAD a long
//! monologue eventually fills the window; the lane then *forces a
//! split* — the full window is decoded and returned as one final (loud,
//! once per loaded backend) and the window restarts empty. Audio is
//! never dropped: without a VAD, speech reaches the target later, never
//! not at all. A window that filled with silence is dropped instead of
//! decoded, because decoders invent text for silence.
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
/// Window floor once decodes run long (4 s): the shrink rule stops
/// here. Shorter windows make each decode cheaper, and the forced split
/// keeps typing whatever fills them.
const MIN_WINDOW_FRAMES: usize = 64_000;
/// Peak below which a window counts as silence. Mirrors the session's
/// silence guard (`NO_SIGNAL_PEAK`): room noise that slowly filled the
/// window must never reach a decoder, which would invent text for it.
const SILENT_PEAK: f32 = 0.006;

/// A windowed [`StreamingBackend`] over any offline [`Transcriber`].
pub struct WindowedStream {
    info: ModelInfo,
    engine: Box<dyn Transcriber>,
    /// Sliding window of pipeline frames (16 kHz mono).
    window: Vec<f32>,
    /// Window capacity in frames (the forced-split threshold). Shrinks
    /// under decode pressure, down to `MIN_WINDOW_FRAMES`.
    window_frames: usize,
    /// Loudest sample in the window: the forced split's silence test.
    window_peak: f32,
    /// Frames accepted since the last decode.
    since_decode: usize,
    /// Current decode cadence (widens under RTF pressure).
    stride: usize,
    /// Decode-cost telemetry: last decode wall time (ms).
    last_decode_ms: u128,
    decode_widened: bool,
    /// Warned already about a forced split (no VAD segmenting this
    /// backend). Deliberately not cleared by `reset`: once per loaded
    /// backend, not once per split.
    split_warned: bool,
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
            window_peak: 0.0,
            since_decode: 0,
            stride: stride_frames,
            last_decode_ms: 0,
            decode_widened: false,
            split_warned: false,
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
        self.note_decode_cost(self.last_decode_ms);
        split_hypothesis(text.as_deref(), &mut self.agreement)
    }

    /// Apply the measured cost of one decode. A decode that ate most of
    /// its stride widens the stride (widen, never queue) *and* halves
    /// the window; both are monotonic for the backend's lifetime.
    /// Widening alone is not enough: a 20 s window that takes 4 s to
    /// decode overruns any stride ceiling, and the backlog then grows
    /// without end — a shorter window is what actually makes the next
    /// decode cheaper, and the forced split keeps typing whatever
    /// fills it.
    fn note_decode_cost(&mut self, decode_ms: u128) {
        if decode_ms <= DECODE_BUDGET_MS {
            return;
        }
        if self.stride < MAX_STRIDE_FRAMES {
            self.stride = (self.stride * 2).min(MAX_STRIDE_FRAMES);
            self.decode_widened = true;
        }
        if self.window_frames > MIN_WINDOW_FRAMES {
            self.window_frames = (self.window_frames / 2).max(MIN_WINDOW_FRAMES);
        }
    }

    /// Forced split: the window filled with no VAD to close the segment
    /// (no VAD model, or a build without one). Speech-sized audio is
    /// decoded whole and returned as one final, and the window restarts
    /// empty. A silent window, or one the VAD gate marked speech-free,
    /// is simply dropped — nothing in it was speech.
    fn forced_split(&mut self) -> Hypothesis {
        if !self.decode_gate_open || self.window_peak < SILENT_PEAK {
            // Nothing in it was speech: drop it without a word.
            self.reset();
            return Hypothesis::default();
        }
        if !self.split_warned {
            tracing::warn!(
                "dictation window filled with no voice-activity segment: splitting it; \
                 install the VAD model so long speech splits at sentence ends"
            );
            self.split_warned = true;
        }
        // `flush` decodes the window and clears it. No text is no final:
        // an `is_final` with nothing to type would only be noise.
        let text = self.flush().ok().flatten();
        if text.is_none() {
            return Hypothesis::default();
        }
        Hypothesis {
            finals: text.into_iter().collect(),
            is_final: true,
            ..Hypothesis::default()
        }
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
        // The loudest sample of the window, for the forced split's
        // silence test.
        self.window_peak = samples
            .iter()
            .fold(self.window_peak, |peak, s| peak.max(s.abs()));
    }

    /// Decode when the stride falls due; otherwise report nothing new.
    fn poll(&mut self) -> Hypothesis {
        // The forced split outranks the stride: no audio may sit behind
        // a cadence that is not due yet.
        if self.window.len() >= self.window_frames {
            return self.forced_split();
        }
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

    /// Session or segment end: decode whatever remains, once, as the
    /// final text — unless the window holds no speech. That is the case
    /// when the VAD closed the last segment and has seen none since
    /// (gate shut), or when the audio never rose above room noise;
    /// decoders invent text for silence, so neither is offered to one.
    fn flush(&mut self) -> avoxado_core::Result<Option<String>> {
        if self.window.is_empty() || !self.decode_gate_open || self.window_peak < SILENT_PEAK {
            self.reset();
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
        self.window_peak = 0.0;
        self.since_decode = 0;
        self.agreement.reset();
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

    /// Forced split (no VAD): a filled window is decoded whole and
    /// returned as one final, and the lane keeps working afterwards.
    /// Nothing is discarded — without this, a long monologue lost
    /// everything said before the last window.
    #[test]
    fn overflow_splits_into_one_final() {
        let engine = Box::new(ScriptedOffline::new(&[
            "draft",
            "first part",
            "second part",
        ]));
        let mut lane = WindowedStream::with_params(info(), engine, 1_200, 600);
        // Slices of 512 frames — the session's real framing. The first
        // stride decode is an ordinary draft.
        lane.accept_pcm(&[0.1; 512]);
        assert_eq!(lane.poll(), Hypothesis::default());
        lane.accept_pcm(&[0.1; 512]);
        assert_eq!(lane.poll().tentative.as_deref(), Some("draft"));
        // 1_536 frames: the 1_200-frame window has filled → one final.
        lane.accept_pcm(&[0.1; 512]);
        let split = lane.poll();
        assert!(split.is_final);
        assert_eq!(split.finals, ["first part"]);
        assert!(lane.window.is_empty());
        // The next segment decodes from a clean slate.
        lane.accept_pcm(&[0.1; 512]);
        assert_eq!(lane.poll(), Hypothesis::default());
        lane.accept_pcm(&[0.1; 512]);
        assert_eq!(lane.poll().tentative.as_deref(), Some("second part"));
    }

    /// A window that filled with silence is dropped, not decoded:
    /// decoders invent text for silence, and nothing in it was speech.
    #[test]
    fn overflow_of_silence_is_dropped() {
        let engine = Box::new(ScriptedOffline::new(&["thank you for watching"]));
        let mut lane = WindowedStream::with_params(info(), engine, 1_000, 10_000);
        lane.accept_pcm(&[0.001; 1_100]);
        assert_eq!(
            lane.poll(),
            Hypothesis::default(),
            "silence must not reach the decoder"
        );
        assert!(lane.window.is_empty());
    }

    /// A window the VAD gate marked speech-free is dropped the same way.
    #[test]
    fn overflow_behind_a_closed_gate_is_dropped() {
        let engine = Box::new(ScriptedOffline::new(&["invented"]));
        let mut lane = WindowedStream::with_params(info(), engine, 1_000, 10_000);
        lane.set_decode_gate(false);
        lane.accept_pcm(&[0.5; 1_100]);
        assert_eq!(lane.poll(), Hypothesis::default());
        assert!(lane.window.is_empty());
    }

    /// Flush refuses silence: a window of room noise is never offered to
    /// the decoder, so stopping during a quiet pause cannot type a
    /// hallucination.
    #[test]
    fn flush_refuses_a_silent_window() {
        let engine = Box::new(ScriptedOffline::new(&["thank you for watching"]));
        let mut lane = WindowedStream::with_params(info(), engine, 100_000, 600);
        lane.accept_pcm(&[0.001; 600]);
        assert_eq!(lane.flush().unwrap(), None);
        assert!(lane.window.is_empty());
    }

    /// Flush also defers to a shut gate: after a SpeechEnd the VAD has
    /// seen no speech, so whatever followed is not speech either.
    #[test]
    fn flush_defers_to_a_shut_gate() {
        let engine = Box::new(ScriptedOffline::new(&["invented"]));
        let mut lane = WindowedStream::with_params(info(), engine, 100_000, 600);
        lane.set_decode_gate(false);
        lane.accept_pcm(&[0.3; 600]);
        assert_eq!(lane.flush().unwrap(), None);
    }

    /// A decode over budget widens the stride and halves the window,
    /// each down to its own floor; a cheap decode changes nothing.
    #[test]
    fn slow_decodes_widen_the_stride_and_shrink_the_window() {
        let engine = Box::new(ScriptedOffline::new(&["x"]));
        let mut lane = WindowedStream::with_params(info(), engine, 512_000, 600);
        lane.note_decode_cost(DECODE_BUDGET_MS);
        assert_eq!((lane.stride, lane.window_frames), (600, 512_000));
        assert!(!lane.is_decode_widened());

        lane.note_decode_cost(DECODE_BUDGET_MS + 1);
        assert_eq!((lane.stride, lane.window_frames), (1_200, 256_000));
        assert!(lane.is_decode_widened());

        lane.note_decode_cost(2_000);
        assert_eq!((lane.stride, lane.window_frames), (2_400, 128_000));

        // Ceilings: the stride stops at 3 s, the window at its 4 s floor.
        for _ in 0..10 {
            lane.note_decode_cost(9_000);
        }
        assert_eq!(
            (lane.stride, lane.window_frames),
            (MAX_STRIDE_FRAMES, MIN_WINDOW_FRAMES)
        );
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
