// SPDX-License-Identifier: AGPL-3.0-or-later
//! The painted stage: one illustration per page, drawn from a [`Live`]
//! snapshot. Nothing here touches the app, so the carousel can paint the
//! page it is leaving and the page it is entering in the same frame.

use std::f32::consts::TAU;

use eframe::egui;
use egui::Pos2;

use super::super::brand::SKIN;
use super::super::fade_ease;
use super::super::mascot::{self, Mood};
use super::super::theme::{self, Theme};
use super::super::widgets;
use super::{DownloadStage, Live, Page, Props, Status, Tier, speech, synthetic_peaks};
use crate::catalog::CatalogEntry;
use avoxado_audio::WAVEFORM_BARS;

/// Inner margin every stage keeps from its card edge.
const INSET: f32 = 22.0;
/// Shown in a corner of the first page.
const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));

/// Where the mascot stands on a page, if it is on stage.
pub(super) fn mascot_spot(page: Page, stage: egui::Rect) -> Option<(Pos2, f32)> {
    let center = stage.center();
    Some(match page {
        Page::Welcome => (egui::pos2(center.x, center.y + 14.0), 58.0),
        Page::Model => (egui::pos2(center.x, center.y + 8.0), 34.0),
        Page::Microphone => (egui::pos2(center.x, center.y + 10.0), 40.0),
        // Standing on the key.
        Page::Shortcut => (egui::pos2(stage.left() + 140.0, stage.top() + 84.0), 26.0),
        Page::Ready => (
            egui::pos2(stage.right() - 70.0, stage.bottom() - 74.0),
            34.0,
        ),
        Page::HowItWorks => (egui::pos2(stage.right() - 65.0, stage.top() + 70.0), 26.0),
    })
}

/// The mascot's spot on a page that shows one.
fn mascot_center(page: Page, stage: egui::Rect) -> (Pos2, f32) {
    mascot_spot(page, stage).unwrap_or((stage.center(), 40.0))
}

/// Paint one page's stage inside `rect`.
pub(super) fn paint(
    ui: &egui::Ui,
    theme: &Theme,
    live: &Live,
    page: Page,
    rect: egui::Rect,
    props: &Props,
) {
    let painter = ui.painter().with_clip_rect(rect);
    card(&painter, rect, theme);
    match page {
        Page::Welcome => welcome(&painter, theme, live, rect),
        Page::HowItWorks => how_it_works(&painter, theme, live, rect),
        Page::Model => model(&painter, theme, live, rect, props.entry, props.tier),
        Page::Microphone => microphone(&painter, theme, live, rect),
        Page::Shortcut => shortcut_stage(
            &painter,
            theme,
            live,
            rect,
            props
                .shortcut
                .as_ref()
                .map(|(key, hold)| (key.as_str(), *hold)),
        ),
        Page::Ready => ready(&painter, theme, live, rect),
    }
}

fn welcome(painter: &egui::Painter, theme: &Theme, live: &Live, rect: egui::Rect) {
    let (center, radius) = mascot_center(Page::Welcome, rect);
    // A slow pulse, like something about to listen.
    let phase = live.time.rem_euclid(3.2) / 3.2;
    painter.circle_stroke(
        center,
        radius * (1.30 + 0.62 * phase),
        egui::Stroke::new(1.0, theme.accent.gamma_multiply(0.38 * (1.0 - phase))),
    );
    painter.circle_stroke(
        center,
        radius * 1.30,
        egui::Stroke::new(1.0, theme.line_subtle),
    );
    corner_label(painter, rect, theme, "ON-DEVICE DICTATION", Place::TopLeft);
    corner_label(painter, rect, theme, VERSION, Place::BottomRight);
    avo(
        painter,
        theme,
        live,
        center,
        radius,
        None,
        theme::CYBER_CYAN,
    );
    bubble(painter, theme, live, rect, center, radius, 1.0);
}

// --- How it works --------------------------------------------------------

/// The three beats of the demo, with the second each one starts.
pub(super) const HOW_STEPS: [(&str, f32); 3] = [
    ("Press your shortcut", 0.0),
    ("Speak", 0.85),
    ("Press once more", 4.3),
];
/// Seconds one run of the demo takes.
const HOW_LONG: f32 = 7.0;
/// What the demo types.
const HOW_LINE: &str = "Avoxado types what I say, right into this note.";

/// One frame of the scripted demo.
struct Demo {
    /// 0 up .. 1 fully pressed.
    pressed: f32,
    recording: bool,
    /// 0..1 through the recording.
    progress: f32,
    /// 0..1 of the line that has been typed.
    typed: f32,
    beat: usize,
}

/// A key tap centred 80 ms after `at`.
fn tap(time: f32, at: f32) -> f32 {
    (1.0 - ((time - at) - 0.08).abs() / 0.08).clamp(0.0, 1.0)
}

