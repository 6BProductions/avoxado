// SPDX-License-Identifier: AGPL-3.0-or-later
//! Theme engine: no hardcoded egui defaults: a [`Theme`]
//! struct owns every token, three skins ship, and applying one overrides
//! the context visuals wholesale.
//!
//! Skins: **Obsidian** (deep blue-black / neon blue), **Charcoal** (matte
//! gray / crimson), **Monolith** (pure black / stark white).

use eframe::egui;

/// Cyber pink for waveform and accents.
pub const CYBER_PINK: egui::Color32 = egui::Color32::from_rgb(0xFF, 0x40, 0x81);
/// Cyber purple for waveform harmonics.
pub const CYBER_PURPLE: egui::Color32 = egui::Color32::from_rgb(0xBA, 0x68, 0xC8);
/// Cyber cyan for active indicators and waveforms.
pub const CYBER_CYAN: egui::Color32 = egui::Color32::from_rgb(0x00, 0xE5, 0xFF);

/// One skin's tokens. Everything draws from these: nothing hardcodes
/// colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// Window/card background.
    pub bg: egui::Color32,
    /// Card surface.
    pub surface: egui::Color32,
    /// Hover surface.
    pub surface_hover: egui::Color32,
    /// Hairline strokes.
    pub line: egui::Color32,
    /// The one accent: earned, never filler.
    pub accent: egui::Color32,
    /// Dim accent (wave glow pass).
    pub accent_glow: egui::Color32,
    /// Primary text.
    pub ink: egui::Color32,
    /// Secondary text.
    pub muted: egui::Color32,
    /// Failure.
    pub danger: egui::Color32,
    /// Inner card surface (bubbles, nested panels).
    pub card: egui::Color32,
    /// Inner card hover.
    pub card_hover: egui::Color32,
    /// Subtle hairline for nested borders.
    pub line_subtle: egui::Color32,
    /// Dimmest text (diagnostics, placeholders).
    pub ink_dim: egui::Color32,
    /// Success green (copy actions, ready states).
    pub success: egui::Color32,
    /// Success fill (dark green button surface).
    pub success_bg: egui::Color32,
    /// Success stroke.
    pub success_stroke: egui::Color32,
}

impl Theme {
    /// Obsidian: deep blue-black with neon blue.
    pub fn obsidian() -> Self {
        Self {
            bg: egui::Color32::from_rgb(0x0A, 0x0C, 0x10),
            surface: egui::Color32::from_rgb(0x11, 0x15, 0x1C),
            surface_hover: egui::Color32::from_rgb(0x18, 0x1F, 0x29),
            line: egui::Color32::from_rgba_unmultiplied(0xAE, 0xC0, 0xD8, 0x72),
            accent: egui::Color32::from_rgb(0x4C, 0xC2, 0xFF),
            accent_glow: egui::Color32::from_rgba_premultiplied(0x4C, 0xC2, 0xFF, 0x33),
            ink: egui::Color32::from_rgb(0xE9, 0xEE, 0xF5),
            muted: egui::Color32::from_rgb(0x8B, 0x95, 0xA5),
            danger: egui::Color32::from_rgb(0xE5, 0x48, 0x4D),
            card: egui::Color32::from_rgb(0x14, 0x1A, 0x24),
            card_hover: egui::Color32::from_rgb(0x18, 0x20, 0x2D),
            line_subtle: egui::Color32::from_rgb(0x1B, 0x22, 0x30),
            ink_dim: egui::Color32::from_rgb(0x54, 0x5F, 0x71),
            success: egui::Color32::from_rgb(0x22, 0xC5, 0x5E),
            success_bg: egui::Color32::from_rgb(0x10, 0x2E, 0x22),
            success_stroke: egui::Color32::from_rgb(0x1F, 0x60, 0x45),
        }
    }

