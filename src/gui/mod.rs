// SPDX-License-Identifier: AGPL-3.0-or-later
//! The graphical front-end: a frameless, floating, non-activating
//! "recording sheet": the window never steals focus from the
//! app you are dictating into.
//!
//! Layout (Dieter Rams x cyberpunk hardware): one rounded card floating on
//! the desktop, a dancing-strings oscilloscope as the canvas, a floating
//! action row, and a transcript that gets out of the way. Modules:
//!
//! - [`theme`]: token struct + three skins
//! - [`widgets`]: chrome: header, tabs, action pills, cards
//! - [`live`]/[`models`]/[`settings`]: the three screens
//! - [`walkthrough`]: the first-launch carousel, with [`mascot`] as its guide

mod audio_settings;
mod brand;
mod history;
mod live;
mod mascot;
mod material;
mod models;
mod pill;
mod plugin_tab;
mod settings;
pub mod theme;
mod transcripts;
mod update_notice;
mod walkthrough;
// The plug-ins draw their own settings rows with the sheet's chrome, so
// they need these widgets too.
pub(crate) mod widgets;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Instant;

use avoxado_core::{Config, CoreEvent, Paths, Result, SessionState, Typer};
use avoxado_models::{ModelRecord, Registry, RegistryEvent, WatchConfig, Watcher};
use eframe::egui;
use tracing::debug;
#[cfg(target_os = "linux")]
use winit::platform::x11::EventLoopBuilderExtX11 as _;

use crate::catalog::{DownloadState, Downloads};
use crate::session::{Command, Session};
use crate::trigger::Binding as TriggerBinding;
use crate::updates;
use theme::Theme;

/// Which screen the slim sheet itself shows (in-sheet navigation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetScreen {
    Dictate,
    Catalog,
    History,
    Settings,
    /// The first-launch carousel.
    Walkthrough,
}

// --- Window geometry: named constants ARE the design (SLIM guide §2) ---

/// Full chassis width.
pub(crate) const SHEET_WIDTH: f32 = 560.0;
/// Full chassis height.
pub(crate) const SHEET_HEIGHT: f32 = 640.0;
/// Mini bar width (a horizontal strip).
pub(crate) const MINI_WIDTH: f32 = 480.0;
/// Mini bar height (a title-bar-height player).
pub(crate) const MINI_HEIGHT: f32 = 58.0;

const MODE_TRANSITION_MS: u64 = 260;

/// Entrance fade for a window that starts in pill mode, timed from its first UI pass.
pub(crate) const PILL_BORN_FADE_MS: u64 = 220;
/// Chassis entrance reveal for the process-handoff fallback.
pub(crate) const SHEET_BORN_FADE_MS: u64 = 260;
/// Exit dissolve for the process-handoff fallback.
pub(crate) const FADE_OUT_MS: u64 = 220;

/// The ONE function that knows how big the window should be. Used by
/// `set_mode` (once, on switch), the per-frame watchdog (reconcile), and
/// the startup viewport builder — three callers, one truth. Never let a
/// second place invent a size.
pub(crate) fn target_size(mini: bool) -> egui::Vec2 {
    if mini {
        egui::vec2(MINI_WIDTH, MINI_HEIGHT)
    } else {
        egui::vec2(SHEET_WIDTH, SHEET_HEIGHT)
    }
}

fn window_level(mini: bool) -> egui::WindowLevel {
    if mini {
        egui::WindowLevel::AlwaysOnTop
    } else {
        egui::WindowLevel::Normal
    }
}

struct ModeTransition {
    mini: bool,
    from: egui::Vec2,
    started: Instant,
}

impl ModeTransition {
    fn size_at(&self, elapsed: std::time::Duration) -> egui::Vec2 {
        let t = elapsed.as_secs_f32() * 1000.0 / MODE_TRANSITION_MS as f32;
        let to = target_size(self.mini);
        if t >= 1.0 {
            to
        } else {
            let height = fade_ease(t);
            // Move the side edge once the sheet's full-width controls have
            // begun to fade. On expand, open that edge before restoring them.
            let width = if self.mini {
                fade_ease(((height - 0.25) / 0.75).clamp(0.0, 1.0))
            } else {
                1.0 - fade_ease(((0.75 - height) / 0.75).clamp(0.0, 1.0))
            };
            self.from + (to - self.from) * egui::vec2(width, height)
        }
    }
}

/// The eframe application state.
pub struct App {
    session: Session,
    waveform: avoxado_audio::WaveformFeed,
    capture_requested: Arc<AtomicBool>,
    /// Watcher handle (kept alive for the window's lifetime; its events
    /// arrive on `models_changed_rx`).
    #[allow(dead_code)]
    watcher: Watcher,
    registry: Registry,
    models: Vec<ModelRecord>,
    models_changed_rx: std::sync::mpsc::Receiver<RegistryEvent>,
    active_model: Option<String>,
    /// Configured model name (config.toml): preferred for auto-activation.
    preferred_model: Option<String>,
    /// Resolved paths (persisting choices).
    config_paths: Paths,
    /// One-shot auto-activation guard.
    auto_activate_done: bool,
    state: SessionState,
    /// All persisted transcripts, oldest first (file order).
    transcripts: Vec<transcripts::TranscriptEntry>,
    /// Transcript panel sort: newest first (default) or oldest first.
    sort_newest_first: bool,
    history_search: String,
    confirm_clear_history: bool,
    /// Model card currently showing its confirm click (two-step removal,
    /// same destructive pattern as `confirm_clear_history`). Holds the id.
    arm_delete: Option<String>,
    /// Active model awaiting deletion: `UnloadModel` was sent, and the
    /// folder is removed only once the session confirms the engine is
    /// dropped (platforms that lock open files would refuse the delete).
    pending_delete: Option<ModelRecord>,
    session_error: Option<String>,
    /// The link opener child in flight. Polled every logic tick so a
    /// failed default-browser handler surfaces as an error instead of a
    /// silent nothing (see [`App::open_url`]).
    open_child: Option<(std::process::Child, String)>,
    typer_notice_dismissed: bool,
    downloads: Downloads,
    /// Finished downloads, oldest first; each one switches the session to
    /// the fresh model (see `poll_channels`).
    download_completed: crossbeam_channel::Receiver<String>,
    download_states: Arc<Mutex<Vec<DownloadState>>>,
    /// Whether the root viewport is showing the pill.
    mini: bool,
    /// X11 allows the root window to change form without restarting the app.
    resize_in_place: bool,
    mode_transition: Option<ModeTransition>,
    /// First-painted-frame instant (set on the first `ui` pass): anchors
    /// the pill's entrance fade. NOT process birth - boot (wgpu init,
    /// model load) runs 300-500ms past `Instant::now()` in `run`, so a
    /// birth-anchored 220ms fade would elapse before any pixel exists and
    /// the bar would still pop in at full opacity (probe-verified E2E).
    born: Option<Instant>,
    /// Whether the root window is hidden in the system tray.
    sheet_minimized: bool,
    /// The green dot requested a tray hide on the next pass.
    tray_minimize_requested: bool,
    /// Initial scan completion flag.
    initial_scan_done: bool,
    /// System tray handle.
    #[cfg(all(feature = "tray", target_os = "linux"))]
    tray: Option<avoxado_tray::TrayHandle>,
    #[cfg(all(feature = "tray", target_os = "linux"))]
    tray_rx: crossbeam_channel::Receiver<avoxado_tray::TrayAction>,
    /// The tray action channel's sender, shared with the desktop
    /// notifications: a notification click arrives as `OpenSheet`, the
    /// same path the tray menu's restore action takes.
    #[cfg(all(feature = "tray", target_os = "linux"))]
    tray_tx: crossbeam_channel::Sender<avoxado_tray::TrayAction>,
    #[cfg(all(feature = "gui", any(windows, target_os = "macos")))]
    tray: Option<crate::tray::TrayHandle>,
    #[cfg(all(feature = "gui", any(windows, target_os = "macos")))]
    tray_rx: crossbeam_channel::Receiver<crate::tray::TrayAction>,
    /// Set when an external action requests the main sheet to restore.
    sheet_restore_requested: bool,
    /// Set when an external action requests clean application shutdown.
    quit_requested: bool,
    /// Yellow dot pressed: collapse into the pill.
    pill_requested: bool,
    /// Form handoff in flight: the replacement instance is booting; this
    /// window dissolves and closes itself at fade end (see
    /// `handoff_exit`) - the child owns the screen from there.
    handoff: Option<HandoffState>,
    /// Parent-side exit phase of a form handoff: begins the moment the
    /// replacement spawns (instant click feedback), drives the dissolve
    /// for `FADE_OUT_MS`, then - after a child liveness check - the GO
    /// marker is touched and the window closes itself gracefully. Never
    /// minimize here: COSMIC plays its dock-dive animation for
    /// client-requested minimize (see the const block above).
    handoff_exit: Option<Instant>,
    /// Whether the GO marker has been written (once): the child waits
    /// for it before creating its window, so the two forms never
    /// overlap on screen.
    go_signaled: bool,
    /// Marker path inherited via `AVOXADO_HANDOFF_READY`: this instance
    /// touches it after its second frame so the parent closes seamlessly.
    ready_path: Option<std::path::PathBuf>,
    /// Whether `ready_path` has been touched (once).
    ready_signaled: bool,
    /// ui() frame counter (drives the readiness signal above).
    frame_count: u32,
    /// Uinput availability (drives the diagnostics hint).
    typer_ok: bool,
    typer_note: String,
    trigger_note: String,

    // --- live-screen state ---
    /// Instant the current run started (for the recording timer).
    run_started: Option<Instant>,
    /// Duration accumulated across pauses in the current run.
    run_accumulated: std::time::Duration,
    /// Finals of the current run (count and last text). When the window is
    /// hidden the run-end notification summarizes them — one notification
    /// per recording, never per sentence.
    run_finals: u32,
    run_last_text: String,
    last_frame: Option<Instant>,

    // --- settings state ---
    mic_devices: Vec<String>,
    settings_probe: Option<avoxado_audio::Capture>,
    probe_error: Option<String>,
    probe_last_packet: Option<Instant>,
    probe_level: f32,
    /// The configured mic (config.toml) as UI state, so labels never depend
    /// on the probe being alive (the probe only runs on the Audio screen).
    configured_mic: Option<String>,
    active_trigger: avoxado_core::Trigger,
    trigger_draft: avoxado_core::Trigger,
    /// Live key sources of `active_trigger` (hold watcher, toggle shortcut).
    binding: TriggerBinding,
    focused_hold_down: bool,
    trigger_status: Option<(bool, String)>,
    // --- first-launch walkthrough ---
    /// Where the walkthrough is and what it has seen.
    tour: walkthrough::Tour,
    /// The "Show the setup walkthrough on launch" setting, as saved.
    show_walkthrough: bool,
    /// Recent microphone peaks for the walkthrough's voice bloom. Fed by
    /// the settings meter, which that page keeps open.
    tour_waveform: avoxado_audio::WaveformFeed,
    #[cfg(target_os = "linux")]
    autostart_on: bool,
    /// Active skin id (persisted via config).
    theme_id: String,
    /// Active skin (applied each frame).
    theme: Theme,
    shell_texture: Option<egui::TextureHandle>,
    /// Skin id already applied to the context (style changes force
    /// repaints; applying every frame = 100% CPU idle).
    theme_applied: Option<String>,
    // --- live recording sheet state ---
    pub(crate) editing_transcript: Option<(usize, String)>,
    pub(crate) toast: Option<(Instant, String)>,

