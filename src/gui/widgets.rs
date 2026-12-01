// SPDX-License-Identifier: AGPL-3.0-or-later
//! Chrome and reusable widgets: the floating sheet card, draggable header,
//! tab row, action pills, theme dots. All geometry, no default chrome.

use eframe::egui;

use super::theme::Theme;

pub const CONTROL_HEIGHT: f32 = 32.0;
pub const CONTROL_GAP: f32 = 8.0;

pub fn control_row<R>(
    ui: &mut egui::Ui,
    height: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let spacing = ui.spacing_mut();
            spacing.item_spacing.x = CONTROL_GAP;
            spacing.interact_size.y = height;
            add_contents(ui)
        },
    )
}

#[derive(Clone, Copy)]
pub enum ButtonTone {
    Neutral,
    Accent,
    Success,
    Danger,
}

/// Paint an action at its existing hitbox, including painter-placed controls.
pub fn button_frame(
    ui: &egui::Ui,
    theme: &Theme,
    response: &egui::Response,
    tone: ButtonTone,
) -> egui::Color32 {
    let (fill, border, ink) = match tone {
        ButtonTone::Neutral => (theme.surface, theme.line, theme.ink),
        ButtonTone::Accent => (
            theme.surface.lerp_to_gamma(theme.accent, 0.13),
            theme.accent.gamma_multiply(0.70),
            theme.accent,
        ),
        ButtonTone::Success => (theme.success_bg, theme.success_stroke, theme.success),
        ButtonTone::Danger => (
            theme.surface.lerp_to_gamma(theme.danger, 0.10),
            theme.danger.gamma_multiply(0.64),
            theme.danger,
        ),
    };

    let highlight = match tone {
        ButtonTone::Neutral => theme.accent,
        _ => ink,
    };
    let (fill, border) = if response.is_pointer_button_down_on() {
        (fill.lerp_to_gamma(theme.bg, 0.42), highlight)
    } else if response.hovered() || response.has_focus() {
        (fill.lerp_to_gamma(highlight, 0.12), highlight)
    } else {
        (fill, border)
    };

    ui.painter().rect(
        response.rect,
        8.0,
        fill,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    ink
}

pub fn paint_action(
    ui: &egui::Ui,
    theme: &Theme,
    response: &egui::Response,
    label: &str,
    tone: ButtonTone,
) {
    paint_button_label(ui, theme, response, label, tone);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label)
    });
}

fn paint_button_label(
    ui: &egui::Ui,
    theme: &Theme,
    response: &egui::Response,
    label: &str,
    tone: ButtonTone,
) {
    let ink = button_frame(ui, theme, response, tone);
    ui.painter().text(
        response.rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(13.0),
        ink,
    );
}

pub fn action_button(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    size: egui::Vec2,
    tone: ButtonTone,
    enabled: bool,
) -> egui::Response {
    ui.add_enabled(enabled, |ui: &mut egui::Ui| {
        let (_, response) = ui.allocate_exact_size(size, egui::Sense::click());
        paint_action(ui, theme, &response, label, tone);
        response
    })
}

pub(crate) fn chrome_button(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    size: egui::Vec2,
    enabled: bool,
) -> egui::Response {
    action_button(ui, theme, label, size, ButtonTone::Neutral, enabled)
}

pub fn tab_button(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    width: f32,
    height: f32,
    selected: bool,
) -> egui::Response {
    let tone = if selected {
        ButtonTone::Accent
    } else {
        ButtonTone::Neutral
    };
    let (_, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    paint_button_label(ui, theme, &response, label, tone);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            response.enabled(),
            selected,
            label,
        )
    });
    response
}

/// A titled settings section card.
pub fn section(
    ui: &mut egui::Ui,
    theme: &Theme,
    title: &str,
    body: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    caps_label(ui, &title.to_uppercase(), theme.accent);
    ui.add_space(4.0);
    egui::Frame::new()
        .fill(theme.surface)
        .stroke(egui::Stroke::new(1.0, theme.line))
        .corner_radius(10.0)
        .inner_margin(16.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            body(ui);
        })
        .response
}

