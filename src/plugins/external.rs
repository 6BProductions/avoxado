// SPDX-License-Identifier: AGPL-3.0-or-later
//! Plug-ins brought by the user ("bring your own module"): the host side of
//! the contract that [`avoxado_core::plugin_external`] declares.
//!
//! A discovered plug-in is a folder with a `plugin.toml` and an executable.
//! The executable is spawned as its own process and speaks a small JSON
//! protocol over its standard streams — one JSON document per line, like a
//! language server. It answers `init` with `ready`, then rewrites what it
//! declared it provides: `audio` chunks in the capture path, `text` before
//! it is typed. Its standard error lands in the log.
//!
//! Running apart from the app is the point: a plug-in that crashes, hangs or
//! answers nonsense costs at most one request, and dictation carries on with
//! the input untouched. The invariant every processor binds (text it cannot
//! improve goes out unchanged) doubles as the failure rule.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use avoxado_core::{
    AudioProcessor, BrokenPlugin, Discovered, ExternalManifest, PluginId, PluginManifest,
    PluginSettings, SettingKind, SettingSpec, SettingValue, TextProcessor,
};

#[cfg(feature = "gui")]
use crate::gui::theme::Theme;
#[cfg(feature = "gui")]
use crate::gui::widgets;
#[cfg(feature = "gui")]
use eframe::egui;

use super::{Context, Plugin};

/// The protocol version this host speaks. Sent with `init`; a plug-in that
/// cannot honor it says so with an `error` and is reported, not run.
const PROTOCOL: u32 = 1;

/// How long the plug-in may take to answer `init`: a script interpreter
/// starting up fits comfortably.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the plug-in may hold one audio chunk. Capture chunks are a few
/// milliseconds of sound; anything longer starves the pipeline anyway.
const AUDIO_TIMEOUT: Duration = Duration::from_secs(1);
/// How long the plug-in may hold one utterance of text.
const TEXT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a `reset` may take: it is housekeeping, best-effort.
const RESET_TIMEOUT: Duration = Duration::from_millis(300);
/// How long a plug-in process gets to exit on its own before it is killed.
const GRACE: Duration = Duration::from_millis(500);
/// Consecutive failed requests after which the processor stops restarting
/// the plug-in, until it is built again (a settings change rebuilds the
/// pipeline). Without this latch, a broken plug-in would be respawned on
/// every audio chunk.
const FAILURE_LIMIT: u32 = 3;
/// Longest line read from a plug-in. A second of audio as JSON is a few
/// hundred kilobytes; anything near this bound is a broken plug-in, and
/// reading further would only spend memory on it.
const MAX_LINE: u64 = 8 * 1024 * 1024;

/// The stored state of a plug-in's switch: on unless the user has switched
/// it off. A brought plug-in starts switched on.
fn enabled_state(settings: &PluginSettings, id: &str) -> bool {
    match settings.setting(id, "enabled") {
        Some(SettingValue::Bool(on)) => on,
        _ => true,
    }
}

/// Map a stored setting value onto the wire format.
fn json_of(value: SettingValue) -> serde_json::Value {
    match value {
        SettingValue::Bool(value) => value.into(),
        SettingValue::Int(value) => value.into(),
        SettingValue::Float(value) => value.into(),
        SettingValue::Text(value) => value.into(),
    }
}

/// Whether a stored value fits the setting kind it is stored under. A value
/// that does not (it was written when the plug-in declared something else)
/// reads as unset: the declared default applies.
fn fits(kind: &SettingKind, value: &SettingValue) -> bool {
    match kind {
        SettingKind::Bool => matches!(value, SettingValue::Bool(_)),
        SettingKind::Int { .. } => matches!(value, SettingValue::Int(_)),
        SettingKind::Float { .. } => value.as_float().is_some(),
        SettingKind::Text => matches!(value, SettingValue::Text(_)),
        SettingKind::Enum { options } => {
            matches!(value, SettingValue::Text(text) if options.contains(text))
        }
    }
}

/// The value a setting row opens on when nothing usable is stored.
fn default_of(spec: &SettingSpec) -> SettingValue {
    match &spec.kind {
        // A float setting's declared default may be a whole number.
        SettingKind::Float { .. } => SettingValue::Float(spec.default.as_float().unwrap_or(0.0)),
        _ => spec.default.clone(),
    }
}

/// One plug-in brought by the user, as the registry sees it.
pub(crate) struct ExternalPlugin {
    /// The manifest the trait speaks, built once from what was discovered.
    manifest: PluginManifest,
    /// The rest of what the folder declared.
    external: ExternalManifest,
    /// The plug-in's own folder: the process's working directory and the
    /// `AVOXADO_PLUGIN_DIR` it can use to find sibling files.
    dir: PathBuf,
    /// The last failure this plug-in's processors saw, if any. Shared with
    /// them so the card on the Plug-ins tab can show it.
    status: Arc<Mutex<Option<String>>>,
}

