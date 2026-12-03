// SPDX-License-Identifier: AGPL-3.0-or-later
//! Global trigger keys for the current macOS login session: the hold key
//! is polled, the toggle shortcut is registered with the system.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use crossbeam_channel::Sender;
use objc2_core_graphics::{
    CGEventSource, CGEventSourceStateID, CGPreflightListenEventAccess, CGRequestListenEventAccess,
};

use crate::{Error, HotKey, Key, Modifiers, Result, TriggerEvent, Watcher, polling};

/// Ask macOS for Input Monitoring when the user applies the shortcut.
pub fn request_hold_access() {
    if !CGPreflightListenEventAccess() {
        CGRequestListenEventAccess();
    }
}

pub fn spawn_watcher(name: &str, sender: Sender<TriggerEvent>) -> Result<Watcher> {
    // Carbon virtual key codes distinguish the left and right modifiers.
    let key = match name {
        "KEY_F5" => 0x60,
        "KEY_F9" => 0x65,
        "KEY_RIGHTALT" => 0x3d,
        "KEY_LEFTALT" => 0x3a,
        "KEY_RIGHTCTRL" => 0x3e,
        "KEY_LEFTCTRL" => 0x3b,
        "KEY_RIGHTSHIFT" => 0x3c,
        "KEY_LEFTSHIFT" => 0x38,
        _ => return Err(Error::UnknownKey(name.to_owned())),
    };
    if !CGPreflightListenEventAccess() {
        return Err(Error::Unavailable(
            "allow Avoxado in System Settings > Privacy & Security > Input Monitoring".to_owned(),
        ));
    }
    polling::spawn(sender, move || {
        CGEventSource::key_state(CGEventSourceStateID::HIDSystemState, key)
    })
}

// --- Toggle shortcut: Carbon hotkeys -------------------------------------
//
// `RegisterEventHotKey` asks the system itself to watch for the key, so it
// costs nothing while idle and needs no Input Monitoring grant. macOS
// reports each press to the handler installed on the application event
// target; the application's main run loop dispatches it.

/// Carbon status code for success.
const NO_ERR: i32 = 0;

/// Event class and kind of a hotkey press (`'keyb'`, 98).
const EVENT_CLASS_KEYBOARD: u32 = 0x6b65_7962;
const EVENT_HOT_KEY_PRESSED: u32 = 98;

/// Parameter type of the hotkey id carried by the event (`'hkid'`).
const TYPE_EVENT_HOT_KEY_ID: u32 = 0x686b_6964;

/// `cmdKey`, `shiftKey`, `optionKey` and `controlKey` from Events.h.
const CARBON_COMMAND: u32 = 0x0100;
const CARBON_SHIFT: u32 = 0x0200;
const CARBON_OPTION: u32 = 0x0800;
const CARBON_CONTROL: u32 = 0x1000;

/// `-9878`: another app already registered this shortcut.
const EVENT_HOT_KEY_EXISTS: i32 = -9878;

/// Identifies our hotkey inside the handler (`'AVOX'`, id 1).
const HOTKEY_SIGNATURE: u32 = u32::from_be_bytes(*b"AVOX");
const HOTKEY_ID: u32 = 1;

#[repr(C)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
struct EventHotKeyId {
    signature: u32,
    id: u32,
}

type OSStatus = i32;
type EventRef = *mut c_void;
type EventHandlerCallRef = *mut c_void;
type EventHotKeyRef = *mut c_void;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventRef;
    fn InstallEventHandler(
        in_target: EventRef,
        in_handler: unsafe extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OSStatus,
        in_num_types: u32,
        in_type_list: *const EventTypeSpec,
        in_user_data: *mut c_void,
        out_ref: *mut *mut c_void,
    ) -> OSStatus;
    fn RegisterEventHotKey(
        in_hot_key_code: u32,
        in_hot_key_modifiers: u32,
        in_hot_key_id: EventHotKeyId,
        in_target: EventRef,
        in_options: u32,
        out_ref: *mut EventHotKeyRef,
    ) -> OSStatus;
    fn UnregisterEventHotKey(in_hot_key_ref: EventHotKeyRef) -> OSStatus;
    fn GetEventParameter(
        in_event: EventRef,
        in_name: u32,
        in_desired_type: u32,
        out_actual_type: *mut u32,
        in_buffer_size: u32,
        out_parameter_size: *mut u32,
        out_data: *mut c_void,
    ) -> OSStatus;
}