/// Error card with an optional affordance.
#[allow(dead_code)]
pub fn error_card(
    ui: &mut egui::Ui,
    theme: &Theme,
    message: &str,
    action: Option<(&str, &mut bool)>,
) {
    egui::Frame::new()
        .fill(theme.surface)
        .stroke(egui::Stroke::new(1.0, theme.danger))
        .corner_radius(12.0)
        .inner_margin(14.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add(egui::Label::new(
                egui::RichText::new(message).color(theme.danger).size(14.0),
            ));
            if let Some((label, clicked)) = action {
                ui.add_space(6.0);
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new(label).color(theme.ink))
                            .fill(theme.surface_hover),
                    )
                    .clicked()
                {
                    *clicked = true;
                }
            }
        });
}

/// Compact error toast with an optional action and a dismiss button.
pub fn error_banner(
    ui: &mut egui::Ui,
    theme: &Theme,
    message: &str,
    action: Option<(&str, &mut bool)>,
    dismiss: &mut bool,
) {
    egui::Frame::new()
        .fill(theme.surface.lerp_to_gamma(theme.danger, 0.12))
        .stroke(egui::Stroke::new(1.0, theme.danger.gamma_multiply(0.6)))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // Danger indicator dot
                let (dot_rect, _) =
                    ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter()
                    .circle_filled(dot_rect.center(), 3.5, theme.danger);
                ui.add_space(4.0);

                // Right-to-left layout for action button and dismiss cross
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (_, close_resp) =
                        ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::click());
                    let ink = button_frame(ui, theme, &close_resp, ButtonTone::Neutral);
                    paint_x(ui.painter(), close_resp.rect.center(), ink, 3.5);
                    close_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Dismiss")
                    });
                    let close_resp = close_resp.on_hover_text("Dismiss");
                    if close_resp.clicked() {
                        *dismiss = true;
                    }

                    if let Some((label, clicked)) = action {
                        let btn = egui::Button::new(egui::RichText::new(label).size(12.0))
                            .min_size(egui::vec2(0.0, 28.0));
                        if ui.add(btn).clicked() {
                            *clicked = true;
                        }
                    }

                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(message).size(12.0).color(theme.ink),
                            )
                            .truncate(),
                        );
                    });
                });
            });
        });
}

/// The About view: brand line, tagline, and three centered link buttons.
/// The links' real URLs live in the Settings screen (`ABOUT_LINKS`);
/// clicking a button returns its URL to the caller.
pub fn about_screen(ui: &mut egui::Ui, theme: &Theme) -> Option<&'static str> {
    let mut clicked = None;
    section(ui, theme, "About", |ui| {
        control_row(ui, 20.0, |ui| {
            ui.label(egui::RichText::new("Avoxado").color(theme.ink));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                        .monospace()
                        .small()
                        .color(theme.muted),
                );
            });
        });
        // The shared Settings style truncates, so this long line wraps
        // explicitly.
        ui.add(
            egui::Label::new(
                egui::RichText::new(
                    "Safe, private, and fast on-device voice dictation. \
                     Brought to you by 6B Productions.",
                )
                .small()
                .color(theme.muted),
            )
            .wrap(),
        );
        ui.add_space(4.0);

        // Three link buttons, centered as a row: the whole group is
        // shifted by half of the leftover width.
        let widths = [76.0, 108.0, 96.0];
        let total: f32 = widths.iter().sum::<f32>() + 2.0 * CONTROL_GAP;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = CONTROL_GAP;
            ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
            for ((label, url), width) in super::settings::ABOUT_LINKS.iter().zip(widths) {
                let button = chrome_button(ui, theme, label, egui::vec2(width, 28.0), true);
                if button.clicked() {
                    clicked = Some(*url);
                }
            }
        });
    });
    clicked
}

/// The LEGAL view under the About block: the agreement line and three
/// centered link buttons, in the same style. Returns the URL of the
/// button that was clicked, if any.
pub fn legal_screen(ui: &mut egui::Ui, theme: &Theme) -> Option<&'static str> {
    let mut clicked = None;
    section(ui, theme, "Legal", |ui| {
        // The shared Settings style truncates, so this long line wraps
        // explicitly.
        ui.add(
            egui::Label::new(
                egui::RichText::new(
                    "By using this software, you agree with our license, \
                     terms and conditions, and privacy policy. Avoxado is \
                     provided \"as is\" without any warranty. We will \
                     never be liable for any damage deriving from its \
                     use. Use it at your own risk.",
                )
                .small()
                .color(theme.muted),
            )
            .wrap(),
        );
        ui.add_space(4.0);

        // Three link buttons, centered as a row: the whole group is
        // shifted by half of the leftover width.
        let widths = [80.0, 168.0, 116.0];
        let total: f32 = widths.iter().sum::<f32>() + 2.0 * CONTROL_GAP;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = CONTROL_GAP;
            ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
            for ((label, url), width) in [
                ("License", super::settings::LICENSE_URL),
                ("Terms and Conditions", super::settings::TERMS_URL),
                ("Privacy Policy", super::settings::PRIVACY_URL),
            ]
            .iter()
            .zip(widths)
            {
                let button = chrome_button(ui, theme, label, egui::vec2(width, 28.0), true);
                if button.clicked() {
                    clicked = Some(*url);
                }
            }
        });
    });
    clicked
}

