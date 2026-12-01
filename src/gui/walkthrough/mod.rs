// SPDX-License-Identifier: AGPL-3.0-or-later
//! First-launch walkthrough: a six-page carousel that explains the app,
//! suggests a first model, and checks what a first install needs.
//!
//! Layout: a painted stage on top, a short text block with the page's
//! controls under it, and one Back / Next pair above a row of page lights.
//! The avocado mark is the guide (see [`super::mascot`]).
//!
//! Stages paint from small copied values ([`Live`]) so a slide can show two
//! pages at once without running any widget twice. Debug builds accept two
//! environment stand-ins, for screenshotting states that would otherwise
//! need a voice or a download; see [`stand_in`].

mod controls;
mod stage;

pub(crate) use controls::{plain, typing_fix_command};

use std::time::{Duration, Instant};

use eframe::egui;
use egui::Pos2;

use super::theme::Theme;
use super::widgets::{self, ButtonTone, CONTROL_GAP, CONTROL_HEIGHT};
use super::{App, Command, fade_ease, pretty_trigger_key};
use crate::catalog::{CATALOG, CatalogEntry, DownloadState, Role};
use avoxado_audio::WAVEFORM_BARS;

/// Height of the illustration slot shared by every page.
const STAGE_HEIGHT: f32 = 264.0;
/// Space between stage, text block and footer.
const GAP: f32 = 16.0;
/// Length of the slide between two pages.
const SLIDE: Duration = Duration::from_millis(260);
/// Ambient animation cadence while the walkthrough is on screen.
const AMBIENT: Duration = Duration::from_millis(33);
/// Smooth cadence for slides, the model download and the live microphone.
const SMOOTH: Duration = Duration::from_millis(16);
/// Length of the light sweep played when "Get started" is pressed.
const SWEEP: Duration = Duration::from_millis(460);

/// The pages of the walkthrough, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Page {
    Welcome,
    HowItWorks,
    Model,
    Microphone,
    Shortcut,
    Ready,
}

impl Page {
    const ALL: [Page; 6] = [
        Page::Welcome,
        Page::HowItWorks,
        Page::Model,
        Page::Microphone,
        Page::Shortcut,
        Page::Ready,
    ];

    fn index(self) -> usize {
        self as usize
    }

    fn first() -> Self {
        Self::ALL[0]
    }

    fn last() -> Self {
        Self::ALL[Self::ALL.len() - 1]
    }

    fn before(self) -> Option<Self> {
        self.index().checked_sub(1).map(|index| Self::ALL[index])
    }

    fn after(self) -> Option<Self> {
        Self::ALL.get(self.index() + 1).copied()
    }

    fn title(self) -> &'static str {
        match self {
            Page::Welcome => "Meet Avoxado",
            Page::HowItWorks => "Press. Speak. It's typed.",
            Page::Model => "Choose a voice model",
            Page::Microphone => "Say something",
            Page::Shortcut => "Pick your trigger",
            Page::Ready => "Checklist",
        }
    }

    fn blurb(self) -> &'static str {
        match self {
            Page::Welcome => {
                "You talk, and your words appear as typed text in whatever \
                 app you are using. It all runs on this device, so it works \
                 offline and your voice never leaves it."
            }
            Page::HowItWorks => {
                "A recording starts and stops with one shortcut. In between \
                 Avoxado listens, types the text where your cursor is, and \
                 tidies it up as it goes."
            }
            Page::Model => {
                "The model turns speech into text. Start small. More are in \
                 the catalog whenever you want them."
            }
            Page::Microphone => {
                "This is the first time Avoxado opens your microphone. Say \
                 a few words so it can check the level."
            }
            Page::Shortcut => {
                "Choose how a recording starts and stops. You can change \
                 the key later in Settings."
            }
            Page::Ready => "Here is where your first install stands.",
        }
    }
}

/// Three sizes of first model, smallest to most accurate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tier {
    Fast,
    Everyday,
    Sharper,
}

impl Tier {
    const ALL: [Tier; 3] = [Tier::Fast, Tier::Everyday, Tier::Sharper];

    fn label(self) -> &'static str {
        match self {
            Tier::Fast => "Fast start",
            Tier::Everyday => "Everyday",
            Tier::Sharper => "Sharpest",
        }
    }

    fn note(self) -> &'static str {
        match self {
            Tier::Fast => "Instant, light on older CPUs",
            Tier::Everyday => "The balanced pick",
            Tier::Sharper => "Most accurate, a little slower",
        }
    }

    /// Catalog id of this size for a language coverage.
    fn catalog_id(self, languages: Languages) -> &'static str {
        match (self, languages) {
            (Tier::Fast, Languages::English) => "tiny-en",
            (Tier::Fast, Languages::Many) => "tiny",
            (Tier::Everyday, Languages::English) => "base-en",
            (Tier::Everyday, Languages::Many) => "base",
            (Tier::Sharper, Languages::English) => "small-en",
            (Tier::Sharper, Languages::Many) => "small",
        }
    }
}

/// How many languages the first model should cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Languages {
    English,
    Many,
}

impl Languages {
    /// Suggest the multilingual model unless the system locale is English.
    /// It understands English too, so it is the choice that cannot be wrong.
    fn from_locale(locale: Option<&str>) -> Self {
        if locale.is_some_and(|locale| locale.starts_with("en")) {
            Self::English
        } else {
            Self::Many
        }
    }

    fn label(self) -> &'static str {
        match self {
            Languages::English => "English",
            Languages::Many => "100 languages",
        }
    }
}

