// SPDX-License-Identifier: AGPL-3.0-or-later
//! Core contracts: the traits every subsystem implements and the
//! event vocabulary every front-end consumes. Types only — orchestration
//! (the session controller) lands in P3.
//!
//! These traits are platform-agnostic; per-OS behavior hides behind
//! implementations (`avoxado-typer`, `avoxado-keywatch`, `avoxado-tray`).

use std::path::PathBuf;

use crate::Result;

/// How a loaded model identifies itself. Kind names mirror the registry's
/// fingerprint vocabulary so a model folder detected on disk
/// maps directly onto a backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelKind {
    /// Streaming Zipformer transducer (encoder/decoder/joiner + tokens).
    StreamingZipformer,
    /// Offline transducer: Parakeet TDT, offline Zipformer.
    OfflineTransducer,
    /// SenseVoice small (zh/yue/en/ja/ko, offline, language auto-detect).
    SenseVoice,
    /// Moonshine v1 ONNX export (English tiny/base; windowed decode).
    MoonshineOnnx,
    /// Whisper exported to ONNX (encoder + decoder).
    WhisperOnnx,
    /// whisper.cpp GGML quantization.
    WhisperCpp,
    /// Standalone voice-activity detector (Silero).
    Vad,
}

/// Runtime facts about a loaded model, shown by every front-end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// Display name (folder name or `model.toml` name).
    pub name: String,
    /// Registry-identified kind.
    pub kind: ModelKind,
    /// BCP-47 language hint, or `multi` for multilingual exports.
    pub language: String,
    /// On-disk location of the model folder.
    pub path: PathBuf,
    /// Total weight size in bytes (logged at load, shown in the GUI).
    pub size_bytes: u64,
}

/// Recognition output for one [`Transcriber::push`]: finalized utterances
/// plus the live hypothesis.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Transcript {
    /// Utterances closed since the last push.
    pub finals: Vec<String>,
    /// Current best partial hypothesis, if the backend produces one.
    pub partial: Option<String>,
}

/// What a streaming backend can do, reported at load so the pipeline
/// (and the model picker) can reason about it without probing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamCaps {
    /// True chunked streaming with persistent encoder state — partials
    /// never re-decode the whole utterance. False means the backend is a
    /// windowed emulator (slide + re-decode) and its RTF budget must be
    /// respected.
    pub true_streaming: bool,
    /// Word timestamps are available (future ITN alignment use).
    pub word_ts: bool,
    /// Languages the model serves (BCP-47; `"multi"` for multilingual).
    pub languages: Vec<String>,
    /// Sample rate the backend expects (Hz — always [`TARGET_SAMPLE_RATE`]
    /// today, kept explicit for future backends).
    pub sample_rate: u32,
}

/// One poll of a [`StreamingBackend`]: the stabilized view of the live
/// segment plus any endpoint-closed finals.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hypothesis {
    /// What two consecutive decoder outputs agreed on (word-bounded).
    /// Part of the HUD's stable/tentative split; never re-shown as raw.
    pub stable: Option<String>,
    /// The revisable remainder of the current hypothesis.
    pub tentative: Option<String>,
    /// Segments the backend closed since the last poll.
    pub finals: Vec<String>,
    /// An endpoint fired in this poll (finals may still be empty when a
    /// segment closes on silence alone).
    pub is_final: bool,
}

/// A streaming speech-to-text backend: audio in, a stable/tentative
/// hypothesis and endpoint finals out. One instance per loaded model,
/// owned by the recognition thread like a [`Transcriber`]; exactly one
/// of the two slots is active per model.
pub trait StreamingBackend: Send {
    /// Identity of the loaded model.
    fn info(&self) -> &ModelInfo;

    /// Runtime facts about this backend.
    fn capabilities(&self) -> StreamCaps;

    /// Feed audio (f32, 16 kHz, mono). Non-blocking; decoding happens
    /// on `poll` (or inside, for true-streaming engines).
    fn accept_pcm(&mut self, samples: &[f32]);

    /// Drain the decoder: the current draft plus any finals.
    fn poll(&mut self) -> Hypothesis;

    /// End of session: finalize whatever remains. `None` = nothing
    /// recognized.
    fn flush(&mut self) -> Result<Option<String>>;

    /// Forget the segment: the next audio starts a fresh utterance.
    fn reset(&mut self);

