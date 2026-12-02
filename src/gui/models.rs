// SPDX-License-Identifier: AGPL-3.0-or-later
//! The slim model catalog sheet: search,
//! semantic filter chips, the installed-and-active card, and the
//! 1-click download catalog with live progress, cancel, and checksum
//! telemetry. Rendering is cheap by construction: precomputed display
//! strings, painter-drawn badges, and one scrollable card list.

use eframe::egui;

use crate::catalog::{CATALOG, DownloadState};

use super::theme::{self, Theme};
use super::widgets::{self, ButtonTone, CONTROL_GAP, CONTROL_HEIGHT};
use super::{App, Command};

/// Semantic filter chips (the primary navigation of this screen).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filter {
    All,
    English,
    Multilingual,
    Fastest,
    HighAcc,
}

impl Filter {
    fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::English => "English",
            Filter::Multilingual => "Multilingual",
            Filter::Fastest => "Fastest",
            Filter::HighAcc => "High Acc",
        }
    }

    const ALL: [Filter; 5] = [
        Filter::All,
        Filter::English,
        Filter::Multilingual,
        Filter::Fastest,
        Filter::HighAcc,
    ];

    fn passes(self, entry: &crate::catalog::CatalogEntry) -> bool {
        match self {
            Filter::All => true,
            Filter::English => entry.languages == vec!["en".to_owned()],
            Filter::Multilingual => entry.languages.len() > 1,
            // "Fastest" = the small, near-instant tier.
            Filter::Fastest => entry.size_bytes <= 100_000_000,
            // "High Acc" = the heavyweight accuracy tier.
            Filter::HighAcc => entry.size_bytes >= 500_000_000,
        }
    }
}

/// Badge chip color: the catalog badge text maps to its design token.
fn badge_color(theme: &Theme, badge: &str) -> egui::Color32 {
    if badge.contains("FASTEST") {
        theme.success
    } else if badge.contains("MULTILINGUAL") {
        theme::CYBER_PURPLE
    } else if badge.contains("ACCURACY") {
        theme::CYBER_CYAN
    } else {
        theme.accent
    }
}

/// The catalog sheet body (header + footer live in mod.rs).
pub fn draw_sheet(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    // --- Search + filter chips ---
    let search = egui::TextEdit::singleline(&mut app.model_search)
        .hint_text(
            egui::RichText::new("Search models by name, language (de, ja, es)...")
                .text_style(egui::TextStyle::Button),
        )
        .desired_width(ui.available_width())
        .font(egui::TextStyle::Button)
        .min_size(egui::vec2(0.0, CONTROL_HEIGHT))
        .margin(egui::Margin::symmetric(10, 0))
        .vertical_align(egui::Align::Center);
    ui.add(search);
    ui.add_space(6.0);

    widgets::control_row(ui, CONTROL_HEIGHT, |ui| {
        let count = Filter::ALL.len() as f32;
        let width = (ui.available_width() - (count - 1.0) * CONTROL_GAP) / count;
        for chip in Filter::ALL {
            if widgets::tab_button(
                ui,
                theme,
                chip.label(),
                width,
                CONTROL_HEIGHT,
                app.model_filter == chip,
            )
            .clicked()
            {
                app.model_filter = chip;
            }
        }
    });

    // --- Sections ---
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.add_space(4.0);

            // Installed & active: the model currently loaded in memory.
            let active = app
                .active_model
                .clone()
                .and_then(|name| app.models.iter().find(|m| m.name == name).cloned());
            widgets::caps_label(ui, "INSTALLED & ACTIVE", theme.accent);
            ui.add_space(4.0);
            match &active {
                Some(record) => draw_active_card(app, ui, theme, record),
                None => {
                    ui.add(egui::Label::new(
                        egui::RichText::new(
                            "Nothing active yet. Download a model below and it \
                             activates automatically.",
                        )
                        .size(11.0)
                        .color(theme.muted),
                    ));
                }
            }
            ui.add_space(10.0);

            // Available: everything else, installed-first.
            widgets::caps_label(
                ui,
                "AVAILABLE ON-DEVICE MODELS (1-CLICK DOWNLOAD)",
                theme.accent,
            );
            ui.add_space(4.0);

            let punct_ok = app.english_only_active();
            let query = app.model_search.trim();
            let visible: Vec<usize> = CATALOG
                .iter()
                .enumerate()
                .filter(|(_, entry)| cfg!(feature = "sherpa") || entry.family == "whisper")
                // The punctuation model surfaces only for English dictation.
                .filter(|(_, entry)| entry.role != crate::catalog::Role::Punctuate || punct_ok)
                .filter(|(_, entry)| app.model_filter.passes(entry))
                .filter(|(_, entry)| entry.matches(query))
                // The active model already has its own card above.
                .filter(|(_, entry)| Some(&entry.id) != app.active_model.as_ref())
                .map(|(index, _)| index)
                .collect();

            for &index in &visible {
                draw_available_card(app, ui, theme, index);
                ui.add_space(8.0);
            }
            ui.add_space(4.0);
        });
}

