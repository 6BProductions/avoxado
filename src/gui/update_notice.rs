// SPDX-License-Identifier: AGPL-3.0-or-later
//! The update notice: the Updates section on the General tab, the notice chip the header
//! shows while a newer release is due, and, on Linux, the desktop pop-up
//! for when the sheet is off screen.

use eframe::egui;
use tracing::debug;

use super::App;
use super::theme::Theme;
use super::widgets::{self, CONTROL_HEIGHT};
use crate::updates;
use avoxado_core::Config;

/// What the last check found, as the Updates section shows it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) enum UpdateStatus {
    /// No check has finished.
    #[default]
    Unknown,
    /// A check is running.
    Checking,
    /// No release is newer than this build.
    UpToDate,
    /// A release is newer than this build.
    Available(updates::Release),
    /// The last check could not run. Only a manual check keeps this:
    /// an automatic one fails without a trace.
    Failed(String),
}

impl App {
    /// Make the check thread match the settings. It runs only while checks
    /// are on and the terms were accepted: an install that has not agreed
    /// to anything yet makes no request at all. Turning either off ends it.
    pub(super) fn sync_update_checker(&mut self) {
        let wanted = self.update_checks && self.consent_accepted;
        if wanted == self.checker.is_some() {
            return;
        }
        self.checker = wanted.then(updates::Checker::spawn);
        self.update_check_requested = false;
        self.update_status = if wanted {
            // The thread checks at once.
            UpdateStatus::Checking
        } else {
            UpdateStatus::Unknown
        };
    }

    /// Switch `updates.check` and remember it.
    pub(super) fn set_update_checks(&mut self, on: bool) {
        self.update_checks = on;
        let mut config = Config::load(None, &self.config_paths).unwrap_or_default();
        if config.updates.check != on {
            config.updates.check = on;
            if let Err(error) = config.save(&self.config_paths) {
                debug!(error = %error, "could not persist the update setting");
            }
        }
        self.sync_update_checker();
    }

    /// Ask the check thread to run now.
    pub(super) fn check_for_updates_now(&mut self) {
        let Some(checker) = &self.checker else {
            return;
        };
        checker.check_now();
        self.update_check_requested = true;
        self.update_status = UpdateStatus::Checking;
    }

    /// Take what the check thread found, if a check has finished.
    pub(super) fn poll_updates(&mut self) -> bool {
        let Some(outcome) = self
            .checker
            .as_ref()
            .and_then(updates::Checker::next_outcome)
        else {
            return false;
        };
        self.on_update_outcome(outcome);
        true
    }

    /// Record what a check found. An automatic check that fails has nothing
    /// to tell: the first one goes back to "not checked", and a later one
    /// leaves its last answer standing.
    fn on_update_outcome(&mut self, outcome: updates::Outcome) {
        let requested = std::mem::take(&mut self.update_check_requested);
        self.update_status = match outcome {
            updates::Outcome::Available(release) => UpdateStatus::Available(release),
            updates::Outcome::Nothing => UpdateStatus::UpToDate,
            updates::Outcome::Failed(reason) if requested => UpdateStatus::Failed(reason),
            updates::Outcome::Failed(_) if self.update_status == UpdateStatus::Checking => {
                UpdateStatus::Unknown
            }
            updates::Outcome::Failed(_) => return,
        };
        #[cfg(all(feature = "tray", target_os = "linux"))]
        {
            self.pop_up_for_new_release();
        }
    }

    /// On Linux, tell the desktop once per release. The sheet shows its own
    /// notice in the header, so the pop-up is only for the forms that have
    /// no header: the pill, and the tray.
    #[cfg(all(feature = "tray", target_os = "linux"))]
    fn pop_up_for_new_release(&mut self) {
        let UpdateStatus::Available(release) = &self.update_status else {
            return;
        };
        let already_seen =
            |seen: Option<&String>| seen.is_some_and(|version| version == &release.version);
        // A release the user closed the notice on, or already heard about,
        // stays quiet.
        let due = (self.requested_mode() || self.sheet_minimized)
            && !already_seen(self.update_dismissed.as_ref())
            && !already_seen(self.update_popped_up.as_ref());
        if !due {
            return;
        }
        if let Some(tray) = &self.tray {
            tray.notify(
                "avoxado",
                &format!("Avoxado {} is available", release.version),
                "Open Avoxado, then Settings, to get it.",
            );
            self.update_popped_up = Some(release.version.clone());
        }
    }

