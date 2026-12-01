// SPDX-License-Identifier: AGPL-3.0-or-later
//! Audio cleanup, the first plug-in. It is the code the controller used to run inline, moved behind the
//! audio seam: an 80 Hz high-pass filter when noise suppression is on, then
//! software gain.

use avoxado_core::{AudioProcessor, PluginId, PluginManifest, PluginSettings};
use serde::{Deserialize, Serialize};

use super::{Plugin, store};
#[cfg(feature = "gui")]
use crate::gui::theme::Theme;
#[cfg(feature = "gui")]
use crate::gui::widgets::{self, CONTROL_HEIGHT};
#[cfg(feature = "gui")]
use eframe::egui;

/// The plug-in's identifier, as written in `plugins.toml`.
pub(crate) const ID: &str = "audio-cleanup";

static MANIFEST: std::sync::LazyLock<PluginManifest> =
    std::sync::LazyLock::new(|| PluginManifest {
        id: PluginId(ID.to_owned()),
        name: "Audio cleanup".to_owned(),
        blurb: "Lifts your voice over steady room noise and sets the input level \
            before recognition."
            .to_owned(),
        premium: false,
    });

/// The plug-in's settings, as stored under `[audio-cleanup]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    /// Whether the plug-in runs at all.
    pub enabled: bool,
    /// Whether the 80 Hz high-pass filter is active.
    pub noise_suppression: bool,
    /// Software input gain, as a multiplier.
    pub gain: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            noise_suppression: true,
            gain: 1.0,
        }
    }
}

/// The plug-in.
pub(crate) struct AudioCleanup;

impl Plugin for AudioCleanup {
    fn manifest(&self) -> &PluginManifest {
        &MANIFEST
    }

    fn audio_processor(&self, settings: &PluginSettings) -> Option<Box<dyn AudioProcessor>> {
        let settings: Settings = settings.read(ID);
        settings.enabled.then(|| {
            Box::new(Processor::new(settings.noise_suppression, settings.gain))
                as Box<dyn AudioProcessor>
        })
    }
    fn enabled(&self, settings: &PluginSettings) -> Option<bool> {
        Some(settings.read::<Settings>(ID).enabled)
    }

    fn set_enabled(&self, settings: &mut PluginSettings, on: bool) {
        let mut current: Settings = settings.read(ID);
        current.enabled = on;
        store(settings, ID, current);
    }
}

/// The input gain the engine will hear: the chosen level while the plug-in
/// is on, unity while it is off. The Settings meter shows this level.
pub(crate) fn gain(settings: &PluginSettings) -> f32 {
    let settings: Settings = settings.read(ID);
    if settings.enabled { settings.gain } else { 1.0 }
}

/// The plug-in's audio processor. It carries the filter's state from one chunk
/// to the next, so an utterance processed in pieces comes out exactly as if
/// it had been processed whole.
pub(crate) struct Processor {
    noise_suppression: bool,
    gain: f32,
    /// The filter's previous input and output. `None` until the first
    /// sample of a session: the filter then starts from that sample, which
    /// gives it no switch-on transient.
    state: Option<(f32, f32)>,
}

impl Processor {
    pub(crate) fn new(noise_suppression: bool, gain: f32) -> Self {
        Self {
            noise_suppression,
            gain,
            state: None,
        }
    }
}

impl AudioProcessor for Processor {
    fn process(&mut self, samples: &mut [f32]) {
        if self.noise_suppression {
            high_pass(samples, &mut self.state);
        }
        // A gain within a hundredth of unity is unity: multiplying by it
        // would only round the samples.
        if (self.gain - 1.0).abs() > 0.01 {
            for sample in samples.iter_mut() {
                *sample = (*sample * self.gain).clamp(-1.0, 1.0);
            }
        }
    }

    fn reset(&mut self) {
        self.state = None;
    }
}

/// 80 Hz high-pass filter at 16 kHz, where `alpha = rc / (rc + dt)`,
/// `dt = 1 / 16000` and `rc = 1 / (2 * pi * 80)`. It attenuates stationary
/// noise: computer fans, air conditioners and desk vibrations.
fn high_pass(samples: &mut [f32], state: &mut Option<(f32, f32)>) {
    const ALPHA: f32 = 0.9695;
    let Some(&first) = samples.first() else {
        return;
    };
    let (mut previous_input, mut previous_output) = state.unwrap_or((first, first));
    for sample in samples.iter_mut() {
        let input = *sample;
        let output = ALPHA * (previous_output + input - previous_input);
        previous_input = input;
        previous_output = output;
        *sample = output;
    }
    *state = Some((previous_input, previous_output));
}

/// The input levels the sheet offers, each with the label the user reads.
#[cfg(feature = "gui")]
const GAINS: [(f32, &str); 5] = [
    (0.8, "0.8x (-2 dB)"),
    (1.0, "1.0x (Normal)"),
    (1.25, "1.25x (+2 dB)"),
    (1.5, "1.5x (+3.5 dB)"),
    (2.0, "2.0x (+6 dB)"),
];

/// What the input level row says about the current level.
#[cfg(feature = "gui")]
fn gain_note(gain: f32) -> &'static str {
    if (gain - 1.0).abs() < 0.05 {
        "Input gain is unchanged."
    } else if gain > 1.0 {
        "Software input boost is active."
    } else {
        "Software input reduction is active."
    }
}