/// Press, speak, press once more, watch it type. Loops every [`HOW_LONG`] seconds.
fn demo(time: f32) -> Demo {
    let recording = (HOW_STEPS[1].1..HOW_STEPS[2].1).contains(&time);
    let beat = HOW_STEPS
        .iter()
        .rposition(|(_, starts)| time >= *starts)
        .unwrap_or(0);
    Demo {
        pressed: tap(time, 0.6).max(tap(time, HOW_STEPS[2].1)),
        recording,
        progress: if recording {
            (time - HOW_STEPS[1].1) / (HOW_STEPS[2].1 - HOW_STEPS[1].1)
        } else if beat == 2 {
            1.0
        } else {
            0.0
        },
        typed: if beat == 2 {
            ((time - HOW_STEPS[2].1 - 0.2) / 2.2).clamp(0.0, 1.0)
        } else {
            0.0
        },
        beat,
    }
}

fn how_it_works(painter: &egui::Painter, theme: &Theme, live: &Live, rect: egui::Rect) {
    let demo = demo(live.time.rem_euclid(HOW_LONG));
    let origin = rect.min;
    corner_label(painter, rect, theme, "HOW IT WORKS", Place::TopLeft);

    // The flow reads right to left, like the pipeline it is: the shortcut
    // starts the floating bar, and the bar feeds the note.
    let note = egui::Rect::from_min_max(
        origin + egui::vec2(INSET, 40.0),
        origin + egui::vec2(192.0, 224.0),
    );
    let bar = egui::Rect::from_min_max(
        origin + egui::vec2(226.0, 127.0),
        origin + egui::vec2(386.0, 173.0),
    );
    let key = egui::Rect::from_min_max(
        origin + egui::vec2(420.0, 108.0),
        origin + egui::vec2(rect.width() - INSET, 192.0),
    );
    let typed: String = HOW_LINE
        .chars()
        .take((demo.typed * HOW_LINE.chars().count() as f32) as usize)
        .collect();
    document(
        painter,
        theme,
        note,
        &typed,
        demo.beat == 2 && live.time.rem_euclid(1.0) < 0.6,
    );
    floating_bar(painter, theme, bar, live.time, &demo);
    keycap(painter, theme, key, "HOTKEY", demo.pressed);
    // The mascot rides the key.
    let (center, radius) = mascot_center(Page::HowItWorks, rect);
    let led = if demo.recording {
        theme::CYBER_PINK
    } else {
        theme::CYBER_CYAN
    };
    avo(
        painter,
        theme,
        live,
        center + egui::vec2(0.0, KEY_TRAVEL * demo.pressed),
        radius,
        None,
        led,
    );
    bubble(painter, theme, live, rect, center, radius, -1.0);
    let lane = origin + egui::vec2(0.0, 150.0);
    // The key lights its wire as it goes down; the bar carries the words.
    wire(
        painter,
        theme,
        egui::pos2(bar.right() + 4.0, lane.y),
        egui::pos2(key.left() - 4.0, lane.y),
        demo.pressed > 0.0,
        live.time,
    );
    wire(
        painter,
        theme,
        egui::pos2(note.right() + 4.0, lane.y),
        egui::pos2(bar.left() - 4.0, lane.y),
        demo.recording,
        live.time,
    );
}

/// The demo at a moment in time, for the text block's beat pills.
pub(super) fn beat_pill_state(time: f32) -> (usize, [bool; 3]) {
    let demo = demo(time.rem_euclid(HOW_LONG));
    let done = [false, demo.beat > 1, demo.beat > 2];
    (demo.beat, done)
}

/// One beat of the demo: a number, a caption, and whether it is current.
pub(super) fn beat_pill(
    painter: &egui::Painter,
    theme: &Theme,
    rect: egui::Rect,
    index: usize,
    caption: &str,
    current: bool,
    done: bool,
) {
    let (fill, border, ink) = if current {
        (
            theme.surface.lerp_to_gamma(theme.accent, 0.13),
            theme.accent,
            theme.ink,
        )
    } else if done {
        (theme.surface, theme.line, theme.muted)
    } else {
        (theme.surface, theme.line_subtle, theme.ink_dim)
    };
    painter.rect(
        rect,
        8.0,
        fill,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    let number = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 17.0, rect.center().y),
        egui::vec2(18.0, 18.0),
    );
    // Current: filled. Done: outlined in success. Ahead: barely there.
    let (number_fill, number_stroke, number_ink) = if current {
        (theme.accent, egui::Stroke::NONE, theme.bg)
    } else if done {
        (
            egui::Color32::TRANSPARENT,
            egui::Stroke::new(1.0, theme.success),
            theme.success,
        )
    } else {
        (
            egui::Color32::TRANSPARENT,
            egui::Stroke::new(1.0, theme.line),
            theme.ink_dim,
        )
    };
    painter.rect(
        number,
        9.0,
        number_fill,
        number_stroke,
        egui::StrokeKind::Inside,
    );
    painter.text(
        number.center(),
        egui::Align2::CENTER_CENTER,
        (index + 1).to_string(),
        egui::FontId::monospace(10.5),
        number_ink,
    );
    painter.text(
        egui::pos2(rect.left() + 32.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        caption,
        egui::FontId::proportional(12.0),
        ink,
    );
}

// --- Model ---------------------------------------------------------------

