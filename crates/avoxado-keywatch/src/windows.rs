// SPDX-License-Identifier: AGPL-3.0-or-later
//! Global trigger keys for the Windows interactive session: the hold key
//! is polled, the toggle shortcut is delivered by the system.

use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::Sender;
use windows_sys::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, GetLastError, HWND};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    UnregisterHotKey, VK_F5, VK_F9, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_RCONTROL, VK_RMENU,
    VK_RSHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetMessageW, MSG, PostThreadMessageW, WM_APP, WM_HOTKEY,
};

use crate::{Error, HotKey, Key, Result, TriggerEvent, Watcher, polling};

pub fn spawn_watcher(name: &str, sender: Sender<TriggerEvent>) -> Result<Watcher> {
    let key = match name {
        "KEY_F5" => VK_F5,
        "KEY_F9" => VK_F9,
        "KEY_RIGHTALT" => VK_RMENU,
        "KEY_LEFTALT" => VK_LMENU,
        "KEY_RIGHTCTRL" => VK_RCONTROL,
        "KEY_LEFTCTRL" => VK_LCONTROL,
        "KEY_RIGHTSHIFT" => VK_RSHIFT,
        "KEY_LEFTSHIFT" => VK_LSHIFT,
        _ => return Err(Error::UnknownKey(name.to_owned())),
    };
    polling::spawn(sender, move || key_down(key))
}

fn key_down(key: u16) -> bool {
    // SAFETY: GetAsyncKeyState accepts an integer virtual-key code and no pointers.
    (unsafe { GetAsyncKeyState(i32::from(key)) }) < 0
}

/// App-local id of the one toggle shortcut this process registers.
const TOGGLE_ID: i32 = 1;

/// Registering against no window routes `WM_HOTKEY` to the thread itself.
const NO_WINDOW: HWND = std::ptr::null_mut();

/// Stops the shortcut thread's message loop; `ToggleWatcher::drop` posts it.
const WM_STOP: u32 = WM_APP + 1;

/// How long [`spawn_toggle`] waits for the registration result.
const REGISTRATION_TIMEOUT: Duration = Duration::from_secs(5);

/// A toggle shortcut registered with Windows. The system owns it until this
/// value drops, so the window keeps it for as long as the shortcut is active.
pub struct ToggleWatcher {
    /// Thread that registered the shortcut and pumps its messages.
    thread_id: u32,
    worker: Option<JoinHandle<()>>,
}