/// What the mascot says when it is clicked, in rotation.
const QUIPS: [&str; 6] = [
    "Avo at your service.",
    "Ripe and ready.",
    "I only talk in text.",
    "Smash happens.",
    "That tickles.",
    "Let's make typing optional.",
];

/// How long a line stays in the mascot's speech bubble.
const LINE_LIFE: Duration = Duration::from_millis(2400);

/// Where the walkthrough is and what it has seen.
#[derive(Debug)]
pub(crate) struct Tour {
    page: Page,
    /// The page being slid away from, and when the slide began.
    slide: Option<(Page, Instant)>,
    tier: Tier,
    languages: Languages,
    started: Instant,
    /// A microphone level above the silence threshold was seen.
    pub(super) heard_voice: bool,
    /// The user settled on a trigger on the shortcut page.
    shortcut_confirmed: bool,
    /// The chosen model was handed to the session. Once per walkthrough.
    model_activated: bool,
    /// The chosen model finished installing during this walkthrough.
    celebrated_model: bool,
    /// The "Do not show this on launch" box on the last page. Checked by
    /// default, so finishing the walkthrough turns the setting off by itself.
    pub(super) hide_next_time: bool,
    pokes: u32,
    /// When the mascot was last clicked, for the squash.
    poked: Option<Instant>,
    /// What the mascot is saying, and since when.
    quip: Option<(Instant, &'static str)>,
    /// Where the eyes were sent by the last selection, and when.
    glance: Option<(Pos2, Instant)>,
    /// When the last page was first reached, for the confetti.
    arrived_ready: Option<Instant>,
    /// Start of the light sweep that plays before "Get started" takes effect.
    sweep: Option<Instant>,
    /// Open question: "no model yet, download one?" While it is open,
    /// paging is paused. On Continue without, the interrupted control's
    /// own action runs.
    confirm_model: Option<Pending>,
}

/// What "Continue without" resumes when the download question is
/// answered: the interrupted control's own action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    /// Get started was pressed: sweep, then leave the tour.
    Finish,
    /// Navigation was interrupted: go to this page.
    Go(Page),
}

/// The legal clickwrap's two mandatory affirmations, held while the gate
/// is on screen. Dismissing the gate quits the app; agreeing records
/// acceptance and continues.
#[derive(Debug, Default)]
pub(crate) struct Consent {
    /// "Agree with terms and conditions" is checked.
    terms: bool,
    /// "Agree with privacy policy" is checked.
    privacy: bool,
}

impl Default for Tour {
    fn default() -> Self {
        Self {
            page: Page::first(),
            slide: None,
            tier: Tier::Everyday,
            languages: Languages::from_locale(std::env::var("LANG").ok().as_deref()),
            started: Instant::now(),
            heard_voice: false,
            shortcut_confirmed: false,
            model_activated: false,
            celebrated_model: false,
            hide_next_time: true,
            pokes: 0,
            poked: None,
            quip: None,
            glance: None,
            arrived_ready: None,
            sweep: None,
            confirm_model: None,
        }
    }
}

impl Tour {
    pub(crate) fn page(&self) -> Page {
        self.page
    }

    /// Move to `page`; the page on screen now slides out beside it.
    pub(crate) fn go(&mut self, page: Page) {
        if page == self.page {
            return;
        }
        self.slide = Some((self.page, Instant::now()));
        self.page = page;
        if page == Page::Ready && self.arrived_ready.is_none() {
            self.arrived_ready = Some(Instant::now());
        }
    }

    pub(crate) fn forward(&mut self) {
        if let Some(next) = self.page.after() {
            self.go(next);
        }
    }

    pub(crate) fn back(&mut self) {
        if let Some(previous) = self.page.before() {
            self.go(previous);
        }
    }

    /// Leave the tour at its last page, where the exit and the "show on
    /// launch" box live.
    pub(crate) fn skip(&mut self) {
        self.go(Page::last());
    }

    /// The page sliding out, and how far the slide has progressed (0..1,
    /// eased). `None` once the page on screen has settled.
    fn slide_state(&self, now: Instant) -> (Option<Page>, f32) {
        match self.slide {
            Some((from, started)) => {
                let elapsed = now.saturating_duration_since(started);
                let t = (elapsed.as_secs_f32() / SLIDE.as_secs_f32()).min(1.0);
                ((t < 1.0).then_some(from), fade_ease(t))
            }
            None => (None, 1.0),
        }
    }

    /// Click the mascot: a hop and a line.
    fn poke(&mut self, now: Instant) {
        let line = QUIPS[(self.pokes % QUIPS.len() as u32) as usize];
        self.pokes += 1;
        self.poked = Some(now);
        self.quip = Some((now, line));
    }

    /// Send the eyes toward a point, briefly, after a selection.
    fn glance_at(&mut self, target: Pos2) {
        self.glance = Some((target, Instant::now()));
    }

    /// A hop with no line, for small victories.
    fn hop(&mut self, now: Instant) {
        self.poked = Some(now);
    }

    fn boing(&self, now: Instant) -> f32 {
        self.poked
            .and_then(|poked| {
                let age = now.saturating_duration_since(poked).as_secs_f32();
                (age < 0.7).then(|| (-5.0 * age).exp() * (age * 22.0).sin())
            })
            .unwrap_or(0.0)
    }

    /// The current line, with its age in seconds.
    fn line(&self, now: Instant) -> Option<(&'static str, f32)> {
        let (since, line) = self.quip?;
        let age = now.saturating_duration_since(since).as_secs_f32();
        (age < LINE_LIFE.as_secs_f32()).then_some((line, age))
    }