fn model(
    painter: &egui::Painter,
    theme: &Theme,
    live: &Live,
    rect: egui::Rect,
    entry: Option<&CatalogEntry>,
    tier: Tier,
) {
    let Some(entry) = entry else {
        return;
    };
    let (center, radius) = mascot_center(Page::Model, rect);
    let ring = 82.0;
    let download = live.download;
    let color = match download.stage {
        DownloadStage::Done => theme.success,
        DownloadStage::Failed => theme.danger,
        _ => theme::CYBER_CYAN,
    };

    // The ring is a dial: dashed while nothing happens, a sweep while the
    // model arrives, solid once it is installed.
    let track = egui::Stroke::new(5.0, theme.line_subtle);
    match download.stage {
        DownloadStage::Idle => dashes(painter, center, ring, 28, track),
        DownloadStage::Verifying => {
            dashes(painter, center, ring, 28, track);
            let spin = live.time * 3.2;
            arc(
                painter,
                center,
                ring,
                spin,
                spin + 1.3,
                egui::Stroke::new(5.0, color),
            );
        }
        DownloadStage::Progress => {
            dashes(painter, center, ring, 28, track);
            arc(
                painter,
                center,
                ring,
                -TAU / 4.0,
                -TAU / 4.0 + TAU * download.fraction,
                egui::Stroke::new(5.0, color),
            );
            let tip = center
                + egui::vec2(
                    (TAU * download.fraction).cos(),
                    (TAU * download.fraction).sin(),
                ) * ring;
            painter.circle_filled(tip, 7.0, color.gamma_multiply(0.35));
            painter.circle_filled(tip, 4.0, theme::CYBER_PINK);
        }
        DownloadStage::Done => arc(
            painter,
            center,
            ring,
            0.0,
            TAU,
            egui::Stroke::new(5.0, color),
        ),
        DownloadStage::Failed => {
            dashes(
                painter,
                center,
                ring,
                28,
                egui::Stroke::new(5.0, theme.danger.gamma_multiply(0.55)),
            );
        }
    }

    // The mascot watches the download arrive.
    let watching = (download.stage == DownloadStage::Progress).then(|| {
        center
            + egui::vec2(
                (TAU * download.fraction).cos(),
                (TAU * download.fraction).sin(),
            ) * ring
    });
    let led = match download.stage {
        DownloadStage::Done => theme.success,
        DownloadStage::Failed => theme.danger,
        _ => theme::CYBER_CYAN,
    };
    avo(painter, theme, live, center, radius, watching, led);
    bubble(painter, theme, live, rect, center, radius, 1.0);

    // Left: which pick this is. Right: what it costs.
    let column = ring + 46.0;
    caps(
        painter,
        egui::pos2(rect.left() + INSET, rect.top() + 84.0),
        egui::Align2::LEFT_CENTER,
        &tier.label().to_uppercase(),
        theme.accent,
    );
    wrapped(
        painter,
        egui::pos2(rect.left() + INSET, rect.top() + 98.0),
        tier.note(),
        12.5,
        theme.muted,
        center.x - column - rect.left() - INSET,
    );
    let right = egui::pos2(rect.right() - INSET, rect.top() + 84.0);
    painter.text(
        right,
        egui::Align2::RIGHT_CENTER,
        entry.size_tag.clone(),
        egui::FontId::monospace(21.0),
        theme::CYBER_CYAN,
    );
    painter.text(
        right + egui::vec2(0.0, 22.0),
        egui::Align2::RIGHT_CENTER,
        format!("{} params, {}", entry.parameters, entry.latency_hint),
        egui::FontId::monospace(10.5),
        theme.muted,
    );

    // One status line under the dial.
    let (status, ink) = match download.stage {
        DownloadStage::Idle => (format!("{} download", entry.size_tag), theme.muted),
        DownloadStage::Verifying => ("Checking the source".to_owned(), theme.muted),
        DownloadStage::Progress => (
            format!("{} received", percent(download.fraction)),
            theme::CYBER_CYAN,
        ),
        DownloadStage::Done => ("Installed and verified".to_owned(), theme.success),
        DownloadStage::Failed => (
            "Download failed. Check your connection".to_owned(),
            theme.danger,
        ),
    };
    painter.text(
        egui::pos2(center.x, rect.bottom() - 20.0),
        egui::Align2::CENTER_CENTER,
        status,
        egui::FontId::monospace(11.0),
        ink,
    );
}

/// Whole percent of a 0..1 fraction, as text.
fn percent(fraction: f32) -> String {
    format!("{}%", (fraction * 100.0) as u32)
}

// --- Microphone ----------------------------------------------------------

