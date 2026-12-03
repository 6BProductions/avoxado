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
    /// True once a streaming engine emitted (and typed) an endpoint-
    /// closed final during this session: a clean stop then needs no
    /// "nothing recognized" error even if the tail flush is empty.
    streamed_any: bool,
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
            streamed_any: false,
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
            streamed_any: false,
            capture_placeholder: (),
        }
    }

    /// Begin a session: open capture, reset the buffer.
    #[cfg(feature = "mic")]
    fn start(&mut self, events: &crossbeam_channel::Sender<CoreEvent>) {
        if self.state == SessionState::Listening {
            return;
        }
        if self.engine.is_none() {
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
        // A new utterance begins: every processor starts from rest, and the
        // guard measures this session alone.
        self.raw_peak = 0.0;
        for processor in &mut self.audio {
            processor.reset();
        }
        self.streamed_any = false;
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
            let recognized = match self.engine.as_mut() {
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
            };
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
                    if let Err(e) = self.typer.type_text(&text) {
                        let _ = events.send(CoreEvent::Error {
                            message: format!("typing failed: {e}"),
                        });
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

    /// Swap the active engine (already-built instance).
    fn swap_engine(&mut self, engine: Box<dyn Transcriber>) {
        self.engine = Some(engine);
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
    let _ = events.send(CoreEvent::State(SessionState::Idle));

    loop {
        // Build the select set: commands always, trigger when present.
        let mut select = crossbeam_channel::Select::new();
        let cmd_op = select.recv(&commands);
        let trigger_op = trigger.as_ref().map(|t| select.recv(t));
        let toggle_op = toggle.as_ref().map(|t| select.recv(t));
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
                    match build_engine(&record) {
                        Ok(engine) => {
                            controller.swap_engine(engine);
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
                Ok(Command::UnloadModel) => {
                    // A live session would keep streaming into a dead
                    // engine, and held files would break deletion on
                    // platforms that lock open files. Stop, then drop.
                    if controller.state != SessionState::Idle {
                        controller.stop(&events);
                    }
                    let name = controller
                        .engine
                        .as_ref()
                        .map(|engine| engine.info().name.clone())
                        .unwrap_or_default();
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
                Ok(Command::PauseSession) => controller.pause(&events),
                Ok(Command::ResumeSession) => controller.resume(&events),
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
        // Streaming engines eat audio incrementally: forward the slice,
        // surface the live hypothesis, and TYPE endpoint-closed sentences
        // the moment they finalize (mid-hold segments must not wait for the
        // stop button).
        if let Some(engine) = controller.engine.as_mut()
            && engine.is_streaming()
        {
            let out = engine.push(&scratch[..n]);
            if let Some(text) = out.partial {
                let _ = events.send(CoreEvent::Partial { text });
            }
            for text in out.finals {
                controller.streamed_any = true;
                // The same text processors as the stop path, so streamed text is
                // announced and typed in the same shape.
                let text = controller.refine(text);
                // A processor can empty an utterance, for instance one made of
                // fillers alone. There is then nothing to announce or type.
                if text.is_empty() {
                    continue;
                }
                let _ = events.send(CoreEvent::Final {
                    text: text.clone(),
                    latency_ms: 0,
                });
                if let Err(e) = controller.typer.type_text(&text) {
                    let _ = events.send(CoreEvent::Error {
                        message: format!("typing failed: {e}"),
                    });
                }
            }
        }
    }
    if received {
        let _ = events.send(CoreEvent::MicLevel {
            level: level_of(&controller.buffer),
        });
    }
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

/// Build a [`Transcriber`] for a registry record: whisper GGML via the
/// statically embedded whisper.cpp, ONNX (offline transducer, SenseVoice)
/// via the statically linked sherpa-onnx. Streaming zipformer and VAD
/// kinds arrive with the streaming burst.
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