impl Drop for ToggleWatcher {
    fn drop(&mut self) {
        // The thread published its id only after RegisterHotKey created its
        // message queue, so the stop message cannot arrive before the queue.
        // SAFETY: three integer arguments.
        unsafe { PostThreadMessageW(self.thread_id, WM_STOP, 0, 0) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Register `hotkey` system-wide and publish one event per press.
///
/// Registration is scoped to the calling process, which is what a dictation
/// shortcut wants: quitting Avoxado releases the key. Windows delivers
/// `WM_HOTKEY` to the thread that registered, so the shortcut gets its own
/// thread with a message loop instead of borrowing the window's.
pub fn spawn_toggle(hotkey: &HotKey, sender: Sender<TriggerEvent>) -> Result<ToggleWatcher> {
    let key = virtual_key(hotkey.key)?;
    let mut modifiers = MOD_NOREPEAT;
    if hotkey.modifiers.alt {
        modifiers |= MOD_ALT;
    }
    if hotkey.modifiers.ctrl {
        modifiers |= MOD_CONTROL;
    }
    if hotkey.modifiers.shift {
        modifiers |= MOD_SHIFT;
    }
    if hotkey.modifiers.meta {
        modifiers |= MOD_WIN;
    }
    let (result_tx, result_rx) = mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("avoxado-toggle-key".to_owned())
        .spawn(move || {
            // SAFETY: registering a hotkey against the thread itself (no
            // window) and reading the failure code right after.
            let registered = unsafe { RegisterHotKey(NO_WINDOW, TOGGLE_ID, modifiers, key) } != 0;
            let failure = (!registered).then(|| unsafe { GetLastError() });
            // SAFETY: reads the calling thread's own id.
            let answered = result_tx.send((unsafe { GetCurrentThreadId() }, failure));
            if registered {
                if answered.is_ok() {
                    pump(&sender);
                }
                // SAFETY: the shortcut was registered by this very thread.
                unsafe { UnregisterHotKey(NO_WINDOW, TOGGLE_ID) };
            }
        })
        .map_err(|error| Error::ShortcutUnavailable(error.to_string()))?;
    let (thread_id, failure) = result_rx
        .recv_timeout(REGISTRATION_TIMEOUT)
        .map_err(|_| Error::ShortcutUnavailable("the shortcut worker did not answer".to_owned()))?;
    let Some(failure) = failure else {
        return Ok(ToggleWatcher {
            thread_id,
            worker: Some(worker),
        });
    };
    // Registration failed: nothing is held, so the thread is done.
    let _ = worker.join();
    Err(registration_error(failure, hotkey))
}

/// Wait for shortcut presses until the stop message arrives.
fn pump(sender: &Sender<TriggerEvent>) {
    let mut message = MSG::default();
    // GetMessageW returns 0 for WM_QUIT and -1 on failure; both end the loop.
    // SAFETY: writes one MSG record.
    while unsafe { GetMessageW(&mut message, NO_WINDOW, 0, 0) } > 0 {
        if message.message == WM_HOTKEY && message.wParam == TOGGLE_ID as usize {
            // A full or closed session queue drops the press: a toggle that
            // nobody can act on must never queue up and fire late.
            let _ = sender.try_send(TriggerEvent { pressed: true });
        } else if message.message == WM_STOP {
            break;
        }
    }
}

/// Windows virtual-key code for a key of our vocabulary.
fn virtual_key(key: Key) -> Result<u32> {
    let code = if let Some(number) = key.function() {
        0x70 + u32::from(number - 1) // VK_F1 ..= VK_F12
    } else if let Some(index) = key.letter() {
        0x41 + u32::from(index) // 'A' ..= 'Z'
    } else if let Some(value) = key.digit() {
        0x30 + u32::from(value) // '0' ..= '9'
    } else {
        match key {
            Key::Space => 0x20,     // VK_SPACE
            Key::Tab => 0x09,       // VK_TAB
            Key::Enter => 0x0D,     // VK_RETURN
            Key::Backspace => 0x08, // VK_BACK
            Key::Insert => 0x2D,    // VK_INSERT
            Key::Delete => 0x2E,    // VK_DELETE
            Key::Home => 0x24,      // VK_HOME
            Key::End => 0x23,       // VK_END
            Key::PageUp => 0x21,    // VK_PRIOR
            Key::PageDown => 0x22,  // VK_NEXT
            Key::Left => 0x25,      // VK_LEFT
            Key::Right => 0x27,     // VK_RIGHT
            Key::Up => 0x26,        // VK_UP
            Key::Down => 0x28,      // VK_DOWN
            Key::Backquote => 0xC0, // VK_OEM_3
            Key::Minus => 0xBD,     // VK_OEM_MINUS
            Key::Equal => 0xBB,     // VK_OEM_PLUS
            // The accessors above already accepted every valid index, so
            // these arms only catch values the parser never produces.
            Key::Function(_) | Key::Letter(_) | Key::Digit(_) => {
                return Err(Error::InvalidShortcut(
                    "This key cannot be registered as a Windows shortcut.".to_owned(),
                ));
            }
        }
    };
    Ok(code)
}

/// Turn a registration failure into the one action that fixes it.
fn registration_error(code: u32, hotkey: &HotKey) -> Error {
    if code == ERROR_HOTKEY_ALREADY_REGISTERED {
        Error::ShortcutUnavailable(format!(
            "{} is already in use by another app. Choose a different key.",
            hotkey.label(false)
        ))
    } else {
        Error::ShortcutUnavailable(format!(
            "Windows could not register {} (error {code}). Choose a different key.",
            hotkey.label(false)
        ))
    }
}

/// Human-input watcher for Windows: a 20 ms `GetAsyncKeyState` scan
/// over the whole virtual-key space — keyboard keys and mouse buttons
/// (a click into another window is the realistic focus-change signal).
///
/// Avoxado's own synthetic input is skipped via the injection
/// suppression flag (Linux filters by device instead, which is
/// airtight; here the flag is best-effort: events landing in the tiny
/// window around a suppress-guard boundary could surface as a false
/// yield — the consequence is one frozen tail, never lost text).
pub fn spawn_activity_watcher(sender: Sender<TriggerEvent>) -> Result<Watcher> {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_stop = std::sync::Arc::clone(&stop);
    let worker = std::thread::Builder::new()
        .name("avoxado-activity".to_owned())
        .spawn(move || {
            // Previously-down snapshot for edge detection (a press is
            // the up→down transition; auto-repeat never re-presses).
            // Index 0 is unused: virtual-key code 0 does not exist.
            let mut prev_down = [false; 256];
            for (code, prev) in prev_down.iter_mut().enumerate().skip(1) {
                *prev = key_down(code as u16);
            }
            while !worker_stop.load(std::sync::atomic::Ordering::Relaxed) {
                if !avoxado_core::injection_active() {
                    for (code, prev) in prev_down.iter_mut().enumerate().skip(1) {
                        let down = key_down(code as u16);
                        if down && !*prev {
                            let _ = sender.try_send(TriggerEvent { pressed: true });
                        }
                        *prev = down;
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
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
    fn keys_map_to_their_virtual_key_codes() {
        assert_eq!(virtual_key(Key::Function(1)).unwrap(), 0x70);
        assert_eq!(virtual_key(Key::Function(12)).unwrap(), 0x7B);
        assert_eq!(virtual_key(Key::Letter(0)).unwrap(), 0x41);
        assert_eq!(virtual_key(Key::Letter(25)).unwrap(), 0x5A);
        assert_eq!(virtual_key(Key::Digit(0)).unwrap(), 0x30);
        assert_eq!(virtual_key(Key::Digit(9)).unwrap(), 0x39);
        assert_eq!(virtual_key(Key::Space).unwrap(), 0x20);
    }

    #[test]
    fn out_of_range_indices_are_refused_instead_of_wrapping() {
        assert!(virtual_key(Key::Function(0)).is_err());
        assert!(virtual_key(Key::Function(13)).is_err());
        assert!(virtual_key(Key::Letter(26)).is_err());
        assert!(virtual_key(Key::Digit(10)).is_err());
    }

    #[test]
    fn an_already_registered_shortcut_names_the_fix() {
        let error = registration_error(
            ERROR_HOTKEY_ALREADY_REGISTERED,
            &HotKey::parse("Ctrl+Alt+D").unwrap(),
        );
        assert_eq!(
            error.to_string(),
            "Ctrl + Alt + D is already in use by another app. Choose a different key."
        );
    }
}
