// SPDX-License-Identifier: AGPL-3.0-or-later
//! Trigger-key registration across desktops: the user clicks one button
//! (or runs one command) and the toggle shortcut lands wherever it applies.
//!
//! Toggle mode differs by platform. A Linux desktop (COSMIC or GNOME) owns
//! the shortcut and runs `avoxado toggle` through the control socket.
//! Windows and macOS register the shortcut in-process with the system,
//! which reports each press to the session.

use avoxado_core::{Error, Paths, Result};
use crossbeam_channel::Receiver;

type TriggerReceiver = Receiver<avoxado_keywatch::TriggerEvent>;

pub fn watch_hold(key: &str) -> Result<(avoxado_keywatch::Watcher, TriggerReceiver)> {
    let (sender, receiver) = crossbeam_channel::bounded(32);
    let watcher = avoxado_keywatch::spawn_watcher(key, sender)?;
    Ok((watcher, receiver))
}

/// Register the toggle shortcut with the system (Windows, macOS).
#[cfg(all(feature = "gui", any(windows, target_os = "macos")))]
fn watch_toggle(binding: &str) -> Result<(avoxado_keywatch::ToggleWatcher, TriggerReceiver)> {
    let hotkey = avoxado_keywatch::HotKey::parse(binding)?;
    let (sender, receiver) = crossbeam_channel::bounded(32);
    let watcher = avoxado_keywatch::spawn_toggle(&hotkey, sender)?;
    Ok((watcher, receiver))
}

/// In-process trigger sources for one configuration, owned by the window.
#[cfg(feature = "gui")]
#[derive(Default)]
pub struct Binding {
    /// Global hold-to-talk watcher, when hold mode found a key source.
    pub hold: Option<avoxado_keywatch::Watcher>,
    /// Key edges from `hold`, selected on by the session loop.
    pub hold_events: Option<TriggerReceiver>,
    /// System toggle shortcut (Windows, macOS).
    pub toggle: Option<avoxado_keywatch::ToggleWatcher>,
    /// Presses from `toggle`, selected on by the session loop.
    pub toggle_events: Option<TriggerReceiver>,
}

/// Start the in-process half of a trigger configuration.
///
/// Nothing is registered with the desktop here, and a failure leaves the
/// caller's current binding untouched because nothing has been swapped yet.
#[cfg(feature = "gui")]
pub fn bind(trigger: &avoxado_core::Trigger) -> Result<Binding> {
    use avoxado_core::TriggerMode;

    match trigger.mode {
        TriggerMode::Hold => match watch_hold(&trigger.key) {
            Ok((watcher, receiver)) => Ok(Binding {
                hold: Some(watcher),
                hold_events: Some(receiver),
                ..Default::default()
            }),
            // F9 keeps working while the window is focused, so a missing
            // global source is not an error for that key.
            Err(_) if trigger.key == "KEY_F9" => Ok(Binding::default()),
            #[cfg(target_os = "macos")]
            Err(error) => Err(error),
            #[cfg(not(target_os = "macos"))]
            Err(_) => Err(Error::Model(
                "This key needs keyboard access. Use F9 or Toggle instead.".to_owned(),
            )),
        },
        #[cfg(any(windows, target_os = "macos"))]
        TriggerMode::Toggle => {
            watch_toggle(&trigger.toggle_key).map(|(watcher, receiver)| Binding {
                toggle: Some(watcher),
                toggle_events: Some(receiver),
                ..Default::default()
            })
        }
        // The desktop owns the toggle shortcut on Linux; the control socket
        // receives `avoxado toggle` with nothing held in the window.
        #[cfg(not(any(windows, target_os = "macos")))]
        TriggerMode::Toggle => Ok(Binding::default()),
    }
}

/// Whether `XDG_CURRENT_DESKTOP` names `name`. Linux only: the desktops it
/// names are where Avoxado registers toggle shortcuts.
#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn is_desktop(name: &str) -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
        desktop
            .split(':')
            .any(|part| part.eq_ignore_ascii_case(name))
    })
}

/// Hand the toggle shortcut to the active desktop. Windows and macOS
/// register it from inside the running app, so there is nothing to do.
#[cfg(feature = "gui")]
pub fn register_toggle_here(key: &str) -> Result<()> {
    #[cfg(any(windows, target_os = "macos"))]
    {
        // The desktop owns no shortcut on these platforms; the system-wide
        // one comes from the app's own registration.
        let _ = key;
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    desktop_toggle(key).map(|_| ())
}

/// Remove Avoxado's toggle shortcut from the active desktop. Windows and
/// macOS release it when the app's own registration drops.
#[cfg(feature = "gui")]
pub fn unregister_toggle_here() -> Result<()> {
    #[cfg(any(windows, target_os = "macos"))]
    {
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    if is_desktop("COSMIC") {
        crate::cosmic::unregister_toggle_binding()
    } else if is_desktop("GNOME") {
        crate::gnome::unregister_toggle_binding()
    } else {
        Ok(())
    }
}

/// `avoxado hotkey <key>`: make `key` the toggle shortcut.
pub fn register_toggle(binding: &str, paths: &Paths) -> Result<String> {
    let binding = binding.trim();
    if binding.is_empty() {
        return Err(Error::Model("Choose a toggle key first.".to_owned()));
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        save_toggle_shortcut(binding, paths)
    }
    // On Linux the desktop owns the shortcut, so this verb registers it there.
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = paths;
        desktop_toggle(binding)
    }
}

/// Register a toggle key with the active Linux desktop.
#[cfg(not(any(windows, target_os = "macos")))]
fn desktop_toggle(binding: &str) -> Result<String> {
    if is_desktop("COSMIC") {
        if !binding
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(Error::Model(
                "Enter a COSMIC key name such as F9 or XF86AudioPlay.".to_owned(),
            ));
        }
        crate::cosmic::register_toggle_binding(binding)
    } else if is_desktop("GNOME") {
        crate::gnome::register_toggle_binding(binding)
    } else {
        Err(Error::Model(
            "Use your desktop’s shortcut settings to bind `avoxado toggle`.".to_owned(),
        ))
    }
}

/// Windows and macOS register the shortcut from the running app, so the
/// command-line verb records the choice instead.
#[cfg(any(windows, target_os = "macos"))]
fn save_toggle_shortcut(binding: &str, paths: &Paths) -> Result<String> {
    use avoxado_core::{Config, TriggerMode};

    let hotkey = avoxado_keywatch::HotKey::parse(binding)?;
    let canonical = hotkey.canonical();
    let mut config = Config::load(None, paths)?;
    if config.trigger.mode != TriggerMode::Toggle || config.trigger.toggle_key != canonical {
        config.trigger.mode = TriggerMode::Toggle;
        config.trigger.toggle_key = canonical;
        config.save(paths)?;
    }
    Ok(format!(
        "Toggle shortcut {} saved. Avoxado registers it when it starts; apply it in Settings to use it now.",
        hotkey.label(cfg!(target_os = "macos"))
    ))
}