fn microphone(painter: &egui::Painter, theme: &Theme, live: &Live, rect: egui::Rect) {
    let (center, radius) = mascot_center(Page::Microphone, rect);
    // The bloom: a petal per recent peak bin, mirrored around the circle.
    let petals = WAVEFORM_BARS * 2;
    let inner = radius + 34.0;
    painter.circle_stroke(
        center,
        inner - 6.0,
        egui::Stroke::new(1.0, theme.line_subtle),
    );
    for index in 0..petals {
        let angle = index as f32 / petals as f32 * TAU - TAU / 4.0;
        let direction = egui::vec2(angle.cos(), angle.sin());
        let level = petal_height(live.peaks[index % WAVEFORM_BARS]);
        let color = if index % 7 == 3 {
            theme::CYBER_PINK
        } else {
            theme::CYBER_CYAN
        };
        painter.line_segment(
            [
                center + direction * inner,
                center + direction * (inner + 5.0 + 40.0 * level),
            ],
            egui::Stroke::new(3.0, color.gamma_multiply(0.25 + 0.75 * level)),
        );
    }
    corner_label(
        painter,
        rect,
        theme,
        "LIVE FROM YOUR MICROPHONE",
        Place::TopLeft,
    );
    // The stem light turns green once the level check has heard something.
    let heard = live.lights[1] == Status::Ready;
    let led = if heard {
        theme.success
    } else {
        theme::CYBER_PINK
    };
    avo(painter, theme, live, center, radius, None, led);
    bubble(painter, theme, live, rect, center, radius, 1.0);
}

/// A peak bin on the 0..1 scale the waveforms use.
fn petal_height(peak: f32) -> f32 {
    ((peak - 0.002).max(0.0) * 2.4).sqrt().min(1.0)
}

// --- Shortcut ------------------------------------------------------------

/// Seconds one run of the shortcut demo takes.
const SHORTCUT_LONG: f32 = 6.0;
/// What the shortcut demo types.
const SHORTCUT_LINE: &str = "This is what my voice looks like as text.";

/// Show the difference between the two triggers. With Hold the key stays
/// down for the whole recording; with Toggle it is tapped at each end.
fn shortcut_demo(time: f32, hold: bool) -> Demo {
    let (start, end) = (0.74, 4.3);
    let recording = (start..end).contains(&time);
    let pressed = if hold {
        ((time - 0.6) / 0.14)
            .clamp(0.0, 1.0)
            .min(((end - time) / 0.14).clamp(0.0, 1.0))
    } else {
        tap(time, 0.6).max(tap(time, end))
    };
    let progress = if recording {
        (time - start) / (end - start)
    } else if time >= end {
        1.0
    } else {
        0.0
    };
    // Here the text streams in while the recording runs.
    Demo {
        pressed,
        recording,
        progress,
        typed: progress,
        beat: 0,
    }
}

fn shortcut_stage(
    painter: &egui::Painter,
    theme: &Theme,
    live: &Live,
    rect: egui::Rect,
    shortcut: Option<(&str, bool)>,
) {
    let Some((key_label, hold)) = shortcut else {
        return;
    };
    let origin = rect.min;
    let demo = shortcut_demo(live.time.rem_euclid(SHORTCUT_LONG), hold);

    // The key on the left, a note on the right, a wire between them.
    let key =
        egui::Rect::from_center_size(origin + egui::vec2(140.0, 170.0), egui::vec2(148.0, 96.0));
    keycap(painter, theme, key, key_label, demo.pressed);
    let (center, radius) = mascot_center(Page::Shortcut, rect);
    // The mascot rides the key down.
    let ridden = center + egui::vec2(0.0, 12.0 * demo.pressed);
    let led = if demo.recording {
        theme::CYBER_PINK
    } else {
        theme::CYBER_CYAN
    };
    avo(painter, theme, live, ridden, radius, None, led);
    let note = egui::Rect::from_min_max(
        origin + egui::vec2(268.0, 52.0),
        origin + egui::vec2(rect.width() - INSET, 218.0),
    );
    let typed: String = SHORTCUT_LINE
        .chars()
        .take((demo.typed * SHORTCUT_LINE.chars().count() as f32) as usize)
        .collect();
    let caret = demo.recording || live.time.rem_euclid(1.0) < 0.6;
    document(painter, theme, note, &typed, caret);
    wire(
        painter,
        theme,
        egui::pos2(key.right() + 8.0, key.center().y + 12.0 * demo.pressed),
        egui::pos2(note.left() - 6.0, note.center().y),
        demo.recording,
        live.time,
    );
    painter.text(
        egui::pos2(key.center().x, rect.bottom() - 22.0),
        egui::Align2::CENTER_CENTER,
        if hold {
            "Hold it while you speak, release to stop"
        } else {
            "Tap once to start, tap again to stop"
        },
        egui::FontId::proportional(12.0),
        theme.muted,
    );
}

// --- Ready ---------------------------------------------------------------

/// The lamps of the front panel, in checklist order.
const LAMPS: [&str; 4] = ["MODEL", "MICROPHONE", "TRIGGER", "TEXT OUTPUT"];
/// Amber for "works, with a limitation": the yellow traffic dot's color.
const AMBER: egui::Color32 = egui::Color32::from_rgb(0xF5, 0x9E, 0x0B);