    /// Whether the page on screen is still moving or showing live audio.
    fn animating(&self, now: Instant) -> bool {
        self.slide
            .is_some_and(|(_, started)| now.saturating_duration_since(started) < SLIDE)
            || self.page == Page::Microphone
    }
}

/// The suggested model's download, reduced to what the stage paints.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Download {
    stage: DownloadStage,
    /// Bytes received so far, 0..1.
    fraction: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownloadStage {
    Idle,
    Verifying,
    Progress,
    Done,
    Failed,
}

impl Download {
    fn of(state: Option<&DownloadState>, installed: bool) -> Self {
        let (stage, fraction) = match state {
            Some(DownloadState::Verifying) => (DownloadStage::Verifying, 0.0),
            Some(DownloadState::Progress { done, total, .. }) => (
                DownloadStage::Progress,
                (*done as f32 / (*total).max(1) as f32).clamp(0.0, 1.0),
            ),
            Some(DownloadState::Done) => (DownloadStage::Done, 1.0),
            // A cancelled download is simply one that has not happened.
            Some(DownloadState::Failed(reason)) if reason != crate::catalog::CANCELLED => {
                (DownloadStage::Failed, 0.0)
            }
            _ if installed => (DownloadStage::Done, 1.0),
            _ => (DownloadStage::Idle, 0.0),
        };
        Self { stage, fraction }
    }
}

/// How ready one part of the setup is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Ready,
    /// It works, with a limitation worth knowing about.
    Limited,
    Missing,
}

/// What a stage needs from the app beyond its [`Live`] snapshot.
struct Props {
    /// The suggested model, on the model page.
    entry: Option<&'static CatalogEntry>,
    tier: Tier,
    /// The key the shortcut demo shows, and whether it is a hold key.
    shortcut: Option<(String, bool)>,
}

impl Props {
    fn of(app: &App, page: Page) -> Self {
        let shortcut = (page == Page::Shortcut).then(|| {
            let trigger = &app.active_trigger;
            match trigger.mode {
                avoxado_core::TriggerMode::Toggle => (trigger.toggle_key.trim().to_owned(), false),
                avoxado_core::TriggerMode::Hold => {
                    (pretty_trigger_key(&trigger.key).to_uppercase(), true)
                }
            }
        });
        Self {
            entry: (page == Page::Model)
                .then(|| chosen_entry(&app.tour))
                .flatten(),
            tier: app.tour.tier,
            shortcut,
        }
    }
}

