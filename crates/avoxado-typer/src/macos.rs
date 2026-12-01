// SPDX-License-Identifier: AGPL-3.0-or-later
//! Unicode input for the foreground macOS application.

use std::io::Write;
use std::process::{Command, Stdio};

use avoxado_core::{SynthKey, Typer};
use objc2_core_graphics::{
    CGEvent, CGEventFlags, CGEventTapLocation, CGPreflightPostEventAccess, CGRequestPostEventAccess,
};

use crate::{Error, Result};

const RETURN: u16 = 0x24;
const TAB: u16 = 0x30;
const BACKSPACE: u16 = 0x33;

pub(super) struct MacTyper;

impl Typer for MacTyper {
    fn type_text(&mut self, text: &str) -> avoxado_core::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        check_access()?;
        let mut units = [0; 2];
        for character in text.chars() {
            match character {
                '\n' => post_key(RETURN, &[])?,
                '\t' => post_key(TAB, &[])?,
                '\r' => {}
                _ => post_key(0, character.encode_utf16(&mut units))?,
            }
        }
        Ok(())
    }

    fn tap(&mut self, key: SynthKey) -> avoxado_core::Result<()> {
        check_access()?;
        post_key(
            match key {
                SynthKey::Backspace => BACKSPACE,
                SynthKey::Return => RETURN,
            },
            &[],
        )?;
        Ok(())
    }
}

fn check_access() -> Result<()> {
    if CGPreflightPostEventAccess() || CGRequestPostEventAccess() {
        return Ok(());
    }
    Err(Error::Emit(
        "allow Avoxado in System Settings > Privacy & Security > Accessibility".to_owned(),
    ))
}

fn post_key(key: u16, text: &[u16]) -> Result<()> {
    let events = [true, false].map(|pressed| CGEvent::new_keyboard_event(None, key, pressed));
    let [Some(down), Some(up)] = events else {
        return Err(Error::Emit("could not create macOS key events".to_owned()));
    };
    for event in [&*down, &*up] {
        if !text.is_empty() {
            // SAFETY: Quartz copies text.len() UTF-16 units from the live slice.
            unsafe {
                CGEvent::keyboard_set_unicode_string(Some(event), text.len() as u64, text.as_ptr())
            };
        }
        CGEvent::set_flags(Some(event), CGEventFlags::empty());
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
    }
    Ok(())
}

pub(super) fn set_clipboard(text: &str) -> Result<()> {
    let clipboard_error = |error| Error::Emit(format!("macOS clipboard: {error}"));
    let mut child = Command::new("/usr/bin/pbcopy")
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(clipboard_error)?;
    let written = child
        .stdin
        .take()
        .map(|mut pipe| pipe.write_all(text.as_bytes()));
    let status = child.wait().map_err(clipboard_error)?;
    match written {
        Some(Ok(())) if status.success() => Ok(()),
        Some(Err(error)) => Err(clipboard_error(error)),
        _ => Err(Error::Emit(format!(
            "macOS clipboard: pbcopy exited with {status}"
        ))),
    }
}
