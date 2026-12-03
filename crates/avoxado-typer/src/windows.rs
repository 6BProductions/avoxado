// SPDX-License-Identifier: AGPL-3.0-or-later
//! Unicode input for the foreground Windows application.

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput,
    VK_BACK, VK_LEFT, VK_RETURN, VK_SHIFT, VK_TAB,
};

use avoxado_core::{SynthKey, Typer};

use crate::{Error, Result};

pub(super) struct WindowsTyper;

impl Typer for WindowsTyper {
    fn type_text(&mut self, text: &str) -> avoxado_core::Result<()> {
        let mut inputs = Vec::new();
        for unit in text.encode_utf16() {
            match unit {
                10 => inputs.extend(key_pair(VK_RETURN, 0, 0)),
                9 => inputs.extend(key_pair(VK_TAB, 0, 0)),
                // A CR in CRLF does not require an additional Enter.
                13 => {}
                _ => inputs.extend(key_pair(0, unit, KEYEVENTF_UNICODE)),
            }
        }
        send_inputs(&inputs)?;
        Ok(())
    }

    fn tap(&mut self, key: SynthKey) -> avoxado_core::Result<()> {
        let key = match key {
            SynthKey::Backspace => VK_BACK,
            SynthKey::Return => VK_RETURN,
        };
        send_inputs(&key_pair(key, 0, 0))?;
        Ok(())
    }

    /// Tier 2 (ADR-0001): select the tail backwards (`Shift+Left` per
    /// grapheme cluster — Windows text fields move by cluster), then
    /// type the replacement over the selection. One visible edit, one
    /// undo-friendly action, no O(n) backspace parade.
    fn revise(&mut self, delete_tail: &str, insert: &str) -> avoxado_core::Result<()> {
        let clusters = unicode_segmentation::UnicodeSegmentation::graphemes(delete_tail, true);
        let mut inputs = Vec::new();
        let mut selecting = false;
        for _ in clusters {
            if !selecting {
                inputs.extend(key_pair(VK_SHIFT, 0, 0));
                selecting = true;
            }
            inputs.extend(key_pair(VK_LEFT, 0, 0));
        }
        if selecting {
            inputs.extend(key_pair(VK_SHIFT, 0, KEYEVENTF_KEYUP));
        }
        send_inputs(&inputs)?;
        if !insert.is_empty() {
            self.type_text(insert)?;
        }
        Ok(())
    }
}

fn key_pair(key: u16, scan: u16, flags: u32) -> [INPUT; 2] {
    [flags, flags | KEYEVENTF_KEYUP].map(|dw_flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: scan,
                dwFlags: dw_flags,
                ..Default::default()
            },
        },
    })
}

fn send_inputs(inputs: &[INPUT]) -> Result<()> {
    if inputs.is_empty() {
        return Ok(());
    }
    // Mark the burst as ours so the activity watcher does not count it
    // as human typing (best-effort; see the watcher's notes).
    let _guard = avoxado_core::begin_injection();
    let count = u32::try_from(inputs.len())
        .map_err(|_| Error::Emit("too many Windows keyboard events".to_owned()))?;
    // SAFETY: the slice contains count initialized INPUT records and remains live for the call.
    let sent = unsafe { SendInput(count, inputs.as_ptr(), size_of::<INPUT>() as i32) };
    if sent != count {
        return Err(Error::Emit(format!(
            "Windows accepted {sent} of {count} keyboard events. Check that the target window runs at the same privilege level as Avoxado."
        )));
    }
    Ok(())
}

pub(super) fn set_clipboard(text: &str) -> Result<()> {
    clipboard_win::set_clipboard_string(text)
        .map_err(|error| Error::Emit(format!("Windows clipboard: {error}")))
}
