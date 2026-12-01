// SPDX-License-Identifier: AGPL-3.0-or-later
//! The text block under the stage, with each page's controls, and the
//! Back / Next bar with the page lights.

use std::time::Instant;

use eframe::egui;
use egui::Pos2;

use super::super::audio_settings;
use super::super::theme::{self, Theme};
use super::super::widgets::{self, ButtonTone, CONTROL_GAP, CONTROL_HEIGHT};
use super::super::{App, SessionState, pretty_trigger_key};
use super::stage::{self, HOW_STEPS};
use super::{Languages, Page, Shortcut, Status, Tier, chosen_index, readiness, shortcut_state};
use crate::catalog::{CATALOG, DownloadState, Role};
use avoxado_core::TriggerMode;

/// Point size of the page title.
const TITLE_SIZE: f32 = 24.0;

/// The text block: the incoming page's title, blurb and controls, with the
/// title of the page being left fading out beside it.
pub(super) fn middle(
    app: &mut App,
    ui: &mut egui::Ui,
    theme: &Theme,
    rect: egui::Rect,
    outgoing: Option<Page>,
    eased: f32,
    forward: bool,
) {
    let page = app.tour.page();
    let time = ui.input(|input| input.time as f32);
    let (title, blurb) = headline(app, page);

    // The outgoing title drifts away while the new one fades in.
    if let Some(from) = outgoing
        && eased < 1.0
    {
        let drift = 24.0 * eased;
        let ghost = ui.painter().with_clip_rect(rect);
        let galley = ghost.layout_no_wrap(
            headline(app, from).0,
            egui::FontId::proportional(TITLE_SIZE),
            theme.ink.gamma_multiply(1.0 - eased),
        );
        let at = egui::pos2(
            rect.left() + if forward { -drift } else { drift },
            rect.top() + slack(from) + 17.0 - galley.rect.height() / 2.0,
        );
        ghost.galley(at, galley, theme.ink);
    }

    let mut column = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(format!("walkthrough-body-{}", page.index()))
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    column.spacing_mut().item_spacing.y = 8.0;

    // Title and blurb arrive with the page: a short rise under a fade.
    let alpha = if outgoing.is_some() { eased } else { 1.0 };
    column.add_space(slack(page) + 10.0 * (1.0 - alpha));
    column.add(egui::Label::new(
        egui::RichText::new(title)
            .size(TITLE_SIZE)
            .color(theme.ink.gamma_multiply(alpha)),
    ));
    column.add(
        egui::Label::new(
            egui::RichText::new(blurb)
                .size(14.0)
                .color(theme.muted.gamma_multiply(alpha)),
        )
        .wrap(),
    );
    column.add_space(4.0);

    match page {
        Page::Welcome => welcome_cards(&mut column, theme),
        Page::HowItWorks => beats(&mut column, theme, time),
        Page::Model => model(app, &mut column, theme),
        Page::Microphone => microphone(app, &mut column, theme),
        Page::Shortcut => shortcut(app, &mut column, theme),
        Page::Ready => ready(app, &mut column, theme),
    }
}

/// What a page says above its controls. The last page depends on the
/// checks: it only claims to be ready when everything passed, and when
/// typing needs a hand its blurb says so instead of adding a line.
fn headline(app: &App, page: Page) -> (String, String) {
    if page != Page::Ready {
        return (page.title().to_owned(), page.blurb().to_owned());
    }
    let checks = readiness(app);
    if checks.iter().all(|check| check.status == Status::Ready) {
        return (
            "Ready to go".to_owned(),
            "Everything is set up. You can change any of this later in Settings.".to_owned(),
        );
    }
    let blurb = if checks[3].copies_fix && checks[3].status == Status::Missing {
        FIX_NOTE
    } else {
        "Here is where your first install stands. Fix a line now, or later in Settings."
    };
    ("Almost there".to_owned(), blurb.to_owned())
}

/// Extra air above the title on pages with few controls, so their text
/// block sits between stage and footer instead of hugging the stage.
fn slack(page: Page) -> f32 {
    match page {
        Page::Welcome => 40.0,
        Page::HowItWorks => 58.0,
        Page::Microphone => 40.0,
        _ => 0.0,
    }
}