impl ExternalPlugin {
    /// Present a discovered plug-in to the registry.
    pub(crate) fn load(manifest: ExternalManifest, plugins_dir: &Path) -> Self {
        let dir = plugins_dir.join(&manifest.id);
        Self {
            manifest: PluginManifest {
                id: PluginId(manifest.id.clone()),
                name: manifest.name.clone(),
                blurb: manifest.blurb.clone(),
                premium: manifest.premium,
            },
            external: manifest,
            dir,
            status: Arc::new(Mutex::new(None)),
        }
    }

    /// The settings the plug-in declared, in draw order.
    pub(crate) fn schema(&self) -> &[SettingSpec] {
        &self.external.settings
    }

    /// The plug-in's declared version, if it gave one.
    pub(crate) fn version(&self) -> Option<&str> {
        self.external.version.as_deref()
    }

    /// The last failure its processors saw, if any.
    pub(crate) fn status(&self) -> Option<String> {
        self.status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// The plug-in's settings, as its process receives them at `init`: the
    /// host-owned switch beside every declared setting, each the stored
    /// value or the declared default.
    fn init_params(&self, settings: &PluginSettings, context: &Context<'_>) -> InitParams {
        let id = self.manifest.id.as_str();
        let mut json = serde_json::Map::new();
        json.insert("enabled".to_owned(), enabled_state(settings, id).into());
        for spec in &self.external.settings {
            let value = settings
                .setting(id, &spec.key)
                .filter(|value| fits(&spec.kind, value))
                .unwrap_or_else(|| default_of(spec));
            json.insert(spec.key.clone(), json_of(value));
        }
        InitParams {
            settings: json,
            language: context.language.map(str::to_owned),
            models_dir: context.models_dir.to_string_lossy().into_owned(),
        }
    }
}

impl Plugin for ExternalPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    fn audio_processor(&self, settings: &PluginSettings) -> Option<Box<dyn AudioProcessor>> {
        let id = self.manifest.id.as_str();
        if !self.external.provides.audio || !enabled_state(settings, id) {
            return None;
        }
        Some(Box::new(SubprocessAudio {
            remote: Arc::new(Mutex::new(Remote::new(
                self.dir.join(&self.external.entry),
                self.dir.clone(),
                // The audio lane has no `Context` of its own: the capture
                // path runs before any model is known to it.
                InitParams::default(),
                Arc::clone(&self.status),
            ))),
        }))
    }

    fn text_processor(
        &self,
        settings: &PluginSettings,
        context: &Context<'_>,
    ) -> Option<Box<dyn TextProcessor>> {
        let id = self.manifest.id.as_str();
        if !self.external.provides.text || !enabled_state(settings, id) {
            return None;
        }
        Some(Box::new(SubprocessText {
            remote: Arc::new(Mutex::new(Remote::new(
                self.dir.join(&self.external.entry),
                self.dir.clone(),
                self.init_params(settings, context),
                Arc::clone(&self.status),
            ))),
        }))
    }

    fn enabled(&self, settings: &PluginSettings) -> Option<bool> {
        Some(enabled_state(settings, self.manifest.id.as_str()))
    }

    fn set_enabled(&self, settings: &mut PluginSettings, on: bool) {
        settings.set_setting(self.manifest.id.as_str(), "enabled", SettingValue::Bool(on));
    }

    fn external(&self) -> Option<&ExternalPlugin> {
        Some(self)
    }
}

/// Everything a plug-in process is told once, when it starts.
#[derive(Debug, Default, Clone)]
struct InitParams {
    /// The settings the plug-in declared, with the host's switch.
    settings: serde_json::Map<String, serde_json::Value>,
    /// The language of the active model, when one is active.
    language: Option<String>,
    /// Where models are installed, in case the plug-in brings its own.
    models_dir: String,
}

/// One request from host to plug-in.
#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request<'a> {
    /// Start the conversation.
    Init {
        protocol: u32,
        settings: serde_json::Map<String, serde_json::Value>,
        context: ContextMessage<'a>,
    },
    /// Rewrite one capture chunk: f32, 16 kHz, mono.
    Audio { samples: &'a [f32] },
    /// Rewrite one utterance before it is typed.
    Text { text: &'a str },
    /// Forget any carried state: a new session began.
    Reset,
}

/// The environment the host passes with `init`.
#[derive(Serialize)]
struct ContextMessage<'a> {
    language: Option<&'a str>,
    models_dir: &'a str,
}

/// One reply from plug-in to host.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Reply {
    /// The plug-in understood `init` and will answer its lane's requests.
    Ready,
    /// The rewritten chunk.
    Audio { samples: Vec<f32> },
    /// The rewritten utterance.
    Text { text: String },
    /// Done (the answer to `reset`).
    Ok,
    /// The plug-in could not do what was asked.
    Error { message: String },
    /// A note for the log, sent any time.
    Log { message: String },
}

