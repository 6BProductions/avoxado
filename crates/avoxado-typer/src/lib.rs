// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text injection: typed text lands in whatever surface has
//! focus.
//!
//! Linux backend: a **uinput virtual keyboard** — the kernel synthesizes a
//! real input device, so injection works identically on X11 and Wayland
//! without compositor cooperation. Two modes:
//!
//! - `type_text`: per-character key events from the ASCII keymap
//!   ([`keymap`]) — US layout assumption applies (v0.1);
//! - `paste`: clipboard set + synthetic Ctrl+V — layout-independent, used
//!   for non-ASCII text and as the fallback.
//!
//! Requires write access to `/dev/uinput` (udev rule / `input` group);
//! failures surface with the exact fix, never silently.
//!
//! Windows sends Unicode input to the foreground application via `SendInput`.
//! macOS sends Unicode input via Quartz keyboard events.

pub mod keymap;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod uinput;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use uinput::UinputTyper;

/// Which injection strategy to use at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectionMode {
    /// Per-character key events (fast, ASCII-only, US-layout assumption).
    Type,
    /// Clipboard + synthetic Ctrl+V (unicode-safe, layout-independent).
    Paste,
}

/// Typer failure modes.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The virtual keyboard could not be created (permissions?).
    #[error(
        "uinput: {0} (needs write access to /dev/uinput — add a udev rule or join the `input` group)"
    )]
    Uinput(String),

    /// Key-event emission failed mid-typing.
    #[error("key event: {0}")]
    Emit(String),

    /// A character has no mapping in the current keymap.
    #[error("no key mapping for {0:?}")]
    Unmapped(char),
}

/// Convenient result alias for typer operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Create the current platform's text injection backend.
pub fn create_typer() -> Result<Box<dyn avoxado_core::Typer>> {
    #[cfg(target_os = "linux")]
    return Ok(Box::new(UinputTyper::new()?));
    #[cfg(windows)]
    return Ok(Box::new(windows::WindowsTyper));
    #[cfg(target_os = "macos")]
    return Ok(Box::new(macos::MacTyper));
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    Err(Error::Emit(
        "text injection is unavailable on this platform".to_owned(),
    ))
}

/// Put text on the system clipboard for the Copy actions.
pub fn set_clipboard_text(text: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    return uinput::set_clipboard(text);
    #[cfg(windows)]
    return windows::set_clipboard(text);
    #[cfg(target_os = "macos")]
    return macos::set_clipboard(text);
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = text;
        Err(Error::Emit(
            "clipboard access is unavailable on this platform".to_owned(),
        ))
    }
}

/// Bridge typer failures into the shared error vocabulary.
impl From<Error> for avoxado_core::Error {
    fn from(error: Error) -> Self {
        Self::Model(error.to_string())
    }
}
