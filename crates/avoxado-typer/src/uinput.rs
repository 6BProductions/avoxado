// SPDX-License-Identifier: AGPL-3.0-or-later
//! Linux uinput typer: a kernel virtual keyboard that types into whatever
//! surface has focus, identically on X11 and Wayland.

use std::time::Duration;

use evdev::{AttributeSet, EventType, InputEvent, KeyCode};
use tracing::debug;

use crate::keymap;
use crate::{Error, Result};

/// Virtual-device name as the kernel reports it (diagnostics look here).
const DEVICE_NAME: &str = "avoxado virtual input";

/// Per-event settle delay; uinput event bursts race some apps' key
/// handling, so each press/release batch gets a tiny settle.
const EVENT_SETTLE: Duration = Duration::from_millis(1);

/// Key-event batch: [type, code, value] triples built into `InputEvent`s.
fn key_event(code: u16, value: i32) -> InputEvent {
    InputEvent::new(EventType::KEY.0, code, value)
}

/// The uinput-backed [`Typer`](avoxado_core::Typer).
pub struct UinputTyper {
    device: evdev::uinput::VirtualDevice,
}

impl UinputTyper {
    /// Create the virtual keyboard. Fails without `/dev/uinput` write
    /// access — the error carries the fix.
    pub fn new() -> Result<Self> {
        // Every key code the keymap can produce, plus the control keys we
        // synthesize ourselves (shift, ctrl). The kernel exposes this as a
        // real keyboard; apps see genuine key events.
        let keys = (1u16..=120)
            .chain([keymap::CTRL, keymap::SHIFT])
            .map(KeyCode::new)
            .collect::<AttributeSet<KeyCode>>();

        let device = evdev::uinput::VirtualDevice::builder()
            .and_then(|builder| builder.name(DEVICE_NAME).with_keys(&keys))
            .and_then(|builder| builder.build())
            .map_err(|e| Error::Uinput(e.to_string()))?;
        debug!("uinput virtual keyboard created");
        Ok(Self { device })
    }

    /// Press-and-release one key, optionally with Shift held.
    fn tap_key(&mut self, code: u16, shift: bool) -> Result<()> {
        let mut down = Vec::with_capacity(2);
        let mut up = Vec::with_capacity(2);
        if shift {
            down.push(key_event(keymap::SHIFT, 1));
            up.push(key_event(keymap::SHIFT, 0));
        }
        down.push(key_event(code, 1));
        up.push(key_event(code, 0));
        self.emit_all(&down)?;
        self.emit_all(&up)
    }

    fn emit_all(&mut self, events: &[InputEvent]) -> Result<()> {
        // `emit` appends SYN_REPORT, making this one event batch.
        self.device
            .emit(events)
            .map_err(|e| Error::Emit(e.to_string()))?;
        std::thread::sleep(EVENT_SETTLE);
        Ok(())
    }

    /// Type a string character by character (US layout).
    fn type_string(&mut self, text: &str) -> Result<()> {
        for c in text.chars() {
            match keymap::map_char(c) {
                Some(press) => self.tap_key(press.code, press.shift)?,
                // Unmappable characters degrade to space instead of failing
                // mid-sentence; the paste path handles them properly.
                None => self.tap_key(keymap::SPACE, false)?,
            }
        }
        Ok(())
    }

    /// Paste via clipboard + synthetic Ctrl+V (unicode-safe,
    /// layout-independent). The user's clipboard is saved first and
    /// restored after a settle delay — the target reads the clipboard
    /// when the paste lands, so the restore must wait for it.
    fn paste(&mut self, text: &str) -> Result<()> {
        let saved = read_clipboard();
        set_clipboard(text)?;
        let result = self.emit_all(&[
            key_event(keymap::CTRL, 1),
            key_event(keymap::V, 1),
            key_event(keymap::V, 0),
            key_event(keymap::CTRL, 0),
        ]);
        if let Some(saved) = saved {
            restore_clipboard_later(saved);
        }
        result
    }
}