    // --- audio tuning state ---
    pub(crate) vad_sensitivity: u8,
    pub(crate) silence_timeout_sec: f32,
    audio_test_timer: Option<(Instant, Option<f32>)>,
    audio_test_result: Option<audio_settings::MicTestResult>,

    // --- models screen state ---
    /// Which screen the slim sheet shows (dictate vs catalog).
    sheet_screen: SheetScreen,
    /// Free-text search over the catalog.
    model_search: String,
    /// Active semantic filter chip on the catalog sheet.
    model_filter: models::Filter,
    /// Active tab on the in-sheet settings screen.
    settings_tab: settings::SettingsTab,
    /// Recognition latency of the latest utterance (diagnostics readout).
    last_latency_ms: u64,
    /// Live streaming hypothesis (cyan text in the transcript bubble).
    partial_text: Option<String>,
    /// Continuous-dictation draft: the agreed prefix (ink) and the
    /// revisable tail (dimmed), from `PartialDraft` events.
    draft_stable: Option<String>,
    draft_tentative: Option<String>,
    /// This machine's accelerator profile (probed once, cached).
    machine: crate::catalog::MachineProfile,
    /// Catalog index awaiting a "download anyway" confirmation after an
    /// advisory requirement check (see ADR §6.5 of the design doc).
    download_confirm: Option<usize>,
    /// Continuous-dictation toggle state (persisted via config).
    continuous_enabled: bool,
    /// In-place tail correction (persisted via config). Opt-in: it is
    /// the one part of live dictation that rewrites text already in the
    /// target window.
    revision_enabled: bool,
    /// Notify about finished recordings while the window is hidden
    /// (persisted via config, `notifications.ready`).
    notify_ready: bool,
    /// Copy finished runs to the clipboard (persisted via config,
    /// `copy_to_clipboard`).
    copy_to_clipboard: bool,
    /// Open hardware-requirement modal (hard-gated download).
    hw_modal: Option<crate::catalog::Requirements>,
    /// Press-to-talk press timestamp on the hero button (click vs hold).

    // --- plug-ins ---
    /// Every plug-in in this build, in pipeline order.
    plugins: crate::plugins::Plugins,
    /// Each plug-in's own settings, persisted together in `plugins.toml`.
    plugin_settings: avoxado_core::PluginSettings,
    /// Which premium plug-ins this user may run. Empty while every plug-in
    /// is free.
    grants: avoxado_core::Entitlements,
    /// A second set of the text processors, for the sheet's own use on text it
    /// already holds ("Fix punctuation"). The session owns the first set.
    text_fix: Vec<Box<dyn avoxado_core::TextProcessor>>,

    // --- new-version checks ---
    /// The check thread while checks are on. Dropping it ends the thread.
    checker: Option<updates::Checker>,
    /// Whether `updates.check` is on, as saved.
    update_checks: bool,
    /// The release whose banner was closed (`updates.dismissed`), as saved.
    update_dismissed: Option<String>,
    /// What the last check found, as the Updates section shows it.
    update_status: update_notice::UpdateStatus,
    /// A manual "Check now" is in flight. Only such a check reports a failure.
    update_check_requested: bool,
    /// The release the desktop pop-up was shown for, so it appears once.
    /// The pop-up exists only where the tray does.
    #[cfg(all(feature = "tray", target_os = "linux"))]
    update_popped_up: Option<String>,
}