/// Everything a stage paints from. Copied values only, never borrows into
/// the app, so two pages can be painted in one frame.
#[derive(Debug, Clone, Copy)]
struct Live {
    time: f32,
    pointer: Option<Pos2>,
    /// Microphone level, 0..1.
    level: f32,
    peaks: [f32; WAVEFORM_BARS],
    download: Download,
    lights: [Status; 4],
    /// 0..1 through the "Get started" light sweep.
    sweep: Option<f32>,
    /// Seconds since the last page was reached, for the confetti.
    celebrate: Option<f32>,
    /// Where a selection sent the eyes, if that is still fresh.
    glance: Option<Pos2>,
    boing: f32,
    quip: Option<(&'static str, f32)>,
}

/// How the trigger stands, in one phrase.
enum Shortcut {
    /// Chosen on purpose, and not working anywhere yet.
    Unset(String),
    Ready(String),
    /// It works, with a limitation worth knowing about.
    Limited(String),
}

/// The trigger as the walkthrough should describe it: nothing counts as
/// set up until the user chose it here or in Settings and that succeeded.
fn shortcut_state(app: &App) -> Shortcut {
    let trigger = &app.active_trigger;
    match trigger.mode {
        avoxado_core::TriggerMode::Toggle => {
            let chosen =
                app.tour.shortcut_confirmed || matches!(app.trigger_status, Some((true, _)));
            let key = trigger.toggle_key.trim();
            if !chosen {
                Shortcut::Unset(format!("{key} is not registered yet"))
            } else if cfg!(any(windows, target_os = "macos")) {
                Shortcut::Ready(format!("{key}, registered with the system"))
            } else {
                // On Linux, registering only succeeds on a desktop Avoxado
                // knows, so a success means the desktop owns the shortcut.
                Shortcut::Ready(format!("{key} through your desktop"))
            }
        }
        avoxado_core::TriggerMode::Hold => {
            let key = pretty_trigger_key(&trigger.key);
            if app.binding.hold.is_some() {
                Shortcut::Ready(format!("Hold {key} anywhere"))
            } else if trigger.key == "KEY_F9" {
                Shortcut::Limited(format!("{key} while Avoxado is in front"))
            } else {
                Shortcut::Unset(format!("No keyboard reports {key}"))
            }
        }
    }
}

/// One line of the readiness checklist.
struct Check {
    label: &'static str,
    status: Status,
    detail: String,
    /// The page where this can be fixed, when it is not ready yet.
    fix: Option<Page>,
    /// The fix is a command to run outside Avoxado, offered as "Copy fix".
    copies_fix: bool,
}

/// Where the first install stands: on the last page and in its hand-off.
fn readiness(app: &App) -> [Check; 4] {
    let (model, model_detail) = match &app.active_model {
        Some(name) => (Status::Ready, name.clone()),
        None if app.models.is_empty() => (Status::Missing, "No model yet".to_owned()),
        None => (Status::Limited, "Installed, still loading".to_owned()),
    };
    let (microphone, microphone_detail) = if app.tour.heard_voice {
        (Status::Ready, "Loud and clear".to_owned())
    } else if app.probe_error.is_some() {
        (Status::Missing, "Could not open it".to_owned())
    } else {
        (Status::Limited, "No voice heard yet".to_owned())
    };
    let (shortcut, shortcut_detail) = match shortcut_state(app) {
        Shortcut::Ready(detail) => (Status::Ready, detail),
        Shortcut::Limited(detail) => (Status::Limited, detail),
        Shortcut::Unset(detail) => (Status::Missing, detail),
    };
    let (typing, typing_detail) = if app.typer_ok {
        (Status::Ready, "Types into any app".to_owned())
    } else {
        (Status::Missing, "Needs keyboard access".to_owned())
    };
    [
        Check {
            label: "Model",
            status: model,
            detail: model_detail,
            fix: (model != Status::Ready).then_some(Page::Model),
            copies_fix: false,
        },
        Check {
            label: "Microphone",
            status: microphone,
            detail: microphone_detail,
            fix: (microphone != Status::Ready).then_some(Page::Microphone),
            copies_fix: false,
        },
        Check {
            label: "Shortcut",
            status: shortcut,
            detail: shortcut_detail,
            fix: (shortcut != Status::Ready).then_some(Page::Shortcut),
            copies_fix: false,
        },
        Check {
            label: "Text output",
            status: typing,
            detail: typing_detail,
            fix: None,
            copies_fix: typing == Status::Missing,
        },
    ]
}

/// The one-line hand-off shown on the dictate screen after "Get started".
pub(crate) fn handoff(app: &App) -> String {
    if app.active_model.is_none() {
        return "Almost ready. Download a model to start dictating.".to_owned();
    }
    let trigger = &app.active_trigger;
    match trigger.mode {
        avoxado_core::TriggerMode::Toggle => {
            format!("You're set. Press {} to dictate.", trigger.toggle_key)
        }
        avoxado_core::TriggerMode::Hold => format!(
            "You're set. Hold {} to dictate.",
            pretty_trigger_key(&trigger.key)
        ),
    }
}

/// Draw the walkthrough into the sheet's body slot.
pub fn draw(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    let now = Instant::now();
    let time = ui.input(|input| input.time as f32);
    let pointer = ui.ctx().pointer_latest_pos();

    // Arrow keys page. Nothing on these pages takes text input.
    let (next_key, back_key) = ui.input(|input| {
        let plain = !input.modifiers.any();
        (
            plain && input.key_pressed(egui::Key::ArrowRight),
            plain && input.key_pressed(egui::Key::ArrowLeft),
        )
    });
    let question_open = app.tour.confirm_model.is_some() || app.consent.is_some();
    if back_key {
        if !question_open {
            app.tour.back();
        }
    } else if next_key && app.tour.sweep.is_none() && !question_open {
        app.tour.forward();
    }

    // "Get started" ends with a short light sweep; the clickwrap gate
    // follows, and only agreeing leaves the tour (see `draw_consent`).
    if app
        .tour
        .sweep
        .is_some_and(|started| now.saturating_duration_since(started) >= SWEEP)
    {
        app.tour.sweep = None;
        if app.consent_accepted {
            app.finish_walkthrough();
        } else {
            app.consent = Some(Consent::default());
        }
        return;
    }

    let body = ui.available_rect_before_wrap();
    let stage = egui::Rect::from_min_size(body.min, egui::vec2(body.width(), STAGE_HEIGHT));
    let footer = egui::Rect::from_min_max(
        egui::pos2(body.left(), body.bottom() - CONTROL_HEIGHT),
        body.max,
    );
    let middle = egui::Rect::from_min_max(
        egui::pos2(body.left(), stage.bottom() + GAP),
        egui::pos2(body.right(), footer.top() - GAP),
    );

    if app.tour.page() == Page::Model {
        model_housekeeping(app, now);
    }
    let page = app.tour.page();
    let (outgoing, eased) = app.tour.slide_state(now);
    let forward = outgoing.is_none_or(|from| page.index() >= from.index());
    let (incoming, leaving) = strip(forward, eased, body.width());

    // The mascot is clickable wherever it stands on the incoming stage.
    let placed = stage.translate(egui::vec2(incoming, 0.0));
    if let Some((center, radius)) = stage::mascot_spot(page, placed)
        && ui
            .interact(
                egui::Rect::from_center_size(center, egui::vec2(radius, radius) * 2.6),
                egui::Id::new(("walkthrough-avo", page)),
                egui::Sense::click(),
            )
            .clicked()
    {
        app.tour.poke(now);
    }

    let live = snapshot(app, page, time, pointer, now);
    stage::paint(
        ui,
        theme,
        &live,
        page,
        stage.translate(egui::vec2(incoming, 0.0)),
        &Props::of(app, page),
    );
    if let Some(from) = outgoing {
        let outgoing_live = snapshot(app, from, time, pointer, now);
        stage::paint(
            ui,
            theme,
            &outgoing_live,
            from,
            stage.translate(egui::vec2(leaving, 0.0)),
            &Props::of(app, from),
        );
    }

    controls::middle(app, ui, theme, middle, outgoing, eased, forward);
    controls::footer(app, ui, theme, footer);
    if app.tour.confirm_model.is_some() {
        draw_model_question(app, ui, theme);
    }
}

/// Whether advancing from `current` to `target` asks the download
/// question first: only when nothing can recognize speech yet (no model
/// installed or active, and no download under way), and only when the
/// move would skip past the model page or leave the tour.
fn should_confirm(app: &App, current: Page, target: Page) -> bool {
    confirm_needed(
        app.active_model.is_some() || !app.models.is_empty(),
        app.downloads.any_active(),
        current,
        target,
    )
}

/// The pure core of [`should_confirm`], parameterized for tests.
fn confirm_needed(has_model: bool, downloading: bool, current: Page, target: Page) -> bool {
    if has_model || downloading {
        return false;
    }
    match current {
        // Leaving the model page forward skips the download affordance.
        Page::Model => target.index() > Page::Model.index(),
        // Get started leaves the tour itself.
        Page::Ready => true,
        _ => false,
    }
}

/// "No model yet": ask before letting the user past the model page or out
/// of the walkthrough entirely. Downloading is the offered action;
/// continuing without a model resumes the interrupted control.
fn draw_model_question(app: &mut App, ui: &mut egui::Ui, theme: &Theme) {
    let size = chosen_entry(&app.tour).map(|entry| entry.size_tag.clone());
    let download_label = match &size {
        Some(size) => format!("Download a model ({size})"),
        None => "Download a model".to_owned(),
    };
    let dialog = egui::Modal::new(egui::Id::new("walkthrough-model-question"))
        .backdrop_color(egui::Color32::from_black_alpha(124))
        .frame(
            egui::Frame::popup(&ui.ctx().global_style())
                .fill(theme.surface)
                .stroke(egui::Stroke::new(1.0, theme.line))
                .corner_radius(10.0)
                .inner_margin(16.0),
        )
        .show(ui.ctx(), |ui| {
            ui.set_width(300.0);
            ui.strong("Download a voice model first?");
            ui.label(
                "Dictation needs a model to turn your words into text. \
                 Download one now, or pick one later from the catalog.",
            );
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = CONTROL_GAP;
                let download = widgets::action_button(
                    ui,
                    theme,
                    &download_label,
                    egui::vec2(176.0, CONTROL_HEIGHT),
                    ButtonTone::Accent,
                    true,
                );
                let continue_anyway = widgets::chrome_button(
                    ui,
                    theme,
                    "Continue without",
                    egui::vec2(128.0, CONTROL_HEIGHT),
                    true,
                );
                (download.clicked(), continue_anyway.clicked())
            })
            .inner
        });

    let (download, continue_anyway) = dialog.inner;
    if download {
        app.tour.confirm_model = None;
        // Back to the model page, where the progress dial lives.
        app.tour.go(Page::Model);
        app.downloads.request(chosen_index(&app.tour));
        ui.ctx().request_repaint();
    } else if continue_anyway || dialog.should_close() {
        // Resume whatever the interrupted control was doing.
        if let Some(pending) = app.tour.confirm_model.take() {
            match pending {
                Pending::Finish => app.tour.sweep = Some(Instant::now()),
                Pending::Go(page) => app.tour.go(page),
            }
        }
        ui.ctx().request_repaint();
    }
}

