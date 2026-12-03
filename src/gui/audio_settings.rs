// SPDX-License-Identifier: AGPL-3.0-or-later
//! Audio screen: microphone input device picker, live calibration VU meter,
//! voice activity detection (VAD) sensitivity, utterance timeout, and the
//! interactive mic test. Noise suppression and input gain belong to the
//! Audio cleanup plug-in and live on the Plug-ins tab.

use std::time::{Duration, Instant};

use eframe::egui;

use super::App;
use super::theme::Theme;
use super::widgets::{self, ButtonTone, CONTROL_GAP, CONTROL_HEIGHT};
use crate::session::NO_SIGNAL_PEAK;

/// High-visibility studio green for signal detection and calibration pass.
const STUDIO_GREEN: egui::Color32 = egui::Color32::from_rgb(34, 197, 94);
const AMBER: egui::Color32 = egui::Color32::from_rgb(245, 158, 11);
pub(super) const MIC_TEST_DURATION: Duration = Duration::from_secs(3);

pub(super) enum MicTestResult {
    Finished(Option<f32>),
    Interrupted,
}

fn dbfs(peak: f32) -> f32 {
    (20.0 * peak.log10()).max(-60.0)
}

/// The input device picker and a rescan button. The Audio settings and the
/// walkthrough's microphone page both use it, so the two never drift apart.
pub(super) fn mic_picker_row(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    let selected = app.configured_mic.clone().unwrap_or_default();
    widgets::control_row(ui, CONTROL_HEIGHT, |ui| {
        let label = ui.label("Input device");
        let rescan_width = 84.0;
        let picker_width = ui.available_width() - rescan_width - CONTROL_GAP;
        let display_selected = widgets::format_mic_label(&selected, 30);
        egui::ComboBox::from_id_salt("mic-picker")
            .selected_text(display_selected)
            .width(picker_width)
            .truncate()
            .show_ui(ui, |ui| {
                let is_default = selected.is_empty() || selected == "default";
                if widgets::dropdown_item(ui, is_default, "System Default").clicked() {
                    app.select_mic(None);
                }
                let devices = app.mic_devices.clone();
                for device in devices {
                    let is_selected = selected == device;
                    let item_label = widgets::format_mic_label(&device, 34);
                    if widgets::dropdown_item(ui, is_selected, &item_label)
                        .on_hover_text(&device)
                        .clicked()
                    {
                        app.select_mic(Some(device));
                    }
                }
            })
            .response
            .labelled_by(label.id)
            .on_hover_text(if selected.is_empty() || selected == "default" {
                "Using system default audio input".to_owned()
            } else {
                format!("Configured device: {selected}")
            });

        if widgets::chrome_button(
            ui,
            theme,
            "Rescan",
            egui::vec2(rescan_width, CONTROL_HEIGHT),
            true,
        )
        .on_hover_text("Refresh available input devices")
        .clicked()
        {
            app.refresh_devices();
        }
    });
}