/// Launch the GUI (blocking until the window closes).
///
/// The GUI **always opens**: a fresh install lands with the download
/// catalog; nothing here demands a pre-existing model.
pub fn run(config: &Config, paths: &Paths) -> Result<()> {
    // Prefer XWayland for window geometry and leave WAYLAND_DISPLAY available
    // to clipboard helpers and other subprocesses.
    let xwayland = cfg!(target_os = "linux")
        && std::env::var_os("DISPLAY").is_some_and(|display| !display.is_empty());
    let resize_in_place = xwayland || cfg!(any(windows, target_os = "macos"));
    let registry = Registry::new(paths, &config.watch.paths);

    let (typer, typer_note) = match avoxado_typer::create_typer() {
        Ok(typer) => (typer, String::new()),
        Err(e) => (UnreachableTyper.boxed(), format!("typing unavailable: {e}")),
    };

    let (binding, trigger_note) = match crate::trigger::bind(&config.trigger) {
        Ok(binding) => {
            let note = hotkey_status(&config.trigger, &binding);
            (binding, note)
        }
        // A trigger that cannot start must not keep the window from opening:
        // the note explains it on the Settings screen.
        Err(error) => (TriggerBinding::default(), error.to_string()),
    };
    let mic = if config.mic == "default" {
        None
    } else {
        Some(config.mic.clone())
    };
    let configured_mic = mic.clone();
    let waveform = avoxado_audio::WaveformFeed::default();
    let capture_requested = Arc::new(AtomicBool::new(false));
    let session = Session::spawn(
        None,
        typer,
        crate::session::Triggers {
            hold: binding.hold_events.clone(),
            toggle: binding.toggle_events.clone(),
        },
        mic,
        Some(crate::session::CaptureUi {
            waveform: waveform.clone(),
            yield_probe: Arc::clone(&capture_requested),
        }),
    )?;

    let (models_tx, models_rx) = std::sync::mpsc::channel::<RegistryEvent>();
    let watcher = Watcher::start(registry.clone(), WatchConfig::default(), models_tx)?;

    let mut models = registry.scan().unwrap_or_default();
    let downloads = Downloads::new(paths.models_dir.clone());
    let download_states = downloads.states();
    let download_completed = downloads.completed_rx();

    let preferred_model = config.model.clone();
    let transcripts = transcripts::load(&paths.transcripts_file);
    // Docks, taskbars and the tray's own icon-theme lookup resolve the
    // app through a desktop entry and an installed icon; install both
    // before anything registers, so even the first run shows the mark.
    #[cfg(all(feature = "gui", target_os = "linux"))]
    if let Err(error) = crate::launcher::install() {
        tracing::warn!(%error, "could not install the launcher entry");
    }
    #[cfg(all(feature = "tray", target_os = "linux"))]
    let (tray, tray_rx, tray_tx) = {
        let (tx, rx) = crossbeam_channel::bounded(16);
        // A spare sender stays with the front-end: desktop-notification
        // clicks arrive on it as `OpenSheet` (see `desktop_notify`).
        let handle =
            avoxado_tray::spawn_tray(tx.clone(), !transcripts.is_empty(), brand::tray_icons()).ok();
        (handle, rx, tx)
    };
    #[cfg(all(feature = "gui", any(windows, target_os = "macos")))]
    let (tray, tray_rx) = {
        let (tx, rx) = crossbeam_channel::bounded(16);
        let handle =
            crate::tray::spawn_tray(tx, !transcripts.is_empty(), preferred_model.as_deref());
        (handle, rx)
    };

    let fresh_install = models.is_empty();
    let requested_screen = std::env::var("AVOXADO_SCREEN").ok();
    let force_settings_tab = match requested_screen.as_deref() {
        Some("audio") => Some(settings::SettingsTab::Audio),
        Some("settings") => Some(settings::SettingsTab::General),
        Some("about") => Some(settings::SettingsTab::About),
        Some("plugins") => Some(settings::SettingsTab::Plugins),
        _ => None,
    };
    let start_mini = std::env::var("AVOXADO_PILL").is_ok();
    // Set only for a handoff child, which reveals the chassis on startup.
    let ready_path = std::env::var("AVOXADO_HANDOFF_READY")
        .ok()
        .map(std::path::PathBuf::from);
    let mut app = App {
        session,
        waveform,
        capture_requested,
        watcher,
        registry,
        models: std::mem::take(&mut models),
        models_changed_rx: models_rx,
        active_model: None,
        preferred_model,
        config_paths: paths.clone(),
        auto_activate_done: false,
        state: SessionState::Idle,
        transcripts,
        sort_newest_first: true,
        history_search: String::new(),
        confirm_clear_history: false,
        machine: crate::hwprobe::probe(),
        download_confirm: None,
        hw_modal: None,
        continuous_enabled: config.continuous.enabled,
        revision_enabled: config.continuous.revision_enabled,
        notify_ready: config.notifications.ready,
        copy_to_clipboard: config.copy_to_clipboard,
        arm_delete: None,
        pending_delete: None,
        session_error: None,
        open_child: None,
        typer_notice_dismissed: false,
        downloads,
        download_states,
        download_completed,
        sheet_screen: if force_settings_tab.is_some() {
            SheetScreen::Settings
        } else if requested_screen.as_deref() == Some("walkthrough") {
            SheetScreen::Walkthrough
        } else if requested_screen.as_deref() == Some("history")
            || std::env::var_os("AVOXADO_MANAGER").is_some()
        {
            SheetScreen::History
        } else if config.onboarding.show_on_launch {
            // A first launch opens on the walkthrough until it is finished.
            SheetScreen::Walkthrough
        } else if fresh_install {
            SheetScreen::Catalog
        } else {
            SheetScreen::Dictate
        },
        model_filter: models::Filter::All,
        settings_tab: force_settings_tab.unwrap_or(settings::SettingsTab::General),
        mini: start_mini,
        resize_in_place,
        mode_transition: None,
        born: None,
        sheet_minimized: false,
        tray_minimize_requested: false,
        initial_scan_done: true,
        #[cfg(all(feature = "tray", target_os = "linux"))]
        tray,
        #[cfg(all(feature = "tray", target_os = "linux"))]
        tray_rx,
        #[cfg(all(feature = "tray", target_os = "linux"))]
        tray_tx,
        #[cfg(all(feature = "gui", any(windows, target_os = "macos")))]
        tray,
        #[cfg(all(feature = "gui", any(windows, target_os = "macos")))]
        tray_rx,
        sheet_restore_requested: false,
        quit_requested: false,
        pill_requested: false,
        handoff: None,
        handoff_exit: None,
        go_signaled: false,
        ready_path,
        ready_signaled: false,
        frame_count: 0,
        typer_ok: typer_note.is_empty(),
        typer_note,
        trigger_note,
        run_started: None,
        run_accumulated: std::time::Duration::ZERO,
        run_finals: 0,
        run_last_text: String::new(),
        last_frame: None,
        mic_devices: Vec::new(),
        settings_probe: None,
        probe_error: None,
        probe_last_packet: None,
        probe_level: 0.0,
        configured_mic,
        active_trigger: config.trigger.clone(),
        trigger_draft: config.trigger.clone(),
        binding,
        focused_hold_down: false,
        trigger_status: None,
        tour: walkthrough::Tour::default(),
        show_walkthrough: config.onboarding.show_on_launch,
        tour_waveform: avoxado_audio::WaveformFeed::default(),
        #[cfg(target_os = "linux")]
        autostart_on: crate::autostart::is_enabled(),
        theme_id: config.theme.clone(),
        theme: theme::by_id(&config.theme)(),
        shell_texture: None,
        theme_applied: None,
        editing_transcript: None,
        toast: None,
        vad_sensitivity: config.continuous.vad_sensitivity.clamp(1, 3),
        silence_timeout_sec: (config.continuous.silence_ms as f32 / 1000.0).clamp(0.8, 3.0),
        audio_test_timer: None,
        audio_test_result: None,
        model_search: String::new(),
        plugins: crate::plugins::Plugins::discover(&paths.plugins_dir),
        plugin_settings: avoxado_core::PluginSettings::load(&paths.plugins_file),
        grants: avoxado_core::Entitlements::default(),
        text_fix: Vec::new(),
        checker: None,
        update_checks: config.updates.check,
        update_dismissed: config.updates.dismissed.clone(),
        update_status: update_notice::UpdateStatus::Unknown,
        update_check_requested: false,
        #[cfg(all(feature = "tray", target_os = "linux"))]
        update_popped_up: None,
        last_latency_ms: 0,
        partial_text: None,
        draft_stable: None,
        draft_tentative: None,
    };
    // Starts the check thread only if the settings allow it (nothing is
    // asked of the user before that).
    app.sync_update_checker();
    // The session starts with no processors at all: the plug-ins' own, on their
    // saved settings, have to arrive before the first utterance.
    app.rebuild_pipeline();
    // Continuous mode from the saved settings (the toggle re-sends it).
    app.session.send(crate::session::Command::SetContinuous(
        config.continuous.enabled,
    ));
    app.session.send(crate::session::Command::SetClipboardCopy(
        config.copy_to_clipboard,
    ));
    crate::session::configure_revision(&app.session, &config.continuous);
    crate::session::configure_refiner(&app.session, paths, &config.watch.paths, &config.continuous);

    // Queue the initial model before the desktop shortcut can reach the controller.
    app.auto_activate();
    #[cfg(unix)]
    serve_switchboard(paths, app.session.command_sender());

    // Form-handoff child: the parent is mid-dissolve - hold THIS window
    // back until it signals GO (dissolve complete, window closing), so
    // the outgoing and incoming forms never overlap on screen. The wait
    // happens after engine/registry/tray boot (which overlaps the
    // parent's fade) and before the window is created, because the map
    // itself pops the compositor's window border. Deadline guards
    // against a parent that died before signaling.
    if let (true, Ok(go_path)) = (
        std::env::var("AVOXADO_HANDOFF_READY").is_ok(),
        std::env::var("AVOXADO_HANDOFF_GO"),
    ) {
        let go = std::path::PathBuf::from(go_path);
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        while !go.exists() && Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = std::fs::remove_file(&go);
    }

    let size = target_size(start_mini);
    let viewport = egui::ViewportBuilder::default()
        .with_app_id("avoxado")
        .with_decorations(false)
        .with_transparent(true)
        .with_inner_size(size)
        .with_icon(brand::app_icon())
        .with_title("Avoxado");
    let options = eframe::NativeOptions {
        viewport: if resize_in_place {
            // On X11, winit updates both fixed-size hints on each InnerSize request.
            viewport
                .with_resizable(false)
                .with_window_level(window_level(start_mini))
        } else {
            viewport.with_min_inner_size(size).with_max_inner_size(size)
        },
        #[cfg(target_os = "linux")]
        event_loop_builder: xwayland.then(|| {
            let hook: eframe::EventLoopBuilderHook = Box::new(|builder| {
                builder.with_x11();
            });
            hook
        }),
        ..Default::default()
    };
    eframe::run_native(
        "avoxado",
        options,
        Box::new(move |cc| {
            app.shell_texture = material::load(&cc.egui_ctx);
            #[cfg(all(feature = "tray", target_os = "linux"))]
            if let Some(tray) = &app.tray {
                let ctx = cc.egui_ctx.clone();
                tray.set_wake_callback(move || ctx.request_repaint());
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| avoxado_core::Error::Model(format!("gui failed: {e}")))
}

/// An in-flight form handoff: the child process replacing this window.
struct HandoffState {
    /// Marker the parent touches when its exit dissolve completes: the
    /// child waits for this before creating its window, so the two
    /// forms never overlap on screen.
    go_path: std::path::PathBuf,
    /// The spawned child, retained for the liveness check at fade end:
    /// GO (and the parent's own close) are only sent if the replacement
    /// is still running, so a dead child degrades to a toast instead of
    /// a vanished app.
    child: std::process::Child,
}

/// Fallback for native Wayland, where a tiled toplevel can reject a resize.
///
/// Sequential swap: the parent dissolves IMMEDIATELY (instant click
/// feedback), touches the GO marker at dissolve end and closes itself
/// gracefully in the same breath - the child, which booted its engine
/// during the fade, waits for GO before creating its window and then
/// fades in. The child is detached from any waiting (`std::mem::forget`)
/// so it outlives this process, whose exit frees the control socket.
///
/// NEVER close via minimize: a client-requested set_minimized plays
/// COSMIC's full dock-dive animation - the window visibly flies into
/// the taskbar and the incoming form reads as it "coming back"
/// (probe-verified on the real session, 2026-11-21). The graceful
/// ViewportCommand::Close path is silent instead.
fn spawn_form_handoff(mini: bool) -> std::io::Result<HandoffState> {
    let exe = std::env::current_exe()?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let ready_path = std::env::temp_dir().join(format!("avoxado-handoff-{nonce}.ready"));
    let go_path = std::env::temp_dir().join(format!("avoxado-handoff-{nonce}.go"));
    let _ = std::fs::remove_file(&ready_path);
    let _ = std::fs::remove_file(&go_path);
    let mut cmd = std::process::Command::new(exe);
    // Test affordances must not leak across the handoff; AVOXADO_PILL is
    // re-added below iff the child is born as the pill, and the marker
    // envs are always freshly generated per handoff.
    cmd.env_remove("AVOXADO_PILL")
        .env_remove("AVOXADO_MANAGER")
        .env_remove("AVOXADO_SCREEN")
        .env_remove("AVOXADO_HANDOFF_READY")
        .env_remove("AVOXADO_HANDOFF_GO");
    if mini {
        cmd.env("AVOXADO_PILL", "1");
    }
    cmd.env("AVOXADO_HANDOFF_READY", &ready_path);
    cmd.env("AVOXADO_HANDOFF_GO", &go_path);
    debug!(mini, "form handoff: spawning new instance");
    let child = cmd.spawn()?;
    // The Child is deliberately retained unreaped in HandoffState: it is
    // only used for the liveness check at fade end, `Child` has no Drop
    // that would wait or kill, and the parent exits during the swap
    // anyway (any brief zombie is harmless).
    Ok(HandoffState { go_path, child })
}

/// Serve the control socket from the GUI process (same protocol as the
/// daemon) so compositor shortcuts (`avoxado toggle`) work while only the
/// GUI runs.
#[cfg(unix)]
fn serve_switchboard(paths: &Paths, forwarder: crossbeam_channel::Sender<Command>) {
    let subscribers: avoxado_switchboard::Subscribers = Arc::new(Mutex::new(Vec::new()));
    let (control_tx, control_rx) =
        crossbeam_channel::bounded::<avoxado_core::ControllerCommand>(16);
    let socket = paths.socket.clone();
    let _ = std::thread::Builder::new()
        .name("avoxado-switchboard".to_owned())
        .spawn(move || {
            // The socket may still be held by the instance this process
            // just handed off FROM (the child races the parent's exit).
            // Retry briefly; serve blocks for the process lifetime on
            // success.
            let mut attempt = 0;
            loop {
                match avoxado_switchboard::serve(
                    socket.clone(),
                    control_tx.clone(),
                    subscribers.clone(),
                ) {
                    Ok(()) => break,
                    Err(e) if attempt < 4 => {
                        attempt += 1;
                        debug!(error = %e, attempt, "gui switchboard bind retry");
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                    Err(e) => {
                        debug!(error = %e, "gui switchboard stopped");
                        break;
                    }
                }
            }
        });
    let _ = std::thread::Builder::new()
        .name("avoxado-forwarder".to_owned())
        .spawn(move || {
            while let Ok(command) = control_rx.recv() {
                let mapped = match command {
                    avoxado_core::ControllerCommand::StartSession => Command::StartSession,
                    avoxado_core::ControllerCommand::StopSession => Command::StopSession,
                    avoxado_core::ControllerCommand::ToggleSession => Command::ToggleSession,
                    avoxado_core::ControllerCommand::Shutdown => Command::Shutdown,
                };
                let _ = forwarder.send(mapped);
            }
        });
}

/// Placeholder typer used when uinput setup failed; sessions still run so
/// the user sees recognition working, with a clear diagnostics note.
struct UnreachableTyper;

impl UnreachableTyper {
    fn boxed(self) -> Box<dyn Typer> {
        Box::new(self)
    }
}

impl Typer for UnreachableTyper {
    fn type_text(&mut self, _text: &str) -> Result<()> {
        Err(avoxado_core::Error::Model(
            "typing is unavailable. Check the note on the Live screen".to_owned(),
        ))
    }

    fn tap(&mut self, _key: avoxado_core::SynthKey) -> Result<()> {
        Err(avoxado_core::Error::Model(
            "typing is unavailable. Check the note on the Live screen".to_owned(),
        ))
    }
}

/// Lifetime for the session-feedback notifications: long enough to read a
/// sentence preview. The tray's own confirmations keep their shorter one.
/// (Linux-only: elsewhere the notification path is a debug log.)
#[cfg(all(feature = "tray", target_os = "linux"))]
const NOTIFICATION_TIMEOUT_MS: u32 = 6_000;

/// Clip a transcript to a notification-sized preview, always on a char
/// boundary.
fn notification_preview(text: &str) -> String {
    const MAX_CHARS: usize = 120;
    let count = text.chars().count();
    let mut preview: String = text.chars().take(MAX_CHARS).collect();
    if count > MAX_CHARS {
        preview.push('…');
    }
    preview
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_focused_hold(ctx);
        if self.poll_channels(ctx) {
            ctx.request_repaint();
        }
        self.poll_open_child();
        if self.quit_requested {
            ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
        } else if self.sheet_minimized {
            // eframe skips drawing a hidden root window but still runs logic.
            if self.sheet_restore_requested {
                self.show_from_tray(ctx);
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // First painted frame: anchor for the pill's entrance fade (see
        // the `born` field doc for why this is not process birth).
        if self.born.is_none() {
            self.born = Some(Instant::now());
        }
        // Handoff readiness (child side): after our SECOND frame the
        // first one is committed to the compositor, so the parent can
        // close without ever leaving a screen gap. Touch the marker once.
        self.frame_count += 1;
        if !self.ready_signaled && self.frame_count >= 2 {
            if let Some(path) = &self.ready_path {
                let _ = std::fs::write(path, b"1");
            }
            self.ready_signaled = true;
        }
        // Handoff exit phase (parent side): dissolve immediately (see
        // `handoff_exit`), then - once the fade is done and the child is
        // confirmed alive - touch GO (the already-booted child is waiting
        // for it before creating its window) and close this window
        // gracefully in the same breath. No blank-box linger: the fade
        // ends and the window LEAVES. NEVER minimize here: a
        // client-requested minimize plays COSMIC's dock-dive animation.
        if let Some(started) = self.handoff_exit {
            if !self.go_signaled
                && started.elapsed() >= std::time::Duration::from_millis(FADE_OUT_MS)
            {
                self.go_signaled = true;
                let alive = match self.handoff.as_mut() {
                    Some(h) => matches!(h.child.try_wait(), Ok(None)),
                    None => false,
                };
                if alive {
                    if let Some(h) = self.handoff.as_ref() {
                        let _ = std::fs::write(&h.go_path, b"1");
                    }
                    self.quit_requested = true;
                } else {
                    // The replacement died during boot: stand down instead
                    // of fading into nothing.
                    self.handoff_exit = None;
                    self.handoff = None;
                    self.toast = Some((
                        Instant::now(),
                        "Form swap failed: the new window did not start".to_owned(),
                    ));
                }
            }
        }
        if self.quit_requested {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.sheet_restore_requested {
            self.sheet_restore_requested = false;
            self.set_mode(false, ui.ctx());
            if ui.input(|i| i.viewport().minimized == Some(true)) {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            }
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if std::mem::take(&mut self.tray_minimize_requested) {
            self.minimize_to_tray(ui.ctx());
        }
        if std::mem::take(&mut self.pill_requested) {
            self.set_mode(true, ui.ctx());
        }
        if self.sheet_minimized {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(250));
            return;
        }
        // Escape stops a live recording (keyboard affordance).
        if !self.confirm_clear_history
            && self.state == SessionState::Listening
            && ui.input(|i| i.key_pressed(egui::Key::Escape))
        {
            self.session.send(Command::StopSession);
        }
        if self.mode_transition.is_some() && self.draw_mode_transition(ui) {
            return;
        }
        let want = target_size(self.mini);
        // Check the actual window because egui's inner_rect can be absent on Wayland.
        if let Some(win) = frame.winit_window() {
            let sz = win.inner_size();
            let sf = f64::from(ui.ctx().pixels_per_point());
            let (w, h) = (sz.width as f64 / sf, sz.height as f64 / sf);
            let (wx, wy) = (want.x as f64, want.y as f64);
            if (w - wx).abs() > 4.0 || (h - wy).abs() > 4.0 {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::InnerSize(want));
            }
        }

        if self.mini {
            let theme = self.theme;
            pill::draw(self, ui, &theme);
            let entrance = !self.resize_in_place
                && self.born.is_some_and(|b| {
                    b.elapsed() < std::time::Duration::from_millis(PILL_BORN_FADE_MS)
                });
            let pacing = if self.handoff_exit.is_some()
                || entrance
                || matches!(self.state, SessionState::Listening | SessionState::Closing)
            {
                16
            } else {
                250
            };
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(pacing));
            return;
        }
        material::paint(
            ui.painter(),
            self.shell_texture.as_ref(),
            ui.clip_rect(),
            self.theme.bg,
            0.0,
        );
        self.draw_sheet(ui);
        if !self.confirm_clear_history {
            self.draw_error_toast(ui.ctx());
        }
        if self.confirm_clear_history {
            let theme = self.theme;
            history::draw_clear_confirmation(self, ui.ctx(), &theme);
        }
        if let Some(requirements) = self.hw_modal.clone() {
            let theme = self.theme;
            models::draw_requirements_modal(self, ui.ctx(), &theme, &requirements);
        }
        // The repaint request MUST come from ui() (the last thing eframe
        // sees before idling): from logic() it is consumed by the
        // in-flight pass and the pass chain dies.
        //
        // Frame pacing: idle surfaces are event-driven (egui repaints on
        // every pointer/key event, so hover and clicks stay responsive
        // without timed frames). Timed repaints are reserved for real
        // animation: the live waveform + timer while a session runs, toast
        // dismissal, and a slow poll cadence otherwise. Painting two or
        // three viewports at 60 FPS with nothing moving pegged a CPU core
        // and made the whole desktop app choppy.
        // Exit dissolve / entrance reveal are real animations (chassis
        // overlays in draw).
        //
        // The walkthrough keeps its own cadence: its pages animate while
        // it is on screen and stop the moment it leaves.
        if self.sheet_screen == SheetScreen::Walkthrough {
            ui.ctx()
                .request_repaint_after(walkthrough::pacing(self, Instant::now()));
            return;
        }
        let entrance = self.ready_path.is_some()
            && self.born.is_some_and(|b| {
                b.elapsed() < std::time::Duration::from_millis(SHEET_BORN_FADE_MS)
            });
        let pacing = if self.handoff_exit.is_some()
            || entrance
            || matches!(self.state, SessionState::Listening | SessionState::Closing)
        {
            16
        } else if self.audio_settings_visible()
            && self.state == SessionState::Idle
            && self.probe_error.is_none()
        {
            33
        } else if self.toast.is_some()
            || (self.sheet_screen == SheetScreen::Catalog && self.downloads.any_active())
        {
            100
        } else {
            250
        };
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(pacing));
    }

    fn on_exit(&mut self) {
        self.session.send(Command::Shutdown);
    }
}

impl App {
    fn poll_focused_hold(&mut self, ctx: &egui::Context) {
        let eligible = self.active_trigger.mode == avoxado_core::TriggerMode::Hold
            && self
                .binding
                .hold
                .as_ref()
                .is_none_or(|watcher| watcher.device_count() == 0)
            && self.active_trigger.key == "KEY_F9"
            && self.sheet_screen != SheetScreen::Walkthrough
            && !self.sheet_minimized;
        let down = eligible && ctx.input(|input| input.focused && input.key_down(egui::Key::F9));
        if down != self.focused_hold_down {
            self.focused_hold_down = down;
            self.session.send(Command::HoldTrigger(down));
        }
    }

    fn apply_trigger(&mut self) -> Result<String> {
        use avoxado_core::TriggerMode;

        let mut trigger = self.trigger_draft.clone();
        trigger.toggle_key = trigger.toggle_key.trim().to_owned();
        #[cfg(any(windows, target_os = "macos"))]
        if trigger.mode == TriggerMode::Toggle {
            // Store one spelling so the config, the status line and the
            // system registration all describe the same shortcut.
            trigger.toggle_key = avoxado_keywatch::HotKey::parse(&trigger.toggle_key)?.canonical();
        }
        #[cfg(target_os = "macos")]
        if trigger.mode == TriggerMode::Hold {
            avoxado_keywatch::request_hold_access();
        }
        let mut config = Config::load(None, &self.config_paths)?;
        // Build the replacement first: a failed registration leaves the
        // active trigger untouched, because nothing has been swapped yet.
        let binding = crate::trigger::bind(&trigger)?;
        let previous = std::mem::replace(&mut config.trigger, trigger.clone());
        config.save(&self.config_paths)?;
        let desktop_result = match trigger.mode {
            TriggerMode::Toggle => crate::trigger::register_toggle_here(&trigger.toggle_key),
            TriggerMode::Hold => crate::trigger::unregister_toggle_here(),
        };
        if let Err(error) = desktop_result {
            config.trigger = previous;
            config.save(&self.config_paths)?;
            return Err(error);
        }

        // The session takes the new sources before the old ones drop, so a
        // release edge from the old hold watcher never reaches a live session.
        self.session
            .send(Command::SetHoldWatcher(binding.hold_events.clone()));
        self.session
            .send(Command::SetToggleWatcher(binding.toggle_events.clone()));
        self.binding = binding;
        self.focused_hold_down = false;
        self.trigger_draft = trigger.clone();
        self.active_trigger = trigger;
        self.trigger_note = hotkey_status(&self.active_trigger, &self.binding);
        Ok("Hotkey settings applied".to_owned())
    }

    // --- first-launch walkthrough ---

    /// Remember whether the walkthrough should open on the next launch.
    fn set_show_walkthrough(&mut self, show: bool) {
        self.show_walkthrough = show;
        let mut config = Config::load(None, &self.config_paths).unwrap_or_default();
        if config.onboarding.show_on_launch == show {
            return;
        }
        config.onboarding.show_on_launch = show;
        if let Err(error) = config.save(&self.config_paths) {
            debug!(error = %error, "could not persist the walkthrough setting");
        }
    }

    /// Toggle continuous dictation: persist the choice and apply it to
    /// the live controller (idle models re-slot immediately).
    fn set_continuous_enabled(&mut self, enabled: bool) {
        self.update_continuous(|continuous| continuous.enabled = enabled);
    }

    /// Toggle in-place correction: persist the choice and bring the
    /// revision tier in line with it straight away.
    fn set_revision_enabled(&mut self, enabled: bool) {
        self.update_continuous(|continuous| continuous.revision_enabled = enabled);
    }

    /// Toggle the hidden-window completion notifications (persisted; the
    /// event loop reads the flag live, so this applies immediately).
    fn set_notify_ready(&mut self, enabled: bool) {
        self.notify_ready = enabled;
        let mut config = Config::load(None, &self.config_paths).unwrap_or_default();
        if config.notifications.ready == enabled {
            return;
        }
        config.notifications.ready = enabled;
        if let Err(error) = config.save(&self.config_paths) {
            debug!(error = %error, "could not persist the notification setting");
        }
    }

    /// Toggle clipboard-on-finish: persist the choice and apply it to the
    /// live controller, so the very next recording lands on the clipboard.
    fn set_copy_to_clipboard(&mut self, enabled: bool) {
        self.copy_to_clipboard = enabled;
        let mut config = Config::load(None, &self.config_paths).unwrap_or_default();
        if config.copy_to_clipboard == enabled {
            return;
        }
        config.copy_to_clipboard = enabled;
        if let Err(error) = config.save(&self.config_paths) {
            debug!(error = %error, "could not persist the clipboard setting");
        }
        self.session.send(Command::SetClipboardCopy(enabled));
    }

    /// Persist one change to the `[continuous]` settings and apply the
    /// result to the live controller: the mode itself, and the revision
    /// tier behind it. The human-input watcher follows the toggles here
    /// rather than only the app start, so turning live dictation (or
    /// correction) on works from the very next recording.
    fn update_continuous(&mut self, change: impl FnOnce(&mut avoxado_core::ContinuousCfg)) {
        let mut config = Config::load(None, &self.config_paths).unwrap_or_default();
        change(&mut config.continuous);
        if let Err(error) = config.save(&self.config_paths) {
            debug!(error = %error, "could not persist the continuous settings");
        }
        self.continuous_enabled = config.continuous.enabled;
        self.revision_enabled = config.continuous.revision_enabled;
        self.session
            .send(Command::SetContinuous(config.continuous.enabled));
        crate::session::configure_revision(&self.session, &config.continuous);
    }

    /// Apply the VAD controls: persist them, and hand the segmenter a
    /// fresh tuning (drop-and-reload is cheap for a 2 MB model).
    fn apply_vad_settings(&mut self) {
        let mut config = Config::load(None, &self.config_paths).unwrap_or_default();
        config.continuous.vad_sensitivity = self.vad_sensitivity.clamp(1, 3);
        config.continuous.silence_ms = (self.silence_timeout_sec * 1000.0) as u32;
        if let Err(error) = config.save(&self.config_paths) {
            debug!(error = %error, "could not persist the VAD settings");
        }
        self.session
            .send(Command::SetSegmenter(crate::session::load_vad(
                &self.config_paths.models_dir,
                &config.continuous,
            )));
    }

    /// Open a link in the system browser. The handler runs detached with
    /// its own output silenced, and the child is kept for [`App::poll_open_child`]:
    /// a handler that exits nonzero (a stale or missing default browser —
    /// exactly what a clicked link must never respond to with silence)
    /// becomes a visible session error.
    pub(crate) fn open_url(&mut self, url: &str) {
        let mut command = if cfg!(target_os = "macos") {
            let mut command = std::process::Command::new("open");
            command.arg(url);
            command
        } else if cfg!(target_os = "windows") {
            // `start` eats the first quoted argument as the window title,
            // so pass an empty one or the URL would be swallowed.
            let mut command = std::process::Command::new("cmd");
            command.args(["/C", "start", "", url]);
            command
        } else {
            let mut command = std::process::Command::new("xdg-open");
            command.arg(url);
            command
        };
        command
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        match command.spawn() {
            Ok(child) => self.open_child = Some((child, url.to_owned())),
            Err(error) => {
                self.session_error = Some(format!("could not open the link: {error}"));
            }
        }
    }

    /// Check the link opener started by [`App::open_url`]. A nonzero exit
    /// means the system's default browser handler failed; surface the URL
    /// so the user has a path forward.
    fn poll_open_child(&mut self) {
        let Some((child, url)) = self.open_child.as_mut() else {
            return;
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    self.session_error = Some(format!(
                        "could not open {url}: the default browser handler failed"
                    ));
                }
                self.open_child = None;
            }
            Ok(None) => {}
            Err(error) => {
                self.session_error = Some(format!("could not open {url}: {error}"));
                self.open_child = None;
            }
        }
    }

    /// Open the walkthrough from its first page, without changing whether
    /// it opens on launch.
    fn open_walkthrough(&mut self) {
        self.tour = walkthrough::Tour::default();
        self.sheet_screen = SheetScreen::Walkthrough;
    }

    /// Leave the walkthrough for the dictate screen. Its "show on launch"
    /// box decides whether it comes back next time.
    fn finish_walkthrough(&mut self) {
        self.set_show_walkthrough(!self.tour.hide_next_time);
        self.sheet_screen = SheetScreen::Dictate;
        self.toast = Some((Instant::now(), walkthrough::handoff(self)));
    }

    /// Put the keyboard-access fix on the clipboard.
    fn copy_typing_fix(&mut self) {
        match avoxado_typer::set_clipboard_text(walkthrough::typing_fix_command()) {
            Ok(()) => {
                self.toast = Some((
                    Instant::now(),
                    "Fix copied. Paste it in a terminal.".to_owned(),
                ));
            }
            Err(error) => self.session_error = Some(error.to_string()),
        }
    }

    /// Whether the walkthrough's microphone page is on screen, which is
    /// the one place in the walkthrough that should be listening.
    fn tour_listening(&self) -> bool {
        self.sheet_screen == SheetScreen::Walkthrough
            && self.tour.page() == walkthrough::Page::Microphone
    }

    #[cfg(all(feature = "tray", target_os = "linux"))]
    fn minimize_to_tray(&mut self, ctx: &egui::Context) {
        if !self.resize_in_place {
            self.toast = Some((
                Instant::now(),
                "Minimizing to the tray requires X11 or XWayland".to_owned(),
            ));
            return;
        }
        if let Some(tray) = self.tray.as_ref().filter(|tray| tray.is_registered()) {
            self.sheet_minimized = true;
            ctx.send_viewport_cmd_to(
                egui::ViewportId::ROOT,
                egui::ViewportCommand::Visible(false),
            );
            tray.notify_minimized();
        } else {
            self.toast = Some((
                Instant::now(),
                "System tray unavailable. Avoxado is still open.".to_owned(),
            ));
        }
    }

    #[cfg(not(all(feature = "tray", target_os = "linux")))]
    fn minimize_to_tray(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    }

    fn show_from_tray(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.sheet_minimized) {
            ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Visible(true));
        }
    }

    /// Drain session + watcher channels into UI state. Returns true if any event was processed.
    fn poll_channels(&mut self, ctx: &egui::Context) -> bool {
        #[cfg(not(all(
            feature = "tray",
            any(target_os = "linux", windows, target_os = "macos")
        )))]
        let _ = ctx;
        let mut had_activity = false;
        #[cfg(all(feature = "tray", target_os = "linux"))]
        while let Ok(action) = self.tray_rx.try_recv() {
            had_activity = true;
            match action {
                avoxado_tray::TrayAction::StartRecording => {
                    self.session.send(Command::StartSession)
                }
                avoxado_tray::TrayAction::StopRecording => self.session.send(Command::StopSession),
                avoxado_tray::TrayAction::ResumeRecording => {
                    self.session.send(Command::ResumeSession)
                }
                avoxado_tray::TrayAction::CopyLatestTranscript => live::copy_latest(self),
                avoxado_tray::TrayAction::OpenSheet => {
                    self.sheet_restore_requested = true;
                }
                avoxado_tray::TrayAction::TogglePill => {
                    self.set_mode(!self.requested_mode(), ctx);
                }
                avoxado_tray::TrayAction::Quit => {
                    self.session.send(Command::Shutdown);
                    self.quit_requested = true;
                }
            }
        }
        #[cfg(all(feature = "gui", any(windows, target_os = "macos")))]
        while let Ok(action) = self.tray_rx.try_recv() {
            had_activity = true;
            match action {
                crate::tray::TrayAction::ToggleRecording => {
                    if self.state == SessionState::Listening {
                        self.session.send(Command::StopSession);
                    } else {
                        self.session.send(Command::StartSession);
                    }
                }
                crate::tray::TrayAction::CopyLatestTranscript => live::copy_latest(self),
                crate::tray::TrayAction::OpenSheet => {
                    self.sheet_restore_requested = true;
                }
                crate::tray::TrayAction::Quit => {
                    self.session.send(Command::Shutdown);
                    self.quit_requested = true;
                }
            }
        }
        // Menu clicks otherwise land between egui frames: pace a slow
        // repaint so tray actions answer within a beat even when idle.
        #[cfg(all(feature = "gui", any(windows, target_os = "macos")))]
        ctx.request_repaint_after(std::time::Duration::from_millis(150));
        while let Ok(event) = self.session.events.try_recv() {
            // MicLevel arrives at capture rate while listening; metering
            // lives in Settings (own probe), so it must not force repaints.
            if matches!(event, CoreEvent::MicLevel { .. }) {
                continue;
            }
            had_activity = true;
            match event {
                CoreEvent::State(state) => {
                    // A run that ends while the window is hidden leaves no
                    // visible trace of whether it produced anything: the
                    // completion notification is that trace (see
                    // `notify_run_complete`).
                    let was_active = self.state != SessionState::Idle;
                    self.on_state(state);
                    if state == SessionState::Idle && was_active {
                        self.notify_run_complete(ctx);
                    }
                }
                CoreEvent::Partial { text } => {
                    self.partial_text = Some(text);
                    self.draft_stable = None;
                    self.draft_tentative = None;
                }
                CoreEvent::PartialDraft { stable, tentative } => {
                    self.partial_text = None;
                    self.draft_stable = Some(stable);
                    self.draft_tentative = Some(tentative);
                }
                CoreEvent::Final { text, latency_ms } => {
                    self.last_latency_ms = latency_ms;
                    self.partial_text = None;
                    // In live dictation the final is the sentence whose
                    // draft was on screen: it moved to history, so the
                    // draft goes with it rather than lingering there.
                    self.draft_stable = None;
                    self.draft_tentative = None;
                    // Remember the run's last utterance for the hidden-window
                    // completion notification (`notify_run_complete` consumes
                    // both when the run ends).
                    self.run_finals = self.run_finals.saturating_add(1);
                    self.run_last_text = text.clone();
                    // The controller has already run the text processors: what
                    // was typed is what is kept.
                    let entry = transcripts::TranscriptEntry {
                        at: transcripts::format_now(),
                        text,
                    };
                    let file = transcripts::file_for(&self.config_paths);
                    if let Err(e) = transcripts::append(&file, &entry) {
                        debug!(error = %e, "could not persist transcript");
                    }
                    self.transcripts.push(entry);
                    self.sync_tray_menu();
                }
                CoreEvent::MicLevel { .. } => {} // metering lives in Settings now
                CoreEvent::ModelLoading { name } => {
                    self.active_model = Some(name);
                    self.session_error = None;
                }
                CoreEvent::ModelReady { name, load_ms } => {
                    debug!(load_ms, "model ready");
                    self.active_model = Some(name.clone());
                    #[cfg(all(feature = "tray", target_os = "linux"))]
                    if let Some(tray) = &self.tray {
                        tray.update_model(&name);
                    }
                    #[cfg(all(feature = "gui", any(windows, target_os = "macos")))]
                    if let Some(tray) = &self.tray {
                        tray.update_model(&name);
                    }
                    // The language a plug-in works in follows the active
                    // model, so the processors are rebuilt to match it.
                    self.rebuild_pipeline();
                    // Persist so the headless daemon works after one GUI
                    // setup pass (zero-config follow-through).
                    self.persist_active_model(&name);
                }
                CoreEvent::ModelFailed { name, reason } => {
                    self.session_error = Some(format!("model `{name}` failed: {reason}"));
                    if self.active_model.as_deref() == Some(&name) {
                        self.active_model = None;
                    }
                }
                CoreEvent::ModelUnloaded { name } => {
                    // The engine is gone and its files are closed: finish
                    // any pending removal now (see `App::remove_model`).
                    if self.active_model.as_deref() == Some(&name) {
                        self.active_model = None;
                    }
                    #[cfg(all(feature = "tray", target_os = "linux"))]
                    if let Some(tray) = &self.tray {
                        tray.update_model("");
                    }
                    #[cfg(all(feature = "gui", any(windows, target_os = "macos")))]
                    if let Some(tray) = &self.tray {
                        tray.update_model("");
                    }
                    self.finish_pending_delete();
                }
                CoreEvent::Error { message } => {
                    // A failure the hidden window cannot show must not
                    // vanish: the same notification path carries it out.
                    if self.notify_ready && self.sheet_hidden(ctx) {
                        self.desktop_notify("dialog-warning", "Dictation problem", &message);
                    }
                    self.session_error = Some(message);
                }
                CoreEvent::MicSilent { device } => {
                    let message = "No audio signal in the last recording.".to_owned();
                    if self.notify_ready && self.sheet_hidden(ctx) {
                        self.desktop_notify(
                            "dialog-warning",
                            "Dictation problem",
                            &format!("{message} Check `{device}` in Settings → Audio."),
                        );
                    }
                    self.session_error = Some(message);
                }
                CoreEvent::ModelsChanged => {}
            }
        }
        let mut changed = false;
        while self.models_changed_rx.try_recv().is_ok() {
            had_activity = true;
            changed = true;
        }
        if changed || !self.initial_scan_done {
            self.initial_scan_done = true;
            self.models = self.registry.scan().unwrap_or_default();
        }
        // A finished download switches straight to the fresh model: the
        // catalog promises one-click install, and a model landing
        // installed-but-inactive is state the user did not ask for. The
        // watcher's own rescan follows independently.
        while let Ok(id) = self.download_completed.try_recv() {
            had_activity = true;
            if self.active_model.as_deref() == Some(&id) {
                continue;
            }
            self.models = self.registry.scan().unwrap_or_default();
            if let Some(record) = self.models.iter().find(|m| {
                m.name == id
                    && (cfg!(feature = "sherpa") || m.kind == avoxado_core::ModelKind::WhisperCpp)
            }) {
                self.toast = Some((Instant::now(), format!("Switched to {id}.")));
                self.session.send(Command::LoadModel(record.clone()));
            }
        }
        self.auto_activate();
        self.poll_settings_probe();
        had_activity |= self.poll_updates();
        had_activity
    }

    /// Whether the chassis window is invisible to the user right now:
    /// hidden in the tray, or OS-minimized (the macOS/Windows minimize
    /// path). The pill form is deliberately not "hidden" — it is the
    /// on-screen feedback.
    fn sheet_hidden(&self, ctx: &egui::Context) -> bool {
        self.sheet_minimized || ctx.input(|i| i.viewport().minimized == Some(true))
    }

    /// A desktop notification for session feedback the hidden window
    /// cannot show. Clicking it restores the chassis: the click arrives
    /// as `OpenSheet` on the tray action channel — the same path the
    /// tray menu's restore item takes. Fire-and-forget; Linux (the
    /// supported platform) goes through the freedesktop Notifications
    /// service, which works with or without a tray host. The macOS and
    /// Windows previews have no notifier plumbing yet, so they log.
    #[cfg(all(feature = "tray", target_os = "linux"))]
    fn desktop_notify(&self, icon: &str, summary: &str, body: &str) {
        let actions = self.tray_tx.clone();
        avoxado_tray::notify_clickable(
            icon,
            summary,
            body,
            NOTIFICATION_TIMEOUT_MS,
            "Open Avoxado",
            move || {
                let _ = actions.send(avoxado_tray::TrayAction::OpenSheet);
            },
        );
    }

    #[cfg(not(all(feature = "tray", target_os = "linux")))]
    fn desktop_notify(&self, icon: &str, summary: &str, body: &str) {
        debug!(icon, summary, body, "no desktop notifier on this platform");
    }

    /// The completion notification: when a run that produced text ends
    /// while the window is hidden, tell the user the transcript is ready.
    /// One notification per run — live dictation closes many segments per
    /// recording, and a desktop popup per sentence would be spam.
    fn notify_run_complete(&mut self, ctx: &egui::Context) {
        // Consumed whether or not a notification goes out: the counters
        // describe one run, and the run is over.
        let finals = std::mem::take(&mut self.run_finals);
        let last = std::mem::take(&mut self.run_last_text);
        if finals == 0 || !self.notify_ready || !self.sheet_hidden(ctx) {
            return;
        }
        let mut body = notification_preview(&last);
        if finals > 1 {
            body.push_str(&format!("\n({finals} sentences in this recording)"));
        }
        if self.copy_to_clipboard {
            body.push_str("\nOn the clipboard, ready to paste.");
        }
        self.desktop_notify("edit-copy", "Transcription ready", &body);
    }

    /// State transitions with timer bookkeeping + sheet focus pull.
    fn on_state(&mut self, state: SessionState) {
        if state == SessionState::Idle {
            self.partial_text = None;
            self.draft_stable = None;
            self.draft_tentative = None;
        } else if state == SessionState::Listening && self.state != SessionState::Listening {
            self.session_error = None;
        }
        match (self.state, state) {
            (SessionState::Idle, SessionState::Listening) => {
                self.run_started = Some(Instant::now());
                self.run_accumulated = std::time::Duration::ZERO;
            }
            (SessionState::Listening, SessionState::Paused) => {
                if let Some(started) = self.run_started.take() {
                    self.run_accumulated += started.elapsed();
                }
            }
            (SessionState::Listening, SessionState::Closing) => {
                // The user signaled the stop: freeze the timer now instead
                // of counting through the transcription.
                if let Some(started) = self.run_started.take() {
                    self.run_accumulated += started.elapsed();
                }
            }
            (SessionState::Paused, SessionState::Listening) => {
                self.run_started = Some(Instant::now());
            }
            (_, SessionState::Idle) => {
                if let Some(started) = self.run_started.take() {
                    self.run_accumulated += started.elapsed();
                }
            }
            _ => {}
        }
        self.state = state;
        self.sync_tray_menu();
    }

    fn sync_tray_menu(&self) {
        #[cfg(all(feature = "tray", target_os = "linux"))]
        if let Some(tray) = &self.tray {
            tray.update_menu(self.state, !self.transcripts.is_empty());
        }
        #[cfg(all(feature = "gui", any(windows, target_os = "macos")))]
        if let Some(tray) = &self.tray {
            tray.update_menu(self.state, !self.transcripts.is_empty());
        }
    }

    /// The language of the active model, as its record states it (`en`,
    /// `multi`, ...). `None` while no model is active.
    fn active_model_language(&self) -> Option<&str> {
        let active = self.active_model.as_deref()?;
        self.models
            .iter()
            .find(|model| model.name == active)
            .map(|model| model.language.as_str())
    }

    /// Is the ACTIVE dictation model English-only? This is how "the
    /// language chosen by the user" is known today: picking an
    /// English-only model IS choosing English. A multilingual model does
    /// not choose a language, so the punctuation model stays out of the way.
    /// (A dedicated language setting would replace this derivation.)
    pub(crate) fn english_only_active(&self) -> bool {
        self.active_model_language() == Some("en")
    }

    /// What the punctuation model will do right now — the same facts the
    /// pipeline's own punctuation stage acts on, so the "Fix punctuation"
    /// button can state its behavior instead of implying it.
    pub(crate) fn punctuation_support(&self) -> crate::plugins::text_cleanup::PunctuationSupport {
        crate::plugins::text_cleanup::punctuation_support(
            &self.config_paths.models_dir,
            self.active_model_language(),
        )
    }

    /// Give the session the processors the plug-ins contribute right now, and
    /// keep a second set of the text processors for "Fix punctuation".
    ///
    /// Runs once after start-up and again whenever a plug-in setting or the
    /// active model changes. A processor that changes is replaced whole, so no
    /// plug-in needs a way to be reconfigured while it runs.
    fn rebuild_pipeline(&mut self) {
        let context = crate::plugins::Context {
            models_dir: &self.config_paths.models_dir,
            language: self.active_model_language(),
        };
        let pipeline = self
            .plugins
            .pipeline(&self.plugin_settings, &self.grants, &context);
        self.text_fix = self
            .plugins
            .pipeline(&self.plugin_settings, &self.grants, &context)
            .text;
        self.session.send(Command::SetPipeline {
            audio: pipeline.audio,
            text: pipeline.text,
        });
        // The VAD rides along: endpoints + decode gating when installed,
        // tuned by the saved sensitivity/hangover settings.
        let continuous = Config::load(None, &self.config_paths)
            .map(|config| config.continuous)
            .unwrap_or_default();
        self.session
            .send(Command::SetSegmenter(crate::session::load_vad(
                &self.config_paths.models_dir,
                &continuous,
            )));
    }

    /// A plug-in setting changed on the Plug-ins tab: remember it, and
    /// bring the pipeline in line.
    pub(super) fn plug_ins_changed(&mut self) {
        if let Err(error) = self.plugin_settings.save(&self.config_paths.plugins_file) {
            debug!(error = %error, "could not persist plug-in settings");
        }
        self.rebuild_pipeline();
    }

    /// Re-read the plug-ins drop directory: plug-ins installed since start-up
    /// join the pipeline, folders that stopped being usable leave it. The
    /// same path the daemon reads once at start-up.
    pub(crate) fn rescan_plugins(&mut self) {
        let dir = self.config_paths.plugins_dir.clone();
        self.plugins = crate::plugins::Plugins::discover(&dir);
        self.rebuild_pipeline();
    }

    /// Open the plug-ins drop directory in the file manager, the one place
    /// a plug-in is installed: drop a folder with a `plugin.toml` in it.
    pub(crate) fn open_plugins_folder(&mut self) {
        let dir = self.config_paths.plugins_dir.to_string_lossy().into_owned();
        self.open_url(&dir);
    }

    /// Run the text processors over text the sheet already holds, for "Fix
    /// punctuation". This edits the saved transcript only; nothing is typed.
    pub(crate) fn fix_punctuation(&mut self, text: String) -> String {
        self.text_fix
            .iter_mut()
            .fold(text, |text, processor| processor.process(text))
    }

    /// One-time activation: prefer the configured model, else the first
    /// registered one. Downloads trigger this via the watcher.
    fn auto_activate(&mut self) {
        if self.auto_activate_done || self.active_model.is_some() || self.models.is_empty() {
            return;
        }
        let mut supported = self.models.iter().filter(|model| {
            cfg!(feature = "sherpa") || model.kind == avoxado_core::ModelKind::WhisperCpp
        });
        let record = self
            .preferred_model
            .as_ref()
            .and_then(|name| supported.clone().find(|m| &m.name == name))
            .or_else(|| supported.next())
            .cloned();
        if let Some(record) = record {
            self.auto_activate_done = true;
            self.session.send(Command::LoadModel(record));
        }
    }

    /// Write the active model name into the user's config file.
    fn persist_active_model(&self, name: &str) {
        let mut config = Config::load(None, &self.config_paths).unwrap_or_default();
        if config.model.as_deref() == Some(name) {
            return;
        }
        config.model = Some(name.to_owned());
        if let Err(e) = config.save(&self.config_paths) {
            debug!(error = %e, "could not persist model choice");
        }
    }

    /// Remove an installed model and free its disk space. Removing the
    /// active model is two-phase: the session must drop the engine first,
    /// because platforms that lock open files (Windows) refuse to delete
    /// while the model is in memory. The confirmation event
    /// ([`avoxado_core::CoreEvent::ModelUnloaded`]) lands in `poll_channels`
    /// and completes via `finish_pending_delete`.
    pub(crate) fn remove_model(&mut self, record: &ModelRecord) {
        if self.active_model.as_deref() == Some(&record.name) {
            self.pending_delete = Some(record.clone());
            self.session.send(Command::UnloadModel);
            return;
        }
        self.finish_remove(record);
    }

    /// Delete the model folder, rescan, and forget the saved choice when
    /// it pointed at this model. The watcher's own rescan follows
    /// separately; this one keeps the click snappy.
    fn finish_remove(&mut self, record: &ModelRecord) {
        let freed = avoxado_models::human_bytes(record.size_bytes);
        if let Err(e) = std::fs::remove_dir_all(&record.path) {
            self.session_error = Some(format!("could not remove {}: {e}", record.name));
            return;
        }
        self.models = self.registry.scan().unwrap_or_default();
        self.clear_saved_model(&record.name);
        self.toast = Some((
            Instant::now(),
            format!("Removed {} (freed {freed}).", record.name),
        ));
    }

    /// Complete the removal of the formerly active model once its unload
    /// is confirmed (no pending removal is a no-op).
    fn finish_pending_delete(&mut self) {
        if let Some(record) = self.pending_delete.take() {
            self.finish_remove(&record);
        }
    }

    /// Mirror of `persist_active_model`: forget the saved model choice
    /// when its model is gone, so the next daemon start scans the
    /// registry instead of erroring on a missing folder.
    fn clear_saved_model(&self, name: &str) {
        let mut config = Config::load(None, &self.config_paths).unwrap_or_default();
        if config.model.as_deref() != Some(name) {
            return;
        }
        config.model = None;
        if let Err(e) = config.save(&self.config_paths) {
            debug!(error = %e, "could not clear model choice");
        }
    }

    fn audio_settings_visible(&self) -> bool {
        !self.sheet_minimized
            && !self.requested_mode()
            && self.sheet_screen == SheetScreen::Settings
            && self.settings_tab == settings::SettingsTab::Audio
    }

    /// Whether a screen that shows the input meter is on screen: the Audio
    /// settings, or the walkthrough's microphone page. The meter is the
    /// only thing in either that opens the microphone, so this is also
    /// the condition for listening.
    fn meter_visible(&self) -> bool {
        self.audio_settings_visible()
            || (!self.sheet_minimized && !self.requested_mode() && self.tour_listening())
    }

    fn probe_receiving_audio(&self) -> bool {
        self.probe_last_packet
            .is_some_and(|received| received.elapsed().as_millis() < 500)
    }

    fn release_settings_probe(&mut self) {
        self.settings_probe = None;
        self.probe_error = None;
        self.probe_last_packet = None;
        self.probe_level = 0.0;
        if self.audio_test_timer.take().is_some() {
            self.audio_test_result = Some(audio_settings::MicTestResult::Interrupted);
        }
    }

    /// Yield while the controller is opening or using the capture device.
    fn poll_settings_probe(&mut self) {
        if !self.meter_visible()
            || self.state != SessionState::Idle
            || self.capture_requested.load(Ordering::Relaxed)
        {
            self.release_settings_probe();
            return;
        }

        if self.settings_probe.is_none() && self.probe_error.is_none() {
            if self.mic_devices.is_empty() {
                self.mic_devices = input_device_candidates();
            }
            // The walkthrough's voice bloom reads the same stream.
            let waveform = Some(self.tour_waveform.clone());
            match avoxado_audio::Capture::start_input(self.configured_mic.as_deref(), waveform) {
                Ok(capture) => self.settings_probe = Some(capture),
                Err(error) => self.probe_error = Some(error.to_string()),
            }
        }

        if let Some(capture) = &self.settings_probe {
            let mut peak = None::<f32>;
            // Drain the capture ring slice by slice, folding the peak.
            let mut scratch = [0.0f32; 512]; // ~32 ms at 16 kHz
            loop {
                let n = capture.read(&mut scratch);
                if n == 0 {
                    break;
                }
                let chunk_peak = scratch[..n]
                    .iter()
                    .fold(0.0f32, |max, sample| max.max(sample.abs()));
                peak = Some(peak.map_or(chunk_peak, |value| value.max(chunk_peak)));
            }
            if let Some(peak) = peak {
                self.probe_last_packet = Some(Instant::now());
                if let Some((_, test_peak)) = &mut self.audio_test_timer {
                    *test_peak = Some(test_peak.map_or(peak, |value| value.max(peak)));
                }
                // The walkthrough's level check passes on the first word.
                if self.tour_listening() && peak >= crate::session::NO_SIGNAL_PEAK {
                    self.tour.heard_voice = true;
                }
                if peak >= crate::session::NO_SIGNAL_PEAK
                    && self
                        .session_error
                        .as_deref()
                        .is_some_and(is_microphone_error)
                {
                    self.session_error = None;
                }
            }

            // The Settings meter shows the level the engine will hear, gain
            // included.
            let gain = crate::plugins::audio_cleanup::gain(&self.plugin_settings);
            let target = (peak.unwrap_or_default() * gain).clamp(0.0, 1.0);
            let response = if target > self.probe_level {
                0.75
            } else {
                0.18
            };
            self.probe_level += (target - self.probe_level) * response;
        }

        if let Some((started, peak)) = self.audio_test_timer
            && started.elapsed() >= audio_settings::MIC_TEST_DURATION
        {
            self.audio_test_timer = None;
            self.audio_test_result = Some(audio_settings::MicTestResult::Finished(peak));
        }
    }

    /// Persist the same input selection for dictation and the Settings meter.
    fn select_mic(&mut self, device: Option<String>) {
        let mut config = Config::load(None, &self.config_paths).unwrap_or_default();
        let value = device.clone().unwrap_or_else(|| "default".to_owned());
        if config.mic != value {
            config.mic = value;
            let _ = config.save(&self.config_paths);
        }
        self.session.send(Command::SetMic(device.clone()));
        self.configured_mic = device;
        self.release_settings_probe();
        self.audio_test_result = None;
    }

    /// Switch the root viewport between chassis and pill.
    pub(crate) fn set_mode(&mut self, mini: bool, ctx: &egui::Context) {
        if mini == self.requested_mode() {
            return;
        }
        if self.resize_in_place {
            self.mode_transition = Some(ModeTransition {
                mini,
                from: ctx.content_rect().size(),
                started: Instant::now(),
            });
            self.show_from_tray(ctx);
            ctx.send_viewport_cmd_to(
                egui::ViewportId::ROOT,
                egui::ViewportCommand::WindowLevel(window_level(mini)),
            );
            return;
        }
        if self.state != SessionState::Idle {
            self.toast = Some((
                Instant::now(),
                "Stop the recording before switching the window form".to_owned(),
            ));
            return;
        }
        if self.handoff.is_some() {
            // A swap is already in flight: ignore re-entry.
            return;
        }
        match spawn_form_handoff(mini) {
            Ok(h) => {
                self.handoff = Some(h);
                // The exit phase starts NOW (instant click feedback): the
                // dissolve runs while the replacement boots its engine;
                // at fade end GO is touched (after a liveness check) and
                // this window closes itself gracefully.
                self.handoff_exit = Some(Instant::now());
            }
            Err(e) => {
                self.toast = Some((Instant::now(), format!("Handoff failed: {e}")));
            }
        }
    }

    fn requested_mode(&self) -> bool {
        self.mode_transition
            .as_ref()
            .map_or(self.mini, |mode| mode.mini)
    }

    fn draw_mode_transition(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(transition) = &self.mode_transition else {
            return false;
        };
        let rect = ui.ctx().content_rect();
        let elapsed = transition.started.elapsed();
        let destination = target_size(transition.mini);
        let scale = ui.ctx().pixels_per_point();
        let pixels = |size: egui::Vec2| (size * scale).round();
        let actual = pixels(rect.size());
        if elapsed.as_millis() >= u128::from(MODE_TRANSITION_MS) && actual == pixels(destination) {
            self.mini = transition.mini;
            self.mode_transition = None;
            return false;
        }
        // A window manager can deny the resize, for instance during a user drag.
        if elapsed.as_millis() >= u128::from(MODE_TRANSITION_MS + 200) {
            self.mode_transition = None;
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::WindowLevel(window_level(self.mini)));
            return false;
        }

        let next = transition.size_at(elapsed);
        if pixels(next) != actual {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::InnerSize(next));
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(8));

        // Match the layers to the size that has arrived, since X11 resizes
        // asynchronously. Keep their layout geometry fixed as the edge moves.
        let compact =
            ((SHEET_HEIGHT - rect.height()) / (SHEET_HEIGHT - MINI_HEIGHT)).clamp(0.0, 1.0);
        let sheet_alpha = 1.0 - fade_ease((compact / 0.66).clamp(0.0, 1.0));
        let pill_alpha = fade_ease(((compact - 0.34) / 0.60).clamp(0.0, 1.0));
        let theme = self.theme;
        let fill = egui::Rgba::from(theme.bg) * (1.0 - compact)
            + egui::Rgba::from(theme.surface) * compact;
        material::paint(
            ui.painter(),
            self.shell_texture.as_ref(),
            rect,
            egui::Color32::from(fill),
            0.0,
        );
        if sheet_alpha > 0.0 {
            let mut sheet = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(egui::Rect::from_min_size(rect.min, target_size(false)))
                    .disabled(),
            );
            sheet.set_opacity(sheet_alpha);
            self.draw_sheet(&mut sheet);
        }
        if pill_alpha > 0.0 {
            let mut bar = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(egui::Rect::from_min_size(rect.min, target_size(true)))
                    .disabled(),
            );
            bar.set_opacity(pill_alpha);
            pill::draw_controls(self, &mut bar, &theme);
        }
        true
    }

    pub(crate) fn run_timer_precise(&self) -> String {
        let elapsed =
            self.run_started.map(|s| s.elapsed()).unwrap_or_default() + self.run_accumulated;
        let total_cs = (elapsed.as_secs_f32() * 100.0) as u64;
        format!(
            "{:02}:{:02}.{:02}",
            total_cs / 6000,
            (total_cs / 100) % 60,
            total_cs % 100
        )
    }

    /// Persist the skin choice and apply it live.
    pub(crate) fn set_theme(&mut self, id: &str) {
        let mut config = Config::load(None, &self.config_paths).unwrap_or_default();
        if config.theme != id {
            config.theme = id.to_owned();
            let _ = config.save(&self.config_paths);
        }
        self.theme_id = id.to_owned();
        self.theme = theme::by_id(&self.theme_id)();
        // `theme_applied` stays stale here on purpose: the next draw() sees
        // the mismatch and restyles exactly once.
    }

    fn draw_sheet(&mut self, ui: &mut egui::Ui) {
        let _ = self.last_frame;
        // Restyle ONLY when the skin changed: set_style invalidates layout
        // and would force a repaint loop otherwise (100% CPU at idle).
        if self.theme_applied.as_deref() != Some(self.theme_id.as_str()) {
            theme::apply(ui.ctx(), &self.theme);
            self.theme_applied = Some(self.theme_id.clone());
        }

        let theme = self.theme;
        let ctx = ui.ctx().clone();

        egui::Frame::NONE.show(ui, |ui| {
            // 1. Slim header: traffic dots, brand, per-screen navigation.
            let show_catalog_nav = self.sheet_screen == SheetScreen::Dictate;
            let suffix = match self.sheet_screen {
                SheetScreen::Dictate => None,
                SheetScreen::Catalog => Some("MODEL CATALOG"),
                SheetScreen::History => Some("HISTORY"),
                SheetScreen::Settings => Some("SETTINGS"),
                SheetScreen::Walkthrough => Some("SETUP"),
            };
            // The walkthrough's header offers a way out that lands on its
            // last page, where the exit and the "show on launch" box live.
            let on_walkthrough = self.sheet_screen == SheetScreen::Walkthrough;
            let mut skip_walkthrough = false;
            // A newer release shows in the header's free middle, except on
            // the walkthrough, which keeps the user to one thing at a time.
            let update = self
                .pending_release()
                .filter(|_| !on_walkthrough)
                .map(|release| (release.version.clone(), release.url.clone()));
            let mut open_release = false;
            let mut dismiss_release = false;
            let mut notice = update.as_ref().map(|(version, _)| widgets::Notice {
                version: version.as_str(),
                open: &mut open_release,
                dismiss: &mut dismiss_release,
            });
            widgets::slim_header(
                ui,
                &theme,
                &mut widgets::SheetNav {
                    sheet_screen: &mut self.sheet_screen,
                    pill_request: &mut self.pill_requested,
                    tray_minimize_requested: &mut self.tray_minimize_requested,
                    quit: &mut self.quit_requested,
                    ctx: &ctx,
                    show_catalog_nav,
                    suffix,
                    skip: on_walkthrough.then_some(&mut skip_walkthrough),
                    notice: notice.as_mut(),
                },
            );
            if skip_walkthrough {
                self.tour.skip();
            }
            if let Some((version, _)) = &update
                && dismiss_release
            {
                self.dismiss_update(version);
            }
            if let Some((_, url)) = &update
                && open_release
            {
                self.open_url(url);
            }

            // 2. Screen body in a fixed-height slot (the budget is exact,
            // so no screen can ever push content off-window).
            egui::Frame::new()
                .fill(egui::Color32::TRANSPARENT)
                .inner_margin(egui::Margin {
                    left: 16,
                    right: 16,
                    top: 6,
                    bottom: 16,
                })
                .show(ui, |ui| {
                    ui.allocate_ui(ui.available_size(), |ui| match self.sheet_screen {
                        SheetScreen::Dictate => live::draw_body(self, ui, &theme),
                        SheetScreen::Catalog => models::draw_sheet(self, ui, &theme),
                        SheetScreen::History => history::draw(self, ui, &theme),
                        SheetScreen::Settings => settings::draw_sheet(self, ui, &theme),
                        SheetScreen::Walkthrough => walkthrough::draw(self, ui, &theme),
                    });
                });
        });

        // Floating Toast notification
        if let Some((started, msg)) = self.toast.clone() {
            if started.elapsed().as_secs_f32() < 2.5 {
                let screen = ui.clip_rect();
                let toast_size = egui::vec2(280.0, 36.0);
                let toast_pos = egui::pos2(
                    screen.right() - toast_size.x - 24.0,
                    screen.bottom()
                        - toast_size.y
                        - self.toast_bottom_inset()
                        - if self.has_error_toast() { 52.0 } else { 4.0 },
                );
                egui::Area::new(egui::Id::new("toast-notification"))
                    .fixed_pos(toast_pos)
                    .order(egui::Order::Foreground)
                    .show(ui.ctx(), |ui| {
                        egui::Frame::new()
                            .fill(theme.surface_hover)
                            .stroke(egui::Stroke::new(1.2, theme::CYBER_CYAN))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.add(egui::Label::new(
                                        egui::RichText::new(&msg).size(12.5).color(theme.ink),
                                    ));
                                });
                            });
                    });
            } else {
                self.toast = None;
            }
        }

        // Handoff fallback: fade nested widgets together with an overlay.
        if let Some(started) = self.handoff_exit {
            let t = (started.elapsed().as_secs_f32() * 1000.0 / FADE_OUT_MS as f32).clamp(0.0, 1.0);
            let eased = fade_ease(t);
            if eased > 0.0 {
                let bg = self.theme.bg;
                ui.painter().rect_filled(
                    ui.clip_rect(),
                    0.0,
                    egui::Color32::from_rgba_unmultiplied(
                        bg.r(),
                        bg.g(),
                        bg.b(),
                        (eased * 255.0) as u8,
                    ),
                );
            }
        }

        // Entrance reveal (handoff-born chassis only): the sheet maps
        // AFTER the old form has left the screen (the child waits for
        // GO), starting as a blank card; the same overlay mechanism
        // fades the content in. Cold starts skip this - launch must be
        // instant.
        if self.ready_path.is_some() {
            if let Some(born) = self.born {
                let t = (born.elapsed().as_secs_f32() * 1000.0 / SHEET_BORN_FADE_MS as f32)
                    .clamp(0.0, 1.0);
                let alpha = (1.0 - fade_ease(t)) * 255.0;
                if alpha > 0.0 {
                    let bg = self.theme.bg;
                    ui.painter().rect_filled(
                        ui.clip_rect(),
                        0.0,
                        egui::Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), alpha as u8),
                    );
                }
            }
        }
    }

    fn has_error_toast(&self) -> bool {
        self.session_error.is_some() || (!self.typer_ok && !self.typer_notice_dismissed)
    }

    fn toast_bottom_inset(&self) -> f32 {
        if self.sheet_screen == SheetScreen::Dictate {
            80.0
        } else {
            16.0
        }
    }

    fn draw_error_toast(&mut self, ctx: &egui::Context) {
        if !self.has_error_toast() {
            return;
        }
        let mut dismiss = false;
        let mut open_audio = false;
        let mic_error = self
            .session_error
            .as_deref()
            .is_some_and(is_microphone_error);
        let action = mic_error.then_some(("Open audio settings", &mut open_audio));
        let message = self.session_error.as_deref().unwrap_or(&self.typer_note);
        egui::Area::new(egui::Id::new("session-error-toast"))
            .order(egui::Order::Foreground)
            .anchor(
                egui::Align2::LEFT_BOTTOM,
                egui::vec2(16.0, -self.toast_bottom_inset()),
            )
            .movable(false)
            .show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 32.0).max(0.0));
                widgets::error_banner(ui, &self.theme, message, action, &mut dismiss);
            });
        if dismiss && self.session_error.take().is_none() {
            self.typer_notice_dismissed = true;
        }
        if open_audio {
            self.session_error = None;
            self.sheet_screen = SheetScreen::Settings;
            self.settings_tab = settings::SettingsTab::Audio;
            self.refresh_devices();
        }
    }

    fn refresh_devices(&mut self) {
        self.release_settings_probe();
        self.mic_devices = input_device_candidates();
        self.audio_test_result = None;
    }
}