    /// VAD gate for lanes that can skip decodes (windowed engines).
    /// Audio is never dropped — only the decode is deferred. True-
    /// streaming backends decode every chunk regardless (default).
    fn set_decode_gate(&mut self, open: bool) {
        let _ = open;
    }
}

/// A speech-to-text backend. One instance per loaded model, owned by the
/// recognition thread between hot-swaps.
pub trait Transcriber: Send {
    /// Identity of the loaded model.
    fn info(&self) -> &ModelInfo;

    /// Feed audio (f32, 16 kHz, mono) and collect output.
    ///
    /// Streaming backends update a live hypothesis; offline backends return
    /// finalized utterances once enough audio has accumulated.
    fn push(&mut self, samples: &[f32]) -> Transcript;

    /// End-of-utterance: transcribe accumulated audio. `None` means
    /// nothing recognized; recognition failures come back as errors so
    /// front-ends can show them instead of guessing.
    fn flush(&mut self) -> Result<Option<Transcript>>;

    /// Offline backends want whole VAD segments rather than a live stream;
    /// the pipeline reads this to decide how the segmenter feeds them.
    fn wants_segments(&self) -> bool;

    /// True for streaming engines: audio is consumed incrementally on
    /// `push` (which returns live partials); offline engines accumulate
    /// and only transcribe on `flush`.
    fn is_streaming(&self) -> bool {
        false
    }
}

/// A single speech/silence transition reported by a [`Segmenter`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SegEvent {
    /// Speech onset after silence.
    SpeechStart,
    /// Speech finished; carries the utterance length in milliseconds.
    SpeechEnd {
        /// Duration of the speech run that just closed.
        speech_ms: u32,
    },
    /// Mic input level (0.0–1.0) for UI metering.
    Level(f32),
}

/// Voice-activity segmentation (Silero VAD via sherpa, or engine
/// endpointing). Consumers push audio and receive at most one event per
/// call; implementations batch internally.
pub trait Segmenter: Send {
    /// Feed audio (f32, 16 kHz, mono).
    fn process(&mut self, samples: &[f32]) -> Option<SegEvent>;

    /// Forget the current run (session boundary). Default: stateless
    /// segmenters have nothing to forget.
    fn reset(&mut self) {}
}

/// Keys the [`Typer`] can synthesize beyond plain text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SynthKey {
    /// Delete one character (phrasebook edits repeat this).
    Backspace,
    /// Newline.
    Return,
}

/// Text output backend: synthetic keyboard (Linux uinput, Windows
/// `SendInput`, macOS `CGEventPost`) with a clipboard-paste fallback.
pub trait Typer: Send {
    /// Type `text` into the focused surface.
    fn type_text(&mut self, text: &str) -> Result<()>;

    /// Tap a synthetic key (used by phrasebook edits such as delete-last).
    fn tap(&mut self, key: SynthKey) -> Result<()>;

    /// Rewrite the tail behind the caret: delete `delete_tail` (the text
    /// this process injected as the revisable tail), then type `insert`.
    ///
    /// The default emits one backspace per grapheme cluster — the
    /// Tier-3 semantics of ADR-0001, correct for cluster-aware text
    /// fields. Platforms with better tiers override it: select-and-
    /// replace (Windows T2) needs the text only as a length, and native
    /// text services (macOS T1) need its UTF-16 length for the range
    /// arithmetic — which is why the tail travels as text, never as a
    /// bare count.
    ///
    /// Only called for text this process injected (the draft planner's
    /// revision blast radius), never across a human-keystroke boundary.
    fn revise(&mut self, delete_tail: &str, insert: &str) -> Result<()> {
        let clusters = unicode_segmentation::UnicodeSegmentation::graphemes(delete_tail, true);
        for _ in clusters {
            self.tap(SynthKey::Backspace)?;
        }
        if !insert.is_empty() {
            self.type_text(insert)?;
        }
        Ok(())
    }
}

/// Session lifecycle states; the controller state machine arrives in P3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// No session; capture buffers are dropped at the source (≈0 CPU).
    Idle,
    /// Trigger held/toggled: audio flowing to the segmenter.
    Listening,
    /// Capture paused mid-session; the buffer is kept and resume continues
    /// the same utterance.
    Paused,
    /// Trigger released: flushing the final hypothesis.
    Closing,
}