/// Three things worth knowing, as one row of small cards.
fn welcome_cards(ui: &mut egui::Ui, theme: &Theme) {
    let (row, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), egui::Sense::hover());
    let width = (row.width() - 2.0 * CONTROL_GAP) / 3.0;
    let facts = [
        (Glyph::Chip, "On-device"),
        (Glyph::Offline, "Works offline"),
        (Glyph::Cursor, "Types anywhere"),
    ];
    for (index, (glyph, label)) in facts.into_iter().enumerate() {
        let card = egui::Rect::from_min_size(
            row.min + egui::vec2(index as f32 * (width + CONTROL_GAP), 0.0),
            egui::vec2(width, row.height()),
        );
        ui.painter().rect(
            card,
            8.0,
            theme.card,
            egui::Stroke::new(1.0, theme.line_subtle),
            egui::StrokeKind::Inside,
        );
        glyph.paint(
            ui.painter(),
            egui::pos2(card.left() + 24.0, card.center().y),
            theme,
        );
        ui.painter().text(
            egui::pos2(card.left() + 42.0, card.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(12.5),
            theme.ink,
        );
    }
}

/// Small line icons for the welcome cards, painted so they match the rest
/// of the chrome.
#[derive(Clone, Copy)]
enum Glyph {
    /// A processor: the work happens here.
    Chip,
    /// A signal with a slash through it: nothing is sent.
    Offline,
    /// A text cursor in a line of text.
    Cursor,
}

impl Glyph {
    fn paint(self, painter: &egui::Painter, center: Pos2, theme: &Theme) {
        let stroke = egui::Stroke::new(1.4, theme.accent);
        match self {
            Glyph::Chip => {
                painter.rect_stroke(
                    egui::Rect::from_center_size(center, egui::vec2(11.0, 11.0)),
                    2.5,
                    stroke,
                    egui::StrokeKind::Inside,
                );
                // Pins: three along the top and bottom, two on each side.
                for offset in [-3.0, 0.0, 3.0] {
                    painter.vline(center.x + offset, center.y - 8.5..=center.y - 5.5, stroke);
                    painter.vline(center.x + offset, center.y + 5.5..=center.y + 8.5, stroke);
                }
                for across in [-8.5, 8.5] {
                    painter.hline(
                        center.x + across - 3.0..=center.x + across,
                        center.y - 3.0,
                        stroke,
                    );
                    painter.hline(
                        center.x + across - 3.0..=center.x + across,
                        center.y + 3.0,
                        stroke,
                    );
                }
                painter.circle_filled(center, 1.5, theme.accent);
            }
            Glyph::Offline => {
                let base = center + egui::vec2(0.0, 6.0);
                for reach in [3.5, 7.5] {
                    let points = (0..=12)
                        .map(|step| {
                            let angle = -0.85 + 1.7 * step as f32 / 12.0;
                            // The y offset points up (egui's y grows
                            // downward): the arcs nest above their dot,
                            // like every offline/signal glyph.
                            base + egui::vec2(angle.sin(), -angle.cos()) * reach
                        })
                        .collect();
                    painter.add(egui::Shape::line(points, stroke));
                }
                painter.circle_filled(base, 1.5, theme.accent);
                painter.line_segment(
                    [
                        center + egui::vec2(-9.0, -8.0),
                        center + egui::vec2(9.0, 8.0),
                    ],
                    egui::Stroke::new(1.4, theme.danger),
                );
            }
            Glyph::Cursor => {
                // A caret mid-sentence: the lines of text lead, the beam
                // ends the row where the next word lands.
                let top = center + egui::vec2(3.0, -9.0);
                let bottom = center + egui::vec2(3.0, 9.0);
                painter.line_segment([top, bottom], stroke);
                for at in [top, bottom] {
                    painter.line_segment(
                        [at - egui::vec2(3.0, 0.0), at + egui::vec2(3.0, 0.0)],
                        stroke,
                    );
                }
                for down in [-3.0, 3.0] {
                    painter.hline(center.x - 9.0..=center.x - 3.0, center.y + down, stroke);
                }
            }
        }
    }
}

