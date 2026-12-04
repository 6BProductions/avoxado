// SPDX-License-Identifier: AGPL-3.0-or-later
//! Session controller: the state machine driving
//! `Idle → Listening → Closing`.
//!
//! One thread owns the transcriber, the typer, and (while a session runs)
//! the capture stream; everything else talks to it over channels:
//!
//! - **commands in**: model swaps, GUI start/stop, shutdown
//! - **trigger in**: keywatch press/release transitions
//! - **events out**: [`CoreEvent`] stream consumed by the daemon stdout or
//!   the GUI
//!
//! Hot-swap semantics: the new engine is fully built before
//! the swap, so a broken model can never displace a working one — build
//! failures are reported and the old engine keeps serving.

use std::time::Duration;

#[cfg(feature = "mic")]
use avoxado_audio::WaveformFeed;
#[cfg(feature = "continuous")]
use avoxado_core::StreamingBackend;
use avoxado_core::{AudioProcessor, CoreEvent, SessionState, TextProcessor, Transcriber, Typer};
use avoxado_models::ModelRecord;

/// Unboosted sample peak used for quiet-input feedback when no speech is recognized.
pub(crate) const NO_SIGNAL_PEAK: f32 = 0.006;

#[cfg(feature = "mic")]
const MIN_SILENCE_CHECK: Duration = Duration::from_millis(250);
#[cfg(feature = "mic")]
const MIN_SILENCE_SAMPLES: usize = 4_000; // 250 ms at 16 kHz
/// Consumer-side slice size: ~32 ms at 16 kHz — the framing handed to
/// processors and engines, read out of the capture ring.
#[cfg(feature = "mic")]
const DRAIN_FRAMES: usize = 512;
/// Ceiling on the per-segment audio kept for the Tier B refiner: one
/// windowed-lane window (25 s at 16 kHz). The VAD clears it at every
/// sentence; without one it would grow for the whole session, and no
/// refiner can use more than a segment anyway.
#[cfg(all(feature = "mic", feature = "continuous"))]
const SEGMENT_AUDIO_CAP: usize = 400_000;

/// Commands the controller accepts (daemon, GUI, future switchboard).
/// Several variants exist for the GUI front-end that lands next; the
/// daemon currently uses Shutdown only.
#[allow(dead_code)]
pub enum Command {
    /// Build and activate the model; on failure the current engine stays.
    LoadModel(ModelRecord),
    /// Drop the active engine (stop a live session first). Emits
    /// `CoreEvent::ModelUnloaded` once no model files are held open.
    UnloadModel,
    /// Begin listening (GUI button / switchboard trigger).
    StartSession,
    /// Stop listening and finalize (GUI button / switchboard trigger).
    StopSession,
    /// Start if idle, stop if listening (single-key desktop shortcuts).
    ToggleSession,
    /// Press or release of a focused hold-to-talk shortcut.
    HoldTrigger(bool),
    /// Replace the global hold-to-talk receiver when settings change.
    SetHoldWatcher(Option<crossbeam_channel::Receiver<avoxado_keywatch::TriggerEvent>>),
    /// Replace the system toggle shortcut receiver when settings change.
    /// Each event on it toggles the session, wherever the window is.
    SetToggleWatcher(Option<crossbeam_channel::Receiver<avoxado_keywatch::TriggerEvent>>),
    /// Pause capture mid-session, keeping the buffer (Resume continues).
    PauseSession,
    /// Continue a paused session.
    ResumeSession,
    /// Switch the capture device (applies from the next session).
    SetMic(Option<String>),
    /// Replace the processors that process audio and text, in the order given.
    /// A new processor takes over from the next capture chunk and the next
    /// utterance.
    SetPipeline {
        audio: Vec<Box<dyn AudioProcessor>>,
        text: Vec<Box<dyn TextProcessor>>,
    },
    /// Turn the continuous-dictation draft pipeline on or off (feature
    /// `continuous`). Applies to a streaming-zipformer model immediately
    /// when idle, otherwise from the next recording.
    SetContinuous(bool),
    /// Copy each finished run's full text to the clipboard (config
    /// `copy_to_clipboard`). Alongside typing, so the text is paste-able
    /// anywhere — the escape hatch for a focused window that cannot take
    /// the paste. Read when a run ends.
    SetClipboardCopy(bool),
    /// Install or replace the voice-activity segmenter (Silero VAD).
    /// `None` detaches it: endpoints then come from the engines alone.
    SetSegmenter(Option<Box<dyn avoxado_core::Segmenter>>),
    /// Install the human-input watcher (any-key + pointer activity).
    /// Revision runs only while one is connected — no watcher, no
    /// tail rewriting (ADR-0001 §4's hard rule).
    SetActivityWatcher(Option<crossbeam_channel::Receiver<avoxado_keywatch::TriggerEvent>>),
    /// Allow or forbid tail revision (config `continuous.revision_enabled`).
    SetRevisionEnabled(bool),
    /// Install or replace the Tier B refiner (an offline engine that
    /// re-decodes each finished segment for the final text).
    SetRefiner(Option<Box<dyn Transcriber>>),
    /// Stop the controller thread.
    Shutdown,
}