/// The support pitch, centered in whatever space is left below the About
/// and LEGAL blocks: the app mark, an ask, and the Liberapay donate
/// button (the official widget's artwork, rendered 3x for crispness).
/// Returns whether the button was clicked.
pub fn support_screen(ui: &mut egui::Ui, theme: &Theme) -> bool {
    // Icon, gap, a two-line ask, gap, button — the padding below centers
    // this block vertically in the leftover space.
    const CONTENT_HEIGHT: f32 = 152.0;
    const ICON_SIZE: f32 = 64.0;
    const BUTTON_SIZE: egui::Vec2 = egui::vec2(83.0, 30.0); // the widget's own size

    let mut clicked = false;
    ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.add_space(((ui.available_height() - CONTENT_HEIGHT) / 2.0).max(12.0));
        ui.add(
            egui::Image::from_texture(embedded_texture(
                "avoxado-mark",
                include_bytes!("../../assets/icons/avoxado-app-128.png"),
                &APP_MARK_TEXTURE,
                ui,
            ))
            .fit_to_exact_size(egui::Vec2::splat(ICON_SIZE)),
        );
        ui.add_space(10.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new("If you like Avoxado, donate something to keep it going!")
                    .small()
                    .color(theme.muted),
            )
            .wrap(),
        );
        ui.add_space(12.0);
        let donate = ui.add(
            egui::Image::from_texture(embedded_texture(
                "liberapay-donate",
                include_bytes!("../../assets/liberapay-donate.png"),
                &DONATE_TEXTURE,
                ui,
            ))
            .fit_to_exact_size(BUTTON_SIZE)
            .sense(egui::Sense::click()),
        );
        if donate.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        clicked = donate.clicked();
    });
    clicked
}

/// The embedded artwork, decoded once and cached for the whole session.
static APP_MARK_TEXTURE: std::sync::OnceLock<egui::TextureHandle> = std::sync::OnceLock::new();
static DONATE_TEXTURE: std::sync::OnceLock<egui::TextureHandle> = std::sync::OnceLock::new();

/// A texture decoded from an embedded PNG on first use. A decode failure
/// is a build bug (the bytes ship with the binary), so it degrades to a
/// transparent placeholder with a warning instead of panicking.
fn embedded_texture(
    name: &str,
    png: &'static [u8],
    slot: &std::sync::OnceLock<egui::TextureHandle>,
    ui: &egui::Ui,
) -> egui::load::SizedTexture {
    let handle = slot.get_or_init(|| {
        let decoded = match image::load_from_memory(png) {
            Ok(decoded) => decoded.to_rgba8(),
            Err(error) => {
                tracing::warn!(%error, "embedded image failed to decode");
                image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 0]))
            }
        };
        let size = [decoded.width() as usize, decoded.height() as usize];
        let pixels: Vec<egui::Color32> = decoded
            .pixels()
            .map(|p| egui::Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3]))
            .collect();
        ui.ctx().load_texture(
            name,
            egui::ColorImage::new(size, pixels),
            egui::TextureOptions::LINEAR,
        )
    });
    handle.into()
}