/// The demo's three beats, each lit while it is on the stage.
fn beats(ui: &mut egui::Ui, theme: &Theme, time: f32) {
    let (current, done) = stage::beat_pill_state(time);
    let (row, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::hover());
    let width = (row.width() - 2.0 * CONTROL_GAP) / 3.0;
    for (index, (caption, _)) in HOW_STEPS.iter().enumerate() {
        let beat = egui::Rect::from_min_size(
            row.min + egui::vec2(index as f32 * (width + CONTROL_GAP), 0.0),
            egui::vec2(width, row.height()),
        );
        stage::beat_pill(
            ui.painter(),
            theme,
            beat,
            index,
            caption,
            index == current,
            done[index],
        );
    }
}

// --- Model ---------------------------------------------------------------

/// Language chips, the three sizes, and the download itself.
fn model(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    let languages = app.tour.languages;
    let current = app.tour.tier;

    widgets::control_row(ui, CONTROL_HEIGHT, |ui| {
        let chip = (ui.available_width() - CONTROL_GAP) / 2.0;
        for option in [Languages::English, Languages::Many] {
            if widgets::tab_button(
                ui,
                theme,
                option.label(),
                chip,
                CONTROL_HEIGHT,
                languages == option,
            )
            .clicked()
            {
                app.tour.languages = option;
            }
        }
    });

    widgets::control_row(ui, 60.0, |ui| {
        let third = (ui.available_width() - 2.0 * CONTROL_GAP) / 3.0;
        for tier in Tier::ALL {
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(third, 60.0), egui::Sense::click());
            tier_card(ui, theme, rect, &response, tier, languages, tier == current);
            if response.clicked() {
                app.tour.tier = tier;
                app.tour.glance_at(rect.center());
            }
        }
    });

    ui.add_space(2.0);
    let index = chosen_index(&app.tour);
    let state = download_state(app, index);
    let installed = is_installed(app, index);
    widgets::control_row(ui, CONTROL_HEIGHT, |ui| {
        let width = ui.available_width();
        match state {
            // The row becomes a readout: how far, how fast, and a way out.
            DownloadState::Progress { done, total, speed } => {
                let cancel_width = 76.0;
                let (track, _) = ui.allocate_exact_size(
                    egui::vec2(width - cancel_width - CONTROL_GAP, CONTROL_HEIGHT),
                    egui::Sense::hover(),
                );
                let fraction = (done as f32 / total.max(1) as f32).clamp(0.0, 1.0);
                ui.painter().rect(
                    track,
                    8.0,
                    theme.surface,
                    egui::Stroke::new(1.0, theme.line),
                    egui::StrokeKind::Inside,
                );
                let reach = egui::Rect::from_min_size(
                    track.min,
                    egui::vec2((track.width() * fraction).max(16.0), track.height()),
                )
                .intersect(track);
                ui.painter().rect(
                    reach,
                    8.0,
                    theme.surface.lerp_to_gamma(theme.accent, 0.24),
                    egui::Stroke::NONE,
                    egui::StrokeKind::Inside,
                );
                ui.painter().text(
                    track.center(),
                    egui::Align2::CENTER_CENTER,
                    format!(
                        "{}%   {} / {}   {:.1} MB/s",
                        (fraction * 100.0) as u32,
                        avoxado_models::human_bytes(done),
                        avoxado_models::human_bytes(total),
                        speed
                    ),
                    egui::FontId::monospace(11.0),
                    theme.ink,
                );
                if widgets::chrome_button(
                    ui,
                    theme,
                    "Cancel",
                    egui::vec2(cancel_width, CONTROL_HEIGHT),
                    true,
                )
                .clicked()
                {
                    app.downloads.cancel(index);
                }
            }
            _ if installed || matches!(state, DownloadState::Done) => {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, CONTROL_HEIGHT), egui::Sense::hover());
                ui.painter().rect(
                    rect,
                    8.0,
                    theme.success_bg,
                    egui::Stroke::new(1.0, theme.success_stroke),
                    egui::StrokeKind::Inside,
                );
                widgets::paint_check(
                    ui.painter(),
                    egui::pos2(rect.left() + 18.0, rect.center().y),
                    theme.success,
                );
                ui.painter().text(
                    egui::pos2(rect.left() + 32.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    "Installed. Press Next to continue.",
                    egui::FontId::proportional(13.0),
                    theme.success,
                );
            }
            DownloadState::Verifying => {
                widgets::action_button(
                    ui,
                    theme,
                    "Checking the source",
                    egui::vec2(width, CONTROL_HEIGHT),
                    ButtonTone::Accent,
                    false,
                );
            }
            _ => {
                let retry = matches!(state, DownloadState::Failed(_));
                let label = if retry {
                    "Try the download again".to_owned()
                } else {
                    format!(
                        "Download  ({})",
                        entry_for(current, languages).map_or("", |entry| entry.size_tag.as_str())
                    )
                };
                if widgets::action_button(
                    ui,
                    theme,
                    &label,
                    egui::vec2(width, CONTROL_HEIGHT),
                    ButtonTone::Accent,
                    true,
                )
                .clicked()
                {
                    app.downloads.request(index);
                }
            }
        }
    });

    // A failure says why, without pushing the layout around.
    if let DownloadState::Failed(reason) = &state
        && reason != crate::catalog::CANCELLED
    {
        ui.add_space(-4.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(reason.as_str())
                    .size(12.0)
                    .color(theme.danger),
            )
            .truncate(),
        )
        .on_hover_text(reason.as_str());
    }
}

