// SPDX-License-Identifier: AGPL-3.0-or-later
//! The plug-ins of this install:
//! the ones compiled into this build, and the ones the user brought.
//!
//! This is the one place that knows every plug-in. Each first-party plug-in
//! lives in its own file with what it says about itself, the processors it
//! contributes and its own settings rows; adding one is two lines here: an
//! entry in [`Plugins::built_in`] and an arm in [`draw_rows`]. Brought
//! plug-ins ("bring your own module") need no lines at all: they are
//! discovered on disk and speak for themselves through
//! [`avoxado_core::plugin_external`].

pub(crate) mod audio_cleanup;
pub(crate) mod external;
pub(crate) mod text_cleanup;

use avoxado_core::{
    AudioProcessor, BrokenPlugin, Entitlements, PluginManifest, PluginSettings, TextProcessor,
};
use serde::Serialize;
use tracing::debug;

#[cfg(feature = "gui")]
use crate::gui::theme::Theme;
#[cfg(feature = "gui")]
use eframe::egui;

/// One plug-in: what it says about itself and which processors it contributes.
pub(crate) trait Plugin {
    /// What the plug-in says about itself.
    fn manifest(&self) -> &PluginManifest;

    /// The processor the plug-in adds to the audio path, or `None` when it is
    /// switched off or has none.
    fn audio_processor(&self, settings: &PluginSettings) -> Option<Box<dyn AudioProcessor>> {
        let _ = settings;
        None
    }

    /// The processor the plug-in adds before text is typed, or `None` when it is
    /// switched off or has none.
    fn text_processor(
        &self,
        settings: &PluginSettings,
        context: &Context<'_>,
    ) -> Option<Box<dyn TextProcessor>> {
        let _ = (settings, context);
        None
    }

    /// Whether the plug-in is switched on, or `None` when it has no switch.
    fn enabled(&self, settings: &PluginSettings) -> Option<bool> {
        let _ = settings;
        None
    }

    /// Flip the plug-in's switch. A plug-in without one leaves this alone.
    fn set_enabled(&self, settings: &mut PluginSettings, on: bool) {
        let _ = (settings, on);
    }

    /// The brought plug-in behind this entry, if it is one. First-party
    /// plug-ins are drawn by their own code and need no way in; a brought
    /// one speaks through its declaration alone.
    fn external(&self) -> Option<&external::ExternalPlugin> {
        None
    }
}

/// What the pipeline knows while it builds its processors. A plug-in decides
/// which of these facts it needs. Some facts only a lane reads: without the
/// sherpa feature no built-in plug-in looks at either field, so the
/// never-read allowance rides here rather than at the callers.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(feature = "sherpa"), allow(dead_code))]
pub(crate) struct Context<'a> {
    /// Where models are installed.
    pub models_dir: &'a std::path::Path,
    /// The language of the active model, as its record states it (`en`,
    /// `multi`, ...). `None` while no model is active.
    pub language: Option<&'a str>,
}

impl Default for Context<'_> {
    fn default() -> Self {
        Self {
            models_dir: std::path::Path::new(""),
            language: None,
        }
    }
}

/// Every plug-in of this install, in the order their processors run, plus
/// every folder in the drop directory that could not be one.
pub(crate) struct Plugins {
    /// First-party first, then the brought ones, in folder-name order.
    plugins: Vec<Box<dyn Plugin>>,
    /// Folders that declared themselves and did not qualify.
    broken: Vec<BrokenPlugin>,
}

/// The processors of one configured plug-in set.
#[derive(Default)]
pub(crate) struct Pipeline {
    /// Run in order on every capture chunk.
    pub audio: Vec<Box<dyn AudioProcessor>>,
    /// Run in order on recognized text.
    pub text: Vec<Box<dyn TextProcessor>>,
}

impl Plugins {
    /// The plug-ins compiled into this build, in the order their processors run.
    pub(crate) fn built_in() -> Self {
        Self {
            plugins: vec![
                Box::new(audio_cleanup::AudioCleanup),
                Box::new(text_cleanup::TextCleanup),
            ],
            broken: Vec::new(),
        }
    }

    /// The plug-ins of this install: the built-in ones, then everything the
    /// user dropped into `plugins_dir` that satisfies the contract. Folders
    /// that do not are kept with their reasons, for the tab to show.
    pub(crate) fn discover(plugins_dir: &std::path::Path) -> Self {
        let mut plugins = Self::built_in();
        let (brought, broken) =
            external::load_all(avoxado_core::discover(plugins_dir), plugins_dir);
        plugins.plugins.extend(
            brought
                .into_iter()
                .map(|plugin| Box::new(plugin) as Box<dyn Plugin>),
        );
        plugins.broken = broken;
        plugins
    }

    /// Every plug-in, in pipeline order.
    pub(crate) fn all(&self) -> &[Box<dyn Plugin>] {
        &self.plugins
    }

    /// The folders that are not usable plug-ins, with why.
    pub(crate) fn broken(&self) -> &[BrokenPlugin] {
        &self.broken
    }

    /// The processors of every plug-in that is switched on and allowed.
    pub(crate) fn pipeline(
        &self,
        settings: &PluginSettings,
        grants: &Entitlements,
        context: &Context<'_>,
    ) -> Pipeline {
        let mut pipeline = Pipeline::default();
        for plugin in &self.plugins {
            // A locked plug-in contributes nothing, and that is the whole
            // of the purchase decision: no other code asks.
            if !grants.allows(plugin.manifest()) {
                continue;
            }
            pipeline.audio.extend(plugin.audio_processor(settings));
            pipeline
                .text
                .extend(plugin.text_processor(settings, context));
        }
        pipeline
    }
}