fn ready(painter: &egui::Painter, theme: &Theme, live: &Live, rect: egui::Rect) {
    let (center, radius) = mascot_center(Page::Ready, rect);
    confetti(painter, theme, live, center);

    // The front panel: one lamp per part of the setup.
    let panel = egui::Rect::from_min_max(
        rect.min + egui::vec2(INSET, 46.0),
        egui::pos2(center.x - radius - 26.0, rect.min.y + 146.0),
    );
    painter.rect(
        panel,
        10.0,
        theme.bg,
        egui::Stroke::new(1.0, theme.line_subtle),
        egui::StrokeKind::Inside,
    );
    caps(
        painter,
        egui::pos2(panel.left() + 16.0, panel.top() + 20.0),
        egui::Align2::LEFT_CENTER,
        "SYSTEM CHECK",
        theme.accent,
    );
    let stride = (panel.width() - 80.0) / 3.0;
    for (index, status) in live.lights.iter().enumerate() {
        let at = egui::pos2(
            panel.left() + 40.0 + index as f32 * stride,
            panel.top() + 58.0,
        );
        // "Get started" runs a light across the panel, lamp by lamp.
        let lit = live.sweep.is_some_and(|sweep| sweep * 5.0 >= index as f32);
        let (color, on) = match status {
            Status::Ready => (theme.success, 1.0),
            _ if lit => (theme.accent, 1.0),
            Status::Limited => (AMBER, 0.55),
            Status::Missing => (theme.danger, 0.30),
        };
        lamp(painter, at, 7.0, color, on);
        painter.text(
            at + egui::vec2(0.0, 22.0),
            egui::Align2::CENTER_CENTER,
            LAMPS[index],
            egui::FontId::proportional(9.0),
            theme.muted,
        );
    }

    let all_ready = live.lights.iter().all(|status| *status == Status::Ready);
    let led = if all_ready {
        theme.success
    } else if live.sweep.is_some() {
        theme.accent
    } else {
        theme::CYBER_CYAN
    };
    avo(painter, theme, live, center, radius, None, led);
    bubble(painter, theme, live, rect, center, radius, -1.0);
}

/// A burst of brand-colored slivers when the last page is reached.
fn confetti(painter: &egui::Painter, theme: &Theme, live: &Live, origin: Pos2) {
    const COUNT: usize = 90;
    /// Seconds the burst lasts.
    const LIFE: f32 = 1.7;
    let Some(age) = live.celebrate.filter(|age| *age < LIFE) else {
        return;
    };
    let palette = [
        theme::CYBER_CYAN,
        theme::CYBER_PINK,
        theme::CYBER_PURPLE,
        theme.success,
        theme.accent,
        SKIN,
    ];
    let fade = 1.0 - age / LIFE;
    for index in 0..COUNT {
        let (angle, reach, spin) = (noise(index, 1), noise(index, 2), noise(index, 3));
        let direction = egui::emath::Rot2::from_angle(angle * TAU) * egui::vec2(1.0, 0.0);
        let position =
            origin + direction * (110.0 + 230.0 * reach) * age + egui::vec2(0.0, 280.0 * age * age);
        let turn = egui::emath::Rot2::from_angle(spin * TAU + age * (4.0 + 6.0 * spin));
        let size = egui::vec2(2.5 + 2.0 * spin, 5.0 + 3.0 * angle);
        let sliver = [
            egui::vec2(-size.x, -size.y),
            egui::vec2(size.x, -size.y),
            egui::vec2(size.x, size.y),
            egui::vec2(-size.x, size.y),
        ]
        .map(|corner| position + turn * corner);
        painter.add(egui::Shape::convex_polygon(
            sliver.to_vec(),
            palette[index % palette.len()].gamma_multiply(fade),
            egui::Stroke::NONE,
        ));
    }
}

/// Deterministic 0..1 noise, so props look the same on every run.
fn noise(index: usize, salt: u32) -> f32 {
    let mixed = (index as u32).wrapping_mul(2_654_435_761) ^ salt.wrapping_mul(40_503);
    (mixed % 10_000) as f32 / 10_000.0
}

// --- Props ---------------------------------------------------------------

/// The mascot on a stage, looking at the pointer unless something on the
/// page deserves its attention.
#[allow(clippy::too_many_arguments)]
fn avo(
    painter: &egui::Painter,
    theme: &Theme,
    live: &Live,
    center: Pos2,
    radius: f32,
    stare: Option<Pos2>,
    led: egui::Color32,
) {
    let target = stare.or(live.glance).or(live.pointer);
    mascot::paint(
        painter,
        theme,
        Mood {
            center,
            radius,
            time: live.time,
            gaze: mascot::gaze(live.time, target, center, radius),
            energy: live.level,
            led,
            boing: live.boing,
        },
    );
}