/// A toggle shortcut registered with macOS. Dropping it releases the key.
pub struct ToggleWatcher {
    reference: EventHotKeyRef,
}

// SAFETY: `reference` is an opaque token owned by the system. Nothing reads
// through it; it only goes back to UnregisterEventHotKey, which takes calls
// from any thread.
unsafe impl Send for ToggleWatcher {}

/// Where the handler finds the live sender. The handler stays installed for
/// the life of the process, so it reads the sender from here instead of
/// holding a pointer that a dropped registration could invalidate.
static SENDER: Mutex<Option<Sender<TriggerEvent>>> = Mutex::new(None);

/// Whether the once-per-process handler is installed. Its reference is
/// never needed again (the handler stays for the life of the process), so
/// only the outcome is kept.
static HANDLER: OnceLock<bool> = OnceLock::new();

impl Drop for ToggleWatcher {
    fn drop(&mut self) {
        // SAFETY: `reference` came from a successful RegisterEventHotKey and
        // is used exactly once, here.
        unsafe { UnregisterEventHotKey(self.reference) };
        clear_sender();
    }
}

/// Register `hotkey` system-wide and publish one event per press.
pub fn spawn_toggle(hotkey: &HotKey, sender: Sender<TriggerEvent>) -> Result<ToggleWatcher> {
    let key = u32::from(virtual_key(hotkey.key)?);
    let modifiers = carbon_modifiers(hotkey.modifiers);
    if !*HANDLER.get_or_init(install_handler) {
        return Err(Error::ShortcutUnavailable(
            "macOS could not start watching for shortcuts. Choose Hold to talk instead.".to_owned(),
        ));
    }
    let mut reference: EventHotKeyRef = std::ptr::null_mut();
    // SAFETY: plain Carbon calls with a live target and an out-pointer.
    let status = unsafe {
        RegisterEventHotKey(
            key,
            modifiers,
            EventHotKeyId {
                signature: HOTKEY_SIGNATURE,
                id: HOTKEY_ID,
            },
            GetApplicationEventTarget(),
            0,
            &mut reference,
        )
    };
    if status != NO_ERR {
        return Err(registration_error(status, hotkey));
    }
    replace_sender(sender);
    Ok(ToggleWatcher { reference })
}

/// Install the once-per-process hotkey handler; `false` when it failed.
fn install_handler() -> bool {
    let types = [EventTypeSpec {
        event_class: EVENT_CLASS_KEYBOARD,
        event_kind: EVENT_HOT_KEY_PRESSED,
    }];
    let mut reference: EventHotKeyRef = std::ptr::null_mut();
    // SAFETY: one EventTypeSpec, the handler signature matches Carbon's
    // EventHandlerProcPtr, and no user data is passed.
    let status = unsafe {
        InstallEventHandler(
            GetApplicationEventTarget(),
            on_hot_key,
            types.len() as u32,
            types.as_ptr(),
            std::ptr::null_mut(),
            &mut reference,
        )
    };
    status == NO_ERR
}

/// Carbon calls this on the main thread for every registered hotkey press.
unsafe extern "C" fn on_hot_key(
    _caller: EventHandlerCallRef,
    event: EventRef,
    _user_data: *mut c_void,
) -> OSStatus {
    let mut id = EventHotKeyId {
        signature: 0,
        id: 0,
    };
    // SAFETY: reads the event's hotkey id into a buffer of exactly its size.
    let read = unsafe {
        GetEventParameter(
            event,
            TYPE_EVENT_HOT_KEY_ID,
            TYPE_EVENT_HOT_KEY_ID,
            std::ptr::null_mut(),
            size_of::<EventHotKeyId>() as u32,
            std::ptr::null_mut(),
            (&mut id as *mut EventHotKeyId).cast(),
        )
    };
    if read == NO_ERR
        && id.signature == HOTKEY_SIGNATURE
        && id.id == HOTKEY_ID
        && let Some(sender) = current_sender()
    {
        // A full or closed session queue drops the press: a toggle that
        // nobody can act on must never queue up and fire late.
        let _ = sender.try_send(TriggerEvent { pressed: true });
    }
    NO_ERR
}