/// One live plug-in process and the threads that feed it.
///
/// The conversation is strictly one request, one reply (lockstep), so no
/// queue of unanswered work can build up. Each direction runs in its own
/// thread so a plug-in that stops reading or writing can cost a timeout,
/// never a stall of the thread that called the processor.
struct Connection {
    /// Lines to send. Dropping it ends the request stream, which is how
    /// the plug-in is told to go.
    requests: crossbeam_channel::Sender<String>,
    /// Replies as raw lines, with IO errors in place of lines.
    replies: crossbeam_channel::Receiver<std::io::Result<String>>,
    /// Taken by the reaper on drop; `None` afterwards.
    child: Option<std::process::Child>,
}

impl Connection {
    /// Start the plug-in process and its feeder threads.
    fn spawn(entry: &Path, dir: &Path) -> std::io::Result<Self> {
        let mut command = spawn_command(entry);
        command
            .current_dir(dir)
            .env("AVOXADO_PLUGIN_DIR", dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = command.spawn()?;
        let stdin = child.stdin.take().ok_or_else(not_piped)?;
        let stdout = child.stdout.take().ok_or_else(not_piped)?;
        let stderr = child.stderr.take().ok_or_else(not_piped)?;

        let (requests, requests_in) = crossbeam_channel::bounded::<String>(4);
        let (replies_in, replies) = crossbeam_channel::bounded::<std::io::Result<String>>(4);

        // Writer: one line per request. A plug-in that has stopped reading
        // eventually fills the pipe; the bounded channel then refuses new
        // requests and the request times out, instead of this thread
        // blocking forever inside a write.
        std::thread::spawn(move || {
            let mut stdin = stdin;
            for line in requests_in {
                if writeln!(stdin, "{line}")
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
        });

        // Reader: raw lines, capped so a plug-in that never ends a line
        // cannot spend unbounded memory.
        std::thread::spawn(move || {
            let mut reader = std::io::BufReader::new(stdout);
            loop {
                let line = match read_line_capped(&mut reader, MAX_LINE) {
                    Ok(Some(line)) => Ok(line),
                    Ok(None) => break,
                    Err(error) => Err(error),
                };
                if replies_in.send(line).is_err() {
                    break;
                }
            }
        });

        // Standard error: straight into the log, where a plug-in author can
        // find it.
        std::thread::spawn(move || {
            let reader = std::io::BufReader::new(stderr);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                debug!(target: "plugin", "{line}");
            }
        });

        Ok(Self {
            requests,
            replies,
            child: Some(child),
        })
    }

    /// Send one request line. Refuses rather than blocks: a full queue means
    /// the plug-in has stopped keeping up, which the timeout will report.
    fn send(&self, request: &Request<'_>) -> Result<(), String> {
        let line = serde_json::to_string(request)
            .map_err(|error| format!("the request could not be written: {error}"))?;
        self.requests
            .try_send(line)
            .map_err(|_| "the plug-in is not reading its requests".to_owned())
    }

    /// Await the next answering reply, reading past log notes. The reply is
    /// type-checked against this version's protocol; anything else is a
    /// failure of the plug-in, reported with what it actually sent.
    fn await_reply(&mut self, timeout: Duration) -> Result<Reply, String> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let line = self
                .replies
                .recv_timeout(remaining)
                .map_err(|error| match error {
                    crossbeam_channel::RecvTimeoutError::Timeout => {
                        "the plug-in did not answer in time".to_owned()
                    }
                    crossbeam_channel::RecvTimeoutError::Disconnected => {
                        "the plug-in exited before answering".to_owned()
                    }
                })?
                .map_err(|error| format!("the plug-in stopped answering: {error}"))?;
            let reply: Reply = serde_json::from_str(&line).map_err(|_| {
                let shown: String = line.chars().take(200).collect();
                format!("the plug-in sent something this version does not understand: {shown}")
            })?;
            match reply {
                Reply::Log { message } => debug!(target: "plugin", "{message}"),
                reply => return Ok(reply),
            }
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Dropping the channel ends the writer thread, which ends the
        // request stream — the plug-in's cue to exit. The reaper closes
        // down anything that misses the cue. (`kill` on an already-exited
        // child is a harmless no-op; `wait` reaps it.)
        if let Some(child) = self.child.take() {
            std::thread::spawn(move || {
                std::thread::sleep(GRACE);
                let mut child = child;
                let _ = child.kill();
                let _ = child.wait();
            });
        }
    }
}