/// GUI consumers attached to the session's input stream.
#[cfg(feature = "mic")]
pub struct CaptureUi {
    pub waveform: WaveformFeed,
    /// Held while the controller opens or owns the capture device.
    pub yield_probe: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Key sources the controller selects on. Either may be absent: a
/// configuration without the mode, or a source that failed to start.
#[derive(Debug, Default)]
pub struct Triggers {
    /// Hold-to-talk key edges.
    pub hold: Option<crossbeam_channel::Receiver<avoxado_keywatch::TriggerEvent>>,
    /// Toggle shortcut presses.
    pub toggle: Option<crossbeam_channel::Receiver<avoxado_keywatch::TriggerEvent>>,
}

/// A running controller: drop `Session` to shut it down.
pub struct Session {
    commands: crossbeam_channel::Sender<Command>,
    pub events: crossbeam_channel::Receiver<CoreEvent>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Session {
    /// Spawn the controller thread.
    ///
    /// `triggers` carries the key sources to select on (either may be
    /// missing when nothing could be watched). `capture` is created lazily
    /// per session under the `mic` feature; without it, sessions fail loudly.
    pub fn spawn(
        engine: Option<Box<dyn Transcriber>>,
        typer: Box<dyn Typer>,
        triggers: Triggers,
        mic: Option<String>,
        #[cfg(feature = "mic")] capture_ui: Option<CaptureUi>,
    ) -> std::io::Result<Self> {
        let (cmd_tx, cmd_rx) = crossbeam_channel::bounded::<Command>(16);
        let (event_tx, event_rx) = crossbeam_channel::bounded::<CoreEvent>(256);
        let handle = std::thread::Builder::new()
            .name("avoxado-session".to_owned())
            .spawn(move || {
                run_loop(
                    engine,
                    typer,
                    cmd_rx,
                    triggers,
                    mic,
                    event_tx,
                    #[cfg(feature = "mic")]
                    capture_ui,
                )
            })?;
        Ok(Self {
            commands: cmd_tx,
            events: event_rx,
            handle: Some(handle),
        })
    }

    /// Send a command to the controller (GUI/switchboard surface).
    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// A cloneable command handle for surfaces that forward commands from
    /// their own threads (the switchboard listener).
    #[cfg(unix)]
    pub fn command_sender(&self) -> crossbeam_channel::Sender<Command> {
        self.commands.clone()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// The controller state machine. Some fields exist for the GUI-driven
/// paths (engine swap, explicit start/stop) that complete next phase.
#[allow(dead_code)]
struct Controller {
    engine: Option<Box<dyn Transcriber>>,
    typer: Box<dyn Typer>,
    /// Capture device name (None = platform default).
    mic: Option<String>,
    state: SessionState,
    held_session: bool,
    /// Audio processors, run in this order on every capture chunk before it is
    /// buffered or offered to an engine.
    audio: Vec<Box<dyn AudioProcessor>>,
    /// Text processors, run in this order on recognized text before it is
    /// announced or typed.
    text: Vec<Box<dyn TextProcessor>>,
    /// The loudest unprocessed sample of the current session. The silence
    /// guard reads this and never processed audio: gain or a
    /// filter must not hide a dead microphone.
    raw_peak: f32,
    /// Audio accumulated during the current session (16 kHz mono).
    buffer: Vec<f32>,
    /// Whether a finished run's full text lands on the clipboard (config
    /// `copy_to_clipboard`, via [`Command::SetClipboardCopy`]).
    clipboard_copy: bool,
    /// The run's finals so far, single-space joined. Consumed by the
    /// clipboard copy at the end of the run, reset at every start.
    #[cfg(feature = "mic")]
    session_text: String,
    /// True once a streaming engine emitted (and typed) an endpoint-
    /// closed final during this session: a clean stop then needs no
    /// "nothing recognized" error even if the tail flush is empty.
    streamed_any: bool,
    /// The last character in the target that Avoxado knows it put (or
    /// left) there this session. Decides whether the next sentence needs
    /// a space in front — see [`Controller::with_word_gap`].
    typed_tail_char: Option<char>,
    /// Continuous-dictation slots (feature `continuous`). When on, a
    /// streaming-zipformer model loads into `stream` (the stabilized
    /// draft pipeline) instead of the legacy `engine` slot; exactly one
    /// of the two is `Some` per model.
    #[cfg(feature = "continuous")]
    continuous: bool,
    #[cfg(feature = "continuous")]
    stream: Option<Box<dyn StreamingBackend>>,
    /// The record behind the active model, so a continuous toggle can
    /// re-slot it without asking the GUI to re-send LoadModel.
    #[cfg(feature = "continuous")]
    last_record: Option<ModelRecord>,
    /// Draft-pipeline telemetry (decode time across the session).
    #[cfg(feature = "continuous")]
    draft_polls: u64,
    #[cfg(feature = "continuous")]
    draft_decode_us: u128,
    /// Voice-activity segmenter when one is installed (Silero VAD).
    segmenter: Option<Box<dyn avoxado_core::Segmenter>>,
    /// The draft planner (ADR-0001's committed+tail model). In T5 mode
    /// it tracks commits; with revision on it drives tail rewrites.
    #[cfg(feature = "continuous")]
    planner: avoxado_draft::RevisionPlanner,
    /// Human-input watcher (any-key + pointer activity), when one is
    /// connected. Its presence gates revision (ADR-0001 §4).
    #[cfg(feature = "continuous")]
    activity: Option<crossbeam_channel::Receiver<avoxado_keywatch::TriggerEvent>>,
    /// Config permission for tail revision.
    #[cfg(feature = "continuous")]
    revision_enabled: bool,
    /// Sticky per-session suspension: a user keystroke or a failed
    /// revision drops the session to append-only until the next start.
    #[cfg(feature = "continuous")]
    revision_suspended: bool,
    /// Tier B refiner: re-decodes each finished segment (plus carried
    /// left context) for the final text; the better-of check keeps the
    /// draft final when the refiner output looks divergent.
    #[cfg(feature = "continuous")]
    refiner: Option<Box<dyn Transcriber>>,
    /// Audio of the open segment (since the last boundary), for the
    /// refiner's decode. Cleared at every commit.
    #[cfg(feature = "continuous")]
    segment_audio: Vec<f32>,
    /// Left context carried into the next segment's refiner decode
    /// (ADR §3[B]: 250 ms of trailing audio from the previous segment).
    #[cfg(feature = "continuous")]
    left_context: Vec<f32>,
    /// Capture handle while listening (dropped to stop the stream).
    #[cfg(feature = "mic")]
    capture: Option<avoxado_audio::Capture>,
    #[cfg(feature = "mic")]
    capture_started: std::time::Instant,
    #[cfg(feature = "mic")]
    capture_ui: Option<CaptureUi>,
    #[cfg(not(feature = "mic"))]
    capture_placeholder: (),
}

impl Controller {
    #[cfg(feature = "mic")]
    fn new(
        engine: Option<Box<dyn Transcriber>>,
        typer: Box<dyn Typer>,
        mic: Option<String>,
        capture_ui: Option<CaptureUi>,
    ) -> Self {
        Self {
            engine,
            typer,
            mic,
            state: SessionState::Idle,
            held_session: false,
            audio: Vec::new(),
            text: Vec::new(),
            raw_peak: 0.0,
            buffer: Vec::new(),
            clipboard_copy: false,
            #[cfg(feature = "mic")]
            session_text: String::new(),
            streamed_any: false,
            typed_tail_char: None,
            #[cfg(feature = "continuous")]
            continuous: false,
            #[cfg(feature = "continuous")]
            stream: None,
            #[cfg(feature = "continuous")]
            last_record: None,
            #[cfg(feature = "continuous")]
            draft_polls: 0,
            #[cfg(feature = "continuous")]
            draft_decode_us: 0,
            segmenter: None,
            #[cfg(feature = "continuous")]
            planner: avoxado_draft::RevisionPlanner::new(),
            #[cfg(feature = "continuous")]
            activity: None,
            #[cfg(feature = "continuous")]
            revision_enabled: false,
            #[cfg(feature = "continuous")]
            revision_suspended: false,
            #[cfg(feature = "continuous")]
            refiner: None,
            #[cfg(feature = "continuous")]
            segment_audio: Vec::new(),
            #[cfg(feature = "continuous")]
            left_context: Vec::new(),
            capture: None,
            capture_started: std::time::Instant::now(),
            capture_ui,
        }
    }

    #[cfg(not(feature = "mic"))]
    fn new(
        engine: Option<Box<dyn Transcriber>>,
        typer: Box<dyn Typer>,
        mic: Option<String>,
    ) -> Self {
        Self {
            engine,
            typer,
            mic,
            state: SessionState::Idle,
            held_session: false,
            audio: Vec::new(),
            text: Vec::new(),
            raw_peak: 0.0,
            buffer: Vec::new(),
            clipboard_copy: false,
            #[cfg(feature = "mic")]
            session_text: String::new(),
            streamed_any: false,
            typed_tail_char: None,
            #[cfg(feature = "continuous")]
            continuous: false,
            #[cfg(feature = "continuous")]
            stream: None,
            #[cfg(feature = "continuous")]
            last_record: None,
            #[cfg(feature = "continuous")]
            draft_polls: 0,
            #[cfg(feature = "continuous")]
            draft_decode_us: 0,
            segmenter: None,
            #[cfg(feature = "continuous")]
            planner: avoxado_draft::RevisionPlanner::new(),
            #[cfg(feature = "continuous")]
            activity: None,
            #[cfg(feature = "continuous")]
            revision_enabled: false,
            #[cfg(feature = "continuous")]
            revision_suspended: false,
            #[cfg(feature = "continuous")]
            refiner: None,
            #[cfg(feature = "continuous")]
            segment_audio: Vec::new(),
            #[cfg(feature = "continuous")]
            left_context: Vec::new(),
            capture_placeholder: (),
        }
    }

    /// Begin a session: open capture, reset the buffer.
    #[cfg(feature = "mic")]
    fn start(&mut self, events: &crossbeam_channel::Sender<CoreEvent>) {
        if self.state == SessionState::Listening {
            return;
        }
        if !self.has_active_model() {
            let _ = events.send(CoreEvent::Error {
                message: "no model loaded — open the Models screen and download or \
                         activate one first"
                    .to_owned(),
            });
            return;
        }
        if let Some(ui) = &self.capture_ui {
            ui.yield_probe
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        // The audio settings meter yields the microphone when a session
        // starts, but that handoff takes a few frames - retry through the
        // window instead of failing the recording on a transient "busy".
        let mut started = None;
        for attempt in 0..10 {
            let opened = avoxado_audio::Capture::start_input(
                self.mic.as_deref(),
                self.capture_ui.as_ref().map(|ui| ui.waveform.clone()),
            );
            match opened {
                Ok(capture) => {
                    started = Some(capture);
                    break;
                }
                Err(e) => {
                    let busy = e.to_string().contains("busy");
                    if !busy || attempt == 9 {
                        self.release_probe();
                        let _ = events.send(CoreEvent::Error {
                            message: e.to_string(),
                        });
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        let Some(started) = started else {
            return;
        };
        self.buffer.clear();
        // A new run starts with an empty clipboard text (see
        // `remember_final`).
        self.session_text.clear();
        // A new utterance begins: every processor starts from rest, and the
        // guard measures this session alone.
        self.raw_peak = 0.0;
        for processor in &mut self.audio {
            processor.reset();
        }
        self.streamed_any = false;
        self.typed_tail_char = None;
        #[cfg(feature = "continuous")]
        {
            self.draft_polls = 0;
            self.draft_decode_us = 0;
            self.revision_suspended = false;
            self.planner.reset();
            // A new session listens from the first frame: a gate the
            // VAD closed at the end of the last one must not keep the
            // backend from decoding now.
            set_stream_gate(self, true);
        }
        if let Some(vad) = self.segmenter.as_mut() {
            vad.reset();
        }
        self.capture = Some(started);
        self.capture_started = std::time::Instant::now();
        self.state = SessionState::Listening;
        let _ = events.send(CoreEvent::State(SessionState::Listening));
    }

    /// Pause mid-session: capture stops, the buffer is kept.
    #[cfg(feature = "mic")]
    fn pause(&mut self, events: &crossbeam_channel::Sender<CoreEvent>) {
        if self.state != SessionState::Listening {
            return;
        }
        if let Some(capture) = self.capture.take() {
            // The frames already buffered belong to the utterance, so they
            // go through the processors like any other.
            self.drain_capture(&capture);
        }
        self.state = SessionState::Paused;
        let _ = events.send(CoreEvent::State(SessionState::Paused));
    }

    /// Resume a paused session: reopen capture on the same device; the
    /// buffer continues accumulating the same utterance.
    #[cfg(feature = "mic")]
    fn resume(&mut self, events: &crossbeam_channel::Sender<CoreEvent>) {
        if self.state != SessionState::Paused {
            return;
        }
        let opened = avoxado_audio::Capture::start_input(
            self.mic.as_deref(),
            self.capture_ui.as_ref().map(|ui| ui.waveform.clone()),
        );
        match opened {
            Ok(capture) => {
                self.capture = Some(capture);
                self.capture_started = std::time::Instant::now();
                self.state = SessionState::Listening;
                let _ = events.send(CoreEvent::State(SessionState::Listening));
            }
            Err(e) => {
                let _ = events.send(CoreEvent::Error {
                    message: format!("resume failed: {e}"),
                });
            }
        }
    }

    #[cfg(not(feature = "mic"))]
    fn start(&mut self, events: &crossbeam_channel::Sender<CoreEvent>) {
        let _ = events.send(CoreEvent::Error {
            message: "built without mic capture — rebuild with --features mic".to_owned(),
        });
    }

    #[cfg(feature = "mic")]
    fn release_probe(&self) {
        if let Some(ui) = &self.capture_ui {
            ui.yield_probe
                .store(false, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// End a session: stop capture, transcribe, type the text out.
    fn stop(&mut self, events: &crossbeam_channel::Sender<CoreEvent>) {
        if self.state != SessionState::Listening {
            return;
        }
        self.held_session = false;
        #[cfg(feature = "mic")]
        {
            // Dropping the capture stops the stream (idle cost back to ~0).
            if let Some(capture) = self.capture.take() {
                // Drain whatever is still buffered so the tail isn't lost.
                self.drain_capture(&capture);
                if capture.dropped_chunks() > 0 {
                    let _ = events.send(CoreEvent::Error {
                        message: format!(
                            "{} audio chunks were dropped (consumer too slow)",
                            capture.dropped_chunks()
                        ),
                    });
                }
            }
            self.state = SessionState::Closing;
            let _ = events.send(CoreEvent::State(SessionState::Closing));

            let samples = std::mem::take(&mut self.buffer);
            // The guard reads the unprocessed peak. The
            // buffer holds audio the processors have already rewritten.
            let peak = self.raw_peak;
            let long_enough = self.capture_started.elapsed() >= MIN_SILENCE_CHECK
                || samples.len() >= MIN_SILENCE_SAMPLES;
            if !self.streamed_any && (peak == 0.0 || (!long_enough && peak < NO_SIGNAL_PEAK)) {
                if long_enough {
                    let _ = events.send(self.mic_silent_event());
                }
                self.release_probe();
                self.state = SessionState::Idle;
                let _ = events.send(CoreEvent::State(SessionState::Idle));
                return;
            }

            // Transcribe the utterance, measuring recognition latency for
            // the on-sheet diagnostics readout. Offline engines get the
            // whole buffer here; streaming engines consumed it chunk by
            // chunk during drain_audio, so they only flush the tail.
            // The continuous draft pipeline (feature `continuous`)
            // finalizes its own tail; the legacy engine path is the
            // only route otherwise.
            #[cfg(feature = "continuous")]
            let streamed_final = self.stream.as_mut().map(|stream| {
                let started = std::time::Instant::now();
                let result = stream.flush();
                let latency = started.elapsed().as_millis() as u64;
                result.map(|text| text.map(|text| (text, latency)))
            });
            #[cfg(not(feature = "continuous"))]
            let streamed_final: Option<avoxado_core::Result<Option<(String, u64)>>> = None;
            let recognized =
                streamed_final
                    .map(Some)
                    .unwrap_or_else(|| match self.engine.as_mut() {
                        Some(engine) => {
                            if !engine.is_streaming() {
                                engine.push(&samples);
                            }
                            let started = std::time::Instant::now();
                            let result = engine.flush();
                            let latency = started.elapsed().as_millis() as u64;
                            Some(result.map(|t| t.map(|t| (t.finals.join(" "), latency))))
                        }
                        None => None,
                    });
            #[cfg(feature = "continuous")]
            if self.draft_polls > 0 {
                let stats = self.planner.stats();
                tracing::info!(
                    polls = self.draft_polls,
                    avg_decode_us = (self.draft_decode_us / u128::from(self.draft_polls)) as u64,
                    committed_graphemes = stats.committed,
                    revisions = stats.revisions,
                    drifts = stats.drifts,
                    flicker = format!("{:.3}", stats.flicker()),
                    "draft pipeline session summary"
                );
            }
            // The text processors run here, before anything leaves the
            // controller: what the front-ends announce is exactly what is
            // typed.
            let recognized = match recognized {
                Some(Ok(Some((text, latency)))) => Some(Ok(
                    Some((self.refine(text), latency)).filter(|(text, _)| !text.is_empty())
                )),
                other => other,
            };

            match recognized {
                Some(Ok(Some((text, latency)))) if !text.is_empty() => {
                    let _ = events.send(CoreEvent::Final {
                        text: text.clone(),
                        latency_ms: latency,
                    });
                    self.remember_final(&text);
                    // What goes into the target: the final, with a word
                    // gap in front when earlier sentences of this session
                    // ended without one.
                    let typed = self.with_word_gap(&text);
                    #[cfg(feature = "continuous")]
                    if self.revising() {
                        // The tail is already displayed in the target:
                        // the final rewrites it in place instead of
                        // appending a duplicate.
                        let step = self.planner.finalize(&typed);
                        self.apply_step(step, events);
                        if !self.revision_suspended {
                            self.typed_tail_char = text.chars().last();
                        }
                    } else {
                        if let Err(e) = self.typer.type_text(&typed) {
                            let _ = events.send(CoreEvent::Error {
                                message: format!("typing failed: {e}"),
                            });
                        } else {
                            self.planner.commit(&typed);
                            self.typed_tail_char = text.chars().last();
                        }
                    }
                    #[cfg(not(feature = "continuous"))]
                    if let Err(e) = self.typer.type_text(&typed) {
                        let _ = events.send(CoreEvent::Error {
                            message: format!("typing failed: {e}"),
                        });
                    } else {
                        self.typed_tail_char = text.chars().last();
                    }
                }
                Some(Ok(_)) if self.streamed_any => {
                    // Streaming: every sentence already typed at its
                    // endpoint; the tail flush being empty is success.
                }
                Some(Ok(Some(_))) | Some(Ok(None)) => {
                    if peak >= NO_SIGNAL_PEAK {
                        let _ = events.send(CoreEvent::Error {
                            message: "Audio captured, but no speech recognized.".to_owned(),
                        });
                    } else if long_enough {
                        let _ = events.send(self.mic_silent_event());
                    }
                }
                Some(Err(e)) => {
                    let _ = events.send(CoreEvent::Error {
                        message: format!("transcription failed: {e}"),
                    });
                }
                None => {}
            }
            // Clipboard-on-finish (config `copy_to_clipboard`): the text
            // is in the target already; the copy makes it paste-able
            // anywhere — the escape hatch for a focused window that could
            // not take the paste.
            if self.clipboard_copy && !self.session_text.is_empty() {
                if let Err(e) = avoxado_typer::set_clipboard_text(&self.session_text) {
                    let _ = events.send(CoreEvent::Error {
                        message: format!("could not copy to clipboard: {e}"),
                    });
                }
            }
            self.session_text.clear();
            self.release_probe();
        }
        self.state = SessionState::Idle;
        let _ = events.send(CoreEvent::State(SessionState::Idle));
    }

    #[cfg(feature = "mic")]
    fn mic_silent_event(&self) -> CoreEvent {
        CoreEvent::MicSilent {
            device: self.mic.clone().unwrap_or_else(|| "default".to_owned()),
        }
    }

    /// Whether a session can start: a model sits in one of the two
    /// slots. Under the draft pipeline a model lives in `stream` alone,
    /// so an `engine.is_none()` test here once refused to start those.
    /// Only `start` asks, and only a build with capture has a real one.
    #[cfg_attr(not(feature = "mic"), allow(dead_code))]
    fn has_active_model(&self) -> bool {
        #[cfg(feature = "continuous")]
        if self.stream.is_some() {
            return true;
        }
        self.engine.is_some()
    }

    /// The text as it must be typed to follow what is already in the
    /// target. Engines trim their finals, and a session types several
    /// of them one after another, so two sentences would otherwise meet
    /// with nothing between them ("world.How"). A space goes in when the
    /// last known character needs one and the text does not bring its
    /// own; the announced text is unaffected.
    #[cfg(feature = "mic")]
    fn with_word_gap(&self, text: &str) -> String {
        let gap = match self.typed_tail_char {
            Some(last) if word_gap_after(last) && !text.starts_with(char::is_whitespace) => " ",
            _ => "",
        };
        format!("{gap}{text}")
    }

    /// Swap the active engine (already-built instance).
    fn swap_engine(&mut self, engine: Box<dyn Transcriber>) {
        self.engine = Some(engine);
    }

    /// Accumulate one final utterance for the clipboard-on-finish mode:
    /// the run's full text lands on the clipboard when the session ends,
    /// one space between the utterances.
    #[cfg(feature = "mic")]
    fn remember_final(&mut self, text: &str) {
        if !self.session_text.is_empty() {
            self.session_text.push(' ');
        }
        self.session_text.push_str(text);
    }

    /// Is the revision tier active right now? Config permission AND a
    /// connected human-input watcher AND not suspended this session —
    /// the ADR-0001 §4 hard rule: no watcher, no tail rewriting.
    #[cfg(feature = "continuous")]
    fn revising(&self) -> bool {
        self.revision_enabled && !self.revision_suspended && self.activity.is_some()
    }

    /// The human typed (or clicked into another window): freeze the tail
    /// exactly as displayed — never rewrite, never delete — advance the
    /// boundary, and drop to append-only for the rest of the session.
    #[cfg(feature = "continuous")]
    fn on_human_input(&mut self) {
        if !self.revising() {
            return;
        }
        self.revision_suspended = true;
        self.planner.yield_to_user();
        // What is left in the target now ends with the frozen tail.
        self.typed_tail_char = self.planner.tail().chars().last().or(self.typed_tail_char);
        tracing::info!("human input detected: tail frozen, revision off for this session");
    }

    /// Apply a revision step through the typer. Any failure suspends
    /// revision for the session and resets the planner: the target's
    /// real state is unknowable after a half-applied rewrite, so
    /// honest append-only beats guessing.
    #[cfg(feature = "continuous")]
    fn apply_step(
        &mut self,
        step: avoxado_draft::Step,
        events: &crossbeam_channel::Sender<CoreEvent>,
    ) {
        use avoxado_draft::Step;
        match step {
            Step::Steady | Step::Commit => {}
            Step::Revise { insert, delete, .. } | Step::Finalize { insert, delete, .. } => {
                if let Err(e) = self.typer.revise(&delete, &insert) {
                    let _ = events.send(CoreEvent::Error {
                        message: format!("revision failed, falling back to append-only: {e}"),
                    });
                    self.revision_suspended = true;
                    self.planner.reset();
                }
            }
        }
    }

    /// Turn the draft pipeline on or off. A model with a draft backend
    /// re-slots between the legacy engine and the pipeline — but only
    /// while idle: a live session keeps its slot until the next
    /// recording, which keeps the swap as predictable as the
    /// model-swap semantics.
    #[cfg(feature = "continuous")]
    fn set_continuous(&mut self, enabled: bool, events: &crossbeam_channel::Sender<CoreEvent>) {
        self.continuous = enabled;
        let Some(record) = self.last_record.clone() else {
            return;
        };
        if self.state != SessionState::Idle {
            let _ = events.send(CoreEvent::Error {
                message: "continuous mode changes apply from the next recording".to_owned(),
            });
            return;
        }
        // Re-slot only when the model's home changes: a draft-capable
        // model moves into the pipeline (or back out to the legacy
        // engine); anything else is already where it belongs.
        let re_slot = if enabled {
            self.stream.is_none() && uses_draft_slot(true, record.kind)
        } else {
            self.stream.is_some()
        };
        if !re_slot {
            return;
        }
        let name = record.name.clone();
        let started = std::time::Instant::now();
        // Built first, swapped after: a model that fails to build for
        // its new slot leaves the working one in place.
        let outcome = if enabled {
            build_streaming(&record).map(|stream| {
                self.stream = Some(stream);
                self.engine = None;
            })
        } else {
            build_engine(&record).map(|engine| {
                self.swap_engine(engine);
                self.stream = None;
            })
        };
        match outcome {
            Ok(()) => {
                let _ = events.send(CoreEvent::ModelReady {
                    name,
                    load_ms: started.elapsed().as_millis() as u64,
                });
            }
            Err(e) => {
                let _ = events.send(CoreEvent::ModelFailed {
                    name,
                    reason: e.to_string(),
                });
            }
        }
    }

    fn hold_trigger(&mut self, pressed: bool, events: &crossbeam_channel::Sender<CoreEvent>) {
        if pressed && self.state == SessionState::Idle {
            self.start(events);
            self.held_session = self.state == SessionState::Listening;
        } else if !pressed && std::mem::take(&mut self.held_session) {
            self.stop(events);
        }
    }

    /// Start, stop or resume from one key: the toggle shortcut and the
    /// switchboard's toggle verb share this path. A session it starts is
    /// never "held", so a stray hold release cannot end it.
    fn toggle(&mut self, events: &crossbeam_channel::Sender<CoreEvent>) {
        match self.state {
            SessionState::Listening => self.stop(events),
            #[cfg(feature = "mic")]
            SessionState::Paused => self.resume(events),
            _ => self.start(events),
        }
    }

    /// Pull every buffered frame out of `capture`, run them through the
    /// processors, and append them to the session buffer. Used at pause
    /// and at stop; the live loop drains slice by slice instead so
    /// partials stay fresh.
    #[cfg(feature = "mic")]
    fn drain_capture(&mut self, capture: &avoxado_audio::Capture) -> bool {
        let mut scratch = [0.0f32; DRAIN_FRAMES];
        let mut received = false;
        loop {
            let n = capture.read(&mut scratch);
            if n == 0 {
                return received;
            }
            received = true;
            self.condition(&mut scratch[..n]);
            self.buffer.extend_from_slice(&scratch[..n]);
        }
    }

    /// Prepare one capture chunk: measure the raw signal, then run the
    /// audio processors.
    ///
    /// Every chunk passes through here before it is buffered or offered to
    /// an engine. That is what keeps the silence guard reading unprocessed
    /// audio, and what makes a processor impossible to skip.
    #[cfg(feature = "mic")]
    fn condition(&mut self, chunk: &mut [f32]) {
        self.raw_peak = chunk
            .iter()
            .fold(self.raw_peak, |peak, sample| peak.max(sample.abs()));
        for processor in &mut self.audio {
            processor.process(chunk);
        }
    }

    /// Run recognized text through the text processors, in order.
    #[cfg(feature = "mic")]
    fn refine(&mut self, text: String) -> String {
        self.text
            .iter_mut()
            .fold(text, |text, processor| processor.process(text))
    }
}

/// The controller's main loop: unified selection over commands, trigger
/// transitions, and (while listening) audio chunks.
fn run_loop(
    engine: Option<Box<dyn Transcriber>>,
    typer: Box<dyn Typer>,
    commands: crossbeam_channel::Receiver<Command>,
    triggers: Triggers,
    mic: Option<String>,
    events: crossbeam_channel::Sender<CoreEvent>,
    #[cfg(feature = "mic")] capture_ui: Option<CaptureUi>,
) {
    // A disconnected trigger channel (watcher failed to start) is ALWAYS
    // "ready" in crossbeam's Select — selecting on it spins the CPU. Drop
    // dead channels as they disconnect.
    let Triggers {
        hold: mut trigger,
        mut toggle,
    } = triggers;
    let mut controller = Controller::new(
        engine,
        typer,
        mic,
        #[cfg(feature = "mic")]
        capture_ui,
    );
    // The human-input watcher lives in a loop-local (the select borrows
    // it); `SetActivityWatcher` updates both this and the controller.
    #[cfg(feature = "continuous")]
    let mut activity = controller.activity.take();
    let _ = events.send(CoreEvent::State(SessionState::Idle));

    loop {
        // Build the select set: commands always, trigger when present.
        let mut select = crossbeam_channel::Select::new();
        let cmd_op = select.recv(&commands);
        let trigger_op = trigger.as_ref().map(|t| select.recv(t));
        let toggle_op = toggle.as_ref().map(|t| select.recv(t));
        #[cfg(feature = "continuous")]
        let activity_op = activity.as_ref().map(|a| select.recv(a));
        // Audio is NOT selected: capture chunks arrive every ~16 ms, so a
        // cheap poll-drain after each wakeup (timeout 100 ms) is simpler
        // and the bounded channel absorbs bursts.

        let timeout = if controller.state == SessionState::Listening {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(250)
        };
        let ready = match select.select_timeout(timeout) {
            Ok(op) => op,
            Err(_) => {
                // Timed out: while listening, drain audio + meter levels.
                drain_audio(&mut controller, &events);
                continue;
            }
        };

        // Drain audio on every wakeup so chunks never sit longer than one
        // loop iteration while a session is live.
        drain_audio(&mut controller, &events);

        if ready.index() == cmd_op {
            // Complete the selected operation on the winning channel —
            // dropping a SelectedOperation uncompleted panics in debug.
            match ready.recv(&commands) {
                Ok(Command::Shutdown) => return,
                Ok(Command::LoadModel(record)) => {
                    let name = record.name.clone();
                    let _ = events.send(CoreEvent::ModelLoading { name: name.clone() });
                    let started = std::time::Instant::now();
                    // With the pipeline on, a model that has a draft
                    // backend goes to the pipeline slot; everything else
                    // (and every model with it off) takes the legacy one.
                    #[cfg(feature = "continuous")]
                    let draft_slot = uses_draft_slot(controller.continuous, record.kind);
                    #[cfg(not(feature = "continuous"))]
                    let draft_slot = false;
                    let outcome = if draft_slot {
                        #[cfg(feature = "continuous")]
                        {
                            build_streaming(&record).map(|stream| {
                                controller.stream = Some(stream);
                                controller.engine = None;
                            })
                        }
                        #[cfg(not(feature = "continuous"))]
                        {
                            unreachable!()
                        }
                    } else {
                        build_engine(&record).map(|engine| {
                            controller.swap_engine(engine);
                            #[cfg(feature = "continuous")]
                            {
                                controller.stream = None;
                            }
                        })
                    };
                    match outcome {
                        Ok(()) => {
                            #[cfg(feature = "continuous")]
                            {
                                controller.last_record = Some(record.clone());
                            }
                            let _ = events.send(CoreEvent::ModelReady {
                                name,
                                load_ms: started.elapsed().as_millis() as u64,
                            });
                        }
                        Err(e) => {
                            let _ = events.send(CoreEvent::ModelFailed {
                                name,
                                reason: e.to_string(),
                            });
                        }
                    }
                }

                Ok(Command::SetSegmenter(segmenter)) => {
                    controller.segmenter = segmenter;
                }
                Ok(Command::SetActivityWatcher(receiver)) => {
                    #[cfg(feature = "continuous")]
                    {
                        controller.activity = receiver.clone();
                        activity = receiver;
                    }
                    #[cfg(not(feature = "continuous"))]
                    {
                        let _ = receiver;
                    }
                }
                Ok(Command::SetRefiner(refiner)) => {
                    #[cfg(feature = "continuous")]
                    {
                        controller.refiner = refiner;
                    }
                    #[cfg(not(feature = "continuous"))]
                    {
                        let _ = refiner;
                    }
                }
                Ok(Command::SetRevisionEnabled(enabled)) => {
                    #[cfg(feature = "continuous")]
                    {
                        controller.revision_enabled = enabled;
                    }
                    #[cfg(not(feature = "continuous"))]
                    {
                        let _ = enabled;
                    }
                }
                Ok(Command::SetContinuous(enabled)) => {
                    #[cfg(feature = "continuous")]
                    controller.set_continuous(enabled, &events);
                    #[cfg(not(feature = "continuous"))]
                    {
                        let _ = enabled;
                        let _ = events.send(CoreEvent::Error {
                            message: "continuous dictation needs a build with the \
                                      `continuous` feature"
                                .to_owned(),
                        });
                    }
                }
                Ok(Command::SetClipboardCopy(enabled)) => controller.clipboard_copy = enabled,
                Ok(Command::UnloadModel) => {
                    // A live session would keep streaming into a dead
                    // engine, and held files would break deletion on
                    // platforms that lock open files. Stop, then drop.
                    if controller.state != SessionState::Idle {
                        controller.stop(&events);
                    }
                    let name = if let Some(engine) = controller.engine.as_ref() {
                        engine.info().name.clone()
                    } else {
                        #[cfg(feature = "continuous")]
                        if let Some(stream) = controller.stream.as_ref() {
                            stream.info().name.clone()
                        } else {
                            String::new()
                        }
                        #[cfg(not(feature = "continuous"))]
                        String::new()
                    };
                    #[cfg(feature = "continuous")]
                    {
                        // Which folder is going away: whichever slot
                        // held the model, so a refiner installed from
                        // the same folder is freed too (file locks on
                        // Windows).
                        let unloaded_path = controller
                            .engine
                            .as_ref()
                            .map(|e| e.info().path.clone())
                            .or_else(|| controller.stream.as_ref().map(|s| s.info().path.clone()));
                        controller.stream = None;
                        controller.last_record = None;
                        let same_folder = unloaded_path.is_some()
                            && controller
                                .refiner
                                .as_ref()
                                .is_some_and(|r| Some(&r.info().path) == unloaded_path.as_ref());
                        if same_folder {
                            controller.refiner = None;
                        }
                    }
                    controller.engine = None;
                    let _ = events.send(CoreEvent::ModelUnloaded { name });
                }
                Ok(Command::StartSession) => controller.start(&events),
                Ok(Command::StopSession) => controller.stop(&events),
                Ok(Command::HoldTrigger(pressed)) => controller.hold_trigger(pressed, &events),
                Ok(Command::SetHoldWatcher(receiver)) => {
                    controller.hold_trigger(false, &events);
                    trigger = receiver;
                }
                Ok(Command::SetToggleWatcher(receiver)) => toggle = receiver,
                Ok(Command::SetMic(device)) => {
                    controller.mic = device;
                }
                Ok(Command::SetPipeline { audio, text }) => {
                    controller.audio = audio;
                    controller.text = text;
                }
                Ok(Command::PauseSession) => {
                    #[cfg(feature = "mic")]
                    controller.pause(&events);
                    #[cfg(not(feature = "mic"))]
                    {
                        let _ = events.send(CoreEvent::Error {
                            message: "built without mic capture — rebuild with --features mic"
                                .to_owned(),
                        });
                    }
                }
                Ok(Command::ResumeSession) => {
                    #[cfg(feature = "mic")]
                    controller.resume(&events);
                    #[cfg(not(feature = "mic"))]
                    {
                        let _ = events.send(CoreEvent::Error {
                            message: "built without mic capture — rebuild with --features mic"
                                .to_owned(),
                        });
                    }
                }
                Ok(Command::ToggleSession) => controller.toggle(&events),
                Err(_) => return, // command channel closed: front-end gone
            }
            continue;
        }

        if let Some(toggle_op) = toggle_op
            && ready.index() == toggle_op
            && let Some(rx) = toggle.as_ref()
        {
            match ready.recv(rx) {
                Ok(event) if event.pressed => controller.toggle(&events),
                Ok(_) => {}
                // Shortcut released: prune on the next iteration.
                Err(_) => toggle = None,
            }
            continue;
        }

        if let Some(trigger_op) = trigger_op
            && ready.index() == trigger_op
            && let Some(rx) = trigger.as_ref()
        {
            match ready.recv(rx) {
                Ok(event) => controller.hold_trigger(event.pressed, &events),
                Err(_) => {
                    // Watcher gone: prune on the next iteration.
                    trigger = None;
                    controller.hold_trigger(false, &events);
                }
            }
            continue;
        }

        // Human input (any keystroke, any click): the revision tier's
        // kill switch. The tail freezes exactly as displayed and the
        // session drops to append-only (ADR-0001 §4).
        #[cfg(feature = "continuous")]
        if let Some(activity_op) = activity_op
            && ready.index() == activity_op
            && let Some(rx) = activity.as_ref()
        {
            match ready.recv(rx) {
                Ok(_) => controller.on_human_input(),
                // Watcher gone: no watcher, no revision (hard rule).
                Err(_) => {
                    activity = None;
                    controller.activity = None;
                }
            }
            continue;
        }
    }
}

/// Drain buffered capture frames into the session buffer and emit
/// metering.
#[cfg(feature = "mic")]
fn drain_audio(controller: &mut Controller, events: &crossbeam_channel::Sender<CoreEvent>) {
    if controller.state != SessionState::Listening || controller.capture.is_none() {
        return;
    }
    // Read ~32 ms slices until the ring is empty, so frames never sit
    // longer than one loop iteration while a session is live. The ring
    // read borrows the capture only inside `map_or`, leaving `controller`
    // free for the rest of the body.
    let mut scratch = [0.0f32; DRAIN_FRAMES];
    let mut received = false;
    loop {
        let n = controller
            .capture
            .as_ref()
            .map_or(0, |capture| capture.read(&mut scratch));
        if n == 0 {
            break;
        }
        received = true;
        controller.condition(&mut scratch[..n]);
        controller.buffer.extend_from_slice(&scratch[..n]);
        process_slice(controller, events, &scratch[..n]);
    }
    if received {
        let _ = events.send(CoreEvent::MicLevel {
            level: level_of(&controller.buffer),
        });
    }
}

/// Forward one drained slice to the recognition slots: the legacy
/// streaming engine (raw partials) or the continuous draft backend
/// (stable/tentative). Endpoint-closed finals take the shared typed
/// path either way — mid-hold sentences must not wait for the stop
/// button.
#[cfg(feature = "mic")]
fn process_slice(
    controller: &mut Controller,
    events: &crossbeam_channel::Sender<CoreEvent>,
    slice: &[f32],
) {
    // The VAD watches every slice, whatever lane is active. SpeechEnd
    // closes the segment: the backend finalizes its tail and the final
    // types immediately (VAD hangover ≈0.4 s — well ahead of the
    // engines' own silence rules).
    if let Some(vad) = controller.segmenter.as_mut() {
        match vad.process(slice) {
            Some(avoxado_core::SegEvent::SpeechStart) => {
                #[cfg(feature = "continuous")]
                set_stream_gate(controller, true);
            }
            Some(avoxado_core::SegEvent::SpeechEnd { .. }) => {
                #[cfg(feature = "continuous")]
                {
                    finalize_segment(controller, events);
                    // The segment is closed. From here to the next
                    // SpeechStart the lane must not spend decodes on
                    // silence, nor offer any to a flush.
                    set_stream_gate(controller, false);
                }
            }
            _ => {}
        }
    }
    // Continuous draft pipeline (feature `continuous`): the backend
    // slot stabilizes partials — the HUD gets a stable/tentative draft
    // instead of a raw hypothesis. Take/put-back keeps the controller
    // reachable for metrics while the backend is driven.
    #[cfg(feature = "continuous")]
    if controller.stream.is_some() {
        let mut slot = controller.stream.take();
        if let Some(stream) = slot.as_mut() {
            let started = std::time::Instant::now();
            stream.accept_pcm(slice);
            let hypothesis = stream.poll();
            let decode_us = started.elapsed().as_micros();
            let draft =
                (hypothesis.stable.is_some() || hypothesis.tentative.is_some()).then(|| {
                    (
                        hypothesis.stable.unwrap_or_default(),
                        hypothesis.tentative.unwrap_or_default(),
                    )
                });
            let finals = hypothesis.finals;
            controller.stream = slot;
            controller.draft_decode_us += decode_us;
            controller.draft_polls += 1;
            // The refiner re-decodes this audio at the segment boundary,
            // up to one window's worth (see `SEGMENT_AUDIO_CAP`).
            if controller.segment_audio.len() < SEGMENT_AUDIO_CAP {
                controller.segment_audio.extend_from_slice(slice);
            }
            if let Some((stable, tentative)) = draft {
                let _ = events.send(CoreEvent::PartialDraft {
                    stable: stable.clone(),
                    tentative: tentative.clone(),
                });
                let mut full = stable;
                full.push_str(&tentative);
                if controller.revising() {
                    // Revision tier (ADR-0001 T3): the tail lives in the
                    // target and is rewritten in place per hypothesis.
                    // A segment opens with the word gap its predecessor
                    // needs; every hypothesis of it carries the same one,
                    // and so does its final.
                    let full = controller.with_word_gap(&full);
                    let step = controller.planner.observe(&full);
                    controller.apply_step(step, events);
                } else {
                    // T5 tracking: drift metrics only — nothing here is
                    // injected until an endpoint commits it.
                    controller.planner.observe_draft(&full);
                }
            }
            if controller.revising() {
                // Revision finals: refine, announce, then fold into the
                // planner — a Finalize step rewrites the displayed tail
                // (no type_text: the revise already put the text in);
                // a Commit step means it already matched.
                revise_streamed_finals(controller, events, finals);
            } else {
                type_streamed_finals(controller, events, finals);
            }
        } else {
            controller.stream = None;
        }
        return;
    }
    if let Some(engine) = controller.engine.as_mut()
        && engine.is_streaming()
    {
        let out = engine.push(slice);
        if let Some(text) = out.partial {
            let _ = events.send(CoreEvent::Partial { text });
        }
        type_streamed_finals(controller, events, out.finals);
    }
}

/// Push the VAD's speech state into the streaming backend's decode
/// gate. The windowed lane skips decodes — and refuses to flush — while
/// the gate is shut; audio still buffers, so nothing is lost.
#[cfg(feature = "continuous")]
fn set_stream_gate(controller: &mut Controller, open: bool) {
    if let Some(stream) = controller.stream.as_mut() {
        stream.set_decode_gate(open);
    }
}

/// VAD-driven segment close (feature `continuous`): the backend
/// finalizes its tail — the windowed lane decodes its whole segment
/// window once, the streaming lane drains its decoder — and the final
/// takes the shared typed path. `streamed_any` is set by the typing
/// helper, so a clean stop afterwards needs no extra bookkeeping.
#[cfg(all(feature = "mic", feature = "continuous"))]
fn finalize_segment(controller: &mut Controller, events: &crossbeam_channel::Sender<CoreEvent>) {
    let Some(mut slot) = controller.stream.take() else {
        return;
    };
    let draft_final = slot.flush().ok().flatten();
    controller.stream = Some(slot);
    let final_text = refine_segment(controller, draft_final);
    // Carry 250 ms of trailing audio into the next segment's decode
    // (ADR §3[B]) — the refiner sees context across the boundary.
    let carry = controller.segment_audio.len().min(4_000);
    controller.left_context.clear();
    let segment = std::mem::take(&mut controller.segment_audio);
    controller
        .left_context
        .extend_from_slice(&segment[segment.len() - carry..]);
    if let Some(text) = final_text {
        if controller.revising() {
            revise_streamed_finals(controller, events, vec![text]);
        } else {
            type_streamed_finals(controller, events, vec![text]);
        }
    }
}

/// Tier B (ADR §3[G]): re-decode the finished segment with the refiner
/// and keep the better text. The draft final wins when there is no
/// refiner, the decode blows the 400 ms endpoint budget (backpressure:
/// skip, never queue), or the outputs diverge wildly (a sanity ratio —
/// a "better" model that returns a fragment is worse than the draft).
#[cfg(all(feature = "mic", feature = "continuous"))]
fn refine_segment(controller: &mut Controller, draft_final: Option<String>) -> Option<String> {
    // No refiner configured — the default: the draft final IS the final.
    // (An early `?` here once swallowed every VAD-closed sentence.)
    let Some(refiner) = controller.refiner.as_mut() else {
        return draft_final;
    };
    if controller.segment_audio.is_empty() {
        return draft_final;
    }
    let mut context = std::mem::take(&mut controller.left_context);
    context.extend_from_slice(&controller.segment_audio);
    let started = std::time::Instant::now();
    refiner.push(&context);
    let refiner_text = refiner
        .flush()
        .ok()
        .flatten()
        .and_then(|t| t.finals.into_iter().next());
    let decode_ms = started.elapsed().as_millis();
    if decode_ms > 400 {
        tracing::info!(decode_ms, "refiner over budget: skipping this segment");
        return draft_final;
    }
    let Some(refiner_text) = refiner_text.filter(|t| !t.is_empty()) else {
        return draft_final;
    };
    match &draft_final {
        // Sanity ratio: 40%–250% of the draft's length.
        Some(draft)
            if {
                let (a, b) = (
                    refiner_text.chars().count() as f64,
                    draft.chars().count() as f64,
                );
                !(0.4..=2.5).contains(&(a / b.max(1.0)))
            } =>
        {
            tracing::info!("refiner diverged from the draft: keeping the draft");
            draft_final
        }
        _ => Some(refiner_text),
    }
}

/// Endpoint finals in the revision tier: refine, announce, and fold the
/// text into the planner. A Finalize step rewrites the displayed tail
/// through `Typer::revise` — the injection already happened, so there is
/// deliberately no `type_text` here.
#[cfg(all(feature = "mic", feature = "continuous"))]
fn revise_streamed_finals(
    controller: &mut Controller,
    events: &crossbeam_channel::Sender<CoreEvent>,
    finals: Vec<String>,
) {
    for text in finals {
        controller.streamed_any = true;
        let text = controller.refine(text);
        if text.is_empty() {
            continue;
        }
        let _ = events.send(CoreEvent::Final {
            text: text.clone(),
            latency_ms: 0,
        });
        controller.remember_final(&text);
        // The gap matches the one the segment's drafts were typed with.
        let step = controller
            .planner
            .finalize(&controller.with_word_gap(&text));
        controller.apply_step(step, events);
        if !controller.revision_suspended {
            controller.typed_tail_char = text.chars().last();
        }
    }
}

/// Type endpoint-closed finals mid-hold: run the text processors, then
/// announce and inject in the same shape as the stop path. Shared by the
/// legacy streaming engine and the continuous backend slot.
#[cfg(feature = "mic")]
fn type_streamed_finals(
    controller: &mut Controller,
    events: &crossbeam_channel::Sender<CoreEvent>,
    finals: Vec<String>,
) {
    for text in finals {
        controller.streamed_any = true;
        // A processor can empty an utterance, for instance one made of
        // fillers alone. There is then nothing to announce or type.
        let text = controller.refine(text);
        if text.is_empty() {
            continue;
        }
        let _ = events.send(CoreEvent::Final {
            text: text.clone(),
            latency_ms: 0,
        });
        controller.remember_final(&text);
        // Several sentences, one session: keep a word gap between them
        // (see `Controller::with_word_gap`).
        let typed = controller.with_word_gap(&text);
        if let Err(e) = controller.typer.type_text(&typed) {
            let _ = events.send(CoreEvent::Error {
                message: format!("typing failed: {e}"),
            });
        } else {
            // T5 commit boundary: the text is in the target and
            // untouchable from here on (ADR-0001 §1).
            #[cfg(feature = "continuous")]
            controller.planner.commit(&typed);
            controller.typed_tail_char = text.chars().last();
        }
    }
}

/// Whether a space is needed after `last` before the next sentence:
/// not after whitespace, and not after scripts that set sentences off
/// without spaces (CJK).
#[cfg(feature = "mic")]
fn word_gap_after(last: char) -> bool {
    !last.is_whitespace()
        && !matches!(
            last as u32,
            0x3000..=0x303F // CJK symbols and punctuation (。、「」)
                | 0x3040..=0x30FF // kana
                | 0x4E00..=0x9FFF // CJK unified ideographs
                | 0xAC00..=0xD7AF // Hangul syllables
                | 0xFF00..=0xFFEF // fullwidth and halfwidth forms
        )
}

#[cfg(not(feature = "mic"))]
fn drain_audio(_controller: &mut Controller, _events: &crossbeam_channel::Sender<CoreEvent>) {}

/// Current input level (0.0–1.0) from the tail of the buffer.
#[cfg(feature = "mic")]
fn level_of(samples: &[f32]) -> f32 {
    const TAIL: usize = 2048;
    let start = samples.len().saturating_sub(TAIL);
    let peak = samples[start..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
    (peak * 4.0).min(1.0) // perceptual-ish boost for metering
}

#[cfg(feature = "mic")]
#[allow(dead_code)] // superseded by drain_audio metering; kept for streaming engines
fn current_level(controller: &Controller) -> Option<CoreEvent> {
    controller.capture.as_ref().map(|_| CoreEvent::MicLevel {
        level: level_of(&controller.buffer),
    })
}

/// Which draft backend serves a model kind in this build, if any. The
/// single source of truth for both the slotting decision
/// ([`uses_draft_slot`]) and the build ([`build_streaming`]): the two
/// cannot disagree. (They once did: the build knew about whisper and
/// Moonshine, the slotting only about zipformer, so those models never
/// reached the live pipeline.)
#[cfg(feature = "continuous")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DraftBackend {
    /// CPU fallback lane: an offline engine behind the windowed backend.
    Whisper,
    /// Tier A primary: true chunked streaming with persistent state.
    #[cfg(feature = "sherpa")]
    Zipformer,
    /// CPU fallback lane: Moonshine v1 (MIT English exports only).
    #[cfg(feature = "sherpa")]
    Moonshine,
}

/// The draft backend this build has for a model kind, if any.
#[cfg(feature = "continuous")]
fn draft_backend(kind: avoxado_core::ModelKind) -> Option<DraftBackend> {
    use avoxado_core::ModelKind;
    match kind {
        ModelKind::WhisperCpp => Some(DraftBackend::Whisper),
        #[cfg(feature = "sherpa")]
        ModelKind::StreamingZipformer => Some(DraftBackend::Zipformer),
        #[cfg(feature = "sherpa")]
        ModelKind::MoonshineOnnx => Some(DraftBackend::Moonshine),
        _ => None,
    }
}

/// Does a model of this kind take the draft-pipeline slot rather than
/// the legacy engine? Only with the pipeline on, and only for kinds
/// with a draft backend — everything else behaves exactly as in batch
/// mode.
#[cfg(feature = "continuous")]
pub fn uses_draft_slot(continuous: bool, kind: avoxado_core::ModelKind) -> bool {
    continuous && draft_backend(kind).is_some()
}

/// Build the draft pipeline's [`StreamingBackend`] for a model kind that
/// has one (see [`uses_draft_slot`]). Other kinds are an error: they
/// belong on the legacy slot, see `build_engine`.
#[cfg(feature = "continuous")]
pub fn build_streaming(record: &ModelRecord) -> avoxado_core::Result<Box<dyn StreamingBackend>> {
    // CPU fallback lane: an offline engine behind the windowed backend.
    let wrap_windowed = |engine: Box<dyn Transcriber>, info: avoxado_core::ModelInfo| {
        Box::new(avoxado_draft::WindowedStream::new(info, engine)) as Box<dyn StreamingBackend>
    };
    match draft_backend(record.kind) {
        Some(DraftBackend::Whisper) => avoxado_engine_whisper::WhisperTranscriber::load(record)
            .map(|engine| {
                let info = engine.info().clone();
                wrap_windowed(Box::new(engine), info)
            })
            .map_err(|e| avoxado_core::Error::Model(e.to_string())),
        #[cfg(feature = "sherpa")]
        Some(DraftBackend::Zipformer) => avoxado_engine_sherpa::StreamingTranscriber::load(record)
            .map(|inner| {
                let info = inner.info().clone();
                Box::new(avoxado_engine_sherpa::ZipformerStream::wrap(info, inner))
                    as Box<dyn StreamingBackend>
            })
            .map_err(|e| avoxado_core::Error::Model(e.to_string())),
        #[cfg(feature = "sherpa")]
        Some(DraftBackend::Moonshine) => avoxado_engine_sherpa::MoonshineTranscriber::load(record)
            .map(|engine| {
                let info = engine.info().clone();
                wrap_windowed(Box::new(engine), info)
            })
            .map_err(|e| avoxado_core::Error::Model(e.to_string())),
        None => Err(avoxado_core::Error::Model(format!(
            "{:?} models have no live-dictation backend",
            record.kind
        ))),
    }
}

/// Resolve and install the Tier B refiner from the saved settings.
/// A missing model or a build failure degrades to no refiner (finals
/// come from the draft engine) with a log line — never an error path.
pub fn configure_refiner(
    session: &Session,
    paths: &avoxado_core::Paths,
    watch_paths: &[std::path::PathBuf],
    cfg: &avoxado_core::ContinuousCfg,
) {
    let Some(name) = cfg.refine_model.as_deref() else {
        return;
    };
    let registry = avoxado_models::Registry::new(paths, watch_paths);
    let record = match registry.resolve(name) {
        Ok(Some(record)) => record,
        other => {
            tracing::info!(
                model = name,
                error = ?other.err(),
                "refiner model not found: finals come from the draft engine"
            );
            return;
        }
    };
    match build_engine(&record) {
        Ok(engine) => {
            tracing::info!(model = name, "tier B refiner installed");
            session.send(Command::SetRefiner(Some(engine)));
        }
        Err(e) => {
            tracing::info!(model = name, error = %e, "refiner failed to build: skipped");
        }
    }
}

/// Set once a human-input watcher has been started for this process.
/// The watcher is a process-lifetime resource (see [`configure_revision`]),
/// so a second one would only add a second reader on every input device.
static ACTIVITY_WATCHER_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Bring the revision tier in line with the saved settings: the
/// permission flag, and — when live dictation *and* correction are both
/// on — the human-input watcher it depends on. The watcher is started
/// at most once per process and is deliberately leaked (the session
/// thread outlives everything anyway), mirroring the tray thread's
/// lifecycle. Called at assembly and again whenever either toggle
/// flips, so turning live dictation on works from the very next
/// recording — no restart.
pub fn configure_revision(session: &Session, cfg: &avoxado_core::ContinuousCfg) {
    use std::sync::atomic::Ordering;
    let wanted = cfg.enabled && cfg.revision_enabled;
    session.send(Command::SetRevisionEnabled(wanted));
    // A build without the pipeline has nothing for a watcher to guard.
    if !wanted || !cfg!(feature = "continuous") || ACTIVITY_WATCHER_STARTED.load(Ordering::SeqCst) {
        return;
    }
    // Claim the single watcher slot before spawning, so two callers
    // cannot both start one; a failed start releases it for the next
    // attempt (the user may grant the permission and toggle again).
    if ACTIVITY_WATCHER_STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let (sender, receiver) = crossbeam_channel::bounded(16);
    match avoxado_keywatch::spawn_activity_watcher(sender) {
        Ok(watcher) => {
            std::mem::forget(watcher);
            session.send(Command::SetActivityWatcher(Some(receiver)));
        }
        Err(error) => {
            ACTIVITY_WATCHER_STARTED.store(false, Ordering::SeqCst);
            // No watcher, no revision (ADR-0001 §4's hard rule).
            tracing::info!(
                error = %error,
                "no human-input watcher: continuous sessions stay append-only"
            );
        }
    }
}

/// Load the installed Silero VAD (catalog aux dir) as the session's
/// segmenter, if present. `None` is fine: endpoints then come from the
/// engines alone.
#[cfg(feature = "sherpa")]
pub fn load_vad(
    models_dir: &std::path::Path,
    cfg: &avoxado_core::ContinuousCfg,
) -> Option<Box<dyn avoxado_core::Segmenter>> {
    use avoxado_engine_sherpa::VadParams;
    let dir = models_dir.join(".vad").join("vad-silero");
    let params = VadParams {
        threshold: cfg.vad_threshold(),
        min_silence: cfg.vad_silence_seconds(),
        ..VadParams::default()
    };
    avoxado_engine_sherpa::SileroVad::load_with(&dir, params)
        .map(|vad| Box::new(vad) as Box<dyn avoxado_core::Segmenter>)
        .ok()
}

/// Without the sherpa feature there is no VAD implementation; endpoints
/// then come from the engines alone.
#[cfg(not(feature = "sherpa"))]
pub fn load_vad(
    _models_dir: &std::path::Path,
    _cfg: &avoxado_core::ContinuousCfg,
) -> Option<Box<dyn avoxado_core::Segmenter>> {
    None
}

/// Build a [`Transcriber`] for a registry record: whisper GGML via the
/// statically embedded whisper.cpp, ONNX (offline transducer, SenseVoice)
/// via the sherpa-onnx runtime. Streaming zipformer models load here
/// too, for the legacy raw-partials mode; the draft pipeline's backends
/// come from `build_streaming` instead (feature `continuous`).
pub fn build_engine(record: &ModelRecord) -> avoxado_core::Result<Box<dyn Transcriber>> {
    match record.kind {
        avoxado_core::ModelKind::WhisperCpp => {
            avoxado_engine_whisper::WhisperTranscriber::load(record)
                .map(|engine| Box::new(engine) as Box<dyn Transcriber>)
                .map_err(|e| avoxado_core::Error::Model(e.to_string()))
        }
        #[cfg(feature = "sherpa")]
        avoxado_core::ModelKind::OfflineTransducer | avoxado_core::ModelKind::SenseVoice => {
            avoxado_engine_sherpa::SherpaTranscriber::load(record)
                .map(|engine| Box::new(engine) as Box<dyn Transcriber>)
                .map_err(|e| avoxado_core::Error::Model(e.to_string()))
        }
        #[cfg(feature = "sherpa")]
        avoxado_core::ModelKind::StreamingZipformer => {
            avoxado_engine_sherpa::StreamingTranscriber::load(record)
                .map(|engine| Box::new(engine) as Box<dyn Transcriber>)
                .map_err(|e| avoxado_core::Error::Model(e.to_string()))
        }
        other => Err(avoxado_core::Error::Model(format!(
            "{other:?} models need the streaming (ONNX) backend, which has not \
             landed yet; use a whisper-cpp model (ggml-*.bin) or an offline \
             transducer/sense-voice model"
        ))),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[cfg(feature = "mic")]
    struct NoopTyper;

    #[cfg(feature = "mic")]
    impl Typer for NoopTyper {
        fn type_text(&mut self, _: &str) -> avoxado_core::Result<()> {
            Ok(())
        }

        fn tap(&mut self, _: avoxado_core::SynthKey) -> avoxado_core::Result<()> {
            Ok(())
        }
    }

    #[cfg(feature = "mic")]
    #[test]
    fn queued_hold_press_reaches_the_controller() {
        let (tx, rx) = crossbeam_channel::bounded(2);
        assert!(
            tx.send(avoxado_keywatch::TriggerEvent { pressed: true })
                .is_ok()
        );
        assert!(
            tx.send(avoxado_keywatch::TriggerEvent { pressed: false })
                .is_ok()
        );
        let Ok(session) = Session::spawn(
            None,
            Box::new(NoopTyper),
            Triggers {
                hold: Some(rx),
                ..Default::default()
            },
            None,
            None,
        ) else {
            panic!("could not start session");
        };
        assert_eq!(
            session.events.recv_timeout(Duration::from_secs(1)),
            Ok(CoreEvent::State(SessionState::Idle))
        );
        // A handled press reaches the start path, which reports that no model is loaded.
        assert!(
            matches!(session.events.recv_timeout(Duration::from_secs(1)),
            Ok(CoreEvent::Error { message }) if message.contains("no model loaded"))
        );
    }

    #[cfg(feature = "mic")]
    #[test]
    fn a_toggle_press_reaches_the_controller() {
        let (tx, rx) = crossbeam_channel::bounded(2);
        assert!(
            tx.send(avoxado_keywatch::TriggerEvent { pressed: true })
                .is_ok()
        );
        let Ok(session) = Session::spawn(
            None,
            Box::new(NoopTyper),
            Triggers {
                toggle: Some(rx),
                ..Default::default()
            },
            None,
            None,
        ) else {
            panic!("could not start session");
        };
        assert_eq!(
            session.events.recv_timeout(Duration::from_secs(1)),
            Ok(CoreEvent::State(SessionState::Idle))
        );
        assert!(
            matches!(session.events.recv_timeout(Duration::from_secs(1)),
            Ok(CoreEvent::Error { message }) if message.contains("no model loaded"))
        );
    }

    #[cfg(feature = "mic")]
    #[test]
    fn silence_warning_requires_a_real_recording_without_recognized_speech() {
        use avoxado_core::{ModelInfo, Transcript};

        struct RecognizesSpeech;
        impl Transcriber for RecognizesSpeech {
            fn info(&self) -> &ModelInfo {
                unreachable!("the session stop path does not read model metadata");
            }
            fn push(&mut self, _: &[f32]) -> Transcript {
                Transcript::default()
            }
            fn flush(&mut self) -> avoxado_core::Result<Option<Transcript>> {
                Ok(Some(Transcript {
                    finals: vec!["quiet speech".to_owned()],
                    partial: None,
                }))
            }
            fn wants_segments(&self) -> bool {
                false
            }
        }

        let (tx, rx) = crossbeam_channel::unbounded();
        let mut controller = Controller::new(
            Some(Box::new(RecognizesSpeech)),
            Box::new(NoopTyper),
            None,
            None,
        );
        controller.state = SessionState::Listening;
        controller.stop(&tx);
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [
                CoreEvent::State(SessionState::Closing),
                CoreEvent::State(SessionState::Idle),
            ],
        );

        controller.state = SessionState::Listening;
        controller.buffer = vec![0.0; MIN_SILENCE_SAMPLES];
        controller.stop(&tx);
        assert!(
            rx.try_iter()
                .any(|event| matches!(event, CoreEvent::MicSilent { .. }))
        );

        controller.state = SessionState::Listening;
        controller.buffer = vec![0.001; MIN_SILENCE_SAMPLES];
        // The guard reads the raw peak, not the buffer.
        controller.raw_peak = 0.001;
        controller.stop(&tx);
        let events = rx.try_iter().collect::<Vec<_>>();
        assert!(
            events.iter().any(
                |event| matches!(event, CoreEvent::Final { text, .. } if text == "quiet speech")
            )
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, CoreEvent::MicSilent { .. }))
        );
    }

    /// An engine with a real name, so the unload confirmation can carry it.
    #[cfg(feature = "mic")]
    struct NamedEngine(&'static str);

    #[cfg(feature = "mic")]
    impl Transcriber for NamedEngine {
        fn info(&self) -> &avoxado_core::ModelInfo {
            static INFO: std::sync::OnceLock<avoxado_core::ModelInfo> = std::sync::OnceLock::new();
            INFO.get_or_init(|| avoxado_core::ModelInfo {
                name: self.0.to_owned(),
                kind: avoxado_core::ModelKind::WhisperCpp,
                language: "en".to_owned(),
                path: std::path::PathBuf::new(),
                size_bytes: 1,
            })
        }
        fn push(&mut self, _: &[f32]) -> avoxado_core::Transcript {
            avoxado_core::Transcript::default()
        }
        fn flush(&mut self) -> avoxado_core::Result<Option<avoxado_core::Transcript>> {
            Ok(None)
        }
        fn wants_segments(&self) -> bool {
            false
        }
    }

    /// Unloading reports the freed model name; the GUI deletes the folder
    /// only after this confirmation arrives (file locks on Windows).
    #[cfg(feature = "mic")]
    #[test]
    fn unload_model_drops_the_engine_and_emits_the_confirmation() {
        let Ok(session) = Session::spawn(
            Some(Box::new(NamedEngine("whisper-base-en"))),
            Box::new(NoopTyper),
            Triggers::default(),
            None,
            None,
        ) else {
            panic!("could not start session");
        };
        assert_eq!(
            session.events.recv_timeout(Duration::from_secs(1)),
            Ok(CoreEvent::State(SessionState::Idle))
        );
        session.send(Command::UnloadModel);
        assert_eq!(
            session.events.recv_timeout(Duration::from_secs(1)),
            Ok(CoreEvent::ModelUnloaded {
                name: "whisper-base-en".to_owned()
            })
        );
    }

    /// A fake draft backend: scripted hypotheses, remembers finals typed.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    struct ScriptedStream {
        steps: Vec<avoxado_core::Hypothesis>,
        next: usize,
    }

    #[cfg(all(feature = "mic", feature = "continuous"))]
    impl ScriptedStream {
        fn new(steps: Vec<avoxado_core::Hypothesis>) -> Self {
            Self { steps, next: 0 }
        }
    }

    #[cfg(all(feature = "mic", feature = "continuous"))]
    impl StreamingBackend for ScriptedStream {
        fn info(&self) -> &avoxado_core::ModelInfo {
            unreachable!("the draft path does not read model metadata");
        }
        fn capabilities(&self) -> avoxado_core::StreamCaps {
            avoxado_core::StreamCaps {
                true_streaming: true,
                word_ts: false,
                languages: vec!["en".to_owned()],
                sample_rate: 16_000,
            }
        }
        fn accept_pcm(&mut self, _: &[f32]) {}
        fn poll(&mut self) -> avoxado_core::Hypothesis {
            let step = self.steps.get(self.next).cloned().unwrap_or_default();
            self.next += 1;
            step
        }
        fn flush(&mut self) -> avoxado_core::Result<Option<String>> {
            Ok(Some("final words".to_owned()))
        }
        fn reset(&mut self) {}
    }

    /// The continuous pipeline surfaces the stabilized draft as
    /// `PartialDraft` (not the legacy raw `Partial`), and endpoint
    /// finals still take the typed path.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn draft_backend_emits_partial_draft_events() {
        use avoxado_core::Hypothesis;
        let mut controller = Controller::new(None, Box::new(NoopTyper), None, None);
        controller.stream = Some(Box::new(ScriptedStream::new(vec![
            Hypothesis {
                stable: Some("hello ".to_owned()),
                tentative: Some("wor".to_owned()),
                finals: vec![],
                is_final: false,
            },
            Hypothesis {
                stable: None,
                tentative: None,
                finals: vec!["hello world".to_owned()],
                is_final: true,
            },
        ])));
        let (tx, rx) = crossbeam_channel::unbounded();

        process_slice(&mut controller, &tx, &[0.0; DRAIN_FRAMES]);
        let mut events = rx.try_iter().collect::<Vec<_>>();
        assert!(
            matches!(
                events.as_slice(),
                [CoreEvent::PartialDraft { stable, tentative }] if stable == "hello " && tentative == "wor"
            ),
            "got {events:?}"
        );

        process_slice(&mut controller, &tx, &[0.0; DRAIN_FRAMES]);
        events = rx.try_iter().collect::<Vec<_>>();
        assert!(
            matches!(
                events.as_slice(),
                [CoreEvent::Final { text, .. }] if text == "hello world"
            ),
            "got {events:?}"
        );
        assert_eq!(controller.draft_polls, 2);

        // T5 commit boundaries: every typed final grows the planner's
        // committed prefix (ADR-0001 §1, monotonic).
        assert_eq!(controller.planner.committed(), "hello world");
        assert_eq!(controller.planner.tail(), "");
    }

    /// An offline engine standing in for whisper/Moonshine inside the
    /// windowed lane: every flush returns the same line and counts it.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    struct CountingOffline {
        decodes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        line: &'static str,
    }

    #[cfg(all(feature = "mic", feature = "continuous"))]
    impl Transcriber for CountingOffline {
        fn info(&self) -> &avoxado_core::ModelInfo {
            static INFO: std::sync::OnceLock<avoxado_core::ModelInfo> = std::sync::OnceLock::new();
            INFO.get_or_init(|| avoxado_core::ModelInfo {
                name: "counting".to_owned(),
                kind: avoxado_core::ModelKind::WhisperCpp,
                language: "en".to_owned(),
                path: std::path::PathBuf::new(),
                size_bytes: 1,
            })
        }
        fn push(&mut self, _: &[f32]) -> avoxado_core::Transcript {
            avoxado_core::Transcript::default()
        }
        fn flush(&mut self) -> avoxado_core::Result<Option<avoxado_core::Transcript>> {
            self.decodes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Some(avoxado_core::Transcript {
                finals: vec![self.line.to_owned()],
                partial: None,
            }))
        }
        fn wants_segments(&self) -> bool {
            false
        }
    }

    /// A VAD scripted per slice: each `process` pops the next event.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    struct ScriptedVad(std::collections::VecDeque<Option<avoxado_core::SegEvent>>);

    #[cfg(all(feature = "mic", feature = "continuous"))]
    impl avoxado_core::Segmenter for ScriptedVad {
        fn process(&mut self, _: &[f32]) -> Option<avoxado_core::SegEvent> {
            self.0.pop_front().flatten()
        }
    }

    /// A controller whose backend is the *real* windowed lane over a
    /// counting engine, with a recording typer in the append-only tier.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    struct Windowed {
        controller: Controller,
        decodes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        typed: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[cfg(all(feature = "mic", feature = "continuous"))]
    fn windowed(window_frames: usize, stride_frames: usize) -> Windowed {
        let decodes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let engine = CountingOffline {
            decodes: std::sync::Arc::clone(&decodes),
            line: "typed words",
        };
        let info = engine.info().clone();
        let lane = avoxado_draft::WindowedStream::with_params(
            info,
            Box::new(engine),
            window_frames,
            stride_frames,
        );
        let typed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let typer = ScriptedReviseTyper {
            log: std::sync::Arc::clone(&typed),
            fail_revise: false,
        };
        let mut controller = Controller::new(None, Box::new(typer), None, None);
        controller.stream = Some(Box::new(lane));
        Windowed {
            controller,
            decodes,
            typed,
        }
    }

    /// No VAD (a build without one, or the model not installed): a
    /// window that fills is typed as one final. Before this it was cut
    /// in half and the first half discarded — a long monologue lost
    /// everything said before the last window.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn windowed_lane_types_a_forced_split_without_a_vad() {
        let Windowed {
            mut controller,
            decodes,
            typed,
        } = windowed(1_000, 10_000);
        let (tx, rx) = crossbeam_channel::unbounded();
        process_slice(&mut controller, &tx, &[0.2; DRAIN_FRAMES]);
        assert!(
            rx.try_iter().next().is_none(),
            "below the cap: nothing to split"
        );
        // 1_024 frames: the 1_000-frame window has filled.
        process_slice(&mut controller, &tx, &[0.2; DRAIN_FRAMES]);
        let events = rx.try_iter().collect::<Vec<_>>();
        assert!(
            matches!(events.as_slice(), [CoreEvent::Final { text, .. }] if text == "typed words"),
            "got {events:?}"
        );
        assert_eq!(decodes.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(*typed.lock().unwrap(), ["type:typed words"]);
        // The final is committed: whatever comes next is a new segment.
        assert_eq!(controller.planner.committed(), "typed words");
    }

    /// The VAD drives the windowed lane's decode gate: SpeechEnd closes
    /// the segment and shuts it, so the silence after a sentence costs
    /// no decodes — and cannot be flushed as text — until speech returns.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn speech_end_shuts_the_windowed_lane_until_speech_returns() {
        use avoxado_core::SegEvent;
        let Windowed {
            mut controller,
            decodes,
            typed,
        } = windowed(400_000, 600);
        controller.segmenter = Some(Box::new(ScriptedVad(
            [
                Some(SegEvent::SpeechStart),
                None,
                Some(SegEvent::SpeechEnd { speech_ms: 1_024 }),
            ]
            .into_iter()
            .collect(),
        )));
        let (tx, rx) = crossbeam_channel::unbounded();

        // Two slices: the stride falls due on the second → one draft decode.
        process_slice(&mut controller, &tx, &[0.2; DRAIN_FRAMES]);
        process_slice(&mut controller, &tx, &[0.2; DRAIN_FRAMES]);
        assert_eq!(
            decodes.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the stride decode"
        );
        assert!(
            typed.lock().unwrap().is_empty(),
            "drafts are not typed in T5"
        );

        // SpeechEnd: the segment flushes (second decode) and is typed.
        process_slice(&mut controller, &tx, &[0.0; DRAIN_FRAMES]);
        assert_eq!(
            decodes.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "the segment flush"
        );
        assert_eq!(controller.planner.committed(), "typed words");

        // Silence from here on: the stride falls due twice more, and no
        // decode runs and nothing is announced.
        for _ in 0..4 {
            process_slice(&mut controller, &tx, &[0.0; DRAIN_FRAMES]);
        }
        assert_eq!(
            decodes.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "silence is not decoded"
        );
        // Exactly the one sentence: nothing was announced after it.
        assert_eq!(
            rx.try_iter()
                .filter(|event| matches!(event, CoreEvent::Final { .. }))
                .count(),
            1
        );
    }

    /// Hand one slice to the controller exactly as the live loop does
    /// (`drain_audio`): meter the raw peak, buffer, then process.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    fn feed(controller: &mut Controller, tx: &crossbeam_channel::Sender<CoreEvent>, slice: &[f32]) {
        let mut scratch = slice.to_vec();
        controller.condition(&mut scratch);
        controller.buffer.extend_from_slice(&scratch);
        process_slice(controller, tx, &scratch);
    }

    /// Stopping mid-sentence types the unfinished tail — once. The VAD
    /// never closed the segment, so the stop's flush is what delivers it.
    /// This is the default configuration end to end: no refiner, no
    /// in-place correction, a sentence typed at its end.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn stopping_types_the_unfinished_tail_once() {
        use avoxado_core::SegEvent;
        let Windowed {
            mut controller,
            decodes,
            typed,
        } = windowed(400_000, 600);
        controller.segmenter = Some(Box::new(ScriptedVad(
            [Some(SegEvent::SpeechStart), None, None]
                .into_iter()
                .collect(),
        )));
        controller.state = SessionState::Listening;
        let (tx, rx) = crossbeam_channel::unbounded();
        for _ in 0..3 {
            feed(&mut controller, &tx, &[0.2; DRAIN_FRAMES]);
        }
        assert!(
            typed.lock().unwrap().is_empty(),
            "nothing is typed before the stop"
        );

        controller.stop(&tx);

        assert_eq!(*typed.lock().unwrap(), ["type:typed words"]);
        assert_eq!(controller.state, SessionState::Idle);
        let finals = rx
            .try_iter()
            .filter(|event| matches!(event, CoreEvent::Final { .. }))
            .count();
        assert_eq!(finals, 1);
        let _ = decodes;
    }

    /// Stopping during the pause after a sentence types nothing more:
    /// the VAD already closed the segment, and the silence since is not
    /// offered to the decoder — which would invent text for it.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn stopping_in_silence_after_a_sentence_types_nothing_more() {
        use avoxado_core::SegEvent;
        let Windowed {
            mut controller,
            decodes,
            typed,
        } = windowed(400_000, 600);
        controller.segmenter = Some(Box::new(ScriptedVad(
            [
                Some(SegEvent::SpeechStart),
                None,
                Some(SegEvent::SpeechEnd { speech_ms: 1_024 }),
            ]
            .into_iter()
            .collect(),
        )));
        controller.state = SessionState::Listening;
        let (tx, rx) = crossbeam_channel::unbounded();
        for _ in 0..2 {
            feed(&mut controller, &tx, &[0.2; DRAIN_FRAMES]);
        }
        // SpeechEnd: the sentence is typed.
        feed(&mut controller, &tx, &[0.0; DRAIN_FRAMES]);
        for _ in 0..3 {
            feed(&mut controller, &tx, &[0.0; DRAIN_FRAMES]);
        }

        controller.stop(&tx);

        assert_eq!(*typed.lock().unwrap(), ["type:typed words"]);
        assert_eq!(decodes.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(controller.state, SessionState::Idle);
        assert_eq!(
            rx.try_iter()
                .filter(|event| matches!(event, CoreEvent::Final { .. }))
                .count(),
            1
        );
    }

    /// Sentences typed one after another keep a word gap: engines trim
    /// their finals, so without one two sentences met as "world.How".
    /// The first sentence gets none, and neither does text after a
    /// newline or after CJK, which sets no spaces.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn typed_sentences_keep_a_word_gap() {
        let mut controller = Controller::new(None, Box::new(NoopTyper), None, None);
        assert_eq!(controller.with_word_gap("One."), "One.", "first sentence");
        controller.typed_tail_char = Some('.');
        assert_eq!(controller.with_word_gap("Two."), " Two.");
        assert_eq!(
            controller.with_word_gap("  spaced"),
            "  spaced",
            "text that brings its own gap"
        );
        controller.typed_tail_char = Some('\n');
        assert_eq!(controller.with_word_gap("Two."), "Two.", "after a newline");
        controller.typed_tail_char = Some('。');
        assert_eq!(
            controller.with_word_gap("再见"),
            "再见",
            "CJK sets no spaces"
        );
    }

    /// End to end in the default tier: two finals arrive in one poll and
    /// are typed with exactly one space between them, while the text
    /// announced to the GUI stays clean.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn two_finals_in_one_poll_are_typed_with_a_gap() {
        use avoxado_core::Hypothesis;
        let typed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut controller = Controller::new(
            None,
            Box::new(ScriptedReviseTyper {
                log: std::sync::Arc::clone(&typed),
                fail_revise: false,
            }),
            None,
            None,
        );
        controller.stream = Some(Box::new(ScriptedStream::new(vec![Hypothesis {
            stable: None,
            tentative: None,
            finals: vec!["Hello there.".to_owned(), "How are you.".to_owned()],
            is_final: true,
        }])));
        let (tx, rx) = crossbeam_channel::unbounded();
        process_slice(&mut controller, &tx, &[0.2; DRAIN_FRAMES]);
        assert_eq!(
            *typed.lock().unwrap(),
            ["type:Hello there.", "type: How are you."]
        );
        assert_eq!(controller.planner.committed(), "Hello there. How are you.");
        let announced: Vec<String> = rx
            .try_iter()
            .filter_map(|event| match event {
                CoreEvent::Final { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(announced, ["Hello there.", "How are you."]);
    }

    /// The revision tier agrees with the append-only one: a new
    /// segment's drafts and its final both open with the word gap its
    /// predecessor needs.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn revision_opens_a_new_segment_with_the_same_gap() {
        use avoxado_core::Hypothesis;
        let typed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut controller = Controller::new(
            None,
            Box::new(ScriptedReviseTyper {
                log: std::sync::Arc::clone(&typed),
                fail_revise: false,
            }),
            None,
            None,
        );
        controller.revision_enabled = true;
        let (_activity_tx, activity_rx) = crossbeam_channel::bounded(16);
        controller.activity = Some(activity_rx);
        // Shaped like the real backends' output: a draft step carries
        // text and no finals, a final step carries finals and no draft.
        let hypothesis = |stable: Option<&str>, finals: Vec<String>| {
            let is_final = !finals.is_empty();
            Hypothesis {
                stable: stable.map(str::to_owned),
                tentative: None,
                finals,
                is_final,
            }
        };
        controller.stream = Some(Box::new(ScriptedStream::new(vec![
            // First sentence: its draft, then its final.
            hypothesis(Some("One tw"), vec![]),
            hypothesis(None, vec!["One two.".to_owned()]),
            // Second sentence: its draft, then its final.
            hypothesis(Some("Thre"), vec![]),
            hypothesis(None, vec!["Three four.".to_owned()]),
        ])));
        let (tx, _rx) = crossbeam_channel::unbounded();
        for _ in 0..4 {
            process_slice(&mut controller, &tx, &[0.2; DRAIN_FRAMES]);
        }
        assert_eq!(
            *typed.lock().unwrap(),
            [
                "revise:+One tw",
                "revise:+o.",
                "revise:+ Thre",
                "revise:+e four.",
            ]
        );
        assert_eq!(controller.planner.committed(), "One two. Three four.");
    }

    /// A session can start when a model sits in EITHER slot. Under the
    /// pipeline a model lives in `stream` alone — an engine-only check
    /// once refused to start every live session.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn a_model_in_the_pipeline_slot_counts_as_loaded() {
        let mut controller = Controller::new(None, Box::new(NoopTyper), None, None);
        assert!(!controller.has_active_model(), "nothing loaded");
        controller.stream = Some(Box::new(ScriptedStream::new(Vec::new())));
        assert!(controller.has_active_model(), "pipeline slot alone");
        controller.stream = None;
        controller.engine = Some(Box::new(NamedEngine("whisper-base-en")));
        assert!(controller.has_active_model(), "legacy slot alone");
    }

    /// Slotting: with the pipeline on, exactly the kinds that have a
    /// draft backend leave the legacy engine; with it off, none do.
    #[cfg(feature = "continuous")]
    #[test]
    fn only_draft_capable_kinds_take_the_pipeline_slot() {
        use avoxado_core::ModelKind;
        assert!(
            uses_draft_slot(true, ModelKind::WhisperCpp),
            "whisper rides the windowed lane"
        );
        #[cfg(feature = "sherpa")]
        for kind in [ModelKind::StreamingZipformer, ModelKind::MoonshineOnnx] {
            assert!(uses_draft_slot(true, kind), "{kind:?} has a draft backend");
            assert!(
                !uses_draft_slot(false, kind),
                "{kind:?} with the pipeline off"
            );
        }
        for kind in [
            ModelKind::OfflineTransducer,
            ModelKind::SenseVoice,
            ModelKind::WhisperOnnx,
            ModelKind::Vad,
        ] {
            assert!(!uses_draft_slot(true, kind), "{kind:?} stays legacy");
        }
        assert!(
            !uses_draft_slot(false, ModelKind::WhisperCpp),
            "whisper with the pipeline off"
        );
    }

    /// A typer that records both injection routes and can fail revises.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    struct ScriptedReviseTyper {
        log: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        fail_revise: bool,
    }

    #[cfg(all(feature = "mic", feature = "continuous"))]
    impl Typer for ScriptedReviseTyper {
        fn type_text(&mut self, text: &str) -> avoxado_core::Result<()> {
            self.log.lock().unwrap().push(format!("type:{text}"));
            Ok(())
        }
        fn tap(&mut self, _: avoxado_core::SynthKey) -> avoxado_core::Result<()> {
            Ok(())
        }
        fn revise(&mut self, delete_tail: &str, insert: &str) -> avoxado_core::Result<()> {
            if self.fail_revise {
                return Err(avoxado_core::Error::Model("scripted failure".to_owned()));
            }
            self.log
                .lock()
                .unwrap()
                .push(format!("revise:{delete_tail}+{insert}"));
            Ok(())
        }
    }

    /// The revision tier: partials rewrite the tail through `revise`
    /// (never type_text), finals fold through `finalize`, and a human
    /// keystroke freezes the tail and drops the session to append-only.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn revision_revises_freezes_on_human_input() {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut controller = Controller::new(
            None,
            Box::new(ScriptedReviseTyper {
                log: std::sync::Arc::clone(&log),
                fail_revise: false,
            }),
            None,
            None,
        );
        controller.revision_enabled = true;
        let (activity_tx, activity_rx) = crossbeam_channel::bounded(16);
        controller.activity = Some(activity_rx);
        controller.stream = Some(Box::new(ScriptedStream::new(vec![
            avoxado_core::Hypothesis {
                stable: Some("hello ".to_owned()),
                tentative: Some("wor".to_owned()),
                finals: vec![],
                is_final: false,
            },
            avoxado_core::Hypothesis {
                stable: Some("hello ".to_owned()),
                tentative: Some("world".to_owned()),
                finals: vec![],
                is_final: false,
            },
            avoxado_core::Hypothesis {
                stable: None,
                tentative: None,
                // The endpoint final differs from the displayed tail
                // (a period landed): exercises the Finalize path.
                finals: vec!["hello world.".to_owned()],
                is_final: true,
            },
        ])));
        let (tx, _rx) = crossbeam_channel::unbounded();