/// The mascot's speech bubble, when it has something to say. `side` is 1
/// to open it to the right of the mascot, -1 to the left.
fn bubble(
    painter: &egui::Painter,
    theme: &Theme,
    live: &Live,
    stage: egui::Rect,
    center: Pos2,
    radius: f32,
    side: f32,
) {
    let Some((line, age)) = live.quip else {
        return;
    };
    let pop = fade_ease((age / 0.18).min(1.0));
    let ink = theme.ink.gamma_multiply(pop);
    let fill = theme.card.gamma_multiply(pop);
    let stroke = egui::Stroke::new(1.0, theme.line.gamma_multiply(pop));
    let galley = painter.layout_no_wrap(line.to_owned(), egui::FontId::proportional(12.5), ink);
    let size = galley.rect.size() + egui::vec2(22.0, 16.0);

    // Anchor above the stem, opening toward `side`, but never off the stage.
    let anchor = center + egui::vec2(side * radius * 0.7, -radius * 1.45);
    let room = (stage.width() - 28.0 - size.x).max(0.0);
    let wanted = if side >= 0.0 {
        anchor.x + 10.0
    } else {
        anchor.x - 10.0 - size.x
    };
    let left = stage.left() + 14.0 + (wanted - stage.left() - 14.0).clamp(0.0, room);
    let top = (anchor.y - size.y).max(stage.top() + 14.0);
    let rect = egui::Rect::from_min_size(egui::pos2(left, top), size);

    // The tail goes first, so the box covers its root.
    let tail_x = anchor.x.clamp(rect.left() + 12.0, rect.right() - 12.0);
    painter.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(tail_x - 6.0, rect.bottom() - 3.0),
            egui::pos2(tail_x + 6.0, rect.bottom() - 3.0),
            egui::pos2(anchor.x, rect.bottom() + 8.0),
        ],
        fill,
        stroke,
    ));
    painter.rect(rect, 8.0, fill, stroke, egui::StrokeKind::Inside);
    painter.galley(
        egui::pos2(rect.left() + 11.0, rect.top() + 8.0),
        galley,
        ink,
    );
}

/// How far a key travels when pressed.
const KEY_TRAVEL: f32 = 12.0;

/// A key that really travels: `block` is its full range, the face sits at
/// the top when up and at the bottom when pressed. Returns the face.
fn keycap(
    painter: &egui::Painter,
    theme: &Theme,
    block: egui::Rect,
    label: &str,
    pressed: f32,
) -> egui::Rect {
    let lift = egui::vec2(0.0, -KEY_TRAVEL + KEY_TRAVEL * pressed);
    let face = egui::Rect::from_min_max(block.min + lift, block.max + lift);
    // The side wall is whatever stays visible under the face.
    painter.rect(
        block,
        12.0,
        theme.bg,
        egui::Stroke::new(1.0, theme.line_subtle),
        egui::StrokeKind::Inside,
    );
    let (fill, border) = if pressed > 0.5 {
        (
            theme.surface.lerp_to_gamma(theme.accent, 0.22),
            theme.accent,
        )
    } else {
        (theme.surface_hover, theme.line)
    };
    painter.rect(
        face,
        12.0,
        fill,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    // The homing bump every real keycap has.
    painter.rect_filled(
        egui::Rect::from_center_size(
            egui::pos2(face.center().x, face.bottom() - 11.0),
            egui::vec2(28.0, 3.0),
        ),
        1.5,
        theme.line,
    );
    painter.text(
        face.center() - egui::vec2(0.0, 4.0),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::monospace(12.5),
        theme.ink,
    );
    face
}

/// A stand-in for the app the user is typing in: a title bar, some text
/// that was already there, and what Avoxado has typed so far.
fn document(painter: &egui::Painter, theme: &Theme, rect: egui::Rect, typed: &str, caret: bool) {
    painter.rect(
        rect,
        10.0,
        theme.card,
        egui::Stroke::new(1.0, theme.line_subtle),
        egui::StrokeKind::Inside,
    );
    for dot in 0..3 {
        painter.circle_filled(
            egui::pos2(rect.left() + 16.0 + dot as f32 * 12.0, rect.top() + 17.0),
            3.0,
            theme.line,
        );
    }
    painter.hline(
        rect.left()..=rect.right(),
        rect.top() + 32.0,
        egui::Stroke::new(1.0, theme.line_subtle),
    );
    for (index, width) in [0.62, 0.86, 0.45].into_iter().enumerate() {
        let at = egui::pos2(rect.left() + 16.0, rect.top() + 52.0 + index as f32 * 17.0);
        painter.rect_filled(
            egui::Rect::from_min_size(at, egui::vec2((rect.width() - 32.0) * width, 5.0)),
            2.5,
            theme.line_subtle,
        );
    }
    let origin = egui::pos2(rect.left() + 16.0, rect.top() + 108.0);
    let width = rect.width() - 32.0;
    let galley = painter.layout(
        typed.to_owned(),
        egui::FontId::proportional(13.0),
        theme.ink,
        width,
    );
    painter.galley(origin, galley.clone(), theme.ink);
    if caret {
        let end = galley.rows.last().map_or(origin, |row| {
            egui::pos2(origin.x + row.rect().max.x, origin.y + row.rect().min.y)
        });
        let at = egui::pos2((end.x + 1.0).min(origin.x + width - 2.0), end.y + 1.0);
        painter.rect_filled(
            egui::Rect::from_min_size(at, egui::vec2(2.0, 14.0)),
            1.0,
            theme.accent,
        );
    }
}

/// A miniature of the floating pill: status light, a live waveform, a timer.
fn floating_bar(painter: &egui::Painter, theme: &Theme, rect: egui::Rect, time: f32, demo: &Demo) {
    let recording = demo.recording;
    let (edge, light) = if recording {
        (theme::CYBER_PINK, theme::CYBER_PINK)
    } else {
        (theme.line, theme.success)
    };
    painter.rect(
        rect,
        rect.height() / 2.0,
        theme.surface_hover,
        egui::Stroke::new(1.0, edge),
        egui::StrokeKind::Inside,
    );
    let mid = rect.center().y;
    let pulse = if recording {
        0.7 + 0.3 * (time * 6.0).sin().abs()
    } else {
        1.0
    };
    painter.circle_filled(egui::pos2(rect.left() + 16.0, mid), 4.0 * pulse, light);
    painter.text(
        egui::pos2(rect.left() + 27.0, mid),
        egui::Align2::LEFT_CENTER,
        if recording { "REC" } else { "READY" },
        egui::FontId::monospace(9.5),
        if recording {
            theme::CYBER_PINK
        } else {
            theme.muted
        },
    );
    let wave = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 60.0, rect.top() + 12.0),
        egui::pos2(rect.right() - 54.0, rect.bottom() - 12.0),
    );
    let energy = if recording { speech(time) } else { 0.0 };
    let peaks = synthetic_peaks(time, energy);
    widgets::paint_waveform(painter, wave, Some(&peaks), true);
    // The demo recording lasts 3.45 s.
    let secs = demo.progress * 3.45;
    painter.text(
        egui::pos2(rect.right() - 12.0, mid),
        egui::Align2::RIGHT_CENTER,
        format!("{:02}.{:01}", secs as u32, (secs * 10.0) as u32 % 10),
        egui::FontId::monospace(12.0),
        theme::CYBER_CYAN,
    );
}