/// A tactile animated toggle switch with an accompanying label.
pub fn toggle_switch(
    ui: &mut egui::Ui,
    theme: &Theme,
    on: &mut bool,
    label: &str,
) -> egui::Response {
    let desired_size = egui::vec2(36.0, 20.0);
    let (rect, mut response) = ui.allocate_exact_size(desired_size, egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
        ui.ctx().request_repaint();
    }

    let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
    let bg_color = theme.surface.lerp_to_gamma(theme.accent, how_on * 0.8);
    let border = if response.hovered() || response.has_focus() || *on {
        theme.accent
    } else {
        theme.line
    };
    ui.painter().rect(
        rect,
        10.0,
        bg_color,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );

    let circle_x = egui::lerp((rect.left() + 10.0)..=(rect.right() - 10.0), how_on);
    let knob_color = theme.ink.lerp_to_gamma(theme.bg, how_on);
    ui.painter()
        .circle_filled(egui::pos2(circle_x, rect.center().y), 6.5, knob_color);

    if !label.is_empty() {
        ui.add_space(4.0);
        ui.add(egui::Label::new(egui::RichText::new(label).color(if *on {
            theme.ink
        } else {
            theme.muted
        })));
    }

    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, response.enabled(), *on, label)
    });
    response
}

/// Format a raw audio device name into a concise, human-friendly label.
/// E.g. "Creative Live! Cam Sync 1080p V, USB Audio" -> "Creative Live! Cam (USB)"
/// or truncating cleanly with ASCII "..." if exceeding max_chars.
pub fn format_mic_label(raw: &str, max_chars: usize) -> String {
    if raw.is_empty() || raw.eq_ignore_ascii_case("default") || raw == "System default" {
        return "System Default".to_owned();
    }

    // Clean up common ALSA / Pulse / PipeWire noise
    let mut cleaned = raw.to_owned();
    if let Some(pos) = cleaned.find(", USB Audio") {
        cleaned.replace_range(pos..pos + 11, " (USB)");
    } else if let Some(pos) = cleaned.find(", Audio") {
        cleaned.replace_range(pos..pos + 7, "");
    }
    if let Some(pos) = cleaned.find(", ALC") {
        if let Some(end) = cleaned[pos..].find(" Analog") {
            cleaned.replace_range(pos..pos + end + 7, " (Analog)");
        }
    }
    // Simplify verbose webcam model tags
    if cleaned.contains("Live! Cam Sync") {
        cleaned = cleaned.replace("Live! Cam Sync 1080p V", "Live! Cam");
    }

    let count = cleaned.chars().count();
    if count <= max_chars {
        cleaned
    } else {
        let keep = max_chars.saturating_sub(3).max(4);
        let truncated: String = cleaned.chars().take(keep).collect();
        format!("{}...", truncated.trim_end())
    }
}

/// Sleek dropdown menu item with fixed geometry, full-width clickable hitbox,
/// and smooth hover highlighting that never shifts layout or wobbles.
pub fn dropdown_item(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let height = 28.0;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());

    if ui.is_rect_visible(rect) {
        let (fill, text_color) = if response.is_pointer_button_down_on() {
            (
                ui.visuals().widgets.active.weak_bg_fill,
                ui.visuals().selection.stroke.color,
            )
        } else if response.hovered() || response.has_focus() {
            (
                ui.visuals().widgets.hovered.weak_bg_fill,
                ui.visuals().selection.stroke.color,
            )
        } else if selected {
            (
                ui.visuals().selection.bg_fill,
                ui.visuals().selection.stroke.color,
            )
        } else {
            (
                egui::Color32::TRANSPARENT,
                ui.visuals().widgets.inactive.text_color(),
            )
        };

        if fill != egui::Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, 6.0, fill);
        }

        // Draw left accent bar for active item
        if selected {
            let bar_rect = egui::Rect::from_min_max(
                egui::pos2(rect.left() + 3.0, rect.top() + 5.0),
                egui::pos2(rect.left() + 6.0, rect.bottom() - 5.0),
            );
            ui.painter()
                .rect_filled(bar_rect, 1.5, ui.visuals().selection.stroke.color);
        }

        // Text with fixed left margin: NEVER shifts on hover or click
        let text_pos = egui::pos2(rect.left() + 12.0, rect.center().y);
        ui.painter()
            .with_clip_rect(rect.shrink2(egui::vec2(6.0, 0.0)))
            .text(
                text_pos,
                egui::Align2::LEFT_CENTER,
                label,
                egui::FontId::proportional(13.0),
                text_color,
            );
    }

    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            response.enabled(),
            selected,
            label,
        )
    });
    response
}

