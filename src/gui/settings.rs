// SPDX-License-Identifier: AGPL-3.0-or-later
//! Settings screen: an in-sheet screen exactly like the model catalog -
//! same window, tab chips, scrollable content. Tabs: General (hotkey,
//! autostart, overlay, updates, theme), Audio (mic picker, calibration),
//! Plug-ins (one card per plug-in) and About (brand, links). About is
//! always the last tab.

use eframe::egui;

use super::App;
use super::theme::Theme;
use super::widgets::{self, ButtonTone, CONTROL_GAP, CONTROL_HEIGHT};

/// The legal documents, linked from the About LEGAL block and opened
/// in the system browser.
pub(crate) const LICENSE_URL: &str = "https://www.6bp.dev/avoxado/license";
pub(crate) const TERMS_URL: &str = "https://www.6bp.dev/avoxado/legal/";
pub(crate) const PRIVACY_URL: &str = "https://www.6bp.dev/avoxado/privacy/";

/// The community forum, behind the About block's Support button.
pub(crate) const FORUM_URL: &str = "https://www.6bp.dev/forum";
/// Liberapay, behind the donate button under the About and LEGAL blocks.
pub(crate) const DONATE_URL: &str = "https://liberapay.com/6bproductions/donate";

/// Whether this build can offer live dictation: the pipeline is compiled
/// in (feature `continuous`) *and* a voice-activity model exists to find
/// sentence ends — that is the ONNX (sherpa) lane, which today ships on
/// Linux only. Elsewhere the settings say so instead of offering a
/// switch that would type in window-sized chunks.
const LIVE_DICTATION_AVAILABLE: bool = cfg!(all(feature = "continuous", feature = "sherpa"));

const LIVE_DICTATION_BLURB: &str = "Text appears in this window while you speak and is typed \
     sentence by sentence. Works with the live Zipformer, Moonshine and Whisper models. \
     Install the Voice Activity model (Models) for crisp sentence endings.";
/// Opt-in, and deliberately so: correction is the one part of live
/// dictation that rewrites text already sitting in the target window.
const IN_PLACE_CORRECTION_BLURB: &str = "The words still being spoken are corrected in the \
     target window as the recognizer settles. Turns itself off the moment you type or \
     click.";
const LIVE_DICTATION_UNAVAILABLE_BLURB: &str = "Live dictation needs the ONNX speech models, \
     which this build does not include.";
const LIVE_DICTATION_UNAVAILABLE_ON_BLURB: &str = "Live dictation is switched on in the config \
     file, but this build has no voice-activity model: text is typed when you stop, not \
     sentence by sentence.";
const NOTIFICATIONS_BLURB: &str = "While the window is hidden in the tray or minimized, a \
     finished recording pops a desktop notification with the recognized text — and \
     problems (typing refused, no speech, silent mic) surface the same way.";
const CLIPBOARD_BLURB: &str = "Alongside typing, each finished recording is put on the \
     clipboard in full, ready to paste anywhere — the escape hatch for a focused window \
     that cannot take the paste.";

/// The About box's public pages, opened in the system browser. The
/// repository's address has one home, shared with the update check.
pub(super) const ABOUT_LINKS: [(&str, &str); 3] = [
    ("Github", crate::updates::REPO_URL),
    ("Support", FORUM_URL),
    ("About 6BP", "https://www.6bp.dev/"),
];

/// Which settings tab is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTab {
    General,
    Audio,
    /// Every plug-in, with its switch and its settings.
    Plugins,
    /// Always the last tab.
    About,
}

/// Which shortcuts the system accepts, in the platform's own words. Only
/// shown where Avoxado parses the toggle key itself.
fn toggle_key_rule() -> &'static str {
    if cfg!(target_os = "macos") {
        "F-keys work alone. Other keys need Control, Option or Command."
    } else {
        "F-keys work alone. Other keys need Ctrl, Alt or Win."
    }
}

