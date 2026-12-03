// SPDX-License-Identifier: AGPL-3.0-or-later
//! Switchboard — the daemon's control surface.
//!
//! A local socket speaking versioned JSON-Lines. Socket bind == single
//! instance. This is how trigger keys work **without any privileges**: a
//! user binds a key in their compositor's settings (a normal, user-level
//! action) to `avoxado start` / `avoxado stop`, which talk to the daemon
//! over this socket — no `input` group, no udev, no sudo.
//!
//! Wire protocol v1 (request → response; optional event stream):
//!
//! ```text
//! → {"v":1,"op":"hello"}           ← {"v":1,"ok":true,"data":{...}}
//! → {"v":1,"op":"status"}
//! → {"v":1,"op":"session-start"}
//! → {"v":1,"op":"session-stop"}
//! → {"v":1,"op":"subscribe"}       ← events: {"v":1,"ev":"final","text":"..."}
//! ```
//!
//! The current transport uses the Unix-domain socket API on Unix targets.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

use avoxado_core::{ControllerCommand, CoreEvent};

/// Errors from the switchboard.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Socket setup failed on the daemon side.
    #[error("switchboard: {0}")]
    Io(String),

    /// The daemon is not running (no socket).
    #[error("daemon not running (no socket at {0}) — start it with `avoxado` or `avoxado gui`")]
    NoDaemon(PathBuf),

    /// The daemon rejected or could not answer a request.
    #[error("daemon: {0}")]
    Daemon(String),
}

/// Convenient result alias for switchboard operations.
pub type Result<T> = std::result::Result<T, Error>;

/// A client request (v1).
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Request {
    /// Identify the daemon and get a capability snapshot.
    Hello,
    /// Current daemon/session snapshot.
    Status,
    /// Begin listening.
    SessionStart,
    /// Stop listening and finalize.
    SessionStop,
    /// Start if idle, stop if listening (single-key triggers).
    SessionToggle,
    /// Receive the daemon's event stream on this connection.
    Subscribe,
}

/// A response line (v1). `data` carries op-specific JSON.
#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    /// Protocol version.
    pub v: u32,
    /// Whether the op succeeded.
    pub ok: bool,
    /// Human-readable detail (errors, status text).
    pub message: Option<String>,
    /// Op-specific payload.
    pub data: Option<serde_json::Value>,
}

impl Response {
    fn ok(data: Option<serde_json::Value>) -> Self {
        Self {
            v: 1,
            ok: true,
            message: None,
            data,
        }
    }

    fn err(message: impl Into<String>) -> Self {
        Self {
            v: 1,
            ok: false,
            message: Some(message.into()),
            data: None,
        }
    }
}

/// An event streamed to subscribed clients (v1) — the wire form of the
/// session event vocabulary.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "ev", rename_all = "kebab-case")]
pub enum WireEvent {
    /// Session state changed.
    State {
        /// New state (idle/listening/closing).
        state: String,
    },
    /// Finalized utterance.
    Final {
        /// Text as typed.
        text: String,
        /// Recognition latency in ms (protocol v1 clients may omit it).
        #[serde(default)]
        latency_ms: u64,
    },
    /// Mic level sample.
    MicLevel {
        /// 0.0–1.0.
        level: f32,
    },
    /// Model became active.
    ModelReady {
        /// Model name.
        name: String,
    },
    /// Model failed to load.
    ModelFailed {
        /// Model name.
        name: String,
        /// Reason.
        reason: String,
    },
    /// Session-level failure (typer, capture…).
    Error {
        /// Message.
        message: String,
    },
}

/// Map a controller event onto the wire; uninteresting variants compress
/// to `None`.
pub fn to_wire(event: &CoreEvent) -> Option<WireEvent> {
    match event {
        CoreEvent::State(state) => Some(WireEvent::State {
            state: format!("{state:?}").to_lowercase(),
        }),
        CoreEvent::Final { text, latency_ms } => Some(WireEvent::Final {
            text: text.clone(),
            latency_ms: *latency_ms,
        }),
        CoreEvent::MicLevel { level } => Some(WireEvent::MicLevel { level: *level }),
        CoreEvent::ModelReady { name, .. } => Some(WireEvent::ModelReady { name: name.clone() }),
        CoreEvent::ModelFailed { name, reason } => Some(WireEvent::ModelFailed {
            name: name.clone(),
            reason: reason.clone(),
        }),
        CoreEvent::Error { message } => Some(WireEvent::Error {
            message: message.clone(),
        }),
        CoreEvent::MicSilent { device } => Some(WireEvent::Error {
            message: format!("no signal from microphone `{device}` — pick another in Settings"),
        }),
        CoreEvent::Partial { .. }
        // The draft split stays a GUI-side rendering concern for now;
        // the wire gains it when a streaming client needs it.
        | CoreEvent::PartialDraft { .. }
        | CoreEvent::ModelsChanged
        | CoreEvent::ModelLoading { .. }
        | CoreEvent::ModelUnloaded { .. } => None,
    }
}

/// Subscribers that receive forwarded controller events.
pub type Subscribers = Arc<Mutex<Vec<crossbeam_channel::Sender<CoreEvent>>>>;