/// The mandatory legal clickwrap, shown after the walkthrough's final
/// step (or over any other screen an install that never agreed lands
/// on). Both affirmations are required; there is no close button, and a
/// dismissal — backdrop click or Escape — quits the app at once. On
/// agreement the acceptance is recorded, so the gate never returns.
pub(crate) fn draw_consent(app: &mut App, ctx: &egui::Context, theme: &Theme) {
    let Some(gate) = app.consent.as_ref() else {
        return;
    };
    // The boxes are edited through a local copy; the gate's verdict is
    // written back below.
    let mut consent = Consent {
        terms: gate.terms,
        privacy: gate.privacy,
    };
    let dialog = egui::Modal::new(egui::Id::new("walkthrough-consent"))
        .backdrop_color(egui::Color32::from_black_alpha(160))
        .frame(
            egui::Frame::popup(&ctx.global_style())
                .fill(theme.surface)
                .stroke(egui::Stroke::new(1.0, theme.line))
                .corner_radius(10.0)
                .inner_margin(16.0),
        )
        .show(ctx, |ui| {
            ui.set_width(340.0);
            ui.strong("Agree to continue");
            ui.label(
                "Avoxado is brought to you by 6B Productions. Before it \
                 starts, please agree to both documents. Clicking one \
                 opens it in your browser.",
            );
            ui.add_space(8.0);
            let terms = consent_row(ui, theme, &mut consent.terms, "terms and conditions");
            let privacy = consent_row(ui, theme, &mut consent.privacy, "privacy policy");
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Dismissing this dialog quits Avoxado.")
                    .small()
                    .color(theme.muted),
            );
            ui.add_space(8.0);
            let agree = ui
                .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    widgets::action_button(
                        ui,
                        theme,
                        "Agree & continue",
                        egui::vec2(156.0, CONTROL_HEIGHT),
                        ButtonTone::Accent,
                        consent.terms && consent.privacy,
                    )
                    .clicked()
                })
                .inner;
            (agree, terms, privacy)
        });

    let (agree, terms_link, privacy_link) = dialog.inner;
    // The boxes were toggled on a local copy; carry the state across
    // frames, or every repaint would uncheck them again.
    if let Some(gate) = app.consent.as_mut() {
        gate.terms = consent.terms;
        gate.privacy = consent.privacy;
    }
    if agree {
        app.consent = None;
        app.accept_consent();
        if app.sheet_screen == super::SheetScreen::Walkthrough {
            app.finish_walkthrough();
        }
        ctx.request_repaint();
    } else if dialog.should_close() {
        // A dismissed clickwrap is a refusal: the app quits at once.
        app.quit_requested = true;
    } else if terms_link || privacy_link {
        app.open_url(if terms_link {
            super::settings::TERMS_URL
        } else {
            super::settings::PRIVACY_URL
        });
        ctx.request_repaint();
    }
}