/// The in-sheet settings screen: tab chips + a scrollable body, mirroring
/// the catalog screen's structure.
pub fn draw_sheet(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    let style = ui.style_mut();
    let body_font = egui::TextStyle::Button.resolve(style);
    style.text_styles.insert(egui::TextStyle::Body, body_font);
    style
        .text_styles
        .insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
    style.wrap_mode = Some(egui::TextWrapMode::Truncate);
    // The tabs share the header pill's size and sit on the same right
    // edge as the Back button on the header row.
    widgets::control_row(ui, 26.0, |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = CONTROL_GAP;
            for (tab, label) in [
                (SettingsTab::About, "About"),
                (SettingsTab::Plugins, "Plug-ins"),
                (SettingsTab::Audio, "Audio"),
                (SettingsTab::General, "General"),
            ] {
                if widgets::tab_button(ui, theme, label, 80.0, 26.0, app.settings_tab == tab)
                    .clicked()
                {
                    app.settings_tab = tab;
                }
            }
        });
    });
    ui.add_space(10.0);
    egui::ScrollArea::vertical()
        .id_salt(match app.settings_tab {
            SettingsTab::General => "general-settings",
            SettingsTab::Audio => "audio-settings",
            SettingsTab::Plugins => "plugins-settings",
            SettingsTab::About => "about-settings",
        })
        .auto_shrink(false)
        .show(ui, |ui| match app.settings_tab {
            SettingsTab::General => {
                ui.spacing_mut().item_spacing.y = 6.0;
                draw_general(app, ui, theme);
            }
            SettingsTab::Audio => super::audio_settings::draw(app, ui, theme),
            SettingsTab::Plugins => super::plugin_tab::draw(app, ui, theme),
            SettingsTab::About => {
                if let Some(url) = widgets::about_screen(ui, theme) {
                    app.open_url(url);
                }
                // The gap the other tabs keep between their blocks.
                ui.add_space(12.0);
                if let Some(url) = widgets::legal_screen(ui, theme) {
                    app.open_url(url);
                }
                ui.add_space(12.0);
                if widgets::support_screen(ui, theme) {
                    app.open_url(DONATE_URL);
                }
            }
        });
}