/// The chosen model's entry in the catalog.
fn entry_for(tier: Tier, languages: Languages) -> Option<&'static crate::catalog::CatalogEntry> {
    let id = tier.catalog_id(languages);
    CATALOG
        .iter()
        .find(|entry| entry.id == id && entry.role == Role::Asr)
}

/// Whether a catalog entry is on disk already.
fn is_installed(app: &App, index: usize) -> bool {
    let id = CATALOG.get(index).map(|entry| entry.id.as_str());
    app.models
        .iter()
        .any(|record| Some(record.name.as_str()) == id)
}

/// The download state of a catalog entry.
fn download_state(app: &App, index: usize) -> DownloadState {
    app.download_states
        .lock()
        .ok()
        .and_then(|states| states.get(index).cloned())
        .unwrap_or(DownloadState::Idle)
}

/// One of the three sizes: a radio light, a name, and what it costs.
#[allow(clippy::too_many_arguments)]
fn tier_card(
    ui: &mut egui::Ui,
    theme: &Theme,
    rect: egui::Rect,
    response: &egui::Response,
    tier: Tier,
    languages: Languages,
    selected: bool,
) {
    let (fill, border) = if response.is_pointer_button_down_on() {
        (theme.surface.lerp_to_gamma(theme.bg, 0.42), theme.accent)
    } else if selected {
        (
            theme.surface.lerp_to_gamma(theme.accent, 0.10),
            theme.accent,
        )
    } else if response.hovered() {
        (theme.surface_hover, theme.accent)
    } else {
        (theme.card, theme.line)
    };
    ui.painter().rect(
        rect,
        8.0,
        fill,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );

    let light = egui::pos2(rect.left() + 15.0, rect.top() + 16.0);
    ui.painter().circle_stroke(
        light,
        4.0,
        egui::Stroke::new(1.0, if selected { theme.accent } else { theme.line }),
    );
    if selected {
        ui.painter().circle_filled(light, 2.2, theme.accent);
    }
    let painter = ui.painter();
    painter.text(
        egui::pos2(rect.left() + 27.0, rect.top() + 16.0),
        egui::Align2::LEFT_CENTER,
        tier.label(),
        egui::FontId::proportional(12.5),
        theme.ink,
    );
    let Some(entry) = entry_for(tier, languages) else {
        return;
    };
    painter.text(
        egui::pos2(rect.left() + 14.0, rect.top() + 33.0),
        egui::Align2::LEFT_CENTER,
        short_name(entry),
        egui::FontId::proportional(10.5),
        theme.muted,
    );
    painter.text(
        egui::pos2(rect.left() + 14.0, rect.top() + 49.0),
        egui::Align2::LEFT_CENTER,
        format!("{}  {}", entry.size_tag, entry.latency_hint),
        egui::FontId::monospace(10.5),
        if selected {
            theme::CYBER_CYAN
        } else {
            theme.muted
        },
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            response.enabled(),
            selected,
            tier.label(),
        )
    });
    response.clone().on_hover_text(tier.note());
}