/// One affirmation row: a checkbox followed by "Agree with `doc`", where
/// the document's name is a link into the browser and the plain words
/// toggle the box. Returns whether the link was clicked.
fn consent_row(ui: &mut egui::Ui, theme: &Theme, checked: &mut bool, doc: &str) -> bool {
    let mut link_clicked = false;
    ui.horizontal(|ui| {
        ui.add(egui::Checkbox::without_text(checked));
        let words = ui.add(
            egui::Label::new(egui::RichText::new("Agree with ").color(theme.ink))
                .sense(egui::Sense::click()),
        );
        if words.clicked() {
            *checked = !*checked;
        }
        let link = ui.add(
            egui::Label::new(egui::RichText::new(doc).color(theme.accent).underline())
                .sense(egui::Sense::click()),
        );
        if link.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if link.clicked() {
            link_clicked = true;
        }
    });
    link_clicked
}

/// Where the two pages sit during a slide: offsets of the incoming and the
/// outgoing stage from the slot. The stages travel as one strip with a
/// gutter between them, so the page arriving and the page leaving are
/// always exactly one step apart.
fn strip(forward: bool, eased: f32, width: f32) -> (f32, f32) {
    let step = width + GAP;
    let remaining = step * (1.0 - eased);
    let direction = if forward { 1.0 } else { -1.0 };
    (direction * remaining, direction * (remaining - step))
}

/// Repaint cadence: the pages animate, so the screen cannot rest while shown.
pub(crate) fn pacing(app: &App, now: Instant) -> Duration {
    if app.tour.animating(now) || app.tour.page() == Page::Model {
        SMOOTH
    } else {
        AMBIENT
    }
}

/// Start the chosen model once it is installed, and celebrate it once.
fn model_housekeeping(app: &mut App, now: Instant) {
    let index = chosen_index(&app.tour);
    let id = CATALOG.get(index).map(|entry| entry.id.as_str());
    let installed = app
        .models
        .iter()
        .any(|record| Some(record.name.as_str()) == id);
    if installed && !app.tour.model_activated {
        app.tour.model_activated = true;
        if let Some(record) = app
            .models
            .iter()
            .find(|record| Some(record.name.as_str()) == id)
        {
            app.session.send(Command::LoadModel(record.clone()));
        }
    }
    let state = app
        .download_states
        .lock()
        .ok()
        .and_then(|states| states.get(index).cloned());
    let done = matches!(state, Some(DownloadState::Done)) || installed;
    if done && !app.tour.celebrated_model {
        app.tour.celebrated_model = true;
        app.tour.hop(now);
    }
}

/// Collect what the stages paint this frame.
fn snapshot(app: &App, page: Page, time: f32, pointer: Option<Pos2>, now: Instant) -> Live {
    let (level, peaks) = if page == Page::Microphone {
        voice(app, time)
    } else {
        (0.0, [0.0; WAVEFORM_BARS])
    };
    let download = if page == Page::Model {
        let index = chosen_index(&app.tour);
        let installed = app.models.iter().any(|record| {
            Some(record.name.as_str()) == CATALOG.get(index).map(|entry| entry.id.as_str())
        });
        let state = app
            .download_states
            .lock()
            .ok()
            .and_then(|states| states.get(index).cloned());
        download(state.as_ref(), installed)
    } else {
        Download {
            stage: DownloadStage::Idle,
            fraction: 0.0,
        }
    };
    let glance = app
        .tour
        .glance
        .filter(|(_, since)| now.saturating_duration_since(*since) < Duration::from_millis(1200))
        .map(|(target, _)| target);
    let age = app.tour.started.elapsed().as_secs_f32();
    let greeting = (page == Page::Welcome && app.tour.pokes == 0 && (0.6..3.8).contains(&age))
        .then_some(("Hi. I'm Avo.", age - 0.6));
    Live {
        time,
        pointer,
        level,
        peaks,
        download,
        lights: readiness(app).map(|check| check.status),
        sweep: app
            .tour
            .sweep
            .map(|started| (started.elapsed().as_secs_f32() / SWEEP.as_secs_f32()).min(1.0)),
        celebrate: app
            .tour
            .arrived_ready
            .map(|arrived| arrived.elapsed().as_secs_f32()),
        glance,
        boing: app.tour.boing(now),
        quip: app.tour.line(now).or(greeting),
    }
}

/// The microphone's current level and envelope. The debug stand-in is the
/// only user of `time`, so release builds would warn about it.
#[cfg_attr(not(debug_assertions), allow(unused_variables))]
fn voice(app: &App, time: f32) -> (f32, [f32; WAVEFORM_BARS]) {
    #[cfg(debug_assertions)]
    if let Some(level) = stand_in::voice_level() {
        return (level, synthetic_peaks(time, level));
    }
    (app.probe_level, app.tour_waveform.peaks())
}

/// A speech-like envelope for the scripted demos.
fn speech(time: f32) -> f32 {
    let phrase = (0.5 + 0.5 * (time * 2.3).sin()).powi(2);
    phrase * (0.55 + 0.45 * (time * 9.1).sin().abs())
}