    /// Charcoal: matte gray with crimson.
    pub fn charcoal() -> Self {
        Self {
            bg: egui::Color32::from_rgb(0x14, 0x14, 0x14),
            surface: egui::Color32::from_rgb(0x1C, 0x1C, 0x1C),
            surface_hover: egui::Color32::from_rgb(0x26, 0x26, 0x26),
            line: egui::Color32::from_rgba_unmultiplied(0xC5, 0xC5, 0xC5, 0x72),
            accent: egui::Color32::from_rgb(0xFF, 0x5C, 0x5C),
            accent_glow: egui::Color32::from_rgba_premultiplied(0xFF, 0x5C, 0x5C, 0x33),
            ink: egui::Color32::from_rgb(0xEA, 0xEA, 0xEA),
            muted: egui::Color32::from_rgb(0x92, 0x92, 0x92),
            danger: egui::Color32::from_rgb(0xE5, 0x48, 0x4D),
            card: egui::Color32::from_rgb(0x22, 0x22, 0x22),
            card_hover: egui::Color32::from_rgb(0x2C, 0x2C, 0x2C),
            line_subtle: egui::Color32::from_rgb(0x2A, 0x2A, 0x2A),
            ink_dim: egui::Color32::from_rgb(0x6A, 0x6A, 0x6A),
            success: egui::Color32::from_rgb(0x22, 0xC5, 0x5E),
            success_bg: egui::Color32::from_rgb(0x14, 0x2C, 0x20),
            success_stroke: egui::Color32::from_rgb(0x1F, 0x60, 0x45),
        }
    }

    /// Monolith: pure black, stark white, maximum contrast.
    pub fn monolith() -> Self {
        Self {
            bg: egui::Color32::BLACK,
            surface: egui::Color32::from_rgb(0x0C, 0x0C, 0x0C),
            surface_hover: egui::Color32::from_rgb(0x18, 0x18, 0x18),
            line: egui::Color32::from_rgba_unmultiplied(0xF0, 0xF0, 0xF0, 0x84),
            accent: egui::Color32::WHITE,
            accent_glow: egui::Color32::from_rgba_premultiplied(0xFF, 0xFF, 0xFF, 0x2E),
            ink: egui::Color32::WHITE,
            muted: egui::Color32::from_rgb(0x8A, 0x8A, 0x8A),
            danger: egui::Color32::from_rgb(0xFF, 0x33, 0x33),
            card: egui::Color32::from_rgb(0x10, 0x10, 0x10),
            card_hover: egui::Color32::from_rgb(0x1C, 0x1C, 0x1C),
            line_subtle: egui::Color32::from_rgb(0x20, 0x20, 0x20),
            ink_dim: egui::Color32::from_rgb(0x60, 0x60, 0x60),
            success: egui::Color32::from_rgb(0x22, 0xC5, 0x5E),
            success_bg: egui::Color32::from_rgb(0x0E, 0x24, 0x18),
            success_stroke: egui::Color32::from_rgb(0x1F, 0x60, 0x45),
        }
    }
}

/// A skin constructor.
pub type SkinCtor = fn() -> Theme;

/// The three shipped skins, in picker order: (id, label, constructor).
pub const SKINS: [(&str, &str, SkinCtor); 3] = [
    ("obsidian", "Obsidian", Theme::obsidian),
    ("charcoal", "Charcoal", Theme::charcoal),
    ("monolith", "Monolith", Theme::monolith),
];

/// Resolve a persisted skin id to its constructor (fallback: Obsidian).
pub fn by_id(id: &str) -> fn() -> Theme {
    SKINS
        .iter()
        .find(|(id_, _, _)| *id_ == id)
        .map(|(_, _, ctor)| *ctor as fn() -> Theme)
        .unwrap_or(Theme::obsidian)
}

