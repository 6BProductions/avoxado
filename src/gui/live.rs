// SPDX-License-Identifier: AGPL-3.0-or-later
//! The slim rapid-dictate sheet: buffer
//! ribbon, record button and live transcript panel.

use std::time::Instant;

use eframe::egui;

use crate::plugins::text_cleanup::PunctuationSupport;
use crate::session::Command;

use super::theme::{self, Theme};
use super::widgets::{self, ButtonTone, CONTROL_GAP};
use super::{App, SessionState};

/// The dictate screen body (header lives in mod.rs).
pub fn draw_body(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    ui.spacing_mut().item_spacing.y = CONTROL_GAP;
    widgets::control_row(ui, 18.0, |ui| {
        ui.add(egui::Label::new(
            egui::RichText::new("LIVE BUFFER (16 kHz)")
                .size(10.0)
                .color(theme.accent),
        ));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // While the stop is being processed the frozen timer gives way
            // to a flashing green HOLD ON, aligned to the right edge.
            let closing = app.state == SessionState::Closing;
            let (text, color) = if closing {
                let blink = (0.45 + 0.55 * (ui.input(|i| i.time) * 6.0).sin().abs()) as f32;
                ("HOLD ON".to_owned(), theme.success.gamma_multiply(blink))
            } else {
                let elapsed = app.run_timer_precise();
                (elapsed, theme::CYBER_CYAN)
            };
            ui.add(egui::Label::new(
                egui::RichText::new(text).size(13.0).color(color),
            ));
        });
    });
    let (ribbon_rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 56.0), egui::Sense::hover());
    ui.painter().rect_filled(ribbon_rect, 8.0, theme.card);
    ui.painter().rect_stroke(
        ribbon_rect,
        8.0,
        egui::Stroke::new(1.2, theme.line_subtle),
        egui::StrokeKind::Inside,
    );
    let peaks = (app.state == SessionState::Listening).then(|| app.waveform.peaks());
    // Inset keeps every filament inside the container at any width.
    widgets::paint_waveform(
        ui.painter(),
        ribbon_rect.shrink2(egui::vec2(8.0, 6.0)),
        peaks.as_ref(),
        false,
    );

    draw_hero_button(app, ui, theme);
    draw_transcript_panel(app, ui, theme);
}

fn draw_hero_button(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    let size = egui::vec2(ui.available_width(), 58.0);
    let interactive = !app.confirm_clear_history;
    let button_sense = if interactive {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, button_sense);
    let time = ui.input(|input| input.time);
    let listening = app.state == SessionState::Listening;

    // Pure toggle: click records, click again stops immediately. There is
    // no hold gesture on this button; hold-to-talk lives on the keyboard
    // triggers. A click while the previous utterance is still transcribing
    // queues in the controller and starts the moment that stop completes,
    // so the next recording begins without a dead button.
    if resp.enabled() && interactive && resp.clicked() {
        app.session.send(Command::ToggleSession);
    }

    let tone = if listening {
        ButtonTone::Danger
    } else {
        ButtonTone::Accent
    };
    widgets::button_frame(ui, theme, &resp, tone);

    let dot_center = egui::pos2(rect.left() + 24.0, rect.center().y);
    let pulse = if listening {
        0.7 + 0.3 * (time as f32 * 6.0).sin().abs()
    } else {
        1.0
    };
    ui.painter()
        .circle_filled(dot_center, 7.0 * pulse, theme::CYBER_PINK);

    let (title, detail) = match app.state {
        SessionState::Closing => ("Finishing recording", "Next recording starts when ready"),
        SessionState::Listening => ("Recording", "Click to stop"),
        SessionState::Paused => ("Resume recording", "Click to resume"),
        _ => ("Record", "Click to record · Click again to stop"),
    };
    for (text, offset, size, color) in [
        (title, -8.0, 16.0, theme.ink),
        (detail, 11.0, 12.0, theme.muted),
    ] {
        ui.painter().text(
            rect.center() + egui::vec2(0.0, offset),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(size),
            color,
        );
    }
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            resp.enabled() && interactive,
            format!("{title}. {detail}"),
        )
    });
}

