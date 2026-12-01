// SPDX-License-Identifier: AGPL-3.0-or-later
//! Resolved filesystem locations (platform conventions in [`crate::platform`])
//! and small path helpers.
//!
//! Linux: `~/.config/avoxado`, `~/.local/share/avoxado`,
//! `$XDG_RUNTIME_DIR/avoxado.sock`. macOS and Windows map to their platform
//! equivalents — see the `platform` module — so nothing here branches on the
//! OS except the socket's runtime root.

use std::path::{Path, PathBuf};

use crate::platform;
use crate::{Error, Result};

/// Every path the daemon and front-ends agree on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// Effective config file (`config.toml`).
    pub config_file: PathBuf,
    /// Every plug-in's own settings (`plugins.toml`), beside the config.
    pub plugins_file: PathBuf,
    /// Plug-in drop directory: drop a folder with a `plugin.toml` here, it
    /// becomes a plug-in. Sits beside the models directory, which works the
    /// same way, because an executable module is user data, not config.
    pub plugins_dir: PathBuf,
    /// Model drop directory: drop a folder here, it becomes a model (P1).
    pub models_dir: PathBuf,
    /// Persisted registry snapshot beside the models directory (P1).
    pub registry_file: PathBuf,
    /// Switchboard socket — the daemon's control surface (P4).
    pub socket: PathBuf,
    /// Persisted transcript history (JSON Lines, append-only).
    pub transcripts_file: PathBuf,
}

impl Paths {
    /// Resolve from platform conventions.
    ///
    /// Fails only when the platform cannot answer "where is this user's
    /// home?" — in practice never on our three targets.
    pub fn resolve() -> Result<Self> {
        let config_dir = platform::config_dir().ok_or(Error::Paths(
            "no home directory: platform conventions unavailable",
        ))?;
        let data_dir = platform::data_dir().ok_or(Error::Paths(
            "no home directory: platform conventions unavailable",
        ))?;
        Ok(Self {
            config_file: config_dir.join("config.toml"),
            plugins_file: config_dir.join("plugins.toml"),
            plugins_dir: data_dir.join("plugins"),
            models_dir: data_dir.join("models"),
            registry_file: data_dir.join("registry.json"),
            socket: socket_in(&runtime_root()),
            transcripts_file: data_dir.join("transcripts.jsonl"),
        })
    }
}

/// Per-user runtime directory hosting the switchboard socket.
///
/// `$XDG_RUNTIME_DIR` on Linux (per-user by design, tmpfs); the platform
/// temp directory elsewhere. One user per boot is assumed.
fn runtime_root() -> PathBuf {
    // `cfg!` (compile-time bool, not a `#[cfg]` gate) keeps this one function
    // compiling on every OS while only consulting XDG where it exists.
    if cfg!(unix) {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            return PathBuf::from(dir);
        }
    }
    std::env::temp_dir()
}

/// Pure core of the socket-location rule, factored out for unit tests.
pub fn socket_in(runtime_root: &Path) -> PathBuf {
    runtime_root.join("avoxado.sock")
}

/// Expand a leading `~` using `$HOME`; anything else passes through
/// untouched. Used for user-written paths in the config (`[[watch]]`).
pub fn expand_tilde(path: &Path) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("~") {
        if let Some(home) = std::env::var_os("HOME") {
            return Path::new(&home).join(rest);
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_lives_in_runtime_root() {
        assert_eq!(
            socket_in(Path::new("/run/user/1000")),
            PathBuf::from("/run/user/1000/avoxado.sock")
        );
    }

    #[test]
    fn tilde_prefix_expands_when_home_is_set() {
        // Skipped silently in sandboxes without HOME; the passthrough test
        // below still covers the negative path everywhere.
        if std::env::var_os("HOME").is_some() {
            let expanded = expand_tilde(Path::new("~/Sync/voice-models"));
            assert!(expanded.is_absolute());
            assert!(!expanded.starts_with("~"));
        }
    }

    #[test]
    fn plain_paths_pass_through() {
        assert_eq!(
            expand_tilde(Path::new("/opt/models/x")),
            PathBuf::from("/opt/models/x")
        );
        // `~foo` is not the home shorthand — it must pass through as-is.
        assert_eq!(
            expand_tilde(Path::new("~foo/models")),
            PathBuf::from("~foo/models")
        );
    }
}
