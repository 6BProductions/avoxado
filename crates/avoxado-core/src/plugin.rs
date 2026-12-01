// SPDX-License-Identifier: AGPL-3.0-or-later
//! Plug-in contracts: the points
//! where a plug-in can attach to the dictation pipeline, what every plug-in
//! declares about itself, and who may run it.
//!
//! Types only. The list of plug-ins and the pipeline that runs them live in
//! the binary, which is the one place that links everything. A plug-in's
//! settings live in [`crate::plugin_settings`], and a plug-in discovered on
//! disk declares itself in [`crate::plugin_external`].
//!
//! Every field here is owned: first-party plug-ins build their manifest in a
//! `LazyLock`, while plug-ins discovered on disk carry strings read from
//! their own `plugin.toml`, replaced wholesale on a rescan.

use std::collections::BTreeSet;

/// Stable identifier of a plug-in: lowercase, hyphen-separated, never
/// reused. It names the plug-in in its settings, in a license and in the
/// pipeline, so it outlives any display name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PluginId(pub String);

impl PluginId {
    /// The identifier as it is written and stored.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a plug-in says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginManifest {
    /// Stable identifier.
    pub id: PluginId,
    /// Name shown on the Plug-ins tab.
    pub name: String,
    /// One sentence on what it does for the user.
    pub blurb: String,
    /// Whether a purchase, or some other grant, is needed before it runs.
    pub premium: bool,
}

/// Rewrites microphone audio before recognition: f32, 16 kHz, mono, in
/// chunks as the capture device delivers them.
///
/// A processor carries its own state from one chunk to the next, so a filter
/// sees a whole utterance as one signal however it is cut up. It runs on
/// the session thread and must be quick: audio waits for no one.
pub trait AudioProcessor: Send {
    /// Rewrite `samples` in place.
    fn process(&mut self, samples: &mut [f32]);

    /// Forget the carried state. Called when a session begins.
    fn reset(&mut self) {}
}

/// Rewrites recognized text before it is announced or typed.
///
/// Invariant 29 binds every processor: text it cannot improve goes out
/// unchanged, and no word is ever lost.
pub trait TextProcessor: Send {
    /// Return the improved `text`, or `text` itself.
    fn process(&mut self, text: String) -> String;
}

/// Which premium plug-ins this user may run.
///
/// The single place a purchase is decided. Ask [`allows`](Self::allows)
/// here, and keep licenses, keys and shops out of everything else.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Entitlements {
    granted: BTreeSet<PluginId>,
}

impl Entitlements {
    /// Allow one plug-in.
    pub fn grant(&mut self, id: PluginId) {
        self.granted.insert(id);
    }

    /// Whether `manifest` may run. Anything that is not premium always may.
    pub fn allows(&self, manifest: &PluginManifest) -> bool {
        !manifest.premium || self.granted.contains(&manifest.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(id: &str, premium: bool) -> PluginManifest {
        PluginManifest {
            id: PluginId(id.to_owned()),
            name: "A plug-in".to_owned(),
            blurb: "Does something.".to_owned(),
            premium,
        }
    }

    /// The pipeline owns its processors as `Vec<Box<dyn AudioProcessor>>` and sends
    /// them between threads: this only compiles while both traits stay
    /// object-safe and `Send`.
    #[test]
    fn processors_are_object_safe_and_can_change_threads() {
        fn boxed(audio: Box<dyn AudioProcessor>, text: Box<dyn TextProcessor>) -> Box<dyn Send> {
            Box::new((audio, text))
        }
        struct Nothing;
        impl AudioProcessor for Nothing {
            fn process(&mut self, _samples: &mut [f32]) {}
        }
        impl TextProcessor for Nothing {
            fn process(&mut self, text: String) -> String {
                text
            }
        }
        let _ = boxed(Box::new(Nothing), Box::new(Nothing));
    }

    #[test]
    fn a_free_plug_in_never_needs_a_grant() {
        assert!(Entitlements::default().allows(&manifest("audio-cleanup", false)));
    }

    #[test]
    fn a_premium_plug_in_runs_once_granted() {
        let voice = manifest("voice-filter", true);
        let mut grants = Entitlements::default();
        assert!(!grants.allows(&voice), "locked until something grants it");

        grants.grant(PluginId("voice-filter".to_owned()));
        assert!(grants.allows(&voice));

        // A grant is for one plug-in, not for everything.
        assert!(!grants.allows(&manifest("other-filter", true)));
    }

    #[test]
    fn a_plug_in_is_known_by_its_identifier() {
        assert_eq!(PluginId("text-cleanup".to_owned()).as_str(), "text-cleanup");
        assert_eq!(
            PluginId("text-cleanup".to_owned()),
            PluginId("text-cleanup".to_owned())
        );
        assert_ne!(
            PluginId("text-cleanup".to_owned()),
            PluginId("audio-cleanup".to_owned())
        );
    }
}