/// Read the clipboard through the same backend chain [`set_clipboard`]
/// uses. `None` = nothing readable (or no backend): the restore is then
/// skipped rather than clobbering with an empty string.
fn read_clipboard() -> Option<String> {
    let tools: &[&str] = &["wl-paste", "xclip", "xsel"];
    for tool in tools {
        if which(tool).is_none() {
            continue;
        }
        let mut command = std::process::Command::new(tool);
        command.stdin(std::process::Stdio::null());
        match *tool {
            "wl-paste" => {
                command.arg("--no-newline");
            }
            "xclip" => {
                command.args(["-selection", "clipboard", "-o"]);
            }
            "xsel" => {
                command.args(["-p", "-o"]);
            }
            _ => unreachable!("tool list is static"),
        }
        if let Ok(output) = command.output()
            && output.status.success()
        {
            return Some(String::from_utf8_lossy(&output.stdout).into_owned());
        }
    }
    None
}

/// Restore the user's clipboard once the paste has been consumed. The
/// delay is a compromise: too short and the target may still be reading,
/// too long and the user copies something else meanwhile. 350 ms covers
/// every paste consumer we know of; a clipboard manager that snapshots
/// faster than that keeps the dictation text, which is the lesser evil.
fn restore_clipboard_later(saved: String) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(350));
        if let Err(e) = set_clipboard(&saved) {
            tracing::warn!(error = %e, "could not restore the clipboard after paste");
        }
    });
}

/// Put text on the system clipboard. Backends are tried in order —
/// `wl-copy` (Wayland), `xclip`, `xsel` (X11; the compositor syncs the X
/// clipboard with Wayland clients) — the first working backend wins, and
/// if none does, the attempt log surfaces so a broken setup is never
/// silent.
pub fn set_clipboard(text: &str) -> Result<()> {
    #[derive(Clone, Copy)]
    enum Backend {
        WlCopy,
        XClip,
        XSel,
    }

    let backends: &[(Backend, &str)] = &[
        (Backend::WlCopy, "wl-copy"),
        (Backend::XClip, "xclip"),
        (Backend::XSel, "xsel"),
    ];

    let mut attempts: Vec<String> = Vec::new();
    for (backend, tool) in backends {
        // Skip tools that are not installed (spawn would fail with ENOENT);
        // keep the attempt record for the final error message.
        if which(tool).is_none() {
            attempts.push(format!("{tool}: not installed"));
            continue;
        }
        let result = match backend {
            Backend::WlCopy => std::process::Command::new(tool)
                .arg(text)
                .spawn()
                .and_then(|mut child| child.wait()),
            Backend::XClip | Backend::XSel => {
                let selection = if matches!(backend, Backend::XSel) {
                    "primary"
                } else {
                    "clipboard"
                };
                std::process::Command::new(tool)
                    .args(["-selection", selection])
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                    .and_then(|mut child| {
                        use std::io::Write;
                        if let Some(stdin) = child.stdin.as_mut() {
                            let _ = stdin.write_all(text.as_bytes());
                        }
                        child.wait()
                    })
            }
        };
        match result {
            Ok(status) if status.success() => return Ok(()),
            Ok(status) => attempts.push(format!(
                "{tool}: exited with {status} (is a clipboard manager holding the selection?)"
            )),
            Err(e) => attempts.push(format!("{tool}: {e}")),
        }
    }

    Err(Error::Emit(format!(
        "no clipboard backend worked — install wl-copy or xclip. Attempts: {}",
        attempts.join("; ")
    )))
}

/// `PATH` lookup for the clipboard backends (avoids a `which` dependency).
fn which(tool: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(tool))
        .find(|candidate| candidate.is_file())
}

impl avoxado_core::Typer for UinputTyper {
    fn type_text(&mut self, text: &str) -> avoxado_core::Result<()> {
        // ASCII-only text types directly; anything else goes through the
        // clipboard so unicode survives (US-layout keyboard limitation).
        if text.chars().all(|c| keymap::map_char(c).is_some()) {
            self.type_string(text)
        } else {
            self.paste(text)
        }
        .map_err(|e| avoxado_core::Error::Model(e.to_string()))
    }

    fn tap(&mut self, key: avoxado_core::SynthKey) -> avoxado_core::Result<()> {
        let code = match key {
            avoxado_core::SynthKey::Backspace => keymap::BACKSPACE,
            avoxado_core::SynthKey::Return => keymap::ENTER,
        };
        self.tap_key(code, false)
            .map_err(|e| avoxado_core::Error::Model(e.to_string()))
    }
}