pub fn draw(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    // --- Microphone Input Device ---
    widgets::section(ui, theme, "Microphone & Input Device", |ui| {
        ui.add(egui::Label::new(
            egui::RichText::new("Choose which microphone Avoxado uses for dictation.")
                .color(theme.muted),
        ));
        ui.add_space(8.0);
        mic_picker_row(app, ui, theme);

        ui.add_space(6.0);
        let (device_status, color) = if app.probe_error.is_some() {
            ("Could not open the microphone", theme.danger)
        } else if app.probe_receiving_audio() {
            ("Receiving microphone audio", STUDIO_GREEN)
        } else if app.settings_probe.is_some() {
            ("Waiting for microphone audio", theme.muted)
        } else if app.state != super::SessionState::Idle {
            ("Meter paused during dictation", theme.muted)
        } else {
            ("Opening microphone", theme.muted)
        };
        let status = ui.colored_label(color, device_status);
        if let Some(error) = &app.probe_error {
            status.on_hover_text(error);
        }
    });

    ui.add_space(12.0);

    // --- Live Calibration VU Meter ---
    widgets::section(ui, theme, "Live Calibration & Level Meter", |ui| {
        ui.colored_label(theme.muted, "Speak normally to check the input level.");
        ui.add_space(8.0);

        let level = app.probe_level.clamp(0.0, 1.0);
        let db = dbfs(level);
        let meter_position = |db: f32| ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let (status, color) = if app.settings_probe.is_none() {
            ("METER UNAVAILABLE", theme.muted)
        } else if !app.probe_receiving_audio() {
            ("WAITING FOR AUDIO", theme.muted)
        } else if db >= -3.0 {
            ("LEVEL NEAR CLIPPING", theme.danger)
        } else if level >= NO_SIGNAL_PEAK {
            ("SIGNAL DETECTED", STUDIO_GREEN)
        } else {
            ("QUIET INPUT", theme.muted)
        };

        ui.horizontal(|ui| {
            let (dot_rect, _) =
                ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            ui.painter().circle_filled(dot_rect.center(), 4.5, color);
            ui.label(egui::RichText::new(status).size(11.0).strong().color(color));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!("{db:>5.1} dBFS"))
                        .size(12.0)
                        .monospace()
                        .color(color),
                );
            });
        });

        ui.add_space(4.0);

        // Custom painted multi-segment VU meter
        let meter_height = 16.0;
        let (meter_rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), meter_height),
            egui::Sense::hover(),
        );

        // Meter background
        ui.painter()
            .rect_filled(meter_rect, 4.0, theme.surface_hover);

        // Fill width
        let fill_width = meter_rect.width() * meter_position(db);
        if fill_width > 1.0 {
            let fill_rect =
                egui::Rect::from_min_size(meter_rect.min, egui::vec2(fill_width, meter_height));

            // Three-tier color mapping
            let fill_color = if db >= -3.0 {
                theme.danger
            } else if db >= -9.0 {
                AMBER
            } else {
                STUDIO_GREEN
            };

            ui.painter().rect_filled(fill_rect, 4.0, fill_color);
        }

        let target_min_x = meter_rect.left() + meter_rect.width() * meter_position(-24.0);
        let target_max_x = meter_rect.left() + meter_rect.width() * meter_position(-12.0);
        ui.painter().line_segment(
            [
                egui::pos2(target_min_x, meter_rect.top()),
                egui::pos2(target_min_x, meter_rect.bottom()),
            ],
            egui::Stroke::new(1.0, egui::Color32::from_white_alpha(40)),
        );
        ui.painter().line_segment(
            [
                egui::pos2(target_max_x, meter_rect.top()),
                egui::pos2(target_max_x, meter_rect.bottom()),
            ],
            egui::Stroke::new(1.0, egui::Color32::from_white_alpha(40)),
        );

        // Border around meter
        ui.painter().rect_stroke(
            meter_rect,
            4.0,
            egui::Stroke::new(1.0, theme.line),
            egui::StrokeKind::Inside,
        );

        ui.add_space(2.0);

        // Meter scale indicators
        let scale_marks = [
            ("-60 dB", -60.0),
            ("-36 dB", -36.0),
            ("-24 dB", -24.0),
            ("-12 dB", -12.0),
            ("0 dB", 0.0),
        ];
        let full_w = ui.available_width();
        ui.allocate_ui(egui::vec2(full_w, 14.0), |ui| {
            for (lbl, db) in scale_marks {
                let pos_frac = meter_position(db);
                let mark_x = meter_rect.left() + meter_rect.width() * pos_frac;
                let text_pos = egui::pos2(mark_x, meter_rect.bottom() + 8.0);
                let align = if pos_frac == 0.0 {
                    egui::Align2::LEFT_CENTER
                } else if pos_frac == 1.0 {
                    egui::Align2::RIGHT_CENTER
                } else {
                    egui::Align2::CENTER_CENTER
                };
                ui.painter().text(
                    text_pos,
                    align,
                    lbl,
                    egui::FontId::proportional(10.0),
                    theme.muted,
                );
            }
        });

        ui.add_space(8.0);

        let (hint, hint_color) = if db >= -3.0 {
            ("Lower input gain to avoid clipping.", theme.danger)
        } else if app.probe_error.is_some() {
            ("Rescan or choose another input device.", theme.muted)
        } else if level < NO_SIGNAL_PEAK {
            (
                "If the meter stays flat, check mute or input volume.",
                theme.muted,
            )
        } else {
            ("Audio is reaching the microphone input.", STUDIO_GREEN)
        };
        ui.label(egui::RichText::new(hint).small().color(hint_color));
        ui.add_space(10.0);

        egui::Frame::new()
            .fill(theme.surface_hover)
            .stroke(egui::Stroke::new(1.0, theme.line))
            .corner_radius(8.0)
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                widgets::control_row(ui, 54.0, |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let action_size = egui::vec2(144.0, CONTROL_HEIGHT);
                        let running = app.audio_test_timer.is_some();
                        let ready = app.settings_probe.is_some();
                        let label = if let Some((started, _)) = app.audio_test_timer {
                            let remaining = MIC_TEST_DURATION.saturating_sub(started.elapsed());
                            format!("Sampling ({:.1}s)", remaining.as_secs_f32())
                        } else {
                            "Run 3s Mic Test".to_owned()
                        };
                        if widgets::action_button(
                            ui,
                            theme,
                            &label,
                            action_size,
                            ButtonTone::Accent,
                            ready && !running,
                        )
                        .clicked()
                        {
                            app.audio_test_timer = Some((Instant::now(), None));
                            app.audio_test_result = None;
                        }

                        let (status, color) = match &app.audio_test_result {
                            _ if running => ("Speak while the test runs.".to_owned(), theme.muted),
                            Some(MicTestResult::Finished(Some(peak)))
                                if *peak >= NO_SIGNAL_PEAK =>
                            {
                                (
                                    format!("Audio received · {:.1} dBFS peak", dbfs(*peak)),
                                    STUDIO_GREEN,
                                )
                            }
                            Some(MicTestResult::Finished(Some(_))) => {
                                ("Very low signal. Check mute or volume.".to_owned(), AMBER)
                            }
                            Some(MicTestResult::Finished(None)) => {
                                ("No audio samples arrived.".to_owned(), AMBER)
                            }
                            Some(MicTestResult::Interrupted) => {
                                ("Test interrupted. Run it again.".to_owned(), AMBER)
                            }
                            None if !ready => (
                                "Waiting for an available microphone.".to_owned(),
                                theme.muted,
                            ),
                            None => ("Speak for 3 seconds.".to_owned(), theme.muted),
                        };
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            ui.label(egui::RichText::new("Microphone test").color(theme.ink));
                            ui.label(egui::RichText::new(status).small().color(color));
                        });
                    });
                });
            });
    });

    ui.add_space(12.0);

    // --- Voice Activity Detection (VAD) & Utterance Timeout ---
    widgets::section(ui, theme, "Voice Activity Detection (VAD)", |ui| {
        ui.add(egui::Label::new(
            egui::RichText::new("Choose how Avoxado detects speech and pauses.").color(theme.muted),
        ));
        ui.add_space(8.0);

        ui.add(egui::Label::new(
            egui::RichText::new("VAD Sensitivity:")
                .strong()
                .color(theme.ink),
        ));
        ui.add_space(4.0);
        preset_dropdown(
            ui,
            theme,
            "vad-sensitivity",
            "VAD sensitivity",
            &[
                (1u8, "Low (Noisy Cafe)"),
                (2u8, "Balanced (Default)"),
                (3u8, "High (Quiet / Whisper)"),
            ],
            app.vad_sensitivity,
            &mut app.vad_sensitivity,
        );
        if ui.input(|input| input.pointer.any_released()) {
            // The dropdown mutated the value this frame: persist and
            // retune the live VAD.
            app.apply_vad_settings();
        }
        ui.add_space(4.0);
        let vad_desc = match app.vad_sensitivity {
            1 => {
                "Higher speech threshold: rejects keyboard clicks, cafe chatter, and loud ambient background noise."
            }
            3 => {
                "Lower speech threshold: detects soft voices, quiet rooms, and whispered dictation."
            }
            _ => {
                "Standard Silero/Sherpa threshold: balanced for typical home office and desk environments."
            }
        };
        ui.add(egui::Label::new(
            egui::RichText::new(vad_desc).small().color(theme.muted),
        ));

        ui.add_space(10.0);

        ui.add(egui::Label::new(
            egui::RichText::new("Utterance Silence Cutoff:")
                .strong()
                .color(theme.ink),
        ));
        ui.add_space(4.0);
        let timeouts: Vec<(f32, &str)> = vec![
            (0.8, "0.8s (Snappy)"),
            (1.2, "1.2s (Default)"),
            (2.0, "2.0s (Pensive)"),
            (3.0, "3.0s (Long Pauses)"),
        ];
        let selected_label = timeouts
            .iter()
            .find(|(v, _)| (app.silence_timeout_sec - v).abs() < 0.05)
            .map(|(_, l)| (*l).to_owned())
            .unwrap_or_else(|| "1.2s (Default)".to_owned());
        egui::ComboBox::from_id_salt("utterance-cutoff")
            .selected_text(selected_label)
            .width(200.0)
            .show_ui(ui, |ui| {
                for (val, label) in &timeouts {
                    let is_sel = (app.silence_timeout_sec - val).abs() < 0.05;
                    if widgets::dropdown_item(ui, is_sel, label).clicked() {
                        app.silence_timeout_sec = *val;
                        app.apply_vad_settings();
                    }
                }
            });
        ui.add_space(4.0);
        ui.add(egui::Label::new(
            egui::RichText::new("How long a pause ends a phrase.")
                .small()
                .color(theme.muted),
        ));
    });
}

/// Styled preset dropdown (the pattern the mic picker uses): compact
/// ComboBox with full-width select items. Replaces rows of segmented
/// buttons, which overflowed narrow sheets.
fn preset_dropdown<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    _theme: &Theme,
    id: &str,
    _label: &str,
    options: &[(T, &str)],
    current: T,
    target: &mut T,
) {
    let selected_text = options
        .iter()
        .find(|(v, _)| *v == current)
        .map(|(_, l)| (*l).to_owned())
        .unwrap_or_default();
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected_text)
        .width(200.0)
        .show_ui(ui, |ui| {
            for (val, label) in options {
                if widgets::dropdown_item(ui, *val == current, label).clicked() {
                    *target = *val;
                }
            }
        });
}
