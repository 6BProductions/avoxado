// SPDX-License-Identifier: AGPL-3.0-or-later
//! Unicode input for the foreground macOS application.

use std::io::Write;
use std::process::{Command, Stdio};

use avoxado_core::{SynthKey, Typer};
use std::ptr::NonNull;

use objc2_core_foundation::CFString;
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
        let _guard = avoxado_core::begin_injection();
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
        let _guard = avoxado_core::begin_injection();
        post_key(
            match key {
                SynthKey::Backspace => BACKSPACE,
                SynthKey::Return => RETURN,
            },
            &[],
        )?;
        Ok(())
    }

    /// Tier 1 (ADR-0001): replace the tail through the Accessibility
    /// selected-text attribute on the focused element — atomic,
    /// undo-friendly, IME-coherent. Any failure (attribute refused,
    /// no accessibility grant, Electron-style a11y bridge off) falls
    /// back to the Tier-3 default: one backspace per cluster.
    fn revise(&mut self, delete_tail: &str, insert: &str) -> avoxado_core::Result<()> {
        match ax_replace_selection(delete_tail, insert) {
            Ok(()) => Ok(()),
            // Degrade silently-but-deliberately: the session suspends
            // revision on the first error, so the fallback's Tier-3
            // rewrite is the only AX attempt that matters here.
            Err(_) => self.revise_default(delete_tail, insert),
        }
    }
}

impl MacTyper {
    /// The Tier-3 default, spelled out because `revise` is overridden.
    fn revise_default(&mut self, delete_tail: &str, insert: &str) -> avoxado_core::Result<()> {
        let clusters =
            unicode_segmentation::UnicodeSegmentation::graphemes(delete_tail, true).count();
        for _ in 0..clusters {
            self.tap(SynthKey::Backspace)?;
        }
        if !insert.is_empty() {
            self.type_text(insert)?;
        }
        Ok(())
    }
}

// --- Accessibility selected-text replacement (Tier 1) --------------------
//
// The AX API lives in ApplicationServices (HIServices). Direct FFI: no
// new dependency crate, and every failure is an Err the caller degrades
// on. Constants are the documented HIServices values; a mismatch can
// only fail the tier, never misfire (the fallback catches everything).

const AX_ERROR_SUCCESS: i32 = 0;
const AX_FOCUSED_UI_ELEMENT_ATTRIBUTE: &str = "AXFocusedUIElement";
const AX_SELECTED_TEXT_ATTRIBUTE: &str = "AXSelectedText";
const AX_SELECTED_TEXT_RANGE_ATTRIBUTE: &str = "AXSelectedTextRange";
/// `AX_VALUE_RANGE_TYPE` from the HIServices AXValue enumeration.
const AX_VALUE_RANGE_TYPE: u32 = 5;

type AXUIElementRef = *mut std::ffi::c_void;
type CFTypeRef = *const std::ffi::c_void;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: *const std::ffi::c_void,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: *const std::ffi::c_void,
        value: CFTypeRef,
    ) -> i32;
    /// From CoreFoundation (HIServices re-exports the AXValue helpers).
    fn AXValueCreate(value_type: u32, value: *const std::ffi::c_void) -> CFTypeRef;
    fn AXValueGetValue(value: CFTypeRef, value_type: u32, into: *mut std::ffi::c_void) -> bool;
}

/// An [`AXUIElementRef`] that may live in a static (shared across
/// threads). SAFETY: an AX element is an immutable CF handle; Apple's
/// HIServices AX API is documented thread-safe (calls dispatch onto
/// the app's main run loop internally).
struct SendableElement(AXUIElementRef);
unsafe impl Send for SendableElement {}
unsafe impl Sync for SendableElement {}

/// The system-wide AX element, created once per process (CF returns it
/// retained; a process-lifetime singleton is the honest shape for a
/// handle this cheap).
fn system_wide_element() -> Option<AXUIElementRef> {
    static ELEMENT: std::sync::OnceLock<SendableElement> = std::sync::OnceLock::new();
    let created = ELEMENT.get_or_init(|| SendableElement(unsafe { AXUIElementCreateSystemWide() }));
    (!created.0.is_null()).then_some(created.0)
}

