// SPDX-License-Identifier: AGPL-3.0-or-later
use std::time::Instant;

use eframe::egui;

use super::{App, theme::Theme, transcripts, widgets};
use widgets::{ButtonTone, CONTROL_GAP, CONTROL_HEIGHT};

pub(super) fn draw(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    let previous_order = app.sort_newest_first;
    let search_changed = draw_toolbar(app, ui, theme);
    ui.add_space(8.0);

    let indices = matching_entries(&app.transcripts, &app.history_search, app.sort_newest_first);
    if indices.is_empty() {
        let message = if app.transcripts.is_empty() {
            "No transcripts yet."
        } else {
            "No transcripts match your search."
        };
        ui.colored_label(theme.muted, message);
        return;
    }

    let mut scroll = egui::ScrollArea::vertical()
        .id_salt("transcript-history")
        .auto_shrink(false)
        .scroll_bar_visibility(egui::containers::scroll_area::ScrollBarVisibility::AlwaysVisible);
    if search_changed || app.sort_newest_first != previous_order {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    let action = scroll
        .show(ui, |ui| {
            let mut action = None;
            for index in indices {
                ui.push_id(index, |ui| {
                    if let Some(row_action) = draw_entry(app, ui, theme, index) {
                        action = Some(row_action);
                    }
                });
                ui.add_space(5.0);
            }
            action
        })
        .inner;

    if let Some(action) = action {
        apply_row_action(app, action);
        ui.ctx().request_repaint();
    }
}

fn draw_toolbar(app: &mut App, ui: &mut egui::Ui, theme: &Theme) -> bool {
    const SORT_WIDTH: f32 = 126.0;
    const CLEAR_WIDTH: f32 = 112.0;
    const INSET: i8 = 10;

    widgets::control_row(ui, CONTROL_HEIGHT, |ui| {
        let search_width = ui.available_width() - SORT_WIDTH - CLEAR_WIDTH - 2.0 * CONTROL_GAP;
        let search = ui.add(
            egui::TextEdit::singleline(&mut app.history_search)
                .hint_text(
                    egui::RichText::new("Search transcripts…").text_style(egui::TextStyle::Button),
                )
                .font(egui::TextStyle::Button)
                .min_size(egui::vec2(search_width, CONTROL_HEIGHT))
                .desired_width(search_width)
                .margin(egui::Margin::symmetric(INSET, 0))
                .vertical_align(egui::Align::Center),
        );
        egui::ComboBox::from_id_salt("transcript-order")
            .width(SORT_WIDTH)
            .selected_text(if app.sort_newest_first {
                "Newest first"
            } else {
                "Oldest first"
            })
            .show_ui(ui, |ui| {
                for (newest, label) in [(true, "Newest first"), (false, "Oldest first")] {
                    if widgets::dropdown_item(ui, app.sort_newest_first == newest, label).clicked()
                    {
                        app.sort_newest_first = newest;
                    }
                }
            });
        if widgets::chrome_button(
            ui,
            theme,
            "Clear history",
            egui::vec2(CLEAR_WIDTH, CONTROL_HEIGHT),
            !app.transcripts.is_empty(),
        )
        .clicked()
        {
            app.confirm_clear_history = true;
        }
        search.changed()
    })
    .inner
}

fn matching_entries(
    entries: &[transcripts::TranscriptEntry],
    query: &str,
    newest_first: bool,
) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let mut indices: Vec<_> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            query.is_empty()
                || entry.at.contains(&query)
                || entry.text.to_lowercase().contains(&query)
        })
        .map(|(index, _)| index)
        .collect();
    if newest_first {
        indices.reverse();
    }
    indices
}

enum RowAction {
    Copy(usize),
    Edit(usize),
    Save,
    Cancel,
}

fn draw_entry(app: &mut App, ui: &mut egui::Ui, theme: &Theme, index: usize) -> Option<RowAction> {
    let entry = &app.transcripts[index];
    egui::Frame::new()
        .fill(theme.card)
        .stroke(egui::Stroke::new(1.0, theme.line_subtle))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let timestamp = egui::RichText::new(&entry.at)
                .size(10.0)
                .monospace()
                .color(theme.muted);
            if let Some((_, buffer)) = app
                .editing_transcript
                .as_mut()
                .filter(|(row, _)| *row == index)
            {
                ui.label(timestamp);
                ui.add(
                    egui::TextEdit::multiline(buffer)
                        .desired_width(f32::INFINITY)
                        .desired_rows(2),
                );
                return widgets::control_row(ui, 26.0, |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let cancel = widgets::chrome_button(
                            ui,
                            theme,
                            "Cancel",
                            egui::vec2(64.0, 26.0),
                            true,
                        );
                        let save = widgets::action_button(
                            ui,
                            theme,
                            "Save",
                            egui::vec2(64.0, 26.0),
                            ButtonTone::Accent,
                            true,
                        );
                        if save.clicked() {
                            Some(RowAction::Save)
                        } else if cancel.clicked() {
                            Some(RowAction::Cancel)
                        } else {
                            None
                        }
                    })
                    .inner
                })
                .inner;
            }

            let action = widgets::control_row(ui, 26.0, |ui| {
                ui.label(timestamp);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let edit =
                        widgets::chrome_button(ui, theme, "Edit", egui::vec2(60.0, 26.0), true);
                    let copy =
                        widgets::chrome_button(ui, theme, "Copy", egui::vec2(60.0, 26.0), true);
                    if copy.clicked() {
                        Some(RowAction::Copy(index))
                    } else if edit.clicked() {
                        Some(RowAction::Edit(index))
                    } else {
                        None
                    }
                })
                .inner
            })
            .inner;
            ui.add(
                egui::Label::new(egui::RichText::new(&entry.text).size(13.0).color(theme.ink))
                    .wrap()
                    .selectable(true),
            );
            action
        })
        .inner
}