/// Sleek sidebar navigation button with active left indicator bar.
#[allow(dead_code)]
pub fn sidebar_button(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    active: bool,
) -> egui::Response {
    let desired_size = egui::vec2(ui.available_width().max(130.0), 32.0);
    let (rect, response) = ui.allocate_exact_size(desired_size, egui::Sense::click());

    let (fill, stroke) = if response.is_pointer_button_down_on() {
        (theme.surface_hover, egui::Stroke::new(1.4, theme.accent))
    } else if active {
        (theme.surface_hover, egui::Stroke::NONE)
    } else if response.hovered() {
        (
            theme.surface_hover.gamma_multiply(0.7),
            egui::Stroke::new(1.0, theme.line),
        )
    } else {
        (egui::Color32::TRANSPARENT, egui::Stroke::NONE)
    };

    ui.painter().rect_filled(rect, 8.0, fill);
    if stroke != egui::Stroke::NONE {
        ui.painter()
            .rect_stroke(rect, 8.0, stroke, egui::StrokeKind::Inside);
    }

    if active {
        let ind_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 2.0, rect.top() + 6.0),
            egui::pos2(rect.left() + 5.0, rect.bottom() - 6.0),
        );
        ui.painter()
            .rect_filled(ind_rect, 1.5, super::theme::CYBER_CYAN);
    }

    let text_color = if active || response.is_pointer_button_down_on() || response.hovered() {
        theme.ink
    } else {
        theme.muted
    };

    let text_pos = egui::pos2(rect.left() + 14.0, rect.center().y);
    ui.painter().text(
        text_pos,
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        text_color,
    );

    if response.clicked() {
        ui.ctx().request_repaint();
    }

    response
}

/// Floating inline context menu [ Rewrite | Copy | Edit ].
#[allow(dead_code)]
pub fn draw_context_tooltip(
    ui: &mut egui::Ui,
    theme: &Theme,
    pos: egui::Pos2,
    mut on_rewrite: impl FnMut(),
    mut on_copy: impl FnMut(),
    mut on_edit: impl FnMut(),
    mut on_close: impl FnMut(),
) {
    let screen_rect = ui.clip_rect();
    let tooltip_size = egui::vec2(220.0, 36.0);
    let x = pos.x.clamp(
        screen_rect.left() + 10.0,
        screen_rect.right() - tooltip_size.x - 10.0,
    );
    let y = (pos.y - 44.0).max(screen_rect.top() + 10.0);

    egui::Area::new(egui::Id::new("context-tooltip"))
        .fixed_pos(egui::pos2(x, y))
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(theme.surface_hover)
                .stroke(egui::Stroke::new(1.2, super::theme::CYBER_CYAN))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(6, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if chrome_button(ui, theme, "Rewrite", egui::vec2(60.0, 26.0), true)
                            .on_hover_text("AI Cleanup this utterance")
                            .clicked()
                        {
                            on_rewrite();
                        }
                        if chrome_button(ui, theme, "Copy", egui::vec2(52.0, 26.0), true)
                            .on_hover_text("Copy text to clipboard")
                            .clicked()
                        {
                            on_copy();
                        }
                        if chrome_button(ui, theme, "Edit", egui::vec2(52.0, 26.0), true)
                            .on_hover_text("Edit text in-place")
                            .clicked()
                        {
                            on_edit();
                        }
                        let (_, close_resp) =
                            ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::click());
                        let ink = button_frame(ui, theme, &close_resp, ButtonTone::Neutral);
                        paint_x(ui.painter(), close_resp.rect.center(), ink, 3.5);
                        close_resp.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Dismiss")
                        });
                        let close_resp = close_resp.on_hover_text("Dismiss");
                        if close_resp.clicked() {
                            on_close();
                        }
                    });
                });
        });
}

