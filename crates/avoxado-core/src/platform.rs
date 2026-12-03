// SPDX-License-Identifier: AGPL-3.0-or-later
//! Per-OS user directories, without a platform crate.
//!
//! Footprint rule: every dependency argues its way in. Our
//! needs are a handful of environment-based lookups, not the full
//! Known-Folders matrix — and hand-rolling keeps MPL-2.0 code out of the
//! dependency tree (`directories` → `dirs-sys` → `option-ext`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

/// True while Avoxado is injecting synthetic input (SendInput on
/// Windows, CGEvent posts on macOS). The Windows/macOS activity
/// watchers consult this so Avoxado's own revise/commit events never
/// count as human typing — Linux needs no flag (its evdev watcher
/// filters the virtual device by name, which is airtight).
static INJECTION_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Marks synthetic input as ours for the guard's lifetime. Hold the
/// guard across the whole injection, then let it drop: clearing waits
/// one watcher tick so an event already in flight is not misread as
/// human input by the next poll.
#[must_use = "the suppression ends when the guard drops"]
pub struct InjectionGuard;

/// Begin suppression of the human-input watchers.
pub fn begin_injection() -> InjectionGuard {
    INJECTION_ACTIVE.store(true, Ordering::Release);
    InjectionGuard
}

impl Drop for InjectionGuard {
    fn drop(&mut self) {
        // One watcher tick (both platforms poll at ≤20 ms) so events
        // already delivered to the OS queue are consumed while the
        // suppression is still up.
        std::thread::sleep(std::time::Duration::from_millis(25));
        INJECTION_ACTIVE.store(false, Ordering::Release);
    }
}

/// Are we inside an injection window? The platform activity watchers
/// skip their whole poll when this is true.
pub fn injection_active() -> bool {
    INJECTION_ACTIVE.load(Ordering::Acquire)
}

/// Application directory name under the platform homes.
const APP_DIR: &str = "avoxado";

/// Per-user configuration directory:
/// `$XDG_CONFIG_HOME`/`~/.config` (Linux), `~/Library/Application Support`
/// (macOS), `%APPDATA%` (Windows) — each joined with the app directory.
pub fn config_dir() -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        xdg_dir("XDG_CONFIG_HOME", ".config")
    } else if cfg!(target_os = "macos") {
        home()
            .map(|h| h.join("Library/Application Support"))
            .map(join_app)
    } else {
        windows_dir("APPDATA")
    }
}

/// Per-user data directory (models, registry snapshot):
/// `$XDG_DATA_HOME`/`~/.local/share` (Linux), `~/Library/Application
/// Support` (macOS), `%LOCALAPPDATA%` (Windows) — each joined with the app
/// directory.
pub fn data_dir() -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        xdg_dir("XDG_DATA_HOME", ".local/share")
    } else if cfg!(target_os = "macos") {
        home()
            .map(|h| h.join("Library/Application Support"))
            .map(join_app)
    } else {
        windows_dir("LOCALAPPDATA")
    }
}

/// Windows rule: a folder-root environment variable is the whole answer.
fn windows_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).map(join_app)
}

/// Linux XDG rule, reading the environment once.
fn xdg_dir(var: &str, dot_dir: &str) -> Option<PathBuf> {
    resolve_dir(
        std::env::var_os(var).map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
        dot_dir,
    )
}

/// `$HOME`, where the platform's user-home convention is `HOME`.
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Pure core of the XDG rule, parameterized so tests exercise the real
/// logic: the environment variable wins; the dot-directory under `$HOME`
/// is the fallback; no home and no variable means no answer.
fn resolve_dir(env_dir: Option<PathBuf>, home: Option<PathBuf>, dot_dir: &str) -> Option<PathBuf> {
    env_dir
        .or_else(|| home.map(|h| h.join(dot_dir)))
        .map(join_app)
}

/// Join the app directory onto a platform home.
fn join_app(dir: PathBuf) -> PathBuf {
    dir.join(APP_DIR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_rule_env_beats_home_fallback() {
        // Env var set → used verbatim.
        assert_eq!(
            resolve_dir(
                Some(PathBuf::from("/xdg/custom")),
                Some(PathBuf::from("/home/u")),
                ".config"
            ),
            Some(PathBuf::from("/xdg/custom/avoxado"))
        );

        // No env var → dot-directory under home.
        assert_eq!(
            resolve_dir(None, Some(PathBuf::from("/home/u")), ".config"),
            Some(PathBuf::from("/home/u/.config/avoxado"))
        );

        // No home and no variable → no answer.
        assert_eq!(resolve_dir(None, None, ".config"), None);
    }
}
