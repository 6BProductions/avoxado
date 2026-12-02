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

/// What the punctuation model will do in a given context, stated honestly
/// before anyone clicks. The rules always run; this is about the second
/// stage, so the sheet can say when "Fix punctuation" fixes less than all
/// of the punctuation.
///
/// Which arms construct depends on the lane — `NotBuilt` only off the
/// sherpa feature, the other three only on it — a split the dead-code lint
/// cannot see across, so the allowance rides here rather than at the
/// callers.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PunctuationSupport {
    /// English is the chosen language and the weights are on disk: the
    /// model joins the pipeline.
    Ready,
    /// This build has no sherpa lane, so no punctuation model exists.
    NotBuilt,
    /// The model is English-only and either no model is active or the
    /// active one is not English-only, so it stays out of the way.
    NeedsEnglish,
    /// English is the chosen language but the weights were never
    /// downloaded, so there is nothing to load yet.
    NotInstalled,
}

/// Which of [`PunctuationSupport`]'s states this context is in. The same
/// two facts [`Punctuation`] itself acts on — English chosen, weights on
/// disk — so the sheet's word about the button is the pipeline's deed.
pub(crate) fn punctuation_support(
    models_dir: &std::path::Path,
    language: Option<&str>,
) -> PunctuationSupport {
    #[cfg(feature = "sherpa")]
    {
        if language != Some("en") {
            return PunctuationSupport::NeedsEnglish;
        }
        if model_dir(models_dir).join("model.int8.onnx").exists() {
            PunctuationSupport::Ready
        } else {
            PunctuationSupport::NotInstalled
        }
    }
    #[cfg(not(feature = "sherpa"))]
    {
        let _ = (models_dir, language);
        PunctuationSupport::NotBuilt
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

/// Where the English punctuation model installs. Mirrors the catalog's
/// `punct-en` entry (`Role::Punctuate` lands in a hidden subdir the model
/// registry ignores) — one folder, one name, both readers agree.
#[cfg(feature = "sherpa")]
fn model_dir(models_dir: &std::path::Path) -> std::path::PathBuf {
    models_dir.join(".punct").join("punct-en")
}

#[cfg(feature = "sherpa")]
impl Punctuation {
    fn new(context: &Context<'_>) -> Self {
        // Picking an English-only model IS choosing English today. A
        // multilingual model does not choose a language, so the model stays
        // out of the way rather than punctuating the wrong tongue.
        let dir = (context.language == Some("en")).then(|| model_dir(context.models_dir));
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

    /// A throwaway models dir with (or without) a punctuation model in it.
    /// Only the file's presence is asked after, so empty bytes stand in for
    /// real weights.
    #[cfg(feature = "sherpa")]
    fn scratch_models_dir(with_weights: bool) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "avoxado-punct-support-{}-{}",
            std::process::id(),
            with_weights as u8
        ));
        let punct = dir.join(".punct").join("punct-en");
        std::fs::create_dir_all(&punct).unwrap();
        if with_weights {
            std::fs::write(punct.join("model.int8.onnx"), b"").unwrap();
        }
        dir
    }

    #[test]
    fn punctuation_support_states_what_the_model_will_do() {
        // The model is English-only: without English chosen it stays out of
        // the way, whether nothing is active or the active model is not
        // English-only. A build without the sherpa lane has no model to
        // speak of and answers NotBuilt for every question.
        #[cfg(feature = "sherpa")]
        {
            assert_eq!(
                punctuation_support(std::path::Path::new(""), None),
                PunctuationSupport::NeedsEnglish
            );
            assert_eq!(
                punctuation_support(std::path::Path::new(""), Some("multi")),
                PunctuationSupport::NeedsEnglish
            );
        }
        #[cfg(not(feature = "sherpa"))]
        for language in [None, Some("multi"), Some("en")] {
            assert_eq!(
                punctuation_support(std::path::Path::new(""), language),
                PunctuationSupport::NotBuilt
            );
        }

        #[cfg(feature = "sherpa")]
        {
            // English chosen, weights never downloaded.
            let empty = scratch_models_dir(false);
            assert_eq!(
                punctuation_support(&empty, Some("en")),
                PunctuationSupport::NotInstalled
            );

            // English chosen, weights on disk.
            let full = scratch_models_dir(true);
            assert_eq!(
                punctuation_support(&full, Some("en")),
                PunctuationSupport::Ready
            );
            let _ = std::fs::remove_dir_all(full);
            let _ = std::fs::remove_dir_all(empty);
        }
    }
}