/// Three functional dots, macOS-style: red closes, amber collapses into
/// the pill, green minimizes to the tray.
fn traffic_light_dots(
    ui: &mut egui::Ui,
    theme: &Theme,
    quit: &mut bool,
    tray_minimize_requested: &mut bool,
    pill_request: &mut bool,
    ctx: &egui::Context,
) {
    ui.spacing_mut().item_spacing.x = 4.0;
    type DotAction = fn(&mut egui::Ui, &egui::Context, &mut bool, &mut bool, &mut bool);
    let minimize_hint = if cfg!(all(feature = "tray", target_os = "linux")) {
        "Minimize to the system tray"
    } else if cfg!(target_os = "macos") {
        "Minimize to the Dock"
    } else {
        "Minimize Avoxado"
    };
    let specs: [(egui::Color32, &str, DotAction); 3] = [
        (theme.danger, "Close Avoxado", dot_close),
        (
            egui::Color32::from_rgb(0xF5, 0x9E, 0x0B),
            "Collapse into the floating pill",
            dot_minimize_to_pill,
        ),
        (theme.success, minimize_hint, dot_minimize),
    ];
    for (index, (color, hover, action)) in specs.into_iter().enumerate() {
        let (id, rect) = ui.allocate_space(egui::vec2(10.0, 10.0));
        let resp = ui.interact(rect.expand2(egui::vec2(2.0, 6.0)), id, egui::Sense::click());
        let fill = if resp.is_pointer_button_down_on() {
            color.lerp_to_gamma(theme.bg, 0.22)
        } else if resp.hovered() || resp.has_focus() {
            color
        } else {
            color.gamma_multiply(0.85)
        };
        let center = rect.center();
        ui.painter().circle_filled(center, 5.0, fill);
        if resp.hovered() || resp.has_focus() {
            let stroke = egui::Stroke::new(1.0, theme.bg);
            match index {
                0 => paint_x(ui.painter(), center, theme.bg, 1.7),
                1 => {
                    ui.painter()
                        .hline(center.x - 2.5..=center.x + 2.5, center.y, stroke);
                }
                _ => {
                    ui.painter().line_segment(
                        [center - egui::vec2(2.0, 1.0), center + egui::vec2(0.0, 1.4)],
                        stroke,
                    );
                    ui.painter().line_segment(
                        [
                            center + egui::vec2(0.0, 1.4),
                            center + egui::vec2(2.0, -1.0),
                        ],
                        stroke,
                    );
                }
            }
        }
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, hover));
        if resp.clicked() {
            action(ui, ctx, quit, tray_minimize_requested, pill_request);
        }
        resp.on_hover_text(hover);
    }
}

/// Everything the slim header mutates, bundled to keep the signature
/// readable (egui immediate-mode chrome touches a lot of state).
pub struct SheetNav<'a> {
    /// Which sheet screen is showing (dictate / catalog / settings).
    pub sheet_screen: &'a mut super::SheetScreen,
    /// Yellow dot pressed: collapse into the pill.
    pub pill_request: &'a mut bool,
    /// The green dot requested minimizing to the tray.
    pub tray_minimize_requested: &'a mut bool,
    /// App quit flag (red dot).
    pub quit: &'a mut bool,
    /// Context for viewport commands and repaint requests.
    pub ctx: &'a egui::Context,
    /// Dictate shows Models/Settings pills; catalog shows Back.
    pub show_catalog_nav: bool,
    /// Optional screen suffix after the brand ("MODEL CATALOG").
    pub suffix: Option<&'a str>,
    /// Set when Skip is pressed. A screen that offers it shows Skip in the
    /// place Back would take.
    pub skip: Option<&'a mut bool>,
    /// A notice in the header's free middle, between the brand and the
    /// navigation. That space is otherwise empty on every screen, so the
    /// notice covers nothing and moves nothing.
    pub notice: Option<&'a mut Notice<'a>>,
}

/// News for the header: short, clickable, and closable.
pub struct Notice<'a> {
    /// What is new, in a word or two: a version number, for instance.
    pub version: &'a str,
    /// Set when the notice itself is clicked.
    pub open: &'a mut bool,
    /// Set when the notice is closed.
    pub dismiss: &'a mut bool,
}