/// The transcript panel fills the space above the fixed action row.
fn draw_transcript_panel(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    egui::Frame::new()
        .fill(theme.surface)
        .stroke(egui::Stroke::new(1.0, theme.line))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            // Header: caps label + History pill.
            widgets::control_row(ui, 26.0, |ui| {
                ui.add(egui::Label::new(
                    egui::RichText::new("LIVE TRANSCRIPT")
                        .size(10.5)
                        .color(theme.accent),
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::nav_pill(ui, theme, "History", 72.0).clicked() {
                        app.sheet_screen = super::SheetScreen::History;
                    }
                });
            });
            let action_height = 36.0;
            let diagnostics_height = 16.0;
            let transcript = egui::Frame::new()
                .fill(theme.card)
                .stroke(egui::Stroke::new(1.0, theme.line_subtle))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(10));
            let transcript_height = (ui.available_height()
                - action_height
                - diagnostics_height
                - 2.0 * CONTROL_GAP
                - transcript.total_margin().sum().y)
                .max(48.0);
            transcript.show(ui, |ui| {
                ui.set_min_height(transcript_height);
                if let Some(entry) = app.transcripts.last() {
                    egui::ScrollArea::vertical()
                        .id_salt("live-transcript")
                        .max_height(transcript_height)
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&entry.text).size(13.0).color(theme.ink),
                                )
                                .wrap()
                                .selectable(true),
                            );
                            // Continuous-dictation draft: the agreed
                            // prefix in ink, the revisable tail dimmed —
                            // the in-place revision story, visible.
                            if app.draft_stable.is_some() || app.draft_tentative.is_some() {
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(
                                            app.draft_stable.as_deref().unwrap_or(""),
                                        )
                                        .size(13.0)
                                        .color(theme.ink),
                                    )
                                    .wrap()
                                    .selectable(true),
                                );
                                if let Some(tentative) = &app.draft_tentative
                                    && !tentative.is_empty()
                                {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(tentative)
                                                .size(13.0)
                                                .italics()
                                                .color(theme.muted),
                                        )
                                        .wrap()
                                        .selectable(true),
                                    );
                                }
                            }
                        });
                } else if app.draft_stable.is_some() || app.draft_tentative.is_some() {
                    // Nothing finalized yet: the draft IS the panel.
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(app.draft_stable.as_deref().unwrap_or(""))
                                .size(13.0)
                                .color(theme.ink),
                        )
                        .wrap()
                        .selectable(true),
                    );
                    if let Some(tentative) = &app.draft_tentative
                        && !tentative.is_empty()
                    {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(tentative)
                                    .size(13.0)
                                    .italics()
                                    .color(theme.muted),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    }
                } else {
                    let area = egui::Rect::from_min_size(
                        ui.cursor().min,
                        egui::vec2(ui.available_width(), transcript_height),
                    );
                    ui.put(
                        area,
                        egui::Label::new(
                            egui::RichText::new("Your latest transcript will appear here.")
                                .size(13.0)
                                .color(theme.muted),
                        ),
                    );
                }
            });

            widgets::control_row(ui, diagnostics_height, |ui| {
                let model = app.active_model.as_deref().unwrap_or("none");
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!(
                            "Latency {} ms  ·  Model {model}",
                            app.last_latency_ms
                        ))
                        .size(10.0)
                        .monospace()
                        .color(theme.muted),
                    )
                    .truncate(),
                );
            });

            widgets::control_row(ui, action_height, |ui| {
                let width = ui.available_width();
                let action_size = egui::vec2((width - 2.0 * CONTROL_GAP) / 3.0, action_height);
                let has_transcripts = !app.transcripts.is_empty();

                if widgets::action_button(
                    ui,
                    theme,
                    "Copy transcript",
                    action_size,
                    ButtonTone::Success,
                    true,
                )
                .clicked()
                {
                    copy_latest(app);
                }
                // The button states its reach before it is used: the cleanup
                // rules always run, but the punctuation model joins only
                // when the build, the active model and the installed weights
                // allow it. A muted tone and a telling hover carry that —
                // the button stays usable, because rules-only cleanup still
                // repairs a raw utterance.
                let cleanup_on = !app.text_fix.is_empty();
                let support = app.punctuation_support();
                let model_ready = support == PunctuationSupport::Ready;
                let tone = if model_ready {
                    ButtonTone::Accent
                } else {
                    ButtonTone::Neutral
                };
                let hover = if !cleanup_on {
                    "Turn on Text cleanup in Settings → Plug-ins to tidy text"
                } else {
                    match support {
                        PunctuationSupport::Ready => {
                            "Re-run cleanup + punctuation on the latest utterance"
                        }
                        PunctuationSupport::NotBuilt => {
                            "Cleanup rules only — punctuation restoration needs the sherpa engine"
                        }
                        PunctuationSupport::NeedsEnglish => {
                            "Cleanup rules only — punctuation restoration needs an active \
                             English model"
                        }
                        // Only promise a download while the catalog
                        // actually lists the model (it is held back
                        // until a freely licensed one is pinned).
                        PunctuationSupport::NotInstalled
                            if crate::catalog::CATALOG
                                .iter()
                                .any(|entry| entry.role == crate::catalog::Role::Punctuate) =>
                        {
                            "Cleanup rules only — install English Punctuation from Models"
                        }
                        PunctuationSupport::NotInstalled => {
                            "Cleanup rules only — no freely licensed punctuation model yet"
                        }
                    }
                };
                if widgets::action_button(
                    ui,
                    theme,
                    "Fix punctuation",
                    action_size,
                    tone,
                    has_transcripts && cleanup_on,
                )
                .on_hover_text(hover)
                .clicked()
                {
                    let raw = app.transcripts.last().map(|e| e.text.clone());
                    if let Some(raw) = raw {
                        let cleaned = app.fix_punctuation(raw);
                        if let Some(entry) = app.transcripts.last_mut() {
                            entry.text = cleaned;
                        }
                        let file = crate::gui::transcripts::file_for(&app.config_paths);
                        let _ = crate::gui::transcripts::save_all(&file, &app.transcripts);
                        // The toast keeps the same honesty: "polished" only
                        // when the model actually joined.
                        let toast = if model_ready {
                            "Punctuation polished"
                        } else {
                            "Cleaned without the punctuation model"
                        };
                        app.toast = Some((Instant::now(), toast.to_owned()));
                    }
                }
                if widgets::chrome_button(ui, theme, "Clear history", action_size, has_transcripts)
                    .clicked()
                {
                    app.confirm_clear_history = !app.transcripts.is_empty();
                }
            });
        });
}

/// Copy the latest utterance to the clipboard.
pub(super) fn copy_latest(app: &mut App) {
    if let Some(entry) = app.transcripts.last() {
        match avoxado_typer::set_clipboard_text(&entry.text) {
            Ok(()) => {
                app.toast = Some((Instant::now(), "Copied to clipboard".to_owned()));
            }
            Err(e) => {
                app.session_error = Some(e.to_string());
            }
        }
    } else {
        app.toast = Some((Instant::now(), "Nothing to copy yet".to_owned()));
    }
}
