// SPDX-License-Identifier: AGPL-3.0-or-later
//! Read-only evdev observation for Linux hold-to-talk.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::Sender;
use evdev::{EventType, KeyCode};
use tracing::{debug, info, warn};

use crate::{Error, Result, TriggerEvent};

/// Resolve a config key name to its evdev code.
pub fn key_code(name: &str) -> Result<KeyCode> {
    let code = match name {
        "KEY_RIGHTALT" => KeyCode::KEY_RIGHTALT,
        "KEY_LEFTALT" => KeyCode::KEY_LEFTALT,
        "KEY_RIGHTCTRL" => KeyCode::KEY_RIGHTCTRL,
        "KEY_LEFTCTRL" => KeyCode::KEY_LEFTCTRL,
        "KEY_RIGHTSHIFT" => KeyCode::KEY_RIGHTSHIFT,
        "KEY_LEFTSHIFT" => KeyCode::KEY_LEFTSHIFT,
        "KEY_F9" => KeyCode::KEY_F9,
        other => return Err(Error::UnknownKey(other.to_owned())),
    };
    Ok(code)
}

/// Linux has no in-process toggle shortcut: the desktop binding runs
/// `avoxado toggle`, so there is nothing for the window to hold on to. The
/// type exists so every platform's window state has the same shape.
pub struct ToggleWatcher;