/// The header's notice chip: a dot, the news, and a close button. The body
/// is a button with the whole story in its tooltip.
fn notice_chip(ui: &mut egui::Ui, theme: &Theme, notice: &mut Notice<'_>) {
    const HEIGHT: f32 = 24.0;
    const CLOSE: f32 = 20.0;

    let story = format!(
        "Avoxado {} is available. Open the release page.",
        notice.version
    );
    let text = ui.painter().layout_no_wrap(
        format!("{} available", notice.version),
        egui::FontId::proportional(12.0),
        theme.ink,
    );
    let (text_width, text_height) = (text.size().x, text.size().y);
    // Padding, dot, gap, text, gap, close button, padding.
    let size = egui::vec2(8.0 + 8.0 + 6.0 + text_width + 6.0 + CLOSE + 6.0, HEIGHT);
    let (rect, body) = ui.allocate_exact_size(size, egui::Sense::click());
    // The body is registered before the close button, so the button keeps
    // its own clicks.
    button_frame(ui, theme, &body, ButtonTone::Accent);

    let mut left = rect.left() + 8.0;
    ui.painter()
        .circle_filled(egui::pos2(left + 4.0, rect.center().y), 3.5, theme.accent);
    left += 8.0 + 6.0;
    ui.painter().galley(
        egui::pos2(left, rect.center().y - text_height / 2.0),
        text,
        theme.ink,
    );
    left += text_width + 6.0;

    let close_rect =
        egui::Rect::from_min_size(egui::pos2(left, rect.top()), egui::vec2(CLOSE, HEIGHT));
    let close = ui.interact(close_rect, body.id.with("close"), egui::Sense::click());
    let close_ink = if close.hovered() || close.has_focus() {
        theme.ink
    } else {
        theme.muted
    };
    paint_x(ui.painter(), close_rect.center(), close_ink, 3.0);
    close.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Dismiss"));
    if close.on_hover_text("Dismiss").clicked() {
        *notice.dismiss = true;
    }

    body.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, story.clone()));
    if body.on_hover_text(story).clicked() {
        *notice.open = true;
    }
}

/// Brand header for the slim sheet: traffic dots, "AVOXADO //" wordmark,
/// optional screen suffix, an optional notice, and right-aligned
/// navigation. On the dictate screen the pills jump to the in-sheet catalog
/// and Settings; on the catalog screen a single Back pill returns.
pub fn slim_header(ui: &mut egui::Ui, theme: &Theme, nav: &mut SheetNav<'_>) {
    // Drag region registered FIRST so it sits BENEATH the controls in
    // egui's hit-test order (later widgets win pointer events): dots and
    // pills keep their clicks, every empty header pixel drags the window.
    // Registering it after the controls made it an overlay that swallowed
    // every click in the header - do not reorder this.
    let header_rect = {
        let r = ui.available_rect_before_wrap();
        egui::Rect::from_min_max(r.left_top(), egui::pos2(r.right(), r.top() + 60.0))
    };
    // Click-and-drag (not just drag) so a double-click on empty header
    // space is registered too: it collapses into the pill, mirroring the
    // pill's double-click back to the chassis.
    let drag = ui.interact(
        header_rect,
        egui::Id::new("slim-sheet-header-drag"),
        egui::Sense::click_and_drag(),
    );
    if drag.dragged_by(egui::PointerButton::Primary) {
        nav.ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
    } else if drag.double_clicked() {
        *nav.pill_request = true;
        nav.ctx.request_repaint();
    }
    // Real margins for the chrome row: the window controls must not sit
    // squeezed against the window borders.
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: 16,
            right: 16,
            top: 12,
            bottom: 4,
        })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_height(28.0);
                traffic_light_dots(
                    ui,
                    theme,
                    nav.quit,
                    nav.tray_minimize_requested,
                    nav.pill_request,
                    nav.ctx,
                );
                ui.add_space(6.0);
                ui.add(egui::Label::new(
                    egui::RichText::new("AVOXADO")
                        .size(13.0)
                        .strong()
                        .color(theme.ink),
                ));
                ui.add(egui::Label::new(
                    egui::RichText::new("//").size(12.0).color(theme.accent),
                ));
                if let Some(suffix) = nav.suffix {
                    ui.add(egui::Label::new(
                        egui::RichText::new(suffix).size(10.5).color(theme.accent),
                    ));
                }
                if let Some(notice) = nav.notice.as_deref_mut() {
                    ui.add_space(12.0);
                    notice_chip(ui, theme, notice);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = CONTROL_GAP;
                    if nav.show_catalog_nav {
                        if nav_pill(ui, theme, "Settings", 80.0).clicked() {
                            *nav.sheet_screen = super::SheetScreen::Settings;
                        }
                        if nav_pill(ui, theme, "Models", 80.0).clicked() {
                            *nav.sheet_screen = super::SheetScreen::Catalog;
                        }
                    } else if let Some(skip) = nav.skip.as_deref_mut() {
                        if nav_pill(ui, theme, "Skip", 80.0).clicked() {
                            *skip = true;
                        }
                    } else if nav_pill(ui, theme, "Back", 80.0).clicked() {
                        *nav.sheet_screen = super::SheetScreen::Dictate;
                    }
                });
            })
        });
}