/// How the entry point is launched. On Windows, `.bat`/`.cmd` files are
/// shell scripts: they go through `cmd`, everything else directly.
fn spawn_command(entry: &Path) -> std::process::Command {
    #[cfg(windows)]
    {
        let shelled = entry
            .extension()
            .map(|extension| {
                extension.eq_ignore_ascii_case("bat") || extension.eq_ignore_ascii_case("cmd")
            })
            .unwrap_or(false);
        if shelled {
            let mut command = std::process::Command::new("cmd");
            command.arg("/C").arg(entry);
            return command;
        }
    }
    std::process::Command::new(entry)
}

fn not_piped() -> std::io::Error {
    std::io::Error::other("a standard stream was not captured")
}

/// Read one line up to `cap` bytes, without the trailing newline. `Ok(None)`
/// is a clean end of stream; a line past the cap is an error.
fn read_line_capped(reader: &mut impl BufRead, cap: u64) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            // End of stream. A partial line is a plug-in dying mid-sentence.
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(std::io::Error::other("the stream ended mid-line"))
            };
        }
        match available.iter().position(|byte| *byte == b'\n') {
            Some(end) => {
                line.extend_from_slice(&available[..end]);
                reader.consume(end + 1);
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            None => {
                if line.len() as u64 + available.len() as u64 > cap {
                    return Err(std::io::Error::other("the reply is unreasonably long"));
                }
                let received = available.len();
                line.extend_from_slice(available);
                reader.consume(received);
            }
        }
    }
}

/// One processor's side of the conversation, across restarts of the process.
struct Remote {
    /// The absolute path of the executable to spawn.
    entry: PathBuf,
    /// The plug-in folder: the process's working directory.
    dir: PathBuf,
    /// What the process is told when it starts. Snapshotted when the
    /// processor was built; a settings change rebuilds the processor.
    init: InitParams,
    /// Shared with the plug-in's card on the Plug-ins tab.
    status: Arc<Mutex<Option<String>>>,
    /// The live process, when there is one.
    connection: Option<Connection>,
    /// Consecutive failed requests, driving the restart latch.
    failures: u32,
}

impl Remote {
    fn new(
        entry: PathBuf,
        dir: PathBuf,
        init: InitParams,
        status: Arc<Mutex<Option<String>>>,
    ) -> Self {
        Self {
            entry,
            dir,
            init,
            status,
            connection: None,
            failures: 0,
        }
    }

    /// One request, answered. A dead process gets one second chance per
    /// request; once the restart latch fills, the plug-in stays down until
    /// its processor is built again.
    fn request(&mut self, request: Request<'_>, timeout: Duration) -> Result<Reply, String> {
        match self.one_attempt(&request, timeout) {
            Ok(reply) => Ok(reply),
            Err(message) if self.failures < FAILURE_LIMIT => self
                .one_attempt(&request, timeout)
                .map_err(|more| format!("{message}; {more}")),
            Err(message) => Err(message),
        }
    }

    /// One attempt: connect if needed, send, await the answer. Any failure
    /// tears the connection down, so the next attempt starts a fresh
    /// process, and counts toward the latch.
    fn one_attempt(&mut self, request: &Request<'_>, timeout: Duration) -> Result<Reply, String> {
        let outcome = (|| {
            if self.connection.is_none() {
                if self.failures >= FAILURE_LIMIT {
                    return Err(
                        "the plug-in has failed too many times in a row; switch it off and on \
                         (or change any plug-in setting) to try again"
                            .to_owned(),
                    );
                }
                self.connect()?;
            }
            let Some(connection) = self.connection.as_mut() else {
                return Err("the plug-in process is not running".to_owned());
            };
            connection.send(request)?;
            let reply = connection.await_reply(timeout)?;
            match reply {
                Reply::Error { message } => Err(format!("the plug-in said: {message}")),
                reply => Ok(reply),
            }
        })();
        match outcome {
            Ok(reply) => {
                self.failures = 0;
                self.report(None);
                Ok(reply)
            }
            Err(message) => {
                // The connection is half-through an exchange at best.
                self.connection = None;
                self.failures += 1;
                self.report(Some(&message));
                Err(message)
            }
        }
    }

    /// Start the process and shake its hand.
    fn connect(&mut self) -> Result<(), String> {
        let (entry, dir) = (self.entry.clone(), self.dir.clone());
        let mut connection =
            Connection::spawn(&entry, &dir).map_err(|error| format!("could not start: {error}"))?;
        let start = Request::Init {
            protocol: PROTOCOL,
            settings: self.init.settings.clone(),
            context: ContextMessage {
                language: self.init.language.as_deref(),
                models_dir: &self.init.models_dir,
            },
        };
        let handshake = (|| {
            connection.send(&start)?;
            match connection.await_reply(HANDSHAKE_TIMEOUT)? {
                Reply::Ready => Ok(()),
                Reply::Error { message } => Err(format!("the plug-in refused to start: {message}")),
                other => Err(format!(
                    "expected the plug-in to say it is ready; it answered {other:?}"
                )),
            }
        })();
        if let Err(message) = handshake {
            warn!(target: "plugin", dir = %dir.display(), "{message}");
            return Err(message);
        }
        debug!(target: "plugin", dir = %dir.display(), "plug-in process started");
        self.connection = Some(connection);
        Ok(())
    }