/// The catalog name without the family prefix: "Base English".
fn short_name(entry: &crate::catalog::CatalogEntry) -> &str {
    entry.name.strip_prefix("Whisper ").unwrap_or(&entry.name)
}

// --- Microphone ----------------------------------------------------------

/// Amber for "quiet so far": the yellow traffic dot's color.
const AMBER: egui::Color32 = egui::Color32::from_rgb(0xF5, 0x9E, 0x0B);

/// The input picker the Audio settings use, then what the meter says.
fn microphone(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    audio_settings::mic_picker_row(app, ui, theme);
    ui.add_space(4.0);
    let (status, color, hint) = mic_status(app, theme);
    let level = app.probe_level.clamp(0.0, 1.0);
    widgets::control_row(ui, 20.0, |ui| {
        let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
        ui.painter().circle_filled(dot.center(), 4.0, color);
        let label = ui
            .add(egui::Label::new(egui::RichText::new(status).size(12.5).color(color)).truncate());
        if let Some(hint) = hint {
            label.on_hover_text(hint);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let decibels = (20.0 * level.max(0.001).log10()).max(-60.0);
            ui.add(egui::Label::new(
                egui::RichText::new(format!("{decibels:5.1} dBFS"))
                    .size(12.0)
                    .monospace()
                    .color(color),
            ));
        });
    });
}

/// What the microphone page should say about the input right now.
fn mic_status(app: &App, theme: &Theme) -> (String, egui::Color32, Option<String>) {
    if let Some(error) = &app.probe_error {
        return (
            "Could not open the microphone. Pick another device or rescan.".to_owned(),
            theme.danger,
            Some(error.clone()),
        );
    }
    if app.tour.heard_voice {
        return (
            "Loud and clear. This microphone works.".to_owned(),
            theme.success,
            None,
        );
    }
    if app.state != SessionState::Idle {
        (
            "Meter paused during dictation.".to_owned(),
            theme.muted,
            None,
        )
    } else if app.settings_probe.is_none() {
        ("Waiting for the microphone.".to_owned(), theme.muted, None)
    } else if app.probe_receiving_audio() {
        (
            "That is quiet so far. Check mute or input volume.".to_owned(),
            AMBER,
            None,
        )
    } else {
        ("Listening. Say a few words.".to_owned(), theme.muted, None)
    }
}

// --- Shortcut ------------------------------------------------------------

/// One card per trigger mode. Picking one applies it on the spot, exactly
/// as the Settings screen's Apply button does.
fn shortcut(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    let active = app.active_trigger.clone();
    let modes = [
        (
            TriggerMode::Toggle,
            "Toggle",
            "Press once to start, press again to stop.",
            active.toggle_key.trim().to_uppercase(),
        ),
        (
            TriggerMode::Hold,
            "Hold to talk",
            "Keep the key pressed while you speak.",
            pretty_trigger_key(&active.key).to_uppercase(),
        ),
    ];
    for (mode, title, detail, key) in &modes {
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 54.0), egui::Sense::click());
        option_row(
            ui,
            theme,
            rect,
            &response,
            title,
            detail,
            key,
            active.mode == *mode,
        );
        if !response.clicked() {
            continue;
        }
        // Applying the mode already in use is what registers its shortcut
        // with the desktop, so the active card is a real choice too.
        app.trigger_draft = active.clone();
        app.trigger_draft.mode = *mode;
        let outcome = app.apply_trigger();
        app.trigger_status = Some(match &outcome {
            Ok(message) => (true, message.clone()),
            Err(error) => (false, plain(error)),
        });
        app.tour.shortcut_confirmed = outcome.is_ok() && app.active_trigger.mode == *mode;
    }
    ui.add_space(2.0);

    // The outcome: a failure, or how the trigger now stands.
    let (message, ok) = trigger_summary(app);
    let color = if ok { theme.muted } else { theme.danger };
    ui.add(
        egui::Label::new(
            egui::RichText::new(message.as_str())
                .size(12.5)
                .color(color),
        )
        .truncate(),
    )
    .on_hover_text(message);
}