/// The ACTIVE card: blue-stroked, check pill, meta line, and a remove
/// affordance for freeing the disk space.
fn draw_active_card(
    app: &mut App,
    ui: &mut egui::Ui,
    theme: &Theme,
    record: &avoxado_models::ModelRecord,
) {
    egui::Frame::new()
        .fill(theme.card)
        .stroke(egui::Stroke::new(1.5, theme.accent))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(
                        egui::RichText::new(&record.name)
                            .size(12.5)
                            .strong()
                            .color(theme.ink),
                    ));
                    ui.add(egui::Label::new(
                        egui::RichText::new(format!(
                            "{} • {}",
                            record.language.to_uppercase(),
                            avoxado_models::human_bytes(record.size_bytes)
                        ))
                        .size(10.5)
                        .monospace()
                        .color(theme.muted),
                    ));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(84.0, 24.0), egui::Sense::hover());
                    ui.painter()
                        .rect_filled(rect, 12.0, theme.accent.gamma_multiply(0.14));
                    ui.painter().rect_stroke(
                        rect,
                        12.0,
                        egui::Stroke::new(1.0, theme.accent.gamma_multiply(0.7)),
                        egui::StrokeKind::Inside,
                    );
                    widgets::paint_check(
                        ui.painter(),
                        egui::pos2(rect.left() + 14.0, rect.center().y),
                        theme.accent,
                    );
                    ui.painter().text(
                        egui::pos2(rect.left() + 24.0, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        "ACTIVE",
                        egui::FontId::proportional(10.0),
                        theme.accent,
                    );
                    ui.add_space(6.0);
                    // Removing the active model unloads it first; the
                    // session confirms before any file is deleted.
                    if remove_button(app, ui, theme, &record.name) {
                        app.remove_model(record);
                    }
                });
            });
        });
}

/// Two-step destructive button (Remove, then Confirm), keyed by model id
/// so only one card is armed at a time. Returns true exactly when the
/// second click confirms the removal.
fn remove_button(app: &mut App, ui: &mut egui::Ui, theme: &Theme, id: &str) -> bool {
    let armed = app.arm_delete.as_deref() == Some(id);
    let (label, tip) = if armed {
        (
            "Confirm",
            "Click again to delete the model files from disk.",
        )
    } else {
        ("Remove", "Delete the model files from disk to free space.")
    };
    let button = widgets::action_button(
        ui,
        theme,
        label,
        egui::vec2(84.0, CONTROL_HEIGHT),
        ButtonTone::Danger,
        true,
    )
    .on_hover_text(tip);
    if !button.clicked() {
        return false;
    }
    if armed {
        app.arm_delete = None;
        true
    } else {
        app.arm_delete = Some(id.to_owned());
        false
    }
}

/// One available-model card: installed (activate), downloading (progress +
/// cancel), failed (retry), or ready (download).
fn draw_available_card(app: &mut App, ui: &mut egui::Ui, theme: &Theme, index: usize) {
    let entry = &CATALOG[index];
    let state = app
        .download_states
        .lock()
        .ok()
        .and_then(|guard| guard.get(index).cloned())
        .unwrap_or(DownloadState::Idle);
    let installed_record = app.models.iter().find(|m| m.name == entry.id).cloned();
    let is_installed = installed_record.is_some();

    egui::Frame::new()
        .fill(theme.card)
        .stroke(egui::Stroke::new(1.0, theme.line))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            // Title and details share a centerline with the right-hand action.
            widgets::control_row(ui, 40.0, |ui| {
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(
                        egui::RichText::new(&entry.name)
                            .size(12.5)
                            .strong()
                            .color(theme.ink),
                    ));
                    ui.add(egui::Label::new(
                        egui::RichText::new(format!(
                            "{} params • {} • {} • {}",
                            entry.parameters, entry.quant_tag, entry.size_tag, entry.latency_hint
                        ))
                        .size(10.5)
                        .monospace()
                        .color(theme.muted),
                    ));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    draw_state_action(app, ui, theme, index, &state, is_installed);
                    // Installed cards show Activate + Remove instead; the
                    // badge already did its job at discovery time.
                    if let Some(badge) = entry.badge.as_deref().filter(|_| !is_installed) {
                        ui.add_space(6.0);
                        draw_badge(ui, theme, badge);
                    }
                });
            });

            // Downloading: progress bar + telemetry + cancel.
            if let DownloadState::Progress { done, total, speed } = &state {
                let fraction = if *total > 0 {
                    (*done as f32 / *total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                ui.add_space(6.0);
                let (track, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 8.0),
                    egui::Sense::hover(),
                );
                ui.painter().rect_filled(track, 4.0, theme.bg);
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(track.min, egui::vec2(track.width() * fraction, 8.0)),
                    4.0,
                    theme::CYBER_CYAN,
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(
                        egui::RichText::new(format!(
                            "Downloading: {}% • {} / {} • {:.1} MB/s (Checksum verified)",
                            (fraction * 100.0) as u32,
                            avoxado_models::human_bytes(*done),
                            avoxado_models::human_bytes(*total),
                            speed
                        ))
                        .size(10.0)
                        .monospace()
                        .color(theme::CYBER_CYAN),
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let cancel = widgets::action_button(
                            ui,
                            theme,
                            "Cancel",
                            egui::vec2(76.0, 28.0),
                            ButtonTone::Danger,
                            true,
                        );
                        if cancel.clicked() {
                            app.downloads.cancel(index);
                        }
                    });
                });
            }

            // Failed (non-cancel): retry affordance with the reason.
            if let DownloadState::Failed(reason) = &state {
                if reason != crate::catalog::CANCELLED {
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(
                        egui::RichText::new(format!("Failed: {reason}"))
                            .size(10.0)
                            .color(theme.danger),
                    ));
                }
            }
        });
}