/// Compact navigation in the chassis header and transcript card.
pub fn nav_pill(ui: &mut egui::Ui, theme: &Theme, label: &str, width: f32) -> egui::Response {
    chrome_button(ui, theme, label, egui::vec2(width, 26.0), true)
}

/// Caps section label: the small accent-caps headers from the design
/// ("LIVE TRANSCRIPT", "INSTALLED & ACTIVE", ...).
pub fn caps_label(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    ui.add(egui::Label::new(
        egui::RichText::new(text).size(10.0).color(color),
    ));
}

/// Painted check mark (for the ACTIVE pill).
pub fn paint_check(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    let s = 3.5;
    painter.line_segment(
        [
            egui::pos2(center.x - s, center.y),
            egui::pos2(center.x - 1.0, center.y + s),
        ],
        egui::Stroke::new(1.6, color),
    );
    painter.line_segment(
        [
            egui::pos2(center.x - 1.0, center.y + s),
            egui::pos2(center.x + s, center.y - s),
        ],
        egui::Stroke::new(1.6, color),
    );
}

/// Painted x (cancel / close affordances).
pub fn paint_x(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32, s: f32) {
    painter.line_segment(
        [
            egui::pos2(center.x - s, center.y - s),
            egui::pos2(center.x + s, center.y + s),
        ],
        egui::Stroke::new(1.5, color),
    );
    painter.line_segment(
        [
            egui::pos2(center.x - s, center.y + s),
            egui::pos2(center.x + s, center.y - s),
        ],
        egui::Stroke::new(1.5, color),
    );
}

/// Draw the microphone envelope, with the newest samples on the right.
pub fn paint_waveform(
    painter: &egui::Painter,
    rect: egui::Rect,
    peaks: Option<&[f32; avoxado_audio::WAVEFORM_BARS]>,
    compact: bool,
) {
    let bin_count = if compact { 2 } else { 1 };
    let count = avoxado_audio::WAVEFORM_BARS / bin_count;
    let step = rect.width() / count as f32;
    let bar_width = (step * 0.6).min(if compact { 3.5 } else { 4.0 });
    let mid_y = rect.center().y;
    let max_half = rect.height() * 0.45;
    for i in 0..count {
        let x = rect.left() + (i as f32 + 0.5) * step;
        let start = i * bin_count;
        let peak = peaks.map_or(0.0, |bins| {
            bins[start..start + bin_count]
                .iter()
                .copied()
                .fold(0.0, f32::max)
        });
        // Lift quiet speech without amplifying the smallest mic noise.
        let level = ((peak - 0.002).max(0.0) * 2.4).sqrt().min(1.0);
        let half = (max_half * level).max(0.7);
        let color = if !compact && i % 7 == 3 {
            super::theme::CYBER_PINK
        } else {
            super::theme::CYBER_CYAN
        };
        painter.line_segment(
            [egui::pos2(x, mid_y - half), egui::pos2(x, mid_y + half)],
            egui::Stroke::new(bar_width, color.gamma_multiply(0.28 + 0.72 * level.sqrt())),
        );
    }
}

fn dot_close(
    _ui: &mut egui::Ui,
    ctx: &egui::Context,
    quit: &mut bool,
    _sheet: &mut bool,
    _pill: &mut bool,
) {
    // Red: quit the application.
    *quit = true;
    ctx.request_repaint();
}

fn dot_minimize_to_pill(
    _ui: &mut egui::Ui,
    ctx: &egui::Context,
    _quit: &mut bool,
    _tray_minimize_requested: &mut bool,
    pill_request: &mut bool,
) {
    // The root UI applies the requested form on its next pass.
    *pill_request = true;
    ctx.request_repaint();
}

fn dot_minimize(
    _ui: &mut egui::Ui,
    ctx: &egui::Context,
    _quit: &mut bool,
    tray_minimize_requested: &mut bool,
    pill_request: &mut bool,
) {
    *pill_request = false;
    *tray_minimize_requested = true;
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_mic_label() {
        assert_eq!(format_mic_label("", 20), "System Default");
        assert_eq!(format_mic_label("default", 20), "System Default");
        assert_eq!(
            format_mic_label("Creative Live! Cam Sync 1080p V, USB Audio", 24),
            "Creative Live! Cam (USB)"
        );
        assert_eq!(
            format_mic_label("Creative Live! Cam Sync 1080p V, USB Audio", 18),
            "Creative Live!..."
        );
    }
}
