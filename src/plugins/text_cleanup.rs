// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text cleanup, the second plug-in. It is the code the sheet used to run after the controller had
//! already typed the raw words, moved in front of the typing: a set of
//! rules, then the English punctuation and casing model when it is
//! installed and English is the chosen language.
//!
//! Sitting in the pipeline, it now reaches what other applications receive.
//! They get the tidied text, the same text the sheet shows, and the
//! plug-in's switch is what reverses it.

use avoxado_core::{PluginId, PluginManifest, PluginSettings, TextProcessor};
use serde::{Deserialize, Serialize};
#[cfg(feature = "sherpa")]
use tracing::debug;

use super::{Context, Plugin, store};
#[cfg(feature = "gui")]
use crate::gui::theme::Theme;
#[cfg(feature = "gui")]
use eframe::egui;

/// The plug-in's identifier, as written in `plugins.toml`.
pub(crate) const ID: &str = "text-cleanup";

static MANIFEST: std::sync::LazyLock<PluginManifest> =
    std::sync::LazyLock::new(|| PluginManifest {
        id: PluginId(ID.to_owned()),
        name: "Text cleanup".to_owned(),
        blurb: "Drops fillers and stutters and adds capitals and punctuation \
            before text is typed."
            .to_owned(),
        premium: false,
    });

/// The plug-in's settings, as stored under `[text-cleanup]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    /// Whether recognized text is tidied before it is typed.
    pub enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// The plug-in.
pub(crate) struct TextCleanup;

impl Plugin for TextCleanup {
    fn manifest(&self) -> &PluginManifest {
        &MANIFEST
    }

    fn text_processor(
        &self,
        settings: &PluginSettings,
        context: &Context<'_>,
    ) -> Option<Box<dyn TextProcessor>> {
        let settings: Settings = settings.read(ID);
        settings
            .enabled
            .then(|| Box::new(Processor::new(context)) as Box<dyn TextProcessor>)
    }

    fn enabled(&self, settings: &PluginSettings) -> Option<bool> {
        Some(settings.read::<Settings>(ID).enabled)
    }

    fn set_enabled(&self, settings: &mut PluginSettings, on: bool) {
        store(settings, ID, Settings { enabled: on });
    }
}

/// The plug-in's rows on the Plug-ins tab. Its one setting is the switch
/// the card already shows, so there is nothing more to draw.
#[cfg(feature = "gui")]
pub(crate) fn draw(settings: &mut PluginSettings, ui: &mut egui::Ui, theme: &Theme) -> bool {
    let _ = (settings, ui, theme);
    false
}

/// The plug-in's text processor: the rules, then the punctuation model.
pub(crate) struct Processor {
    #[cfg(feature = "sherpa")]
    punctuation: Punctuation,
}

impl Processor {
    // The context is only read on the sherpa lane, where the punctuation
    // model needs the models folder and the language.
    #[cfg_attr(not(feature = "sherpa"), allow(unused_variables))]
    fn new(context: &Context<'_>) -> Self {
        Self {
            #[cfg(feature = "sherpa")]
            punctuation: Punctuation::new(context),
        }
    }
}

impl TextProcessor for Processor {
    fn process(&mut self, text: String) -> String {
        let tidied = tidy(&text);
        #[cfg(feature = "sherpa")]
        let tidied = self.punctuation.apply(tidied);
        tidied
    }
}

/// The optional English punctuation and casing model, loaded on first use
/// by whichever thread runs the processor. The session thread for dictation,
/// the sheet's thread for "Fix punctuation".
#[cfg(feature = "sherpa")]
struct Punctuation {
    /// Where the weights live. Set only while English is the chosen
    /// language, because the model is English-only.
    dir: Option<std::path::PathBuf>,
    model: Option<avoxado_engine_sherpa::Punctuator>,
    /// Set when a load failed for a reason that will not change this run,
    /// such as corrupt weights. A missing download stays retryable: the
    /// user may install it at any time.
    load_failed: bool,
}

#[cfg(feature = "sherpa")]
impl Punctuation {
    fn new(context: &Context<'_>) -> Self {
        // Picking an English-only model IS choosing English today. A
        // multilingual model does not choose a language, so the model stays
        // out of the way rather than punctuating the wrong tongue.
        let dir = (context.language == Some("en"))
            .then(|| context.models_dir.join(".punct").join("punct-en"));
        Self {
            dir,
            model: None,
            load_failed: false,
        }
    }

