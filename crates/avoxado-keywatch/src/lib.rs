// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform-specific trigger observation.
//!
//! Two trigger shapes exist, and each platform provides what its desktop
//! allows:
//!
//! - **Hold to talk** publishes press and release edges of one key.
//! - **Toggle** publishes one event per press of a registered shortcut.
//!   Linux has no in-process variant: the desktop binding runs
//!   `avoxado toggle` instead.

mod hotkey;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(windows, target_os = "macos"))]
mod polling;
#[cfg(windows)]
mod windows;

pub use hotkey::{HotKey, Key, Modifiers};
#[cfg(target_os = "linux")]
pub use linux::{ToggleWatcher, Watcher, key_code, spawn_activity_watcher, spawn_watcher};
#[cfg(target_os = "macos")]
pub use macos::{
    ToggleWatcher, request_hold_access, spawn_activity_watcher, spawn_toggle, spawn_watcher,
};
#[cfg(any(windows, target_os = "macos"))]
pub use polling::Watcher;
#[cfg(windows)]
pub use windows::{ToggleWatcher, spawn_activity_watcher, spawn_toggle, spawn_watcher};

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub struct Watcher;

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub struct ToggleWatcher;

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
impl Watcher {
    pub fn device_count(&self) -> usize {
        0
    }
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn spawn_watcher(
    _key: &str,
    _sender: crossbeam_channel::Sender<TriggerEvent>,
) -> Result<Watcher> {
    Err(Error::Unavailable(
        "this platform has no global hold backend".to_owned(),
    ))
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn spawn_toggle(
    _hotkey: &HotKey,
    _sender: crossbeam_channel::Sender<TriggerEvent>,
) -> Result<ToggleWatcher> {
    Err(Error::Unavailable(
        "this platform has no global shortcut backend".to_owned(),
    ))
}

/// Trigger failure modes.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Global key observation could not start.
    #[error("hold shortcut unavailable: {0}")]
    Unavailable(String),

    /// The toggle shortcut could not be registered with the system. The
    /// message says what to change.
    #[error("{0}")]
    ShortcutUnavailable(String),

    /// No readable keyboard exposes the requested key.
    #[error("no readable keyboard exposes `{key}`")]
    NoReadableKeyboard {
        /// The key name that was requested.
        key: String,
    },

    /// The configured key name is not in the supported set.
    #[error(
        "unknown key name `{0}` (supported: KEY_RIGHTALT, KEY_LEFTALT, KEY_RIGHTCTRL, KEY_LEFTCTRL, KEY_RIGHTSHIFT, KEY_LEFTSHIFT, KEY_F9)"
    )]
    UnknownKey(String),

    /// The toggle shortcut text could not be used as written. The message
    /// says what to change.
    #[error("{0}")]
    InvalidShortcut(String),
}

/// Convenient result alias for keywatch operations.
pub type Result<T> = std::result::Result<T, Error>;

/// A trigger key transition.
///
/// Hold sources report both edges. A toggle source reports a single
/// `pressed` event per shortcut press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerEvent {
    /// Whether the key went down (`true`) or up (`false`).
    pub pressed: bool,
}

/// Bridge keywatch failures into the shared error vocabulary.
impl From<Error> for avoxado_core::Error {
    fn from(error: Error) -> Self {
        Self::Model(error.to_string())
    }
}