/// What the shortcut page says under the two choices: the error if the
/// last choice failed, otherwise whether the trigger is actually set up.
fn trigger_summary(app: &App) -> (String, bool) {
    if let Some((false, error)) = &app.trigger_status {
        return (error.clone(), false);
    }
    let trigger = &app.active_trigger;
    match trigger.mode {
        // Hold is set up as soon as a key source exists; the hotkey status
        // says whether that is anywhere or only while Avoxado is in front.
        TriggerMode::Hold => (app.trigger_note.clone(), true),
        TriggerMode::Toggle => match shortcut_state(app) {
            Shortcut::Unset(detail) => (format!("{detail}. Choose a trigger to set it up."), true),
            Shortcut::Ready(_) | Shortcut::Limited(_) => (
                format!(
                    "Press {} to start and stop a recording.",
                    trigger.toggle_key.trim()
                ),
                true,
            ),
        },
    }
}

/// An error's own words. The shared error type prefixes this variant with
/// its name, which reads like a diagnosis and is no help on screen.
pub(crate) fn plain(error: &avoxado_core::Error) -> String {
    match error {
        avoxado_core::Error::Model(message) => message.clone(),
        other => other.to_string(),
    }
}

/// A full-width choice: a radio light, a name with a line of detail, and
/// the key it uses in a small pill.
#[allow(clippy::too_many_arguments)]
fn option_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    rect: egui::Rect,
    response: &egui::Response,
    title: &str,
    detail: &str,
    key: &str,
    selected: bool,
) {
    let (fill, border) = choice_colors(theme, response, selected);
    ui.painter().rect(
        rect,
        8.0,
        fill,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    let radio = egui::pos2(rect.left() + 20.0, rect.center().y);
    ui.painter().circle_stroke(
        radio,
        6.0,
        egui::Stroke::new(1.2, if selected { theme.accent } else { theme.line }),
    );
    if selected {
        ui.painter().circle_filled(radio, 3.2, theme.accent);
    }
    let painter = ui.painter();
    painter.text(
        egui::pos2(rect.left() + 38.0, rect.top() + 19.0),
        egui::Align2::LEFT_CENTER,
        title,
        egui::FontId::proportional(13.5),
        theme.ink,
    );
    painter.text(
        egui::pos2(rect.left() + 38.0, rect.top() + 38.0),
        egui::Align2::LEFT_CENTER,
        detail,
        egui::FontId::proportional(12.0),
        theme.muted,
    );
    let ink = if selected { theme.accent } else { theme.muted };
    let galley = painter.layout_no_wrap(key.to_owned(), egui::FontId::monospace(11.5), ink);
    let size = galley.rect.size() + egui::vec2(20.0, 10.0);
    let pill = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 16.0 - size.x / 2.0, rect.center().y),
        size,
    );
    painter.rect(
        pill,
        6.0,
        theme.bg,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        egui::pos2(
            pill.left() + 10.0,
            pill.center().y - galley.rect.height() / 2.0,
        ),
        galley,
        ink,
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            response.enabled(),
            selected,
            title,
        )
    });
    response.clone().on_hover_text(format!("Use {title}"));
}

/// Surface and border of a selectable card in its current state. The same
/// states the app's buttons use, so nothing wobbles on hover.
fn choice_colors(
    theme: &Theme,
    response: &egui::Response,
    selected: bool,
) -> (egui::Color32, egui::Color32) {
    if response.is_pointer_button_down_on() {
        (theme.surface.lerp_to_gamma(theme.bg, 0.42), theme.accent)
    } else if selected {
        (
            theme.surface.lerp_to_gamma(theme.accent, 0.10),
            theme.accent,
        )
    } else if response.hovered() {
        (theme.surface_hover, theme.accent)
    } else {
        (theme.card, theme.line)
    }
}