/// A running global hold binding. Dropping it stops its input workers.
pub struct Watcher {
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl Watcher {
    /// Number of keyboards watched when this binding opened.
    pub fn device_count(&self) -> usize {
        self.workers
            .iter()
            .filter(|worker| !worker.is_finished())
            .count()
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

/// Watch the selected key and publish the combined press/release edges.
pub fn spawn_watcher(key_name: &str, sender: Sender<TriggerEvent>) -> Result<Watcher> {
    let code = key_code(key_name)?;
    let mut watcher = Watcher {
        stop: Arc::new(AtomicBool::new(false)),
        workers: Vec::new(),
    };
    let held = Arc::new(Mutex::new(0usize));
    for (path, mut device) in evdev::enumerate() {
        if !device
            .supported_keys()
            .is_some_and(|keys| keys.contains(code))
            || device.set_nonblocking(true).is_err()
        {
            continue;
        }
        let name = device.name().unwrap_or("?").to_owned();
        let sender = sender.clone();
        let stop = Arc::clone(&watcher.stop);
        let held = Arc::clone(&held);
        let worker = std::thread::Builder::new()
            .name("avoxado-hold-key".to_owned())
            .spawn(move || poll_device(&mut device, code, &sender, &stop, &held))
            .map_err(|e| Error::NoReadableKeyboard {
                key: format!("{key_name} ({e})"),
            })?;
        info!(device = %name, path = %path.display(), key = %key_name, "watching trigger key");
        watcher.workers.push(worker);
    }
    if watcher.workers.is_empty() {
        return Err(Error::NoReadableKeyboard {
            key: key_name.to_owned(),
        });
    }
    Ok(watcher)
}

fn poll_device(
    device: &mut evdev::Device,
    code: KeyCode,
    sender: &Sender<TriggerEvent>,
    stop: &AtomicBool,
    held: &Mutex<usize>,
) {
    let mut down = false;
    while !stop.load(Ordering::Relaxed) {
        match device.fetch_events() {
            Ok(events) => {
                for event in events {
                    if event.event_type() != EventType::KEY
                        || event.code() != code.0
                        || !matches!(event.value(), 0 | 1)
                    {
                        continue;
                    }
                    let pressed = event.value() == 1;
                    if down != pressed {
                        down = pressed;
                        if !send_edge(pressed, sender, stop, held) {
                            return;
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(12));
            }
            Err(e) => {
                warn!(error = %e, "key device error; stopping watch");
                break;
            }
        }
    }
    if down {
        let _ = send_edge(false, sender, stop, held);
    }
}

fn send_edge(
    pressed: bool,
    sender: &Sender<TriggerEvent>,
    stop: &AtomicBool,
    held: &Mutex<usize>,
) -> bool {
    let Ok(mut held) = held.lock() else {
        return false;
    };
    let previously_down = *held != 0;
    if pressed {
        *held += 1;
    } else {
        *held = held.saturating_sub(1);
    }
    if previously_down == (*held != 0) {
        return true;
    }

    let mut event = TriggerEvent { pressed };
    while !stop.load(Ordering::Relaxed) {
        match sender.send_timeout(event, Duration::from_millis(12)) {
            Ok(()) => {
                debug!(pressed, "trigger event");
                return true;
            }
            Err(crossbeam_channel::SendTimeoutError::Timeout(pending)) => event = pending,
            Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => break,
        }
    }
    false
}

/// Substring identifying Avoxado's own uinput device (the typer's
/// virtual keyboard). Its events are ours — synthetic revisions and
/// commits — and must never count as human typing.
const OWN_DEVICE: &str = "avoxado";

/// First button code (BTN_MISC): keyboard keys live below it, pointer
/// buttons at and above it.
const BTN_BLOCK: u16 = 0x100;

/// Watch for **human** input: every keyboard key press from devices
/// that are not Avoxado's own virtual keyboard, plus pointer-button
/// presses from mice (a click into another window is the realistic
/// focus-change signal under Wayland, where no global focus API
/// exists). Each press yields one `TriggerEvent { pressed: true }`.
///
/// This is the revision-tier kill switch: while it is connected, the
/// session may revise its own tail in the target; the first event
/// freezes the tail and drops the session to append-only (ADR-0001 §4).
/// Without a running watcher, revision must stay off — never deleting
/// characters we cannot see outranks any latency win.
pub fn spawn_activity_watcher(sender: Sender<TriggerEvent>) -> Result<Watcher> {
    let mut watcher = Watcher {
        stop: Arc::new(AtomicBool::new(false)),
        workers: Vec::new(),
    };
    let mut keyboards = 0usize;
    let mut pointers = 0usize;
    for (path, mut device) in evdev::enumerate() {
        let name = device.name().unwrap_or_default().to_owned();
        if name.contains(OWN_DEVICE) {
            continue;
        }
        let keys = device.supported_keys();
        let is_keyboard = keys.is_some_and(|keys| keys.contains(KeyCode::KEY_A));
        let is_pointer = keys.is_some_and(|keys| keys.contains(KeyCode::BTN_LEFT));
        if !is_keyboard && !is_pointer {
            continue;
        }
        if device.set_nonblocking(true).is_err() {
            continue;
        }
        let sender = sender.clone();
        let stop = Arc::clone(&watcher.stop);
        let kind = if is_keyboard { "keyboard" } else { "pointer" };
        let worker = std::thread::Builder::new()
            .name("avoxado-activity".to_owned())
            .spawn(move || poll_activity(&mut device, is_keyboard, &sender, &stop))
            .map_err(|e| Error::NoReadableKeyboard {
                key: format!("activity ({e})"),
            })?;
        debug!(
            device = %name,
            path = %path.display(),
            kind,
            "watching for human input"
        );
        if is_keyboard {
            keyboards += 1;
        } else {
            pointers += 1;
        }
        watcher.workers.push(worker);
    }
    if watcher.workers.is_empty() {
        return Err(Error::NoReadableKeyboard {
            key: "activity (no readable input devices)".to_owned(),
        });
    }
    info!(keyboards, pointers, "activity watcher started");
    Ok(watcher)
}

/// Report every key press: keyboard devices report the key block (below
/// the button block), pointer devices report button presses. Auto-repeat
/// (value 2) is ignored — one physical press is one yield.
fn poll_activity(
    device: &mut evdev::Device,
    keyboard: bool,
    sender: &Sender<TriggerEvent>,
    stop: &AtomicBool,
) {
    while !stop.load(Ordering::Relaxed) {
        match device.fetch_events() {
            Ok(events) => {
                for event in events {
                    let in_scope = if keyboard {
                        event.code() < BTN_BLOCK
                    } else {
                        event.code() >= BTN_BLOCK
                    };
                    if event.event_type() != EventType::KEY || event.value() != 1 || !in_scope {
                        continue;
                    }
                    // Bounded channel, drop on full: a yield the session
                    // has not consumed within 16 keystrokes means the
                    // pipeline is wedged anyway; freezing correctness
                    // never depends on delivery latency here.
                    let _ = sender.try_send(TriggerEvent { pressed: true });
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(12));
            }
            Err(e) => {
                warn!(error = %e, "activity device error; stopping watch");
                break;
            }
        }
    }
}