/// A short connector between two props. It lights up and carries pulses
/// while a recording is running.
fn wire(painter: &egui::Painter, theme: &Theme, from: Pos2, to: Pos2, active: bool, time: f32) {
    let ink = if active { theme.accent } else { theme.line };
    painter.line_segment([from, to], egui::Stroke::new(1.5, ink));
    for end in [from, to] {
        painter.circle_filled(end, 2.5, ink);
    }
    if !active {
        return;
    }
    for pulse in 0..2 {
        let along = (time * 1.4 + pulse as f32 * 0.5).rem_euclid(1.0);
        painter.circle_filled(from.lerp(to, along), 3.0, theme::CYBER_CYAN);
    }
}

// --- Primitives ----------------------------------------------------------

/// The stage card every page paints into.
fn card(painter: &egui::Painter, rect: egui::Rect, theme: &Theme) {
    painter.rect(
        rect,
        10.0,
        theme.surface,
        egui::Stroke::new(1.0, theme.line),
        egui::StrokeKind::Inside,
    );
}

/// Which corner of the stage a label sits in.
#[derive(Clone, Copy)]
enum Place {
    TopLeft,
    BottomRight,
}

/// Small caps text in a stage corner: an accent label top left, a dim
/// version mark bottom right.
fn corner_label(
    painter: &egui::Painter,
    rect: egui::Rect,
    theme: &Theme,
    text: &str,
    place: Place,
) {
    let (at, anchor, color, font) = match place {
        Place::TopLeft => (
            egui::pos2(rect.left() + INSET, rect.top() + 26.0),
            egui::Align2::LEFT_CENTER,
            theme.accent,
            egui::FontId::proportional(10.0),
        ),
        Place::BottomRight => (
            egui::pos2(rect.right() - INSET, rect.bottom() - 20.0),
            egui::Align2::RIGHT_CENTER,
            theme.ink_dim,
            egui::FontId::monospace(10.0),
        ),
    };
    painter.text(at, anchor, text, font, color);
}

/// The small caps headings the rest of the app uses.
fn caps(painter: &egui::Painter, at: Pos2, anchor: egui::Align2, text: &str, color: egui::Color32) {
    painter.text(at, anchor, text, egui::FontId::proportional(10.0), color);
}

/// Text wrapped to `width`.
fn wrapped(
    painter: &egui::Painter,
    at: Pos2,
    text: &str,
    size: f32,
    color: egui::Color32,
    width: f32,
) {
    let galley = painter.layout(
        text.to_owned(),
        egui::FontId::proportional(size),
        color,
        width,
    );
    painter.galley(at, galley, color);
}

/// Part of a circle as a polyline. Angles are in radians, screen space.
fn arc(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    from: f32,
    to: f32,
    stroke: egui::Stroke,
) {
    if to <= from {
        return;
    }
    let steps = ((to - from) * radius / 3.0).ceil().clamp(8.0, 220.0) as usize;
    let points = (0..=steps)
        .map(|step| {
            let angle = from + (to - from) * step as f32 / steps as f32;
            center + egui::vec2(angle.cos(), angle.sin()) * radius
        })
        .collect();
    painter.add(egui::Shape::line(points, stroke));
}

/// A circle drawn as short dashes.
fn dashes(painter: &egui::Painter, center: Pos2, radius: f32, count: usize, stroke: egui::Stroke) {
    let step = TAU / count as f32;
    for index in 0..count {
        let from = index as f32 * step;
        arc(painter, center, radius, from, from + step * 0.55, stroke);
    }
}