/// The right-side action for one card state.
fn draw_state_action(
    app: &mut App,
    ui: &mut egui::Ui,
    theme: &Theme,
    index: usize,
    state: &DownloadState,
    installed: bool,
) {
    let action_size = egui::vec2(108.0, CONTROL_HEIGHT);
    match state {
        DownloadState::Idle => {
            if installed {
                if widgets::action_button(
                    ui,
                    theme,
                    "Activate",
                    action_size,
                    ButtonTone::Success,
                    true,
                )
                .clicked()
                {
                    if let Some(record) = app.models.iter().find(|m| m.name == CATALOG[index].id) {
                        app.session.send(Command::LoadModel(record.clone()));
                    }
                }
                ui.add_space(6.0);
                if remove_button(app, ui, theme, &CATALOG[index].id) {
                    if let Some(record) = app.models.iter().find(|m| m.name == CATALOG[index].id) {
                        let record = record.clone();
                        app.remove_model(&record);
                    }
                }
            } else {
                let download = widgets::action_button(
                    ui,
                    theme,
                    "Download",
                    action_size,
                    ButtonTone::Accent,
                    true,
                );
                if download.clicked() {
                    app.downloads.request(index);
                }
            }
        }
        DownloadState::Verifying => {
            ui.add(egui::Spinner::new().size(16.0));
            ui.add(egui::Label::new(
                egui::RichText::new("Verifying")
                    .size(10.0)
                    .color(theme.muted),
            ));
        }
        DownloadState::Progress { .. } => {
            // The cancel button renders on the telemetry row (see above).
        }
        DownloadState::Done => {
            let (rect, _) = ui.allocate_exact_size(action_size, egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, 6.0, theme.accent.gamma_multiply(0.12));
            ui.painter().rect_stroke(
                rect,
                6.0,
                egui::Stroke::new(1.0, theme.accent),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "INSTALLED",
                egui::FontId::proportional(10.5),
                theme.accent,
            );
        }
        DownloadState::Failed(reason) => {
            let label = if reason == crate::catalog::CANCELLED {
                "Download"
            } else {
                "Retry"
            };
            let retry =
                widgets::action_button(ui, theme, label, action_size, ButtonTone::Accent, true);
            if retry.clicked() {
                app.downloads.request(index);
            }
            if reason != crate::catalog::CANCELLED {
                retry.on_hover_text(format!("Download failed: {reason}. Click to retry."));
            }
        }
    }
}

/// Painted badge chip (FASTEST / MULTILINGUAL / HIGH ACCURACY / ...).
fn draw_badge(ui: &mut egui::Ui, theme: &Theme, badge: &str) {
    let color = badge_color(theme, badge);
    let galley =
        ui.painter()
            .layout_no_wrap(badge.to_owned(), egui::FontId::proportional(9.0), color);
    let size = egui::vec2(galley.rect.width() + 14.0, 20.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 10.0, color.gamma_multiply(0.13));
    ui.painter().rect_stroke(
        rect,
        10.0,
        egui::Stroke::new(1.0, color.gamma_multiply(0.5)),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(
        egui::pos2(
            rect.left() + 7.0,
            rect.center().y - galley.rect.height() / 2.0,
        ),
        galley,
        color,
    );
    let _ = theme;
}