/// Draw one plug-in's own settings rows, and say whether any changed.
///
/// This is the sheet's vocabulary's one way in. Nothing else in this module
/// knows about the GUI, so the plug-ins work the same in the headless daemon.
#[cfg(feature = "gui")]
pub(crate) fn draw_rows(
    plugin: &dyn Plugin,
    settings: &mut PluginSettings,
    ui: &mut egui::Ui,
    theme: &Theme,
) -> bool {
    match plugin.manifest().id.as_str() {
        audio_cleanup::ID => audio_cleanup::draw(settings, ui, theme),
        text_cleanup::ID => text_cleanup::draw(settings, ui, theme),
        _ => match plugin.external() {
            // A brought plug-in draws its declared settings, schema-led.
            Some(external) => external::draw_settings(external, settings, ui, theme),
            None => false,
        },
    }
}

/// Write one plug-in's settings in memory.
///
/// Storing plain values cannot fail in practice. If it ever does, the
/// change is dropped and logged: a setting must not take the app down.
pub(crate) fn store<T: Serialize>(settings: &mut PluginSettings, id: &str, value: T) {
    if let Err(error) = settings.write(id, &value) {
        debug!(error = %error, id, "could not store plug-in settings");
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use avoxado_core::{PluginId, TextProcessor};

    use super::*;

    /// A premium plug-in whose only job is to add a text processor, so a test
    /// can tell whether it was let in.
    struct Paid;

    impl Plugin for Paid {
        fn manifest(&self) -> &PluginManifest {
            static MANIFEST: std::sync::LazyLock<PluginManifest> =
                std::sync::LazyLock::new(|| PluginManifest {
                    id: PluginId("paid".to_owned()),
                    name: "Paid".to_owned(),
                    blurb: "For customers.".to_owned(),
                    premium: true,
                });
            &MANIFEST
        }

        fn text_processor(
            &self,
            _settings: &PluginSettings,
            _context: &Context<'_>,
        ) -> Option<Box<dyn TextProcessor>> {
            struct Nothing;
            impl TextProcessor for Nothing {
                fn process(&mut self, text: String) -> String {
                    text
                }
            }
            Some(Box::new(Nothing))
        }
    }

    fn pipeline_of(
        plugins: &Plugins,
        settings: &PluginSettings,
        grants: &Entitlements,
    ) -> Pipeline {
        plugins.pipeline(settings, grants, &Context::default())
    }

    #[test]
    fn a_locked_plug_in_contributes_no_processor() {
        let plugins = Plugins {
            plugins: vec![Box::new(Paid)],
            broken: Vec::new(),
        };
        let locked = pipeline_of(
            &plugins,
            &PluginSettings::default(),
            &Entitlements::default(),
        );
        assert!(locked.audio.is_empty() && locked.text.is_empty());

        let mut grants = Entitlements::default();
        grants.grant(PluginId("paid".to_owned()));
        let unlocked = pipeline_of(&plugins, &PluginSettings::default(), &grants);
        assert_eq!(unlocked.text.len(), 1);
    }

    #[test]
    fn the_built_in_plug_ins_are_free_and_listed_in_pipeline_order() {
        let plugins = Plugins::built_in();
        let ids: Vec<_> = plugins
            .all()
            .iter()
            .map(|plugin| plugin.manifest().id.as_str())
            .collect();
        assert_eq!(ids, ["audio-cleanup", "text-cleanup"]);
        assert!(
            plugins
                .all()
                .iter()
                .all(|plugin| !plugin.manifest().premium)
        );

        // On their defaults, each contributes exactly its own processor.
        let pipeline = pipeline_of(
            &plugins,
            &PluginSettings::default(),
            &Entitlements::default(),
        );
        assert_eq!(pipeline.audio.len(), 1);
        assert_eq!(pipeline.text.len(), 1);
    }

    #[test]
    fn a_switched_off_plug_in_contributes_no_processor() {
        let plugins = Plugins::built_in();
        let mut settings = PluginSettings::default();
        for plugin in plugins.all() {
            plugin.set_enabled(&mut settings, false);
            assert_eq!(plugin.enabled(&settings), Some(false));
        }
        let pipeline = pipeline_of(&plugins, &settings, &Entitlements::default());
        assert!(pipeline.audio.is_empty() && pipeline.text.is_empty());
    }

    #[test]
    fn discovery_adds_the_brought_plug_ins_after_the_first_party_ones() {
        // An empty drop directory changes nothing: the same two plug-ins,
        // and nothing broken.
        let scratch =
            std::env::temp_dir().join(format!("avoxado-plugins-registry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let empty = Plugins::discover(&scratch);
        let ids: Vec<&str> = empty
            .all()
            .iter()
            .map(|p| p.manifest().id.as_str())
            .collect();
        assert_eq!(ids, ["audio-cleanup", "text-cleanup"]);
        assert!(empty.broken().is_empty());

        // A folder that cannot be a plug-in is kept with its reason ...
        let folder = scratch.join("not-a-plugin");
        std::fs::create_dir_all(&folder).unwrap();
        let broken = Plugins::discover(&scratch);
        assert_eq!(broken.broken().len(), 1);
        assert_eq!(broken.broken()[0].name, "not-a-plugin");
        assert_eq!(broken.broken()[0].reason, "is missing a plugin.toml");

        // ... and rescan replaces the whole set, so removing the folder
        // clears it again.
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(Plugins::discover(&scratch).broken().is_empty());
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