/// An indicator lamp with a soft halo. `on` runs from 0 to 1.
pub(super) fn lamp(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    color: egui::Color32,
    on: f32,
) {
    painter.circle_filled(center, radius * 1.7, color.gamma_multiply(0.14 * on));
    painter.circle_stroke(
        center,
        radius,
        egui::Stroke::new(1.0, color.gamma_multiply(0.4 + 0.6 * on)),
    );
    painter.circle_filled(center, radius * 0.6, color.gamma_multiply(0.25 + 0.75 * on));
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// Peaks are computed, so compare them with a tolerance.
    fn nearly(left: f32, right: f32) -> bool {
        (left - right).abs() < 1e-4
    }

    #[test]
    fn the_demo_presses_twice_and_types_after_the_second_press() {
        let idle = demo(0.2);
        assert_eq!(
            (idle.pressed, idle.recording, idle.typed, idle.beat),
            (0.0, false, 0.0, 0)
        );
        // One tap to start.
        assert!(nearly(demo(0.68).pressed, 1.0));
        let mid = demo(2.0);
        assert!(mid.recording && !mid.typed.is_sign_negative() && mid.beat == 1);
        assert!(
            (0.25..0.5).contains(&mid.progress),
            "halfway {}",
            mid.progress
        );
        assert_eq!(demo(3.9).typed, 0.0, "nothing is typed while speaking");
        // One tap to stop, then the line types itself out.
        assert!(nearly(demo(4.38).pressed, 1.0));
        assert!(!demo(4.4).recording);
        assert_eq!(demo(4.4).beat, 2);
        assert_eq!(demo(7.5).typed, 1.0);
        // The caller wraps the clock; the demo itself only knows one run.
        assert_eq!(
            demo((HOW_LONG + 0.2).rem_euclid(HOW_LONG)).beat,
            0,
            "the demo loops"
        );
    }

    #[test]
    fn hold_keeps_the_key_down_for_the_whole_recording_and_toggle_taps() {
        let held = shortcut_demo(2.0, true);
        assert!(nearly(held.pressed, 1.0) && held.recording);
        assert_eq!(shortcut_demo(0.2, true).pressed, 0.0);
        assert_eq!(shortcut_demo(5.0, true).pressed, 0.0);
        assert_eq!(
            shortcut_demo(2.0, false).pressed,
            0.0,
            "toggle lets go of the key"
        );
        assert!(nearly(shortcut_demo(0.68, false).pressed, 1.0));
        // Text streams in while the recording runs, on both.
        assert!((0.2..0.6).contains(&held.typed));
    }

    #[test]
    fn a_tap_is_a_short_bump_centred_where_it_starts() {
        assert!(nearly(tap(0.68, 0.6), 1.0), "fully down 80 ms in");
        assert!(nearly(tap(0.6, 0.6), 0.0), "still up as it starts");
        assert!(nearly(tap(0.76, 0.6), 0.0), "back up 160 ms later");
        assert!(nearly(tap(9.0, 0.6), 0.0));
    }

    #[test]
    fn readouts_round_and_floor_the_way_meters_do() {
        assert_eq!(percent(0.0), "0%");
        assert_eq!(percent(0.4199), "41%");
        assert_eq!(percent(1.0), "100%");
        assert_eq!(petal_height(0.0), 0.0);
        assert_eq!(petal_height(1.0), 1.0);
        assert!((petal_height(0.2) - (0.198f32 * 2.4).sqrt()).abs() < 0.001);
    }

    #[test]
    fn prop_noise_is_deterministic_and_in_range() {
        for index in 0..90 {
            for salt in [1, 2, 3] {
                let value = noise(index, salt);
                assert!(
                    (0.0..1.0).contains(&value),
                    "noise({index}, {salt}) = {value}"
                );
                assert_eq!(value, noise(index, salt));
            }
        }
        let spread: Vec<f32> = (0..20).map(|index| noise(index, 1)).collect();
        assert!(
            spread.iter().any(|value| *value != spread[0]),
            "noise must vary"
        );
    }

    #[test]
    fn the_mascot_stays_inside_the_stage_on_every_page() {
        let stage = egui::Rect::from_min_size(egui::Pos2::new(0.0, 0.0), egui::vec2(528.0, 264.0));
        for page in Page::ALL {
            let Some((center, radius)) = mascot_spot(page, stage) else {
                panic!("{page:?} has no mascot");
            };
            // Stem and leaf above, shadow below.
            assert!(center.y - radius * 1.5 > 0.0, "{page:?}: stem off the top");
            assert!(
                center.y + radius * 1.2 < 264.0,
                "{page:?}: shadow off the bottom"
            );
            assert!(
                center.x - radius * 1.3 > 0.0 && center.x + radius * 1.3 < 528.0,
                "{page:?}"
            );
        }
    }

    #[test]
    fn the_beat_pills_follow_the_demo() {
        assert_eq!(beat_pill_state(0.2), (0, [false, false, false]));
        assert_eq!(beat_pill_state(2.0), (1, [false, false, false]));
        assert_eq!(beat_pill_state(5.0), (2, [false, true, false]));
        assert_eq!(beat_pill_state(HOW_LONG + 0.5), (0, [false, false, false]));
    }
}