/// Peaks that look like speech, for stages that are not showing a voice.
fn synthetic_peaks(time: f32, energy: f32) -> [f32; WAVEFORM_BARS] {
    let mut peaks = [0.0; WAVEFORM_BARS];
    for (index, peak) in peaks.iter_mut().enumerate() {
        let wave =
            (index as f32 * 0.9 + time * 9.0).sin() * (index as f32 * 0.37 - time * 5.0).sin();
        *peak = energy * (0.25 + 0.75 * wave.abs());
    }
    peaks
}

fn download(state: Option<&DownloadState>, installed: bool) -> Download {
    #[cfg(debug_assertions)]
    if let Some(download) = stand_in::download() {
        return download;
    }
    Download::of(state, installed)
}

fn chosen_index(tour: &Tour) -> usize {
    let id = tour.tier.catalog_id(tour.languages);
    CATALOG
        .iter()
        .position(|entry| entry.id == id && entry.role == Role::Asr)
        .unwrap_or(0)
}

fn chosen_entry(tour: &Tour) -> Option<&'static CatalogEntry> {
    CATALOG.get(chosen_index(tour))
}

/// Debug builds only: stand-ins for a voice and a download, so stage states
/// can be screenshotted without speaking or downloading.
/// `AVOXADO_TOUR_VOICE` is a level from 0 to 1. `AVOXADO_TOUR_DOWNLOAD` is
/// `verifying`, a percentage, `done` or `failed`.
#[cfg(debug_assertions)]
mod stand_in {
    use std::sync::LazyLock;

    use super::{Download, DownloadStage};

    static VOICE: LazyLock<Option<f32>> =
        LazyLock::new(|| std::env::var("AVOXADO_TOUR_VOICE").ok()?.parse().ok());
    static DOWNLOAD: LazyLock<Option<String>> =
        LazyLock::new(|| std::env::var("AVOXADO_TOUR_DOWNLOAD").ok());

    pub(super) fn voice_level() -> Option<f32> {
        VOICE.filter(|level| level.is_finite())
    }