/// Apply the skin to the context: window cleared transparent (the shell
/// paints its own rounded card), controls restyled flat with explicit
/// hover/active fills and an oversized type scale.
pub fn apply(ctx: &egui::Context, theme: &Theme) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        let v = &mut style.visuals;
        // The sheet is always-on-top: egui paints a second highlight stroke
        // around topmost windows unless this is off ("double border").
        v.window_highlight_topmost = false;

        // Static chrome labels (titles, timers, diagnostics) must not
        // swallow drags as text selections; content labels opt back in
        // with an explicit `selectable(true)`.
        style.interaction.selectable_labels = false;

        // Scrollbars must be findable on dark surfaces: a solid gutter bar
        // (not the floating overlay default, which auto-hides to near
        // invisibility on our themes), generous width, high contrast.
        style.spacing.scroll.floating = false;
        style.spacing.scroll.bar_width = 10.0;
        style.spacing.scroll.foreground_color = true;

        // Elevated surface for dropdown menus, popups, and floating tooltips.
        // Completely opaque (solid dark surface) with a crisp border and
        // drop shadow so dropdown options are distinctly defined against background cards.
        v.window_fill = theme.surface_hover;
        v.window_stroke = egui::Stroke::new(1.0, theme.line);
        v.window_corner_radius = egui::CornerRadius::same(8);
        v.menu_corner_radius = egui::CornerRadius::same(8);
        v.popup_shadow = egui::Shadow {
            offset: [0, 8],
            blur: 16,
            spread: 2,
            color: egui::Color32::from_black_alpha(220),
        };

        v.panel_fill = egui::Color32::TRANSPARENT;
        v.extreme_bg_color = theme.surface;
        v.faint_bg_color = theme.surface;
        v.override_text_color = Some(theme.ink);

        v.selection.bg_fill = theme.accent.gamma_multiply(0.25);
        v.selection.stroke = egui::Stroke::new(1.0, theme.accent);

        // Solid widgets (ComboBox buttons, input controls, selectable items):
        // Fixed 1.0px strokes across all states with zero expansion
        // to prevent any hover jitter, border popping, or pixel wobbling.
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = egui::Color32::TRANSPARENT;
        w.noninteractive.fg_stroke = egui::Stroke::new(1.0, theme.muted);
        w.noninteractive.expansion = 0.0;

        w.inactive.weak_bg_fill = theme.surface;
        w.inactive.bg_fill = theme.surface;
        w.inactive.bg_stroke = egui::Stroke::new(1.0, theme.line);
        w.inactive.fg_stroke = egui::Stroke::new(1.0, theme.ink);
        w.inactive.expansion = 0.0;

        w.hovered.weak_bg_fill = theme.surface_hover;
        w.hovered.bg_fill = theme.surface_hover;
        w.hovered.fg_stroke = egui::Stroke::new(1.0, theme.accent);
        w.hovered.bg_stroke = egui::Stroke::new(1.0, theme.accent);
        w.hovered.expansion = 0.0;

        w.active.weak_bg_fill = theme.surface.lerp_to_gamma(theme.bg, 0.42);
        w.active.bg_fill = w.active.weak_bg_fill;
        w.active.fg_stroke = egui::Stroke::new(1.0, theme.accent);
        w.active.bg_stroke = egui::Stroke::new(1.0, theme.accent);
        w.active.expansion = 0.0;

        w.open.weak_bg_fill = theme.surface_hover;
        w.open.bg_fill = theme.surface_hover;
        w.open.fg_stroke = egui::Stroke::new(1.0, theme.accent);
        w.open.bg_stroke = egui::Stroke::new(1.0, theme.accent);
        w.open.expansion = 0.0;

        for widget in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            widget.corner_radius = egui::CornerRadius::same(8);
        }

        // Oversized, hyper-legible type scale.
        style.text_styles = [
            (egui::TextStyle::Heading, egui::FontId::proportional(26.0)),
            (egui::TextStyle::Body, egui::FontId::proportional(16.0)),
            (egui::TextStyle::Small, egui::FontId::proportional(12.5)),
            (egui::TextStyle::Button, egui::FontId::proportional(13.0)),
            (egui::TextStyle::Monospace, egui::FontId::monospace(15.0)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.button_padding = egui::vec2(10.0, 7.0);
        style.spacing.icon_width = 18.0;
        style.spacing.menu_margin = egui::Margin::symmetric(4, 4);
    });
}