    /// The release whose notice is due, if any: found by a check and not
    /// closed by the user.
    pub(super) fn pending_release(&self) -> Option<&updates::Release> {
        match &self.update_status {
            UpdateStatus::Available(release)
                if self.update_dismissed.as_deref() != Some(release.version.as_str()) =>
            {
                Some(release)
            }
            _ => None,
        }
    }

    /// Close the notice for `version`. It stays closed for that release;
    /// the next one shows it again.
    pub(super) fn dismiss_update(&mut self, version: &str) {
        self.update_dismissed = Some(version.to_owned());
        let mut config = Config::load(None, &self.config_paths).unwrap_or_default();
        if config.updates.dismissed.as_deref() == Some(version) {
            return;
        }
        config.updates.dismissed = Some(version.to_owned());
        if let Err(error) = config.save(&self.config_paths) {
            debug!(error = %error, "could not persist the dismissed release");
        }
    }
}

/// The Updates section of the General tab: the switch, what it sends, and,
/// while on, the last answer with a way to ask again.
pub(super) fn draw_section(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    widgets::section(ui, theme, "Updates", |ui| {
        let mut check = app.update_checks;
        ui.horizontal(|ui| {
            if widgets::toggle_switch(ui, theme, &mut check, "Check for updates").changed() {
                app.set_update_checks(check);
            }
        });
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(
                    "Asks github.com at launch and once a day. Nothing is sent but the request.",
                )
                .small()
                .color(theme.muted),
            )
            // The shared Settings style truncates, and this line must be read whole.
            .wrap(),
        );
        if app.update_checks {
            ui.add_space(8.0);
            draw_status(app, ui, theme);
        }
    });
}

/// The last answer, with "Check now" and, when there is one, "View release".
fn draw_status(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    let (status, color, detail) = match &app.update_status {
        UpdateStatus::Unknown => ("Not checked yet".to_owned(), theme.muted, None),
        UpdateStatus::Checking => ("Checking".to_owned(), theme.muted, None),
        UpdateStatus::UpToDate => (
            "You have the latest version".to_owned(),
            theme.success,
            None,
        ),
        UpdateStatus::Available(release) => (
            format!("Avoxado {} is available", release.version),
            theme.accent,
            None,
        ),
        UpdateStatus::Failed(reason) => (
            "Could not check right now".to_owned(),
            theme.danger,
            Some(reason.clone()),
        ),
    };
    // What the buttons ask for. `app` cannot be borrowed while the rows are.
    let mut check_now = false;
    let mut view_release: Option<String> = None;
    widgets::control_row(ui, CONTROL_HEIGHT, |ui| {
        let line = ui.add(egui::Label::new(egui::RichText::new(&status).color(color)).truncate());
        // Tooltips wherever a label may be truncated.
        line.on_hover_text(detail.unwrap_or(status));

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let busy = matches!(app.update_status, UpdateStatus::Checking);
            if widgets::chrome_button(
                ui,
                theme,
                "Check now",
                egui::vec2(96.0, CONTROL_HEIGHT),
                !busy,
            )
            .clicked()
            {
                check_now = true;
            }
            if let UpdateStatus::Available(release) = &app.update_status
                && widgets::chrome_button(
                    ui,
                    theme,
                    "View release",
                    egui::vec2(104.0, CONTROL_HEIGHT),
                    true,
                )
                .clicked()
            {
                view_release = Some(release.url.clone());
            }
        });
    });
    if check_now {
        app.check_for_updates_now();
    }
    if let Some(url) = view_release {
        app.open_url(&url);
    }
}