        // First hypothesis: the whole tail is new text (0 backspaces).
        process_slice(&mut controller, &tx, &[0.0; DRAIN_FRAMES]);
        // Second: pure growth — 0 backspaces, insert the divergence.
        process_slice(&mut controller, &tx, &[0.0; DRAIN_FRAMES]);

        let entries = log.lock().unwrap().clone();
        assert!(
            !entries.iter().any(|e| e.starts_with("type:")),
            "revision mode must not type_text partials: {entries:?}"
        );
        assert!(
            entries.contains(&"revise:+hello wor".to_owned()),
            "got {entries:?}"
        );
        assert!(
            entries.contains(&"revise:+ld".to_owned()),
            "got {entries:?}"
        );

        // The endpoint final differs from the displayed tail by the
        // period: one atomic Finalize (0 backspaces, "." typed).
        process_slice(&mut controller, &tx, &[0.0; DRAIN_FRAMES]);
        let entries = log.lock().unwrap().clone();
        assert!(entries.contains(&"revise:+.".to_owned()), "got {entries:?}");
        assert_eq!(controller.planner.committed(), "hello world.");
        assert_eq!(controller.planner.tail(), "");

        // A human keystroke freezes the tail and suspends revision.
        // (Nothing is in the tail here — it committed cleanly — so the
        // boundary just advances.)
        let _ = activity_tx.send(avoxado_keywatch::TriggerEvent { pressed: true });
        controller.on_human_input();
        assert!(!controller.revising());
        assert_eq!(controller.planner.committed(), "hello world.");
    }