/// Events fanned out to every front-end (tray, GUI, switchboard clients).
#[derive(Debug, Clone, PartialEq)]
pub enum CoreEvent {
    /// Session state changed.
    State(SessionState),
    /// Live partial hypothesis.
    Partial {
        /// Best-effort current hypothesis.
        text: String,
    },
    /// Live draft split (continuous mode): the agreed prefix and the
    /// revisable tail, for two-tone HUD rendering.
    PartialDraft {
        /// What consecutive hypotheses agree on.
        stable: String,
        /// The revisable remainder (may still change).
        tentative: String,
    },
    /// Finalized utterance text (post-phrasebook).
    Final {
        /// Text as it will be typed.
        text: String,
        /// Recognition latency for this utterance (ms from final flush to
        /// text); drives the on-sheet diagnostics readout.
        latency_ms: u64,
    },
    /// Mic level sample for metering.
    MicLevel {
        /// 0.0–1.0 input level.
        level: f32,
    },
    /// Model load started (a new transcriber is being built off-thread).
    ModelLoading {
        /// Name of the model being loaded.
        name: String,
    },
    /// Model became active; `load_ms` is measured wall time.
    ModelReady {
        /// Name of the model that became active.
        name: String,
        /// Wall-clock load duration in milliseconds.
        load_ms: u64,
    },
    /// Model failed to load; the previous engine (if any) keeps serving.
    ModelFailed {
        /// Name of the model that failed.
        name: String,
        /// Human-readable failure reason.
        reason: String,
    },
    /// The engine was unloaded: no model is active and its files are no
    /// longer held open, so the folder can safely be deleted.
    ModelUnloaded {
        /// Name of the model that was unloaded.
        name: String,
    },
    /// A session-level failure (typer, capture, trigger) that did not stop
    /// the daemon.
    Error {
        /// What failed and how to fix it.
        message: String,
    },
    /// Mic delivered no signal for a whole session — a device/mute
    /// problem, distinct from "speech was recognized as nothing".
    MicSilent {
        /// The capture device that produced silence.
        device: String,
    },
    /// Registry contents changed (drop-in, import, removal).
    ModelsChanged,
}

/// Trigger-free session commands a remote surface (switchboard, compositor
/// shortcut, tray) can send to the controller. Model loading is richer than
/// this vocabulary and stays with the front-end that owns the controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerCommand {
    /// Begin listening.
    StartSession,
    /// Stop listening and finalize.
    StopSession,
    /// Start if idle, stop if listening (single-key triggers).
    ToggleSession,
    /// Stop the controller thread.
    Shutdown,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The default `revise` degrades to Tier 3: one backspace per
    /// grapheme cluster (multibyte included), then the insertion.
    #[test]
    fn revise_defaults_to_backspace_and_retype() {
        #[derive(Default)]
        struct Recording {
            taps: usize,
            typed: Vec<String>,
        }
        impl Typer for Recording {
            fn type_text(&mut self, text: &str) -> Result<()> {
                self.typed.push(text.to_owned());
                Ok(())
            }
            fn tap(&mut self, key: SynthKey) -> Result<()> {
                assert_eq!(key, SynthKey::Backspace);
                self.taps += 1;
                Ok(())
            }
        }

        let mut typer = Recording::default();
        typer.revise("abc", "world").unwrap();
        assert_eq!(typer.taps, 3);
        assert_eq!(typer.typed, ["world"]);
        // A multibyte tail still counts clusters, not bytes or chars.
        typer.revise("你好", "!").unwrap();
        assert_eq!(typer.taps, 5);
        assert_eq!(typer.typed, ["world", "!"]);
        // Empty tail and insert is a no-op (no spurious keys).
        typer.revise("", "").unwrap();
        assert_eq!(typer.taps, 5);
        assert!(typer.typed.len() == 2);
    }

    /// The controller holds `Box<dyn Transcriber>` (and friends) behind an
    /// `ArcSwap` — this only compiles while all traits stay object-safe.
    #[test]
    fn contracts_are_object_safe() {
        let _transcriber: fn(&dyn Transcriber) = |_| ();
        let _segmenter: fn(&dyn Segmenter) = |_| ();
        let _typer: fn(&dyn Typer) = |_| ();
        let _backend: fn(&dyn StreamingBackend) = |_| ();
    }
}