fn apply_row_action(app: &mut App, action: RowAction) {
    let message = match action {
        RowAction::Copy(index) => {
            match avoxado_typer::set_clipboard_text(&app.transcripts[index].text) {
                Ok(()) => "Copied to clipboard".to_owned(),
                Err(error) => format!("Could not copy transcript: {error}"),
            }
        }
        RowAction::Edit(index) => {
            app.editing_transcript = Some((index, app.transcripts[index].text.clone()));
            return;
        }
        RowAction::Save => {
            let Some((index, text)) = app.editing_transcript.take() else {
                return;
            };
            let previous = std::mem::replace(&mut app.transcripts[index].text, text);
            match transcripts::save_all(&app.config_paths.transcripts_file, &app.transcripts) {
                Ok(()) => "Transcript updated".to_owned(),
                Err(error) => {
                    let draft = std::mem::replace(&mut app.transcripts[index].text, previous);
                    app.editing_transcript = Some((index, draft));
                    format!("Could not save transcript: {error}")
                }
            }
        }
        RowAction::Cancel => {
            app.editing_transcript = None;
            return;
        }
    };
    app.toast = Some((Instant::now(), message));
}

pub(super) fn draw_clear_confirmation(app: &mut App, ctx: &egui::Context, theme: &Theme) {
    let dialog = egui::Modal::new(egui::Id::new("clear-transcript-history"))
        .backdrop_color(egui::Color32::from_black_alpha(124))
        .frame(
            egui::Frame::popup(&ctx.global_style())
                .fill(theme.surface)
                .stroke(egui::Stroke::new(1.0, theme.line))
                .corner_radius(10.0)
                .inner_margin(16.0),
        )
        .show(ctx, |ui| {
            ui.set_width(280.0);
            ui.strong("Clear transcript history?");
            ui.label("This will delete all saved transcripts from this device.");
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = CONTROL_GAP;
                let clear = widgets::action_button(
                    ui,
                    theme,
                    "Clear history",
                    egui::vec2(112.0, CONTROL_HEIGHT),
                    ButtonTone::Danger,
                    true,
                );
                let cancel = widgets::chrome_button(
                    ui,
                    theme,
                    "Cancel",
                    egui::vec2(88.0, CONTROL_HEIGHT),
                    true,
                );
                (clear.clicked(), cancel.clicked())
            })
            .inner
        });

    if dialog.inner.0 {
        let message = match transcripts::clear(&app.config_paths.transcripts_file) {
            Ok(()) => {
                app.transcripts.clear();
                app.sync_tray_menu();
                app.editing_transcript = None;
                app.history_search.clear();
                "Transcript history cleared".to_owned()
            }
            Err(error) => format!("Could not clear history: {error}"),
        };
        app.toast = Some((Instant::now(), message));
        app.confirm_clear_history = false;
    } else if dialog.inner.1 || dialog.should_close() {
        app.confirm_clear_history = false;
    }
    if !app.confirm_clear_history {
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_text_and_date_in_either_order() {
        let entries = [
            transcripts::TranscriptEntry {
                at: "12:00 - 22/11/26".into(),
                text: "Café notes".into(),
            },
            transcripts::TranscriptEntry {
                at: "12:01 - 23/11/26".into(),
                text: "Different text".into(),
            },
            transcripts::TranscriptEntry {
                at: "12:02 - 24/11/26".into(),
                text: "Un autre café".into(),
            },
        ];
        assert_eq!(matching_entries(&entries, " CAFÉ ", true), vec![2, 0]);
        assert_eq!(matching_entries(&entries, "café", false), vec![0, 2]);
        assert_eq!(matching_entries(&entries, "23/11", true), vec![1]);
        assert_eq!(matching_entries(&entries, "", true), vec![2, 1, 0]);
        assert!(matching_entries(&entries, "missing", true).is_empty());
    }
}