// --- Ready ---------------------------------------------------------------

/// Height of one checklist row.
const ROW_HEIGHT: f32 = 26.0;

/// Where the install stands, each line with its fix one click away, then
/// the box that decides whether the walkthrough comes back.
fn ready(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    let checks = readiness(app);

    let (card, _) = ui.allocate_exact_size(
        egui::vec2(
            ui.available_width(),
            checks.len() as f32 * ROW_HEIGHT + 20.0,
        ),
        egui::Sense::hover(),
    );
    ui.painter().rect(
        card,
        10.0,
        theme.surface,
        egui::Stroke::new(1.0, theme.line),
        egui::StrokeKind::Inside,
    );
    for (index, check) in checks.iter().enumerate() {
        let top = card.top() + 10.0 + index as f32 * ROW_HEIGHT;
        let row = egui::Rect::from_min_max(
            egui::pos2(card.left() + 14.0, top),
            egui::pos2(card.right() - 14.0, top + ROW_HEIGHT),
        );
        let (color, on) = match check.status {
            Status::Ready => (theme.success, 1.0),
            Status::Limited => (AMBER, 0.55),
            Status::Missing => (theme.danger, 0.30),
        };
        stage::lamp(
            ui.painter(),
            egui::pos2(row.left() + 6.0, row.center().y),
            5.0,
            color,
            on,
        );
        ui.painter().text(
            egui::pos2(row.left() + 20.0, row.center().y),
            egui::Align2::LEFT_CENTER,
            check.label.to_uppercase(),
            egui::FontId::proportional(10.0),
            theme.accent,
        );
        // "Copy fix" where the fix is a command, "Go back" where it is a page.
        let action = if check.copies_fix {
            Some("Copy fix")
        } else {
            check.fix.map(|_| "Go back")
        };
        let action_width = 76.0;
        let detail = egui::Rect::from_min_max(
            egui::pos2(row.left() + 128.0, row.top()),
            egui::pos2(row.right() - action_width - 8.0, row.bottom()),
        );
        ui.painter().with_clip_rect(detail).text(
            egui::pos2(detail.left(), row.center().y),
            egui::Align2::LEFT_CENTER,
            &check.detail,
            egui::FontId::proportional(12.5),
            theme.muted,
        );
        let Some(label) = action else {
            continue;
        };
        let button = egui::Rect::from_min_max(
            egui::pos2(row.right() - action_width, row.center().y - 11.0),
            egui::pos2(row.right(), row.center().y + 11.0),
        );
        let response = ui.interact(
            button,
            ui.id().with(("walkthrough-fix", index)),
            egui::Sense::click(),
        );
        let ink = widgets::button_frame(ui, theme, &response, ButtonTone::Neutral);
        ui.painter().text(
            button.center(),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(11.5),
            ink,
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        if check.copies_fix {
            response.clone().on_hover_text(format!(
                "{FIX_NOTE} Then log out and back in. The command needs an administrator password."
            ));
        }
        if response.clicked() {
            if check.copies_fix {
                app.copy_typing_fix();
            } else if let Some(target) = check.fix {
                app.tour.go(target);
            }
        }
    }
    ui.add_space(10.0);

    // The one decision the last page asks for.
    ui.add(egui::Checkbox::new(
        &mut app.tour.hide_next_time,
        egui::RichText::new("Do not show this on launch")
            .size(13.5)
            .color(theme.ink),
    ))
    .on_hover_text("You can turn the walkthrough back on in Settings.");
}

/// Why typing into other apps may need a hand, in one sentence.
const FIX_NOTE: &str = "Avoxado needs the keyboard device to type into other apps. Until then you can dictate here and copy the text.";

/// The one-time command that grants the logged-in user the keyboard device.
const FIX_COMMAND: &str = "echo 'KERNEL==\"uinput\", TAG+=\"uaccess\"' | sudo tee /etc/udev/rules.d/60-avoxado.rules && sudo udevadm control --reload";

/// The command behind "Copy fix".
pub(crate) fn typing_fix_command() -> &'static str {
    FIX_COMMAND
}

// --- Footer --------------------------------------------------------------

