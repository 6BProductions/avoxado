// SPDX-License-Identifier: AGPL-3.0-or-later
//! The macOS menu-bar icon and the Windows taskbar icon: a native status
//! item mirroring the Linux tray's action contract, built on `tray-icon`
//! (NSStatusItem / Shell_NotifyIcon). Menu clicks arrive on a channel the
//! front-end drains, exactly like the D-Bus tray. The item must be built
//! on the main thread, which `App::new` already runs on.

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};

/// What the user clicked in the menu. The record entry toggles: which
/// command it means is decided by the front-end's session state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    ToggleRecording,
    CopyLatestTranscript,
    OpenSheet,
    Quit,
}

/// The tray art: the mono mark on macOS, where template images adapt to
/// the menu bar's light/dark appearance automatically, and the full app
/// icon on Windows taskbars.
#[cfg(not(target_os = "windows"))]
const TRAY_ICON_PNG: &[u8] = include_bytes!("../assets/icons/avoxado-tray-mono.png");
#[cfg(target_os = "windows")]
const TRAY_ICON_PNG: &[u8] = include_bytes!("../assets/icons/avoxado-app-128.png");

/// Handle to the live status item. Dropping it removes the icon, so the
/// front-end keeps this around for the app's whole life.
pub struct TrayHandle {
    /// Held for its lifetime, never read: dropping the icon removes the
    /// status item from the menu bar / taskbar.
    #[allow(dead_code)]
    tray: tray_icon::TrayIcon,
    record: MenuItem,
    copy: MenuItem,
    model: MenuItem,
}

impl TrayHandle {
    /// Reflect the session: the record entry's wording flips between
    /// start and stop, and copying needs a transcript to copy.
    pub fn update_menu(&self, state: avoxado_core::SessionState, transcript_available: bool) {
        self.record
            .set_text(if state == avoxado_core::SessionState::Listening {
                "Stop recording"
            } else {
                "Start recording"
            });
        self.copy.set_enabled(transcript_available);
    }

    /// Name the active model on a disabled info row.
    pub fn update_model(&self, model: &str) {
        self.model.set_text(format!("Model: {model}"));
    }
}

/// Build the status item on the current (main) thread and start the
/// forwarder that turns menu clicks into [`TrayAction`]s on `tx`.
pub fn spawn_tray(
    tx: crossbeam_channel::Sender<TrayAction>,
    has_transcript: bool,
    model: Option<&str>,
) -> Option<TrayHandle> {
    let img = image::load_from_memory(TRAY_ICON_PNG).ok()?.to_rgba8();
    let img = image::imageops::resize(&img, 44, 44, image::imageops::FilterType::Lanczos3);
    let (width, height) = (img.width(), img.height());
    let icon = tray_icon::Icon::from_rgba(img.into_raw(), width, height).ok()?;

    let menu = Menu::new();
    let record = MenuItem::with_id("avoxado-record", "Start recording", true, None);
    menu.append(&record).ok()?;
    let copy = MenuItem::with_id(
        "avoxado-copy",
        "Copy latest transcript",
        has_transcript,
        None,
    );
    menu.append(&copy).ok()?;
    menu.append(&PredefinedMenuItem::separator()).ok()?;
    let show = MenuItem::with_id("avoxado-show", "Show Avoxado", true, None);
    menu.append(&show).ok()?;
    let model_item = MenuItem::with_id("avoxado-model", "Model: none", false, None);
    menu.append(&model_item).ok()?;
    menu.append(&PredefinedMenuItem::separator()).ok()?;
    let quit = MenuItem::with_id("avoxado-quit", "Quit Avoxado", true, None);
    menu.append(&quit).ok()?;

    let mut builder = tray_icon::TrayIconBuilder::new()
        .with_id("avoxado")
        .with_menu(Box::new(menu))
        .with_tooltip("Avoxado — voice dictation");
    // The mono mark drawn as a macOS template image recolors with the
    // menu bar; Windows takes the full-color app icon.
    #[cfg(target_os = "macos")]
    {
        builder = builder.with_icon_templated(icon);
    }
    #[cfg(target_os = "windows")]
    {
        builder = builder.with_icon(icon);
    }
    let tray = builder.build().ok()?;
    if let Some(model) = model {
        tray.set_tooltip(Some(format!("Avoxado — {model}"))).ok();
    }

    std::thread::Builder::new()
        .name("avoxado-tray-events".to_owned())
        .spawn(move || {
            // The menu crate's global event pump; one instance per process.
            while let Ok(event) = MenuEvent::receiver().recv() {
                let action = match event.id.0.as_str() {
                    "avoxado-record" => Some(TrayAction::ToggleRecording),
                    "avoxado-copy" => Some(TrayAction::CopyLatestTranscript),
                    "avoxado-show" => Some(TrayAction::OpenSheet),
                    "avoxado-quit" => Some(TrayAction::Quit),
                    _ => None,
                };
                if let Some(action) = action {
                    if tx.send(action).is_err() {
                        return;
                    }
                }
            }
        })
        .ok()?;

    Some(TrayHandle {
        tray,
        record,
        copy,
        model: model_item,
    })
}
