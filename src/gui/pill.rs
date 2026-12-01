// SPDX-License-Identifier: AGPL-3.0-or-later
//! The floating HUD pill, rebuilt per user spec. Invariants learned the
//! hard way:
//!
//! 1. PAINT THE WHOLE WINDOW. The compositor (COSMIC) ignores size hints
//!    and even lets the window slack while dragging - every pixel we do
//!    not paint shows as transparent desktop bleed. The fill covers the
//!    full clip rect at ANY size; the geometry self-heals toward 480x58
//!    when idle, but no intermediate state is ever transparent. The ONE
//!    deliberate exception: the entrance reveal (fade-in + vertical
//!    unfold) and the handoff exit dissolve, where transparency IS the
//!    effect and the fades outlive no steady-state frame.
//! 2. NO own border. The bar stretches to the window's outer edge;
//!    the compositor's window outline is the single visible border.
//!    On Linux the shape is a square-edged BAR (radius 0): Linux
//!    compositors draw a visible window border, and a rounded capsule's
//!    transparent corner notches look broken next to it. The 29px-radius
//!    capsule stays stashed for the macOS/Windows ports, where window
//!    chrome is borderless and the capsule renders as designed.
//! 3. Element order (left to right): indicator dot, timer, waveform,
//!    Copy, Record, Close.
//! 4. Everything is painter-placed on the center line - zero egui layout,
//!    nothing to misalign.

use eframe::egui;

use super::theme::{self, Theme};
use super::widgets::{self, ButtonTone};
use super::{App, FADE_OUT_MS, PILL_BORN_FADE_MS, SessionState, fade_ease};
use crate::session::Command;

/// Target bar size (logical px); the window is pulled toward it.
const W: f32 = 480.0;
const H: f32 = 58.0;

/// Pill shape per platform: a square-edged bar on Linux (zero radius -
/// nothing transparent anywhere near the compositor's window border),
/// the capsule on macOS/Windows (borderless chrome shows the stadium
/// shape as designed).
#[cfg(target_os = "linux")]
const RADIUS: f32 = 0.0;
#[cfg(not(target_os = "linux"))]
const RADIUS: f32 = 29.0;
const ACTION_HEIGHT: f32 = 30.0;
const CLOSE_WIDTH: f32 = 30.0;
const RECORD_WIDTH: f32 = 86.0;
const COPY_WIDTH: f32 = 80.0;
const GAP: f32 = 6.0;
const INSET: f32 = 12.0;

/// Draw the HUD pill body (window size lives in mod.rs).
pub fn draw(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    // Fade envelope, applied to EVERYTHING painted below via one
    // Ui-level opacity (the bar paints on this Ui only - painter-placed,
    // no child Uis). In: every birth (cold start and handoff alike)
    // lands as a reveal instead of a pop - anchored at the first painted
    // frame. Out: dissolving into the chassis once the parent's GO
    // marker fires (the exit dissolve runs while the replacement boots).
    // Both smoothstepped via the shared curve; the interaction rects
    // below stay at their final positions regardless of the fade (a
    // click during 220ms of reveal still lands on a real hitbox).
    let born_t = if app.resize_in_place {
        1.0
    } else {
        app.born
            .map(|b| b.elapsed().as_secs_f32() * 1000.0 / PILL_BORN_FADE_MS as f32)
            .unwrap_or(0.0)
            .clamp(0.0, 1.0)
    };
    let exit_t = app
        .handoff_exit
        .map(|started| started.elapsed().as_secs_f32() * 1000.0 / FADE_OUT_MS as f32)
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    ui.set_opacity(fade_ease(born_t) * (1.0 - fade_ease(exit_t)));

    // Full-window OPAQUE fill: whatever size the compositor currently
    // gives us, every pixel is painted - EXCEPT during the
    // entrance, where the bar also UNFOLDS vertically (half-height ->
    // full) while fading in: motion sells the reveal, and transparency
    // is the point of a fade. No own stroke (the window outline is the
    // single border). Recording state lives in the dot.
    let clip = ui.clip_rect();
    let fill_rect = if born_t < 1.0 {
        let grow = 0.5 + 0.5 * fade_ease(born_t);
        let half_h = clip.height() * grow * 0.5;
        let cy = clip.center().y;
        egui::Rect::from_min_max(
            egui::pos2(clip.left(), cy - half_h),
            egui::pos2(clip.right(), cy + half_h),
        )
    } else {
        clip
    };
    super::material::paint(
        ui.painter(),
        app.shell_texture.as_ref(),
        fill_rect,
        theme.surface,
        RADIUS,
    );
    draw_controls(app, ui, theme);
}

