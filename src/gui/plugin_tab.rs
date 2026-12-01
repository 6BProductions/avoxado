// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Plug-ins tab of Settings:
//! one card per plug-in, each with its switch, its state and its own rows.
//! The rows themselves belong to the plug-ins and are drawn by them.
//!
//! Brought plug-ins ("bring your own module") get cards like the first-party
//! ones, drawn from what their folder declares; folders that do not satisfy
//! the contract are listed at the end with the reason, so an installation
//! that failed says why instead of disappearing.

use eframe::egui;

use super::App;
use super::theme::Theme;
use super::widgets;

/// Draw a card for every plug-in of this install, the install helpers above
/// them, and the folders that could not be loaded below them.
pub fn draw(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    ui.spacing_mut().item_spacing.y = 6.0;
    draw_install_row(app, ui, theme);

    if app.plugins.all().is_empty() {
        ui.add(egui::Label::new(
            egui::RichText::new("This build has no plug-ins.")
                .small()
                .color(theme.muted),
        ));
        return;
    }

    let mut changed = false;
    for plugin in app.plugins.all() {
        let manifest = plugin.manifest();
        let allowed = app.grants.allows(manifest);
        let was_on = plugin.enabled(&app.plugin_settings);
        // Set once the card's switch is flipped.
        let mut switched_to: Option<bool> = None;

        widgets::section(ui, theme, manifest.name.as_str(), |ui| {
            // The shared Settings style truncates, and this must be read whole.
            ui.add(
                egui::Label::new(
                    egui::RichText::new(manifest.blurb.as_str())
                        .small()
                        .color(theme.muted),
                )
                .wrap(),
            );
            // A brought plug-in says which version it is, and how its last
            // attempt went.
            if let Some(external) = plugin.external() {
                if let Some(version) = external.version() {
                    ui.add(egui::Label::new(
                        egui::RichText::new(format!("version {version}"))
                            .small()
                            .color(theme.muted),
                    ));
                }
                if let Some(error) = external.status() {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!("Errored: {error}"))
                                .small()
                                .color(theme.danger),
                        )
                        .wrap(),
                    );
                }
            }
            let Some(mut on) = was_on else {
                return;
            };
            ui.add_space(8.0);
            widgets::control_row(ui, 28.0, |ui| {
                // What the user has, or would need, to run this plug-in.
                let (state, color) = match (manifest.premium, allowed) {
                    (false, _) => ("Included", theme.muted),
                    (true, true) => ("Unlocked", theme.accent),
                    (true, false) => ("Locked", theme.muted),
                };
                ui.add(egui::Label::new(
                    egui::RichText::new(state).small().color(color),
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // The label reads the state, which is also the
                    // switch's accessible name.
                    let switch_label = if on { "On" } else { "Off" };
                    let mut flipped = false;
                    ui.add_enabled_ui(allowed, |ui| {
                        ui.horizontal(|ui| {
                            flipped =
                                widgets::toggle_switch(ui, theme, &mut on, switch_label).changed();
                        });
                    });
                    if flipped {
                        switched_to = Some(on);
                    }
                });
            });

            if !allowed {
                ui.add_space(4.0);
                ui.add(egui::Label::new(
                    egui::RichText::new("Needs a license.")
                        .small()
                        .color(theme.muted),
                ));
                return;
            }
            // A plug-in that is off has nothing to configure.
            if !on {
                return;
            }
            ui.add_space(8.0);
            if crate::plugins::draw_rows(plugin.as_ref(), &mut app.plugin_settings, ui, theme) {
                changed = true;
            }
        });
        // The same gap between cards that the Audio tab keeps between its
        // blocks, so the cards read as separate things.
        ui.add_space(12.0);

        if let Some(on) = switched_to.filter(|on| Some(*on) != was_on) {
            plugin.set_enabled(&mut app.plugin_settings, on);
            changed = true;
        }
    }
    draw_broken(app, ui, theme);
    if changed {
        app.plug_ins_changed();
    }
}

/// The install helpers: open the drop directory, and re-read it after a
/// plug-in has been dropped in or removed.
fn draw_install_row(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    widgets::control_row(ui, 26.0, |ui| {
        if widgets::chrome_button(
            ui,
            theme,
            "Open plug-ins folder",
            egui::vec2(150.0, 22.0),
            true,
        )
        .clicked()
        {
            app.open_plugins_folder();
        }
        if widgets::chrome_button(ui, theme, "Rescan", egui::vec2(80.0, 22.0), true).clicked() {
            app.rescan_plugins();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(
                egui::RichText::new("Install: drop a plug-in folder in, then Rescan.")
                    .small()
                    .color(theme.muted),
            ));
        });
    });
    ui.add_space(4.0);
}

/// The drop-directory folders that declared themselves and did not qualify.
/// Listed last: exceptional, but never silent.
fn draw_broken(app: &App, ui: &mut egui::Ui, theme: &Theme) {
    let broken = app.plugins.broken();
    if broken.is_empty() {
        return;
    }
    ui.add_space(8.0);
    ui.add(egui::Label::new(
        egui::RichText::new("These folders in the plug-ins directory are not loadable:")
            .small()
            .color(theme.muted),
    ));
    for entry in broken {
        widgets::section(ui, theme, entry.name.as_str(), |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(entry.reason.as_str())
                        .small()
                        .color(theme.danger),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    egui::RichText::new(entry.path.display().to_string())
                        .small()
                        .color(theme.muted),
                )
                .wrap(),
            );
        });
        ui.add_space(8.0);
    }
}