    pub(super) fn download() -> Option<Download> {
        let value = DOWNLOAD.as_deref()?;
        let (stage, fraction) = match value {
            "verifying" => (DownloadStage::Verifying, 0.0),
            "done" => (DownloadStage::Done, 1.0),
            "failed" => (DownloadStage::Failed, 0.0),
            _ => (DownloadStage::Progress, value.parse::<f32>().ok()? / 100.0),
        };
        Some(Download { stage, fraction })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::catalog::CANCELLED;

    /// Like a user paging through with arrows and dots.
    #[test]
    fn pages_run_in_order_and_stop_at_both_ends() {
        let mut page = Page::first();
        assert_eq!(page, Page::Welcome);
        assert_eq!(page.before(), None);
        while let Some(next) = page.after() {
            assert_eq!(next.index(), page.index() + 1);
            page = next;
        }
        assert_eq!(page, Page::Ready);
        assert_eq!(page.after(), None);
        assert_eq!(Page::last(), Page::Ready);
    }

    #[test]
    fn only_skipping_the_model_page_or_leaving_asks_the_question() {
        // With a model, or a download under way, nothing ever asks.
        for has in [true, false] {
            for busy in [true, false] {
                if has || busy {
                    for current in Page::ALL {
                        for target in Page::ALL {
                            assert!(
                                !confirm_needed(has, busy, current, target),
                                "{current:?} to {target:?} with has={has} busy={busy}"
                            );
                        }
                    }
                }
            }
        }
        // Nothing to recognize with: only leaving the model page forward
        // or leaving the tour asks. Moving backward never does, and
        // neither do the pages in between.
        let no_model = |current: Page, target: Page| confirm_needed(false, false, current, target);
        assert!(no_model(Page::Model, Page::Microphone));
        assert!(no_model(Page::Model, Page::Ready));
        assert!(!no_model(Page::Model, Page::Model));
        assert!(!no_model(Page::Model, Page::HowItWorks), "backward");
        assert!(!no_model(Page::Welcome, Page::HowItWorks));
        assert!(!no_model(Page::HowItWorks, Page::Model));
        assert!(!no_model(Page::Microphone, Page::Shortcut));
        assert!(!no_model(Page::Shortcut, Page::Ready));
        assert!(no_model(Page::Ready, Page::Ready), "Get started");
        for target in Page::ALL {
            assert!(!no_model(Page::Welcome, target), "before the model page");
        }
    }

    #[test]
    fn the_tour_moves_skips_and_never_slides_to_the_same_page() {
        let mut tour = Tour {
            languages: Languages::English,
            ..Tour::default()
        };
        assert_eq!(tour.page(), Page::Welcome);
        tour.back();
        assert_eq!(tour.page(), Page::Welcome, "before the first page: stay");
        tour.page = Page::Microphone;
        let before = tour.slide;
        tour.go(Page::Microphone);
        assert_eq!(tour.slide, before, "same page: no new slide");
        tour.forward();
        assert_eq!(
            tour.slide.unwrap().0,
            Page::Microphone,
            "slide leaves the page shown"
        );
        tour.skip();
        assert_eq!(tour.page(), Page::Ready);
        assert!(tour.arrived_ready.is_some());
    }

    #[test]
    fn a_slide_eases_from_its_old_page_and_settles() {
        let mut tour = Tour::default();
        tour.forward();
        let (outgoing, _) = tour.slide_state(tour.started);
        assert_eq!(outgoing, Some(Page::Welcome));
        // Long after the slide began there is nothing left to paint beside the page.
        let later = Instant::now() + SLIDE * 2;
        assert_eq!(tour.slide_state(later), (None, 1.0));
    }

    #[test]
    fn every_suggested_model_exists_in_the_catalog() {
        for tier in Tier::ALL {
            for languages in [Languages::English, Languages::Many] {
                let id = tier.catalog_id(languages);
                let entry = CATALOG.iter().find(|entry| entry.id == id).unwrap();
                assert_eq!(entry.role, Role::Asr, "{id} must be a dictation model");
            }
        }
        // Smaller tier, smaller download.
        let size = |tier: Tier| {
            let id = tier.catalog_id(Languages::English);
            CATALOG
                .iter()
                .find(|entry| entry.id == id)
                .unwrap()
                .size_bytes
        };
        assert!(
            size(Tier::Fast) < size(Tier::Everyday) && size(Tier::Everyday) < size(Tier::Sharper)
        );
    }

    #[test]
    fn the_first_model_follows_the_system_language() {
        assert_eq!(
            Languages::from_locale(Some("en_US.UTF-8")),
            Languages::English
        );
        assert_eq!(Languages::from_locale(Some("en_GB")), Languages::English);
        assert_eq!(Languages::from_locale(Some("it_IT.UTF-8")), Languages::Many);
        // Unknown means "could be anything": cover everything.
        assert_eq!(Languages::from_locale(Some("C")), Languages::Many);
        assert_eq!(Languages::from_locale(None), Languages::Many);
    }

    #[test]
    fn downloads_read_as_idle_verified_progress_done_or_failed() {
        use DownloadStage as S;
        let idle = Download {
            stage: S::Idle,
            fraction: 0.0,
        };
        assert_eq!(Download::of(None, false), idle);
        assert_eq!(Download::of(Some(&DownloadState::Idle), false), idle);
        assert_eq!(
            Download::of(Some(&DownloadState::Failed(CANCELLED.to_owned())), false),
            idle,
            "a cancelled download is one that has not happened"
        );
        let done = Download {
            stage: S::Done,
            fraction: 1.0,
        };
        assert_eq!(Download::of(None, true), done, "already on disk");
        assert_eq!(Download::of(Some(&DownloadState::Done), false), done);
        assert_eq!(
            Download::of(
                Some(&DownloadState::Progress {
                    done: 25,
                    total: 100,
                    speed: 1.0
                }),
                false
            ),
            Download {
                stage: S::Progress,
                fraction: 0.25
            }
        );
        assert_eq!(
            Download::of(Some(&DownloadState::Verifying), false).stage,
            S::Verifying
        );
        assert_eq!(
            Download::of(Some(&DownloadState::Failed("offline".to_owned())), false).stage,
            S::Failed
        );
    }

    #[test]
    fn the_mascot_keeps_its_lines_short_and_rotates_them() {
        assert!(
            QUIPS
                .iter()
                .all(|line| !line.contains('!') && !line.contains("—"))
        );
        let mut tour = Tour::default();
        let now = Instant::now();
        tour.poke(now);
        tour.poke(now);
        assert_eq!(tour.line(now).map(|(line, _)| line), Some(QUIPS[1]));
        let later = now + LINE_LIFE + Duration::from_millis(1);
        assert_eq!(tour.line(later), None, "lines do not linger");
        // The squash dies out.
        assert_eq!(tour.boing(now + Duration::from_secs(2)), 0.0);
    }

    #[test]
    fn a_slide_keeps_the_two_pages_one_step_apart() {
        const WIDTH: f32 = 528.0;
        let step = WIDTH + GAP;
        // Forward: the new page waits a step to the right of the old one.
        assert_eq!(strip(true, 0.0, WIDTH), (step, 0.0));
        assert_eq!(strip(true, 1.0, WIDTH), (0.0, -step));
        // Backward is the mirror image.
        assert_eq!(strip(false, 0.0, WIDTH), (-step, 0.0));
        assert_eq!(strip(false, 1.0, WIDTH), (0.0, step));
        let mut previous = f32::MAX;
        for step_index in 0..=20 {
            let eased = step_index as f32 / 20.0;
            for forward in [true, false] {
                let (incoming, leaving) = strip(forward, eased, WIDTH);
                // The old page's far edge sits a gutter from the new page,
                // on whichever side it is leaving.
                let gutter = if forward {
                    incoming - (leaving + WIDTH)
                } else {
                    leaving - (incoming + WIDTH)
                };
                assert!(
                    (gutter - GAP).abs() < 0.01,
                    "eased {eased}, forward {forward}"
                );
                // And the new page only ever comes closer to its slot.
                assert!(incoming.abs() <= previous + 0.01, "eased {eased}");
            }
            previous = step * (1.0 - eased);
        }
    }

    #[test]
    fn synthetic_speech_stays_inside_its_envelope() {
        for step in 0..700 {
            let time = step as f32 * 0.01;
            assert!((0.0..=1.0).contains(&speech(time)), "speech({time})");
        }
        let peaks = synthetic_peaks(1.0, 0.5);
        assert!(peaks.iter().all(|peak| (0.0..=0.5).contains(peak)));
        assert_eq!(synthetic_peaks(1.0, 0.0), [0.0; WAVEFORM_BARS]);
    }

    #[test]
    fn the_walkthrough_copy_keeps_the_house_rules() {
        for page in Page::ALL {
            for text in [page.title(), page.blurb()] {
                assert!(!text.contains('—') && !text.contains('–') && !text.contains('!'));
            }
        }
    }
}