fn is_microphone_error(message: &str) -> bool {
    message.starts_with("capture:")
        || message.starts_with("resume failed: capture:")
        || message.starts_with("No audio signal")
}

/// Smoothstep 0..1: the shared easing curve for every form-transition
/// fade (pill.rs uses it too - one curve, one place).
pub(crate) fn fade_ease(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn hotkey_status(trigger: &avoxado_core::Trigger, binding: &TriggerBinding) -> String {
    match trigger.mode {
        avoxado_core::TriggerMode::Toggle => {
            if !cfg!(any(windows, target_os = "macos")) {
                return format!(
                    "Saved toggle key: {}. Apply to register it with this desktop.",
                    trigger.toggle_key
                );
            }
            match binding.toggle {
                Some(_) => format!(
                    "Press {} anywhere to start or stop recording.",
                    toggle_label(trigger)
                ),
                None => {
                    "The toggle shortcut is not registered. Apply it again or choose another key."
                        .to_owned()
                }
            }
        }
        avoxado_core::TriggerMode::Hold => match &binding.hold {
            Some(_) if cfg!(any(windows, target_os = "macos")) => {
                format!(
                    "Hold {} to record anywhere.",
                    pretty_trigger_key(&trigger.key)
                )
            }
            Some(watcher) => format!(
                "Hold {} to record anywhere. Watching {} keyboard(s).",
                pretty_trigger_key(&trigger.key),
                watcher.device_count()
            ),
            None if cfg!(target_os = "macos") && trigger.key == "KEY_F5" => {
                "F5 works here. Allow Input Monitoring for global hold.".to_owned()
            }
            None if cfg!(target_os = "macos") => {
                "Allow Input Monitoring, then apply your shortcut.".to_owned()
            }
            None if trigger.key == "KEY_F9" => {
                "F9 works in this window. Global hold needs keyboard access.".to_owned()
            }
            None => {
                "No keyboard access for global hold. Use Toggle or apply your shortcut.".to_owned()
            }
        },
    }
}

/// The toggle shortcut as the user reads it (`Ctrl + Alt + D`), falling back
/// to the saved text when it does not parse.
fn toggle_label(trigger: &avoxado_core::Trigger) -> String {
    avoxado_keywatch::HotKey::parse(&trigger.toggle_key)
        .map(|hotkey| hotkey.label(cfg!(target_os = "macos")))
        .unwrap_or_else(|_| trigger.toggle_key.clone())
}

/// "KEY_RIGHTALT" -> "Right Alt"; the human-facing hotkey label.
fn pretty_trigger_key(raw: &str) -> String {
    let stripped = raw.strip_prefix("KEY_").unwrap_or(raw);
    // Compound keysyms (RIGHTALT, LEFTCTRL) split before the modifier
    // suffix so "RIGHTALT" reads as "Right Alt".
    let spaced = stripped
        .replace('_', " ")
        .replace(
            "ALT",
            if cfg!(target_os = "macos") {
                " OPTION"
            } else {
                " ALT"
            },
        )
        .replace("CTRL", " CTRL")
        .replace("SHIFT", " SHIFT")
        .replace("META", " META");
    let mut out = String::new();
    for word in spaced.split_whitespace() {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(&chars.as_str().to_ascii_lowercase());
            out.push(' ');
        }
    }
    out.trim().to_owned()
}