fn draw_general(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    use avoxado_core::TriggerMode;

    widgets::section(ui, theme, "Recording hotkey", |ui| {
        const FIELD_WIDTH: f32 = 168.0;
        let field_label = |ui: &mut egui::Ui, label: &str| {
            ui.allocate_ui_with_layout(
                egui::vec2(48.0, CONTROL_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(48.0);
                    ui.label(label)
                },
            )
            .inner
        };

        widgets::control_row(ui, CONTROL_HEIGHT, |ui| {
            let label = field_label(ui, "Mode");
            egui::ComboBox::from_id_salt("hotkey-mode")
                .width(FIELD_WIDTH)
                .selected_text(match app.trigger_draft.mode {
                    TriggerMode::Toggle => "Toggle",
                    TriggerMode::Hold => "Hold to talk",
                })
                .show_ui(ui, |ui| {
                    for (mode, label) in [
                        (TriggerMode::Toggle, "Toggle"),
                        (TriggerMode::Hold, "Hold to talk"),
                    ] {
                        if widgets::dropdown_item(ui, app.trigger_draft.mode == mode, label)
                            .clicked()
                        {
                            app.trigger_draft.mode = mode;
                        }
                    }
                })
                .response
                .labelled_by(label.id);
        });
        match app.trigger_draft.mode {
            TriggerMode::Toggle => {
                widgets::control_row(ui, CONTROL_HEIGHT, |ui| {
                    let label = field_label(ui, "Key");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.trigger_draft.toggle_key)
                            .font(egui::TextStyle::Button)
                            .desired_width(FIELD_WIDTH)
                            .min_size(egui::vec2(FIELD_WIDTH, CONTROL_HEIGHT))
                            .margin(egui::Margin::symmetric(10, 0))
                            .vertical_align(egui::Align::Center),
                    )
                    .labelled_by(label.id);
                });
                ui.label(
                    egui::RichText::new("Press once to start, and again to stop.")
                        .small()
                        .color(theme.muted),
                );
                // Only Windows and macOS parse the key here; Linux hands the
                // text to the desktop in its own syntax.
                if cfg!(any(windows, target_os = "macos")) {
                    ui.label(
                        egui::RichText::new(toggle_key_rule())
                            .small()
                            .color(theme.muted),
                    );
                }
            }
            TriggerMode::Hold => {
                widgets::control_row(ui, CONTROL_HEIGHT, |ui| {
                    let label = field_label(ui, "Key");
                    egui::ComboBox::from_id_salt("hold-key")
                        .width(FIELD_WIDTH)
                        .selected_text(super::pretty_trigger_key(&app.trigger_draft.key))
                        .show_ui(ui, |ui| {
                            for key in [
                                "KEY_F9",
                                "KEY_RIGHTALT",
                                "KEY_LEFTALT",
                                "KEY_RIGHTCTRL",
                                "KEY_LEFTCTRL",
                                "KEY_RIGHTSHIFT",
                                "KEY_LEFTSHIFT",
                            ] {
                                if widgets::dropdown_item(
                                    ui,
                                    app.trigger_draft.key == key,
                                    &super::pretty_trigger_key(key),
                                )
                                .clicked()
                                {
                                    app.trigger_draft.key = key.to_owned();
                                }
                            }
                        })
                        .response
                        .labelled_by(label.id);
                });
                ui.label(
                    egui::RichText::new("Hold the key to record. Release to stop.")
                        .small()
                        .color(theme.muted),
                );
                ui.label(
                    egui::RichText::new("If global hold is unavailable, press F9 here.")
                        .small()
                        .color(theme.muted),
                );
            }
        }
        ui.add_space(6.0);
        if widgets::action_button(
            ui,
            theme,
            "Apply",
            egui::vec2(88.0, CONTROL_HEIGHT),
            ButtonTone::Accent,
            true,
        )
        .clicked()
        {
            app.trigger_status = Some(match app.apply_trigger() {
                Ok(message) => (true, message),
                Err(error) => (false, crate::gui::walkthrough::plain(&error)),
            });
        }
        if let Some((ok, message)) = &app.trigger_status {
            let color = if *ok { theme.accent } else { theme.danger };
            ui.add(egui::Label::new(egui::RichText::new(message).color(color)).truncate())
                .on_hover_text(message);
        }
        // The note reports whether the active trigger is really live. Linux
        // toggle mode says the same thing as the status line, so it stays off.
        let shows_note = matches!(
            (
                app.active_trigger.mode,
                app.trigger_draft.mode,
                cfg!(any(windows, target_os = "macos")),
            ),
            (TriggerMode::Hold, TriggerMode::Hold, _)
                | (TriggerMode::Toggle, TriggerMode::Toggle, true)
        );
        if shows_note {
            let note = egui::RichText::new(&app.trigger_note)
                .small()
                .color(theme.muted);
            ui.add(egui::Label::new(note).truncate())
                .on_hover_text(&app.trigger_note);
        }
    });

    ui.add_space(8.0);

    #[cfg(target_os = "linux")]
    {
        // --- Autostart ---
        widgets::section(ui, theme, "Start at login", |ui| {
            let mut enabled = app.autostart_on;
            if ui
                .checkbox(&mut enabled, "Launch Avoxado when you log in")
                .changed()
            {
                match crate::autostart::set_enabled(enabled) {
                    Ok(()) => app.autostart_on = enabled,
                    Err(e) => app.trigger_status = Some((false, e.to_string())),
                }
            }
        });

        ui.add_space(8.0);
    }

    // --- Continuous dictation ---
    widgets::section(ui, theme, "Continuous dictation", |ui| {
        if LIVE_DICTATION_AVAILABLE {
            let mut enabled = app.continuous_enabled;
            if widgets::toggle_switch(ui, theme, &mut enabled, "Dictate live (experimental)")
                .changed()
            {
                app.set_continuous_enabled(enabled);
            }
            ui.add_space(4.0);
            ui.add(egui::Label::new(
                egui::RichText::new(LIVE_DICTATION_BLURB)
                    .small()
                    .color(theme.muted),
            ));
            // Correction only means something while live dictation is on.
            if app.continuous_enabled {
                ui.add_space(10.0);
                let mut revise = app.revision_enabled;
                if widgets::toggle_switch(
                    ui,
                    theme,
                    &mut revise,
                    "Correct text in place (experimental)",
                )
                .changed()
                {
                    app.set_revision_enabled(revise);
                }
                ui.add_space(4.0);
                ui.add(egui::Label::new(
                    egui::RichText::new(IN_PLACE_CORRECTION_BLURB)
                        .small()
                        .color(theme.muted),
                ));
            }
        } else if app.continuous_enabled {
            // Switched on by hand in the config file: say what that
            // amounts to here rather than showing a dead switch.
            ui.add(egui::Label::new(
                egui::RichText::new(LIVE_DICTATION_UNAVAILABLE_ON_BLURB)
                    .small()
                    .color(theme.muted),
            ));
        } else {
            ui.add(egui::Label::new(
                egui::RichText::new(LIVE_DICTATION_UNAVAILABLE_BLURB)
                    .small()
                    .color(theme.muted),
            ));
        }
        ui.add_space(8.0);
    });

    // --- Output ---
    widgets::section(ui, theme, "Output", |ui| {
        let mut copy = app.copy_to_clipboard;
        if widgets::toggle_switch(
            ui,
            theme,
            &mut copy,
            "Copy the finished text to the clipboard",
        )
        .changed()
        {
            app.set_copy_to_clipboard(copy);
        }
        ui.add_space(4.0);
        ui.add(egui::Label::new(
            egui::RichText::new(CLIPBOARD_BLURB)
                .small()
                .color(theme.muted),
        ));
        ui.add_space(8.0);
    });

    // --- Notifications ---
    widgets::section(ui, theme, "Notifications", |ui| {
        let mut notify = app.notify_ready;
        if widgets::toggle_switch(
            ui,
            theme,
            &mut notify,
            "Notify when a recording finishes while Avoxado is hidden",
        )
        .changed()
        {
            app.set_notify_ready(notify);
        }
        ui.add_space(4.0);
        ui.add(egui::Label::new(
            egui::RichText::new(NOTIFICATIONS_BLURB)
                .small()
                .color(theme.muted),
        ));
        ui.add_space(8.0);
    });

    // --- Walkthrough ---
    widgets::section(ui, theme, "Walkthrough", |ui| {
        let mut show = app.show_walkthrough;
        if widgets::toggle_switch(ui, theme, &mut show, "Show the setup walkthrough on launch")
            .changed()
        {
            app.set_show_walkthrough(show);
        }
        ui.add_space(4.0);
        ui.add(egui::Label::new(
            egui::RichText::new("Finishing the walkthrough turns this off.")
                .small()
                .color(theme.muted),
        ));
        ui.add_space(8.0);
        if widgets::chrome_button(
            ui,
            theme,
            "Open walkthrough",
            egui::vec2(152.0, CONTROL_HEIGHT),
            true,
        )
        .on_hover_text("Play the setup walkthrough from its first page")
        .clicked()
        {
            app.open_walkthrough();
        }
    });

    ui.add_space(8.0);

    // --- Status overlay ---
    widgets::section(ui, theme, "Status overlay", |ui| {
        let mut show_pill = app.mini;
        if ui
            .checkbox(
                &mut show_pill,
                "Show floating status pill overlay (always on top)",
            )
            .changed()
        {
            app.set_mode(show_pill, ui.ctx());
        }
        ui.add_space(4.0);
        ui.add(egui::Label::new(
            egui::RichText::new("Shows the timer and controls while you dictate.")
                .small()
                .color(theme.muted),
        ));
    });

    ui.add_space(8.0);

    // --- Updates ---
    super::update_notice::draw_section(app, ui, theme);

    ui.add_space(8.0);

    // --- Appearance / Theme selector ---
    widgets::section(ui, theme, "Appearance", |ui| {
        ui.add(egui::Label::new(
            egui::RichText::new("Theme changes apply immediately.")
                .small()
                .color(theme.muted),
        ));
        ui.add_space(4.0);

        let mut picked_theme: Option<&'static str> = None;
        for (id, label, ctor) in super::theme::SKINS {
            let skin = ctor();
            let is_selected = app.theme_id == id;

            let (card_rect, card_resp) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), 40.0),
                if is_selected {
                    egui::Sense::hover()
                } else {
                    egui::Sense::click()
                },
            );
            let (fill, stroke) =
                if is_selected || card_resp.is_pointer_button_down_on() || card_resp.has_focus() {
                    (theme.surface_hover, egui::Stroke::new(1.4, theme.accent))
                } else if card_resp.hovered() {
                    (theme.surface_hover, egui::Stroke::new(1.0, theme.line))
                } else {
                    (theme.surface, egui::Stroke::new(1.0, theme.line))
                };
            ui.painter().rect_filled(card_rect, 8.0, fill);
            ui.painter()
                .rect_stroke(card_rect, 8.0, stroke, egui::StrokeKind::Inside);

            let swatch_center = egui::pos2(card_rect.left() + 22.0, card_rect.center().y);
            ui.painter().circle_filled(swatch_center, 7.0, skin.accent);

            let text_pos = egui::pos2(card_rect.left() + 38.0, card_rect.center().y);
            ui.painter().text(
                text_pos,
                egui::Align2::LEFT_CENTER,
                label,
                egui::TextStyle::Body.resolve(ui.style()),
                theme.ink,
            );

            let action_center = egui::pos2(card_rect.right() - 46.0, card_rect.center().y);
            if is_selected {
                ui.painter().text(
                    action_center,
                    egui::Align2::CENTER_CENTER,
                    "ACTIVE",
                    egui::FontId::proportional(11.5),
                    theme.accent,
                );
            } else {
                let btn_rect = egui::Rect::from_center_size(action_center, egui::vec2(72.0, 28.0));
                let btn_resp = ui.interact(
                    btn_rect,
                    ui.id().with(id).with("apply"),
                    egui::Sense::click(),
                );
                widgets::paint_action(ui, theme, &btn_resp, "Apply", ButtonTone::Neutral);
                btn_resp
                    .clone()
                    .on_hover_text(format!("Use the {label} theme"));
                if btn_resp.clicked() || card_resp.clicked() {
                    picked_theme = Some(id);
                }
            }
        }

        if let Some(id) = picked_theme {
            app.set_theme(id);
            ui.ctx().request_repaint();
        }
    });
}