pub(super) fn draw_controls(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    let time = ui.input(|i| i.time);
    let listening = app.state == SessionState::Listening;
    // Anchor the bar geometry at the window origin while the edge is moving.
    let bar_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(W, H));

    // Register the drag surface before the buttons so they receive their clicks.
    let bar_resp = ui.interact(
        bar_rect,
        ui.id().with("bar_surface"),
        egui::Sense::click_and_drag(),
    );
    if bar_resp.drag_started() {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    } else if bar_resp.double_clicked() {
        app.set_mode(false, ui.ctx());
    }
    let cy = bar_rect.center().y;
    let action_rect = |right, width| {
        egui::Rect::from_center_size(
            egui::pos2(right - width / 2.0, cy),
            egui::vec2(width, ACTION_HEIGHT),
        )
    };
    let close_rect = action_rect(bar_rect.right() - INSET, CLOSE_WIDTH);
    let rec_rect = action_rect(close_rect.left() - GAP, RECORD_WIDTH);
    let copy_rect = action_rect(rec_rect.left() - GAP, COPY_WIDTH);

    // 1. Indicator dot (12px, pink pulsing when live, dim when idle).
    let dot_color = if listening {
        let pulse = 0.6 + 0.4 * (time as f32 * 4.0).sin().abs();
        theme::CYBER_PINK.gamma_multiply(pulse)
    } else {
        theme.ink_dim
    };
    ui.painter()
        .circle_filled(egui::pos2(bar_rect.left() + 20.0, cy), 6.0, dot_color);

    // 2. Run timer right after the dot, in the same face as the labels.
    //    While the stop is being processed it flashes green HOLD ON,
    //    left-aligned in the timer slot.
    let closing = app.state == SessionState::Closing;
    let (timer_text, timer_color) = if closing {
        let blink = (0.45 + 0.55 * (time * 6.0).sin().abs()) as f32;
        ("HOLD ON".to_owned(), theme.success.gamma_multiply(blink))
    } else {
        let elapsed = app.run_timer_precise();
        (elapsed, theme::CYBER_CYAN)
    };
    let timer_galley =
        ui.painter()
            .layout_no_wrap(timer_text, egui::FontId::proportional(14.0), timer_color);
    let timer_x = bar_rect.left() + 36.0;
    let timer_w = timer_galley.rect.width();
    let timer_pos = egui::pos2(timer_x, cy - timer_galley.rect.height() / 2.0);
    ui.painter()
        .galley(timer_pos, timer_galley, theme::CYBER_CYAN);
    let timer_end = timer_x + timer_w;

    // 3. Waveform fills the space between the timer and the buttons.
    let wave_left = timer_end + 12.0;
    let wave_right = copy_rect.left() - INSET;
    if wave_right - wave_left > 24.0 {
        let wave_rect = egui::Rect::from_min_max(
            egui::pos2(wave_left, cy - 14.0),
            egui::pos2(wave_right, cy + 14.0),
        );
        let peaks = listening.then(|| app.waveform.peaks());
        widgets::paint_waveform(ui.painter(), wave_rect, peaks.as_ref(), true);
    }

    // 4-6. Actions right-pinned: Copy, Record, Close (left to right).
    let recording = app.state == SessionState::Listening;
    let copy = ui.interact(copy_rect, ui.id().with("copy"), egui::Sense::click());
    widgets::paint_action(ui, theme, &copy, "Copy", ButtonTone::Success);
    if copy.on_hover_text("Copy the latest transcript").clicked() {
        if let Some(entry) = app.transcripts.last() {
            let _ = avoxado_typer::set_clipboard_text(&entry.text);
            app.toast = Some((std::time::Instant::now(), "Copied to clipboard".to_owned()));
        } else {
            app.toast = Some((std::time::Instant::now(), "Nothing to copy yet".to_owned()));
        }
    }
    let record = ui.interact(rec_rect, ui.id().with("record"), egui::Sense::click());
    let (label, tone, tooltip) = if recording {
        ("Stop", ButtonTone::Danger, "Stop recording")
    } else {
        ("Record", ButtonTone::Accent, "Start recording")
    };
    widgets::paint_action(ui, theme, &record, label, tone);
    if record.on_hover_text(tooltip).clicked() {
        app.session.send(Command::ToggleSession);
    }
    let close = ui.interact(close_rect, ui.id().with("close"), egui::Sense::click());
    let ink = widgets::button_frame(ui, theme, &close, ButtonTone::Neutral);
    widgets::paint_x(ui.painter(), close_rect.center(), ink, 4.0);
    close.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Return to main window")
    });
    if close.on_hover_text("Return to main window").clicked() {
        app.set_mode(false, ui.ctx());
    }
}