fn current_sender() -> Option<Sender<TriggerEvent>> {
    SENDER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

fn replace_sender(sender: Sender<TriggerEvent>) {
    *SENDER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(sender);
}

fn clear_sender() {
    *SENDER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Carbon modifier mask for our modifier set.
fn carbon_modifiers(modifiers: Modifiers) -> u32 {
    let mut mask = 0;
    if modifiers.meta {
        mask |= CARBON_COMMAND;
    }
    if modifiers.shift {
        mask |= CARBON_SHIFT;
    }
    if modifiers.alt {
        mask |= CARBON_OPTION;
    }
    if modifiers.ctrl {
        mask |= CARBON_CONTROL;
    }
    mask
}

/// macOS virtual key code (the ANSI layout, as in Events.h) for a key.
fn virtual_key(key: Key) -> Result<u8> {
    /// `kVK_ANSI_A` ..= `kVK_ANSI_Z` in alphabetical order: the codes do
    /// not follow the alphabet, so they are listed key by key.
    const LETTERS: [u8; 26] = [
        0x00, 0x0B, 0x08, 0x02, 0x0E, 0x03, 0x05, 0x04, 0x22, 0x26, 0x28, 0x25, 0x2E, 0x2D, 0x1F,
        0x23, 0x0C, 0x0F, 0x01, 0x11, 0x20, 0x09, 0x0D, 0x07, 0x10, 0x06,
    ];
    /// `kVK_ANSI_1` ..= `kVK_ANSI_0` in digit order.
    const DIGITS: [u8; 10] = [0x1D, 0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1A, 0x1C, 0x19];
    /// `kVK_F1` ..= `kVK_F12`.
    const FUNCTIONS: [u8; 12] = [
        0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F,
    ];
    let code = if let Some(number) = key.function() {
        *FUNCTIONS
            .get(usize::from(number - 1))
            .ok_or_else(unsupported_key)?
    } else if let Some(index) = key.letter() {
        *LETTERS
            .get(usize::from(index))
            .ok_or_else(unsupported_key)?
    } else if let Some(value) = key.digit() {
        *DIGITS.get(usize::from(value)).ok_or_else(unsupported_key)?
    } else {
        match key {
            Key::Space => 0x31,     // kVK_Space
            Key::Tab => 0x30,       // kVK_Tab
            Key::Enter => 0x24,     // kVK_Return
            Key::Backspace => 0x33, // kVK_Delete
            Key::Insert => 0x72,    // kVK_Help
            Key::Delete => 0x75,    // kVK_ForwardDelete
            Key::Home => 0x73,      // kVK_Home
            Key::End => 0x77,       // kVK_End
            Key::PageUp => 0x74,    // kVK_PageUp
            Key::PageDown => 0x79,  // kVK_PageDown
            Key::Left => 0x7B,      // kVK_LeftArrow
            Key::Right => 0x7C,     // kVK_RightArrow
            Key::Up => 0x7E,        // kVK_UpArrow
            Key::Down => 0x7D,      // kVK_DownArrow
            Key::Backquote => 0x32, // kVK_ANSI_Grave
            Key::Minus => 0x1B,     // kVK_ANSI_Minus
            Key::Equal => 0x18,     // kVK_ANSI_Equal
            // The accessors above already accepted every valid index, so
            // these arms only catch values the parser never produces.
            Key::Function(_) | Key::Letter(_) | Key::Digit(_) => return Err(unsupported_key()),
        }
    };
    Ok(code)
}

fn unsupported_key() -> Error {
    Error::InvalidShortcut("This key cannot be registered as a shortcut.".to_owned())
}

/// Turn a registration failure into the one action that fixes it.
fn registration_error(status: i32, hotkey: &HotKey) -> Error {
    if status == EVENT_HOT_KEY_EXISTS {
        Error::ShortcutUnavailable(format!(
            "{} is already in use by another app. Choose a different key.",
            hotkey.label(true)
        ))
    } else {
        Error::ShortcutUnavailable(format!(
            "macOS could not register {} (error {status}). Choose a different key.",
            hotkey.label(true)
        ))
    }
}

/// Human-input watcher for macOS: polls the HID state for keyboard-key
/// presses (the same `CGEventSource::key_state` the hold watcher uses,
/// across the whole Carbon key block) with the injection-suppression
/// flag skipping Avoxado's own synthetic events. Pointer clicks are not
/// watched here — Cmd+Tab and every app switch flows through keys, and
/// `CGEventSourceButtonState` is outside the enabled feature set.
pub fn spawn_activity_watcher(sender: Sender<TriggerEvent>) -> Result<Watcher> {
    if !CGPreflightListenEventAccess() {
        return Err(Error::Unavailable(
            "allow Avoxado in System Settings > Privacy & Security > Input Monitoring              so dictation can yield to your typing"
                .to_owned(),
        ));
    }
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_stop = std::sync::Arc::clone(&stop);
    let worker = std::thread::Builder::new()
        .name("avoxado-activity".to_owned())
        .spawn(move || {
            // Carbon keyboard block: 0x00–0x7F covers letters, digits,
            // modifiers, arrows, and function keys.
            const KEY_BLOCK: usize = 0x80;
            let mut prev_down = [false; KEY_BLOCK];
            for (code, prev) in prev_down.iter_mut().enumerate() {
                *prev = CGEventSource::key_state(CGEventSourceStateID::HIDSystemState, code as u16);
            }
            while !worker_stop.load(std::sync::atomic::Ordering::Relaxed) {
                if !avoxado_core::injection_active() {
                    for (code, prev) in prev_down.iter_mut().enumerate() {
                        let down = CGEventSource::key_state(
                            CGEventSourceStateID::HIDSystemState,
                            code as u16,
                        );
                        if down && !*prev {
                            let _ = sender.try_send(TriggerEvent { pressed: true });
                        }
                        *prev = down;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        })
        .map_err(|error| Error::Unavailable(error.to_string()))?;
    Ok(polling::Watcher::from_parts(stop, worker))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn keys_map_to_their_ansi_virtual_key_codes() {
        assert_eq!(virtual_key(Key::Function(9)).unwrap(), 0x65);
        assert_eq!(virtual_key(Key::Function(12)).unwrap(), 0x6F);
        assert_eq!(virtual_key(Key::Letter(0)).unwrap(), 0x00); // A
        assert_eq!(virtual_key(Key::Letter(1)).unwrap(), 0x0B); // B
        assert_eq!(virtual_key(Key::Letter(25)).unwrap(), 0x06); // Z (alphabetical index, not 6)
        assert_eq!(virtual_key(Key::Letter(22)).unwrap(), 0x0D); // W
        assert_eq!(virtual_key(Key::Digit(0)).unwrap(), 0x1D);
        assert_eq!(virtual_key(Key::Digit(9)).unwrap(), 0x19);
        assert_eq!(virtual_key(Key::Space).unwrap(), 0x31);
    }

    #[test]
    fn out_of_range_indices_are_refused_instead_of_wrapping() {
        assert!(virtual_key(Key::Function(0)).is_err());
        assert!(virtual_key(Key::Function(13)).is_err());
        assert!(virtual_key(Key::Letter(26)).is_err());
        assert!(virtual_key(Key::Digit(10)).is_err());
    }

    #[test]
    fn modifiers_become_the_carbon_mask() {
        let all = Modifiers {
            ctrl: true,
            alt: true,
            shift: true,
            meta: true,
        };
        assert_eq!(carbon_modifiers(all), 0x1B00);
        assert_eq!(carbon_modifiers(Modifiers::default()), 0);
    }
}