/// Replace the selected tail on the focused element: move the selection
/// back over `delete_tail` (UTF-16 units — AX ranges are UTF-16 based),
/// then set the selected text to `insert`.
fn ax_replace_selection(delete_tail: &str, insert: &str) -> Result<()> {
    use objc2_core_foundation::{CFRange, CFRetained, CFType};

    if delete_tail.is_empty() && insert.is_empty() {
        return Ok(());
    }
    let Some(system_wide) = system_wide_element() else {
        return Err(Error::Emit("AX: no system-wide element".to_owned()));
    };
    // SAFETY: plain C calls over CF types. Every `+1`-retained return
    // (the focused element, the range value, the created range) is
    // adopted into a `CFRetained` and released on scope exit, so revise
    // frequency costs nothing.
    unsafe {
        let focused_attr = CFString::from_str(AX_FOCUSED_UI_ELEMENT_ATTRIBUTE);
        let mut focused: CFTypeRef = std::ptr::null();
        let status = AXUIElementCopyAttributeValue(
            system_wide,
            CFRetained::as_ptr(&focused_attr).as_ptr().cast(),
            &mut focused,
        );
        if status != AX_ERROR_SUCCESS || focused.is_null() {
            return Err(Error::Emit(format!(
                "AX: focused element refused ({status})"
            )));
        }
        let focused = CFRetained::<CFType>::from_raw(NonNull::new_unchecked(
            focused.cast::<CFType>().cast_mut(),
        ));

        let range_attr = CFString::from_str(AX_SELECTED_TEXT_RANGE_ATTRIBUTE);
        let mut range_value: CFTypeRef = std::ptr::null();
        let status = AXUIElementCopyAttributeValue(
            CFRetained::as_ptr(&focused).as_ptr().cast(),
            CFRetained::as_ptr(&range_attr).as_ptr().cast(),
            &mut range_value,
        );
        if status != AX_ERROR_SUCCESS || range_value.is_null() {
            return Err(Error::Emit(format!(
                "AX: selection range refused ({status})"
            )));
        }
        let range_value = CFRetained::<CFType>::from_raw(NonNull::new_unchecked(
            range_value.cast::<CFType>().cast_mut(),
        ));

        let mut current = CFRange {
            location: 0,
            length: 0,
        };
        let got = AXValueGetValue(
            CFRetained::as_ptr(&range_value).as_ptr().cast(),
            AX_VALUE_RANGE_TYPE,
            (&mut current as *mut CFRange).cast(),
        );
        if !got {
            return Err(Error::Emit("AX: selection range unreadable".to_owned()));
        }

        // The tail sits immediately behind the caret: select it back.
        let delete_units: usize = delete_tail.encode_utf16().count();
        let start = current.location.saturating_sub(delete_units as isize);
        let selected = CFRange {
            location: start,
            length: delete_units as isize,
        };
        let selected_value =
            AXValueCreate(AX_VALUE_RANGE_TYPE, (&selected as *const CFRange).cast());
        if selected_value.is_null() {
            return Err(Error::Emit("AX: range value creation failed".to_owned()));
        }
        let selected_value = CFRetained::<CFType>::from_raw(NonNull::new_unchecked(
            selected_value.cast::<CFType>().cast_mut(),
        ));
        let status = AXUIElementSetAttributeValue(
            CFRetained::as_ptr(&focused).as_ptr().cast(),
            CFRetained::as_ptr(&range_attr).as_ptr().cast(),
            CFRetained::as_ptr(&selected_value).as_ptr().cast(),
        );
        if status != AX_ERROR_SUCCESS {
            return Err(Error::Emit(format!("AX: selection refused ({status})")));
        }

        let text_attr = CFString::from_str(AX_SELECTED_TEXT_ATTRIBUTE);
        let replacement = CFString::from_str(insert);
        let status = AXUIElementSetAttributeValue(
            CFRetained::as_ptr(&focused).as_ptr().cast(),
            CFRetained::as_ptr(&text_attr).as_ptr().cast(),
            CFRetained::as_ptr(&replacement).as_ptr().cast(),
        );
        if status != AX_ERROR_SUCCESS {
            return Err(Error::Emit(format!("AX: replace refused ({status})")));
        }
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