    fn apply(&mut self, text: String) -> String {
        // The model is 7.5 MB and loads in about a tenth of a second, once,
        // on the thread that first needs it.
        if self.model.is_none()
            && !self.load_failed
            && let Some(dir) = &self.dir
            && dir.join("model.int8.onnx").exists()
        {
            match avoxado_engine_sherpa::Punctuator::load(dir) {
                Ok(model) => self.model = Some(model),
                Err(error) => {
                    debug!(error = %error, "punctuation model failed to load");
                    self.load_failed = true;
                }
            }
        }
        match &self.model {
            // Invariant 29: a model that fails inside `fix` hands the text
            // back unchanged.
            Some(model) => model.fix(&text),
            None => text,
        }
    }
}

/// Tidy recognized speech with plain rules: drop verbal fillers and
/// repeated stutters, capitalize the first word and anything after a
/// sentence end, and end with a full stop if there is none.
///
/// The output is never empty unless every word was a filler, and no word
/// the rules keep is altered.
pub(crate) fn tidy(input: &str) -> String {
    let text = input.trim();
    if text.is_empty() {
        return String::new();
    }

    let words: Vec<&str> = text.split_whitespace().collect();
    let mut kept = Vec::new();
    let mut previous = String::new();

    const FILLERS: [&str; 8] = [
        "um",
        "uh",
        "er",
        "ah",
        "like",
        "basically",
        "literally",
        "actually",
    ];

    for word in words {
        let bare = word
            .trim_matches(|c: char| c.is_ascii_punctuation())
            .to_lowercase();

        if FILLERS.contains(&bare.as_str()) {
            continue;
        }

        // A word repeated straight away is a stutter. The first one stays.
        if !bare.is_empty() && bare == previous {
            continue;
        }
        if !bare.is_empty() {
            previous = bare;
        }

        kept.push(word);
    }

    if kept.is_empty() {
        return String::new();
    }

    let joined = kept.join(" ");

    let mut result = String::with_capacity(joined.len() + 2);
    let mut capitalize_next = true;

    for ch in joined.chars() {
        if capitalize_next && ch.is_alphabetic() {
            for upper in ch.to_uppercase() {
                result.push(upper);
            }
            capitalize_next = false;
        } else {
            result.push(ch);
            if ch == '.' || ch == '?' || ch == '!' {
                capitalize_next = true;
            }
        }
    }

    if let Some(last) = result.chars().last()
        && !['.', '!', '?', ';', ':'].contains(&last)
    {
        result.push('.');
    }

    result
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn the_rules_drop_fillers_and_stutters_and_end_sentences() {
        let raw = "um basically we need to uh review the the product requirements";
        assert_eq!(tidy(raw), "We need to review the product requirements.");

        // Punctuation the engine already produced is kept, and the next
        // sentence is capitalized.
        assert_eq!(
            tidy("actually is this working correctly?"),
            "Is this working correctly?"
        );
    }

    #[test]
    fn the_rules_keep_every_other_word() {
        // Invariant 29: nothing is lost that the rules do not remove on purpose.
        assert_eq!(
            tidy("Send the report by Friday, thanks"),
            "Send the report by Friday, thanks."
        );
        assert_eq!(tidy("we we we ship it"), "We ship it.");
        // An apostrophe is part of its word, not a stutter marker.
        assert_eq!(tidy("it's it's fine"), "It's fine.");
        // A sentence that already ends properly is left to end that way.
        assert_eq!(tidy("is it ready?"), "Is it ready?");
    }

    #[test]
    fn nothing_in_gives_nothing_out() {
        assert_eq!(tidy(""), "");
        assert_eq!(tidy("   "), "");
        assert_eq!(tidy("um uh"), "");
    }

    #[test]
    fn the_processor_tidies_text_even_without_the_punctuation_model() {
        // No model is active, so none is looked for: the rules alone run,
        // and the text comes back ready to type.
        let mut processor = Processor::new(&Context::default());
        assert_eq!(
            processor.process("uh hello there".to_owned()),
            "Hello there."
        );
    }

    #[test]
    fn the_plug_in_follows_its_settings() {
        let mut settings = PluginSettings::default();
        let plugin = TextCleanup;
        assert_eq!(plugin.enabled(&settings), Some(true), "on by default");

        plugin.set_enabled(&mut settings, false);
        assert_eq!(plugin.enabled(&settings), Some(false));
        assert!(
            plugin
                .text_processor(&settings, &Context::default())
                .is_none()
        );

        plugin.set_enabled(&mut settings, true);
        assert!(
            plugin
                .text_processor(&settings, &Context::default())
                .is_some()
        );
    }
}