    /// A failed revise suspends revision for the session (sticky) and
    /// later finals fall back to honest append-only typing.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn revision_failure_degrades_to_append_only() {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut controller = Controller::new(
            None,
            Box::new(ScriptedReviseTyper {
                log: std::sync::Arc::clone(&log),
                fail_revise: true,
            }),
            None,
            None,
        );
        controller.revision_enabled = true;
        let (_, activity_rx) = crossbeam_channel::bounded(16);
        controller.activity = Some(activity_rx);
        controller.stream = Some(Box::new(ScriptedStream::new(vec![
            avoxado_core::Hypothesis {
                stable: Some("hello ".to_owned()),
                tentative: Some("wor".to_owned()),
                finals: vec![],
                is_final: false,
            },
            avoxado_core::Hypothesis {
                stable: None,
                tentative: None,
                finals: vec!["hello world".to_owned()],
                is_final: true,
            },
        ])));
        let (tx, _rx) = crossbeam_channel::unbounded();

        // The first revise fails: sticky suspension + planner reset.
        process_slice(&mut controller, &tx, &[0.0; DRAIN_FRAMES]);
        assert!(!controller.revising());

        // The final now takes the T5 path: type_text, not revise.
        process_slice(&mut controller, &tx, &[0.0; DRAIN_FRAMES]);
        let entries = log.lock().unwrap().clone();
        assert!(
            entries.contains(&"type:hello world".to_owned()),
            "got {entries:?}"
        );
        assert!(
            !entries.iter().any(|e| e.starts_with("revise:")),
            "{entries:?}"
        );
    }

    /// A scripted Tier B refiner: each flush returns the next line.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    struct ScriptedRefiner(Vec<String>, usize);

    #[cfg(all(feature = "mic", feature = "continuous"))]
    impl Transcriber for ScriptedRefiner {
        fn info(&self) -> &avoxado_core::ModelInfo {
            unreachable!("the refiner path does not read model metadata");
        }
        fn push(&mut self, _: &[f32]) -> avoxado_core::Transcript {
            avoxado_core::Transcript::default()
        }
        fn flush(&mut self) -> avoxado_core::Result<Option<avoxado_core::Transcript>> {
            let text = self.0.get(self.1).cloned();
            self.1 += 1;
            Ok(text.map(|text| avoxado_core::Transcript {
                finals: vec![text],
                partial: None,
            }))
        }
        fn wants_segments(&self) -> bool {
            false
        }
    }

    #[cfg(all(feature = "mic", feature = "continuous"))]
    fn refiner_controller(
        log: &std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        refiner_lines: &[&str],
        stream_finals: Vec<String>,
    ) -> Controller {
        let mut controller = Controller::new(
            None,
            Box::new(ScriptedReviseTyper {
                log: std::sync::Arc::clone(log),
                fail_revise: false,
            }),
            None,
            None,
        );
        controller.refiner = Some(Box::new(ScriptedRefiner(
            refiner_lines.iter().map(|s| (*s).to_owned()).collect(),
            0,
        )));
        controller.stream = Some(Box::new(ScriptedStream::new(vec![
            avoxado_core::Hypothesis {
                stable: None,
                tentative: None,
                finals: stream_finals,
                is_final: true,
            },
        ])));
        controller.segment_audio = vec![0.1; 1_000];
        controller
    }

    /// Tier B: a sane refiner final replaces the draft final.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn refiner_output_replaces_a_sane_draft() {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut controller =
            refiner_controller(&log, &["the accurate text"], vec!["the text".to_owned()]);
        let (tx, _rx) = crossbeam_channel::unbounded();

        finalize_segment(&mut controller, &tx);

        let entries = log.lock().unwrap().clone();
        assert!(
            entries.contains(&"type:the accurate text".to_owned())
                || entries.contains(&"revise:+the accurate text".to_owned()),
            "got {entries:?}"
        );
        // The segment audio became the carried left context.
        assert_eq!(controller.segment_audio.len(), 0);
        assert_eq!(controller.left_context.len(), 1_000);
    }

    /// A divergent refiner output (a fragment) loses to the draft.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn divergent_refiner_output_loses_to_the_draft() {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut controller =
            refiner_controller(&log, &["the"], vec!["the whole sentence".to_owned()]);
        let (tx, _rx) = crossbeam_channel::unbounded();

        finalize_segment(&mut controller, &tx);

        let entries = log.lock().unwrap().clone();
        assert!(
            entries.contains(&"type:final words".to_owned()),
            "draft final must win against a fragment: {entries:?}"
        );
        assert!(
            !entries.iter().any(|e| e.ends_with("the")),
            "fragment must not be typed: {entries:?}"
        );
    }

    /// An empty refiner output keeps the draft final.
    #[cfg(all(feature = "mic", feature = "continuous"))]
    #[test]
    fn empty_refiner_output_keeps_the_draft() {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut controller = refiner_controller(&log, &[""], vec!["unused".to_owned()]);
        let (tx, _rx) = crossbeam_channel::unbounded();

        finalize_segment(&mut controller, &tx);

        let entries = log.lock().unwrap().clone();
        assert!(
            entries.contains(&"type:final words".to_owned()),
            "empty refiner output keeps the draft: {entries:?}"
        );
    }

    /// A typer that remembers what it was asked to type.
    #[cfg(feature = "mic")]
    struct RecordingTyper(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

    #[cfg(feature = "mic")]
    impl Typer for RecordingTyper {
        fn type_text(&mut self, text: &str) -> avoxado_core::Result<()> {
            self.0.lock().unwrap().push(text.to_owned());
            Ok(())
        }

        fn tap(&mut self, _: avoxado_core::SynthKey) -> avoxado_core::Result<()> {
            Ok(())
        }
    }

    /// An engine that always recognizes the same words.
    #[cfg(feature = "mic")]
    struct Says(&'static str);

    #[cfg(feature = "mic")]
    impl Transcriber for Says {
        fn info(&self) -> &avoxado_core::ModelInfo {
            unreachable!("the session stop path does not read model metadata");
        }
        fn push(&mut self, _: &[f32]) -> avoxado_core::Transcript {
            avoxado_core::Transcript::default()
        }
        fn flush(&mut self) -> avoxado_core::Result<Option<avoxado_core::Transcript>> {
            Ok(Some(avoxado_core::Transcript {
                finals: vec![self.0.to_owned()],
                partial: None,
            }))
        }
        fn wants_segments(&self) -> bool {
            false
        }
    }

    #[cfg(feature = "mic")]
    #[test]
    fn gain_cannot_hide_a_dead_microphone() {
        // Invariant 20: the silence guard reads the raw signal. A quiet
        // signal lifted past the threshold by gain must still report silence.
        let typed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut controller = Controller::new(
            Some(Box::new(Says(""))),
            Box::new(RecordingTyper(std::sync::Arc::clone(&typed))),
            None,
            None,
        );
        controller.audio = vec![Box::new(crate::plugins::audio_cleanup::Processor::new(
            false, 4.0,
        ))];

        // Below the threshold raw (0.006), well above it after 4x gain.
        let mut chunk = vec![0.004f32; MIN_SILENCE_SAMPLES];
        controller.condition(&mut chunk);
        assert!(chunk[0] > NO_SIGNAL_PEAK, "the processor did lift it");
        controller.buffer = chunk;

        let (tx, rx) = crossbeam_channel::unbounded();
        controller.state = SessionState::Listening;
        controller.stop(&tx);
        let events: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            events,
            [
                CoreEvent::State(SessionState::Closing),
                CoreEvent::MicSilent {
                    device: "default".to_owned()
                },
                CoreEvent::State(SessionState::Idle),
            ]
        );
    }

    #[cfg(feature = "mic")]
    #[test]
    fn text_processors_run_before_the_final_text_leaves_the_controller() {
        // Invariant 29: what is announced is what is typed, and both have
        // been through every text processor.
        struct Upper;
        impl TextProcessor for Upper {
            fn process(&mut self, text: String) -> String {
                text.to_uppercase()
            }
        }
        let typed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut controller = Controller::new(
            Some(Box::new(Says("hello there"))),
            Box::new(RecordingTyper(std::sync::Arc::clone(&typed))),
            None,
            None,
        );
        controller.text = vec![Box::new(Upper)];
        controller.raw_peak = 0.2;
        controller.buffer = vec![0.2; MIN_SILENCE_SAMPLES];

        let (tx, rx) = crossbeam_channel::unbounded();
        controller.state = SessionState::Listening;
        controller.stop(&tx);
        let events: Vec<_> = rx.try_iter().collect();
        assert_eq!(events.len(), 3, "closing, the final text, idle");
        assert!(matches!(
            events[1],
            CoreEvent::Final { ref text, .. } if text == "HELLO THERE"
        ));
        assert_eq!(*typed.lock().unwrap(), ["HELLO THERE"]);
    }
}