/// Serve the control socket until the process exits. One thread per client;
/// `commands` carries session ops to the controller, and each subscribed
/// client gets a tap into `subscribers`.
pub fn serve(
    socket: PathBuf,
    commands: crossbeam_channel::Sender<ControllerCommand>,
    subscribers: Subscribers,
) -> Result<()> {
    // Stale socket from a crashed daemon: safe to remove (fresh bind).
    let _ = std::fs::remove_file(&socket);
    if let Some(parent) = socket.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::Io(e.to_string()))?;
    }
    let listener = UnixListener::bind(&socket).map_err(|e| Error::Io(e.to_string()))?;
    info!(socket = %socket.display(), "switchboard listening");

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let commands = commands.clone();
                let subscribers = Arc::clone(&subscribers);
                if std::thread::Builder::new()
                    .name("avoxado-client".to_owned())
                    .spawn(move || handle_client(stream, commands, subscribers))
                    .is_err()
                {
                    warn!("switchboard client thread could not spawn");
                }
            }
            Err(e) => warn!(error = %e, "switchboard accept failed"),
        }
    }
    Ok(())
}

fn handle_client(
    stream: UnixStream,
    commands: crossbeam_channel::Sender<ControllerCommand>,
    subscribers: Subscribers,
) {
    debug!("switchboard client connected");
    let reader_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(e) => {
            warn!(error = %e, "client stream clone failed");
            return;
        }
    };
    let mut writer = stream;
    let reader = BufReader::new(reader_stream);

    for line in reader.lines() {
        let line = match line {
            Ok(line) => line,
            Err(_) => return, // client hung up
        };
        if line.trim().is_empty() {
            continue;
        }
        let request: Request = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(e) => {
                let _ = write_response(&mut writer, &Response::err(format!("bad request: {e}")));
                continue;
            }
        };

        let response = match request {
            Request::Hello => Response::ok(Some(serde_json::json!({
                "daemon": env!("CARGO_PKG_VERSION"),
                "protocol": 1,
            }))),
            Request::Status => Response::ok(Some(serde_json::json!({
                "hint": "subscribe for live session events",
            }))),
            Request::SessionStart => send_command(&commands, ControllerCommand::StartSession),
            Request::SessionStop => send_command(&commands, ControllerCommand::StopSession),
            Request::SessionToggle => send_command(&commands, ControllerCommand::ToggleSession),
            Request::Subscribe => {
                // Wire this client's tap into the daemon-side fan-out.
                let (tx, rx) = crossbeam_channel::unbounded::<CoreEvent>();
                if let Ok(mut subs) = subscribers.lock() {
                    subs.push(tx);
                }
                let _ = write_response(
                    &mut writer,
                    &Response::ok(Some(serde_json::json!({ "stream": "events" }))),
                );
                stream_events(rx, writer);
                return; // this connection is now the event stream
            }
        };
        let _ = write_response(&mut writer, &response);
    }
}

fn send_command(
    commands: &crossbeam_channel::Sender<ControllerCommand>,
    command: ControllerCommand,
) -> Response {
    match commands.send(command) {
        Ok(()) => Response::ok(None),
        Err(e) => Response::err(format!("controller unavailable: {e}")),
    }
}

/// Forward controller events to this client until either side stops.
fn stream_events(receiver: crossbeam_channel::Receiver<CoreEvent>, mut writer: UnixStream) {
    while let Ok(event) = receiver.recv() {
        let Some(wire) = to_wire(&event) else {
            continue;
        };
        let line = match serde_json::to_string(&WireEnvelope { v: 1, event: &wire }) {
            Ok(line) => line,
            Err(_) => return,
        };
        if writeln!(writer, "{line}").is_err() {
            return; // client gone
        }
    }
}

/// Event envelope carrying the protocol version.
#[derive(Serialize)]
struct WireEnvelope<'a> {
    v: u32,
    #[serde(flatten)]
    event: &'a WireEvent,
}

fn write_response(writer: &mut UnixStream, response: &Response) -> std::io::Result<()> {
    let json =
        serde_json::to_string(response).unwrap_or_else(|_| "{\"v\":1,\"ok\":false}".to_owned());
    writeln!(writer, "{json}")
}

/// Client side: connect and perform one request/response round trip.
pub fn call(socket: &Path, request: &Request) -> Result<Response> {
    let mut stream =
        UnixStream::connect(socket).map_err(|_| Error::NoDaemon(socket.to_path_buf()))?;
    let line = serde_json::to_string(request).map_err(|e| Error::Io(e.to_string()))?;
    writeln!(stream, "{line}").map_err(|e| Error::Io(e.to_string()))?;
    let mut reader = BufReader::new(stream);
    let mut response_line = String::new();
    reader
        .read_line(&mut response_line)
        .map_err(|e| Error::Io(e.to_string()))?;
    serde_json::from_str(&response_line).map_err(|e| Error::Io(format!("bad response: {e}")))
}

/// Bridge switchboard failures into the shared error vocabulary.
impl From<Error> for avoxado_core::Error {
    fn from(error: Error) -> Self {
        Self::Model(error.to_string())
    }
}