/// Input device names a user would pick from (monitors and ALSA
/// pseudo-plugins filtered out).
pub(crate) fn input_device_candidates() -> Vec<String> {
    let mut names = avoxado_audio::input_device_names().unwrap_or_default();
    names.retain(|n| {
        !n.contains("Monitor")
            && !n.contains("Discard")
            && !n.contains("Converter")
            && !n.contains("Plugin")
            && !n.contains("JACK")
            && !n.contains("Sound System")
            && !n.contains("Sound Server")
    });
    // Deduplicate bare ALSA card names when a working ", USB Audio" sibling exists
    let all = names.clone();
    names.retain(|n| {
        let with_usb = format!("{n}, USB Audio");
        !all.iter().any(|other| other == &with_usb)
    });
    names.sort();
    names.dedup();
    names
}

#[cfg(test)]
mod mode_transition_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn mode_transition_resizes_continuously_and_can_reverse() {
        let started = Instant::now();
        let collapse = ModeTransition {
            mini: true,
            from: target_size(false),
            started,
        };
        let end = Duration::from_millis(MODE_TRANSITION_MS);
        let mut old = collapse.size_at(Duration::ZERO);
        assert_eq!(old, target_size(false));
        for ms in (16..MODE_TRANSITION_MS).step_by(16) {
            let new = collapse.size_at(Duration::from_millis(ms));
            assert!(new.x <= old.x && new.y < old.y);
            old = new;
        }
        assert_eq!(collapse.size_at(end), target_size(true));

        let intermediate = collapse.size_at(end / 2);
        let reverse = ModeTransition {
            mini: false,
            from: intermediate,
            started,
        };
        assert_eq!(reverse.size_at(Duration::ZERO), intermediate);
        let halfway_back = reverse.size_at(end / 2);
        assert!(halfway_back.x > intermediate.x && halfway_back.y > intermediate.y);
        assert_eq!(reverse.size_at(end), target_size(false));
    }
}

#[cfg(test)]
mod notification_tests {
    use super::notification_preview;

    #[test]
    fn short_transcripts_pass_through_whole() {
        assert_eq!(notification_preview("hello world"), "hello world");
    }

    #[test]
    fn long_transcripts_truncate_with_an_ellipsis() {
        let long = "a".repeat(200);
        let preview = notification_preview(&long);
        assert_eq!(preview.chars().count(), 121); // 120 + the ellipsis
        assert!(preview.ends_with('…'));
    }

    #[test]
    fn truncation_never_splits_a_multibyte_character() {
        // 200 × 4-byte emoji: naive byte slicing would panic mid-char.
        let long = "🙂".repeat(200);
        let preview = notification_preview(&long);
        assert!(preview.starts_with("🙂"));
        assert!(preview.ends_with('…'));
    }
}