/// The plug-in's rows on the Plug-ins tab: the noise filter and the input
/// level. Says whether either changed.
#[cfg(feature = "gui")]
pub(crate) fn draw(settings: &mut PluginSettings, ui: &mut egui::Ui, theme: &Theme) -> bool {
    let mut current: Settings = settings.read(ID);
    let before = current;

    ui.horizontal(|ui| {
        // The switch flips `current` in place when clicked.
        widgets::toggle_switch(
            ui,
            theme,
            &mut current.noise_suppression,
            "Stationary noise suppression",
        );
    });
    ui.add(egui::Label::new(
        egui::RichText::new("Reduces steady noise from fans and room hum.")
            .small()
            .color(theme.muted),
    ));

    ui.add_space(8.0);
    widgets::control_row(ui, CONTROL_HEIGHT, |ui| {
        let label = ui.label("Input gain");
        let selected = GAINS
            .iter()
            .find(|(value, _)| (current.gain - value).abs() < 0.05)
            .map_or("1.0x (Normal)", |(_, label)| *label);
        egui::ComboBox::from_id_salt("audio-cleanup-gain")
            .selected_text(selected)
            .width(200.0)
            .show_ui(ui, |ui| {
                for (value, label) in GAINS {
                    let is_selected = (current.gain - value).abs() < 0.05;
                    if widgets::dropdown_item(ui, is_selected, label).clicked() {
                        current.gain = value;
                    }
                }
            })
            .response
            .labelled_by(label.id);
    });
    ui.add_space(4.0);
    ui.add(egui::Label::new(
        egui::RichText::new(gain_note(current.gain))
            .small()
            .color(theme.muted),
    ));

    if current != before {
        store(settings, ID, current);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use avoxado_core::AudioProcessor;

    use super::*;

    fn run(processor: &mut Processor, samples: &[f32]) -> Vec<f32> {
        let mut out = samples.to_vec();
        processor.process(&mut out);
        out
    }

    #[test]
    fn unity_gain_without_the_filter_leaves_audio_intact() {
        let mut processor = Processor::new(false, 1.0);
        let original = [0.1, -0.2, 0.5, -0.8];
        assert_eq!(run(&mut processor, &original), original);
    }

    #[test]
    fn gain_scales_and_clamps() {
        let mut processor = Processor::new(false, 2.0);
        let scaled = run(&mut processor, &[0.2, -0.4, 0.8]);
        assert!((scaled[0] - 0.4).abs() < 1e-6);
        assert!((scaled[1] - -0.8).abs() < 1e-6);
        assert_eq!(scaled[2], 1.0, "clamped to full scale");
    }

    #[test]
    fn the_filter_blocks_dc() {
        // A constant offset has frequency 0 Hz and should decay to near zero.
        let mut processor = Processor::new(true, 1.0);
        let filtered = run(&mut processor, &[0.5f32; 1000]);
        assert!(filtered[999].abs() < 0.05);
    }

    #[test]
    fn processing_in_chunks_matches_processing_the_whole_utterance() {
        // A speech-like signal: a rising tone with a little noise on top.
        let signal: Vec<f32> = (0..4_000)
            .map(|n| {
                let t = n as f32 / 16_000.0;
                (t * 40.0_f32).sin() * 0.6 + ((n * 7919) % 13) as f32 / 130.0 - 0.05
            })
            .collect();

        let mut whole = Processor::new(true, 1.25);
        let expected = run(&mut whole, &signal);

        // The same signal in uneven chunks, as a capture device delivers it.
        let mut chunked = Processor::new(true, 1.25);
        let mut actual = Vec::with_capacity(signal.len());
        for piece in signal.chunks(733) {
            actual.extend(run(&mut chunked, piece));
        }
        for (expected, actual) in expected.iter().zip(&actual) {
            assert!(
                (expected - actual).abs() < 1e-6,
                "{expected} against {actual}"
            );
        }
    }

    #[test]
    fn reset_clears_the_carried_state() {
        let mut processor = Processor::new(true, 1.0);
        run(&mut processor, &[0.5f32; 100]);
        // Carried over, the filter has settled on "no signal" ...
        let carried = run(&mut processor, &[0.5f32; 100]);
        assert!(carried[99].abs() < 0.05);

        // ... and after a reset the next session starts from its own first
        // sample, exactly as a fresh processor would.
        processor.reset();
        let fresh_start = run(&mut processor, &[0.25, -0.25, 0.25]);
        assert_eq!(
            fresh_start,
            run(&mut Processor::new(true, 1.0), &[0.25, -0.25, 0.25])
        );
    }

    #[test]
    fn the_plug_in_follows_its_settings() {
        let mut settings = PluginSettings::default();
        let plugin = AudioCleanup;

        // Switched off, it contributes nothing; switched on again, one processor.
        plugin.set_enabled(&mut settings, false);
        assert_eq!(plugin.enabled(&settings), Some(false));
        assert!(plugin.audio_processor(&settings).is_none());
        plugin.set_enabled(&mut settings, true);
        assert!(plugin.audio_processor(&settings).is_some());

        // Switching the plug-in off and on leaves its other settings alone.
        let chosen = Settings {
            enabled: true,
            noise_suppression: false,
            gain: 2.0,
        };
        store(&mut settings, ID, chosen);
        plugin.set_enabled(&mut settings, false);
        plugin.set_enabled(&mut settings, true);
        assert_eq!(settings.read::<Settings>(ID), chosen);
        assert_eq!(gain(&settings), 2.0);
    }
}