    /// Publish the running state to the card on the Plug-ins tab.
    fn report(&self, error: Option<&str>) {
        *self
            .status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = error.map(str::to_owned);
    }
}

/// The audio lane of a brought plug-in. Passes the chunk through untouched
/// when the plug-in cannot answer for it; the capture path never waits on
/// a failed plug-in twice.
struct SubprocessAudio {
    remote: Arc<Mutex<Remote>>,
}

impl AudioProcessor for SubprocessAudio {
    fn process(&mut self, samples: &mut [f32]) {
        // JSON has no NaN or infinities; a microphone should not produce
        // them either, but the wire must not be the thing that finds out.
        for sample in samples.iter_mut() {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
        let mut remote = lock(&self.remote);
        match remote.request(Request::Audio { samples }, AUDIO_TIMEOUT) {
            Ok(Reply::Audio { samples: rewritten }) => {
                // The rewritten chunk replaces the sent one, sample for
                // sample; whatever the plug-in added or lost is dropped.
                for (slot, value) in samples.iter_mut().zip(rewritten) {
                    *slot = if value.is_finite() { value } else { 0.0 };
                }
            }
            Ok(_) => {}
            Err(message) => warn!(target: "plugin", "{message}"),
        }
    }

    fn reset(&mut self) {
        let mut remote = lock(&self.remote);
        let _ = remote.request(Request::Reset, RESET_TIMEOUT);
    }
}

/// The text lane of a brought plug-in.
struct SubprocessText {
    remote: Arc<Mutex<Remote>>,
}

impl TextProcessor for SubprocessText {
    fn process(&mut self, text: String) -> String {
        let mut remote = lock(&self.remote);
        match remote.request(Request::Text { text: &text }, TEXT_TIMEOUT) {
            Ok(Reply::Text { text: improved }) => improved,
            // Invariant 29 is also the failure rule: text the plug-in could
            // not improve goes out exactly as it came.
            _ => text,
        }
    }
}

/// Lock a shared remote, healing a poisoned mutex: a panic in one request
/// must not take the processor down with it.
fn lock(remote: &Mutex<Remote>) -> std::sync::MutexGuard<'_, Remote> {
    remote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Load everything a discovery found into registry-ready plug-ins.
pub(crate) fn load_all(
    found: Discovered,
    plugins_dir: &Path,
) -> (Vec<ExternalPlugin>, Vec<BrokenPlugin>) {
    let plugins = found
        .plugins
        .into_iter()
        .map(|manifest| ExternalPlugin::load(manifest, plugins_dir))
        .collect();
    (plugins, found.broken)
}

/// The rows of a brought plug-in's declared settings, drawn from its
/// schema. Says whether the user changed any of them.
#[cfg(feature = "gui")]
pub(crate) fn draw_settings(
    external: &ExternalPlugin,
    settings: &mut PluginSettings,
    ui: &mut egui::Ui,
    theme: &Theme,
) -> bool {
    let id = external.manifest.id.as_str().to_owned();
    let mut changed = false;
    for spec in external.schema() {
        changed |= draw_row(settings, &id, spec, ui, theme);
        ui.add_space(8.0);
    }
    changed
}

/// Draw one declared setting's row, and say whether the user changed it.
///
/// The row opens on the stored value. A stored value that no longer fits
/// what the plug-in declares (it wrote a different shape before) reads as
/// unset: the declared default is shown and stored back, so the file says
/// what the row says. That repair is silent — it is not a user change.
#[cfg(feature = "gui")]
fn draw_row(
    settings: &mut PluginSettings,
    id: &str,
    spec: &SettingSpec,
    ui: &mut egui::Ui,
    theme: &Theme,
) -> bool {
    let value = match settings.setting(id, &spec.key) {
        Some(value) if fits(&spec.kind, &value) => value,
        _ => {
            let default = default_of(spec);
            settings.set_setting(id, &spec.key, default.clone());
            default
        }
    };
    let mut changed = false;
    match (&spec.kind, value) {
        (SettingKind::Bool, SettingValue::Bool(mut on)) => {
            if widgets::toggle_switch(ui, theme, &mut on, &spec.label).changed() {
                settings.set_setting(id, &spec.key, SettingValue::Bool(on));
                changed = true;
            }
        }
        (SettingKind::Enum { options }, SettingValue::Text(chosen)) => {
            widgets::control_row(ui, widgets::CONTROL_HEIGHT, |ui| {
                let label = ui.label(&spec.label);
                let selected = options
                    .iter()
                    .find(|option| **option == chosen)
                    .unwrap_or(&chosen);
                egui::ComboBox::from_id_salt(format!("external-{id}-{}", spec.key))
                    .selected_text(selected.as_str())
                    .width(200.0)
                    .show_ui(ui, |ui| {
                        for option in options {
                            if widgets::dropdown_item(ui, *option == chosen, option).clicked() {
                                settings.set_setting(
                                    id,
                                    &spec.key,
                                    SettingValue::Text(option.clone()),
                                );
                            }
                        }
                    })
                    .response
                    .labelled_by(label.id);
            });
        }
        (SettingKind::Int { min, max }, SettingValue::Int(mut number)) => {
            widgets::control_row(ui, widgets::CONTROL_HEIGHT, |ui| {
                ui.label(&spec.label);
                let mut field = egui::DragValue::new(&mut number);
                if min.is_some() || max.is_some() {
                    field = field.range(min.unwrap_or(i64::MIN)..=max.unwrap_or(i64::MAX));
                }
                if ui.add(field).changed() {
                    settings.set_setting(id, &spec.key, SettingValue::Int(number));
                    changed = true;
                }
            });
        }
        (SettingKind::Float { min, max }, value) => {
            let mut number = value.as_float().unwrap_or(0.0);
            widgets::control_row(ui, widgets::CONTROL_HEIGHT, |ui| {
                ui.label(&spec.label);
                let mut field = egui::DragValue::new(&mut number).speed(0.05);
                if min.is_some() || max.is_some() {
                    field = field.range(min.unwrap_or(f64::MIN)..=max.unwrap_or(f64::MAX));
                }
                if ui.add(field).changed() {
                    settings.set_setting(id, &spec.key, SettingValue::Float(number));
                    changed = true;
                }
            });
        }
        (SettingKind::Text, SettingValue::Text(mut line)) => {
            widgets::control_row(ui, widgets::CONTROL_HEIGHT, |ui| {
                let label = ui.label(&spec.label);
                if ui
                    .add(egui::TextEdit::singleline(&mut line).desired_width(220.0))
                    .changed()
                {
                    settings.set_setting(id, &spec.key, SettingValue::Text(line.clone()));
                    changed = true;
                }
                let _ = label;
            });
        }
        // Every other pairing is ruled out by the fit check above.
        _ => {}
    }
    if let Some(hint) = &spec.hint {
        ui.add(egui::Label::new(
            egui::RichText::new(hint).small().color(theme.muted),
        ));
    }
    changed
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::path::PathBuf;
    // `has_python` is the only user, and it exists on Unix only.
    #[cfg(unix)]
    use std::sync::LazyLock;

    use super::*;

    // The tests that use this scaffolding launch plug-ins through their
    // shebang line, which only Unix honours, so the tests are Unix-only and
    // the scaffolding has to be as well: left ungated it is dead code on
    // Windows, where `-D warnings` turns that into a build failure.
    /// A private folder holding executable scripts, removed when dropped.
    #[cfg(unix)]
    struct Sandbox(PathBuf);

    #[cfg(unix)]
    impl Sandbox {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("avoxado-plugin-host-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn script(&self, name: &str, body: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            path
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    #[cfg(unix)]
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A remote pointed at `script`, with no settings to pass on.
    #[cfg(unix)]
    fn remote_of(sandbox: &Sandbox, entry: &str) -> Remote {
        Remote::new(
            sandbox.path().join(entry),
            sandbox.path().to_path_buf(),
            InitParams::default(),
            Arc::new(Mutex::new(None)),
        )
    }

    /// The reply to one text request.
    #[cfg(unix)]
    fn reply_of(remote: &mut Remote, text: &str) -> Result<Reply, String> {
        remote.request(Request::Text { text }, TEXT_TIMEOUT)
    }

    #[cfg(unix)]
    #[test]
    fn a_text_plug_in_rewrites_what_it_is_sent() {
        let sandbox = Sandbox::new("text");
        sandbox.script(
            "shout.sh",
            r#"
while IFS= read -r line; do
  case "$line" in
    *'"init"'*) printf '{"op":"ready"}\n' ;;
    *'"text"'*) printf '{"op":"text","text":"SHOUTED"}\n' ;;
  esac
done
"#,
        );
        let mut remote = remote_of(&sandbox, "shout.sh");

        match reply_of(&mut remote, "hello") {
            Ok(Reply::Text { text }) => assert_eq!(text, "SHOUTED"),
            other => panic!("expected rewritten text, got {other:?}"),
        }
        // Lockstep: the second request is answered by the same process.
        assert!(
            matches!(reply_of(&mut remote, "again"), Ok(Reply::Text { text }) if text == "SHOUTED")
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_audio_echo_plug_in_returns_the_chunk_it_got() {
        let sandbox = Sandbox::new("audio");
        // An echo plug-in: whatever request arrives comes straight back,
        // which for `audio` is exactly the contract's shape. The handshake
        // is answered properly, as a real plug-in must.
        sandbox.script(
            "echo.sh",
            r#"
while IFS= read -r line; do
  case "$line" in
    *'"init"'*) printf '{"op":"ready"}\n' ;;
    *) printf '%s\n' "$line" ;;
  esac
done
"#,
        );
        let mut remote = remote_of(&sandbox, "echo.sh");

        let samples = [0.1f32, -0.2, 0.5];
        match remote.request(Request::Audio { samples: &samples }, AUDIO_TIMEOUT) {
            Ok(Reply::Audio { samples: back }) => assert_eq!(back, vec![0.1, -0.2, 0.5]),
            other => panic!("expected the chunk back, got {other:?}"),
        }
        let samples = [0.9f32, -0.2, 0.5];
        assert!(
            matches!(remote.request(Request::Audio { samples: &samples }, AUDIO_TIMEOUT),
                Ok(Reply::Audio { samples: back }) if back == vec![0.9, -0.2, 0.5])
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_plug_in_that_refuses_to_start_reports_why() {
        let sandbox = Sandbox::new("refuses");
        sandbox.script(
            "no.sh",
            r#"
while IFS= read -r line; do
  case "$line" in
    *'"init"'*) printf '{"op":"error","message":"not today"}\n' ;;
  esac
done
"#,
        );
        let mut remote = remote_of(&sandbox, "no.sh");
        // The failure is reported with the plug-in's own words ...
        assert!(
            reply_of(&mut remote, "hello")
                .err()
                .is_some_and(|message| message.contains("not today"))
        );
        // ... and further requests fail fast, not by spawning again.
        assert!(reply_of(&mut remote, "hello").is_err());
        assert!(reply_of(&mut remote, "hello").is_err());
        assert!(
            remote
                .status
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|message| message.contains("too many times"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_plug_in_that_dies_costs_requests_not_the_lane() {
        let sandbox = Sandbox::new("dies");
        sandbox.script(
            "die.sh",
            r#"
read -r line
case "$line" in
  *'"init"'*) printf '{"op":"ready"}\n' ;;
esac
exit 3
"#,
        );
        let mut remote = remote_of(&sandbox, "die.sh");
        // First request: the process starts, then dies before answering.
        assert!(
            reply_of(&mut remote, "hello")
                .err()
                .is_some_and(|message| message.contains("exited before answering"))
        );
        // The retry inside the same request fails too; after the latch
        // fills, the plug-in stays down and requests fail fast.
        assert!(reply_of(&mut remote, "hello").is_err());
        let before = std::time::Instant::now();
        assert!(reply_of(&mut remote, "hello").is_err());
        assert!(
            before.elapsed() < Duration::from_millis(100),
            "no respawn was attempted past the latch"
        );
    }

    #[cfg(unix)]
    #[test]
    fn nonsense_answers_are_reported() {
        let sandbox = Sandbox::new("nonsense");
        sandbox.script(
            "junk.sh",
            r#"
while IFS= read -r line; do
  case "$line" in
    *'"init"'*) printf '{"op":"ready"}\n' ;;
    *'"text"'*) printf 'this is not json\n' ;;
  esac
done
"#,
        );
        let mut remote = remote_of(&sandbox, "junk.sh");
        assert!(
            reply_of(&mut remote, "hello")
                .err()
                .is_some_and(|message| message.contains("does not understand"))
        );
    }

    #[test]
    fn a_discovered_manifest_becomes_a_registry_plug_in() {
        let manifest = manifest_of("shout");
        let plugins_dir = Path::new("/nonexistent");
        let plugin = ExternalPlugin::load(manifest, plugins_dir);
        assert_eq!(plugin.manifest().id.as_str(), "shout");
        assert_eq!(plugin.manifest().name, "Shout");
        assert_eq!(plugin.version(), Some("0.1.0"));
        // Default settings: switched on, no audio lane, a text lane.
        let settings = PluginSettings::default();
        assert_eq!(plugin.enabled(&settings), Some(true));
        assert!(plugin.audio_processor(&settings).is_none());
        assert!(
            plugin
                .text_processor(&settings, &Context::default())
                .is_some()
        );

        // Switched off, it contributes nothing on either lane.
        let mut off = PluginSettings::default();
        plugin.set_enabled(&mut off, false);
        assert_eq!(plugin.enabled(&off), Some(false));
        assert!(plugin.text_processor(&off, &Context::default()).is_none());
    }

    #[test]
    fn the_init_settings_carry_the_switch_and_the_declared_values() {
        let mut manifest = manifest_of("shout");
        manifest.settings.push(SettingSpec {
            key: "exclaim".to_owned(),
            label: "Exclaim".to_owned(),
            hint: None,
            kind: SettingKind::Bool,
            default: SettingValue::Bool(true),
        });
        let plugin = ExternalPlugin::load(manifest, Path::new("/nonexistent"));
        let mut settings = PluginSettings::default();
        plugin.set_enabled(&mut settings, false);
        settings.set_setting("shout", "exclaim", SettingValue::Bool(false));

        let params = plugin.init_params(&settings, &Context::default());
        assert_eq!(params.settings["enabled"], serde_json::json!(false));
        // The stored value wins over the declared default.
        assert_eq!(params.settings["exclaim"], serde_json::json!(false));

        let untouched = plugin.init_params(&PluginSettings::default(), &Context::default());
        assert_eq!(untouched.settings["enabled"], serde_json::json!(true));
        assert_eq!(untouched.settings["exclaim"], serde_json::json!(true));
    }

    #[test]
    fn a_stored_value_that_no_longer_fits_reads_as_unset() {
        assert!(fits(
            &SettingKind::Float {
                min: None,
                max: None
            },
            &SettingValue::Int(2),
        ));
        assert!(!fits(
            &SettingKind::Bool,
            &SettingValue::Text("yes".to_owned()),
        ));
        assert!(!fits(
            &SettingKind::Enum {
                options: vec!["loud".to_owned()]
            },
            &SettingValue::Text("calm".to_owned()),
        ));
        // A float setting declared with a whole-number default opens on it.
        let spec = SettingSpec {
            key: "gain".to_owned(),
            label: "Gain".to_owned(),
            hint: None,
            kind: SettingKind::Float {
                min: None,
                max: None,
            },
            default: SettingValue::Int(1),
        };
        assert_eq!(default_of(&spec), SettingValue::Float(1.0));
    }

    /// A manifest with every field filled, for the tests above.
    fn manifest_of(id: &str) -> ExternalManifest {
        ExternalManifest {
            id: id.to_owned(),
            name: "Shout".to_owned(),
            blurb: "Types your words louder.".to_owned(),
            version: Some("0.1.0".to_owned()),
            premium: false,
            provides: avoxado_core::Provides {
                audio: false,
                text: true,
            },
            entry: PathBuf::from("shout.py"),
            settings: Vec::new(),
        }
    }

    /// The shipped sample plug-in, end to end, when Python is present.
    /// The sample is launched through its shebang like the scripts above,
    /// so this is a Unix test for the same reason.
    #[cfg(unix)]
    #[test]
    fn the_shipped_sample_plug_in_shouts() {
        if !has_python() {
            return;
        }
        let plugins_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("plugins");
        let manifest = avoxado_core::discover(&plugins_dir)
            .plugins
            .into_iter()
            .find(|manifest| manifest.id == "shout")
            .expect("the shipped sample plug-in should be discovered");
        let plugin = ExternalPlugin::load(manifest, &plugins_dir);
        let mut processor = plugin
            .text_processor(&PluginSettings::default(), &Context::default())
            .expect("the sample provides a text lane");
        assert_eq!(processor.process("hello world".to_owned()), "HELLO WORLD!");
    }

    /// The shipped mock plug-in, end to end, when Python is present: it
    /// declares both lanes, marks text with a counted marker and echoes
    /// audio untouched — the bring-your-own smoke test.
    #[cfg(unix)]
    #[test]
    fn the_shipped_mock_plug_in_marks_text_and_echoes_audio() {
        if !has_python() {
            return;
        }
        let plugins_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("plugins");
        let manifest = avoxado_core::discover(&plugins_dir)
            .plugins
            .into_iter()
            .find(|manifest| manifest.id == "mock")
            .expect("the shipped mock plug-in should be discovered");
        assert!(manifest.provides.audio && manifest.provides.text);
        let plugin = ExternalPlugin::load(manifest, &plugins_dir);
        let settings = PluginSettings::default();

        // The text lane: counted markers, one per utterance.
        let mut text = plugin
            .text_processor(&settings, &Context::default())
            .expect("the mock provides a text lane");
        assert_eq!(
            text.process("hello world".to_owned()),
            "hello world [mock] #1"
        );
        assert_eq!(text.process("again".to_owned()), "again [mock] #2");
        // Empty text stays empty: nothing to improve is nothing to send.
        assert_eq!(text.process(String::new()), String::new());

        // The audio lane: chunks come back exactly as they went in, seen
        // through the same trait the capture path uses.
        let mut audio = plugin
            .audio_processor(&settings)
            .expect("the mock provides an audio lane");
        let mut samples = [0.5f32, -0.25, 0.125];
        audio.process(&mut samples);
        assert_eq!(samples, [0.5, -0.25, 0.125]);
    }

    /// Whether `python3` runs here; only the sample plug-in tests ask, and
    /// those are Unix-only.
    #[cfg(unix)]
    fn has_python() -> bool {
        static PYTHON: LazyLock<bool> = LazyLock::new(|| {
            std::process::Command::new("python3")
                .arg("--version")
                .output()
                .is_ok()
        });
        *PYTHON
    }
}