/// Width of the forward button, which also carries the longest labels.
const NEXT_WIDTH: f32 = 148.0;
/// Width of the back button.
const BACK_WIDTH: f32 = 88.0;

/// Back on the left, Next on the right, and the page lights between them.
pub(super) fn footer(app: &mut App, ui: &mut egui::Ui, theme: &Theme, rect: egui::Rect) {
    let page = app.tour.page();
    // The light sweep after "Get started" owns the screen until it ends.
    let busy = app.tour.sweep.is_some();
    let back_rect = egui::Rect::from_min_size(rect.min, egui::vec2(BACK_WIDTH, rect.height()));
    let next_rect =
        egui::Rect::from_min_max(egui::pos2(rect.right() - NEXT_WIDTH, rect.top()), rect.max);

    let mut back = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("walkthrough-back")
            .max_rect(back_rect),
    );
    let paused = busy || app.tour.confirm_model.is_some();
    let back = widgets::action_button(
        &mut back,
        theme,
        "Back",
        back_rect.size(),
        ButtonTone::Neutral,
        page.before().is_some() && !paused,
    );
    let mut next = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("walkthrough-next")
            .max_rect(next_rect),
    );
    let label = match page {
        Page::Welcome => "Start setup",
        Page::Ready => "Get started",
        _ => "Next",
    };
    let next = widgets::action_button(
        &mut next,
        theme,
        label,
        next_rect.size(),
        ButtonTone::Accent,
        !paused,
    );
    if back.clicked() && app.tour.confirm_model.is_none() {
        app.tour.back();
    }
    if next.clicked() && app.tour.confirm_model.is_none() {
        // Leaving the model page, or the walkthrough itself, without a
        // model asks first. The modal carries out whichever control was
        // interrupted when the user answers.
        let target = page.after().unwrap_or(Page::Ready);
        if super::should_confirm(app, page, target) {
            app.tour.confirm_model = Some(if page == Page::Ready {
                super::Pending::Finish
            } else {
                super::Pending::Go(target)
            });
        } else if page == Page::Ready {
            app.tour.sweep = Some(Instant::now());
        } else {
            app.tour.forward();
        }
    }

    let between = egui::Rect::from_min_max(
        egui::pos2(back_rect.right() + CONTROL_GAP, rect.top()),
        egui::pos2(next_rect.left() - CONTROL_GAP, rect.bottom()),
    );
    page_lights(app, ui, theme, between);
}

/// One light per page; the current one is lit, and each jumps to its page.
fn page_lights(app: &mut App, ui: &mut egui::Ui, theme: &Theme, rect: egui::Rect) {
    const SEGMENT: f32 = 22.0;
    const PITCH: f32 = 28.0;
    let pages = Page::ALL.len();
    let start = rect.center().x - (SEGMENT + (pages as f32 - 1.0) * PITCH) / 2.0;
    let current = app.tour.page().index();
    let mut jump = None;
    for (index, page) in Page::ALL.into_iter().enumerate() {
        let segment = egui::Rect::from_center_size(
            egui::pos2(
                start + SEGMENT / 2.0 + index as f32 * PITCH,
                rect.center().y,
            ),
            egui::vec2(SEGMENT, 4.0),
        );
        let hit = egui::Rect::from_center_size(segment.center(), egui::vec2(PITCH, 20.0));
        let response = ui.interact(
            hit,
            ui.id().with(("walkthrough-page-light", index)),
            egui::Sense::click(),
        );
        let fill = if index == current {
            theme.accent
        } else if response.hovered() {
            theme.accent.gamma_multiply(0.5)
        } else {
            theme.line
        };
        ui.painter().rect_filled(segment, 2.0, fill);
        let response = response.on_hover_text(page.title());
        if response.clicked() {
            jump = Some(page);
        }
    }
    if let Some(page) = jump {
        // A light jump skips pages just like Next does, so it meets the
        // same download question; Continue lands on the clicked page.
        if super::should_confirm(app, app.tour.page(), page) {
            app.tour.confirm_model = Some(super::Pending::Go(page));
        } else {
            app.tour.go(page);
        }
    }
}
