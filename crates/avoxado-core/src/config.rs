// SPDX-License-Identifier: AGPL-3.0-or-later
//! Effective configuration.
//!
//! Precedence: CLI overrides > config file > built-in defaults. Every field
//! carries `#[serde(default)]` so partial TOML files are valid, and unknown
//! keys are rejected to catch typos the moment they are written.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Error, Result, paths::Paths};

/// How a dictation session is triggered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TriggerMode {
    /// Push to talk: the session runs while the key is held.
    Hold,
    /// Tap once to start, tap again to stop.
    Toggle,
}

/// Text output backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TyperChoice {
    /// Prefer the native keyboard backend, fall back to clipboard paste.
    Auto,
    /// Synthetic keyboard events only (kernel uinput on Linux, `SendInput`
    /// on Windows, `CGEventPost` on macOS).
    Uinput,
    /// Clipboard paste with a synthetic paste keystroke only.
    Clipboard,
}

/// Session trigger settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Trigger {
    /// Trigger interaction mode.
    pub mode: TriggerMode,
    /// Key name in the platform backend's vocabulary (evdev name on Linux,
    /// e.g. `KEY_RIGHTALT`; the per-OS backends document theirs).
    pub key: String,
    /// Desktop-wide shortcut registered for toggle mode.
    pub toggle_key: String,
}

impl Default for Trigger {
    fn default() -> Self {
        Self {
            mode: if cfg!(any(windows, target_os = "macos")) {
                TriggerMode::Hold
            } else {
                TriggerMode::Toggle
            },
            key: if cfg!(any(windows, target_os = "macos")) {
                "KEY_F5"
            } else {
                "KEY_RIGHTALT"
            }
            .to_owned(),
            toggle_key: "F5".to_owned(),
        }
    }
}

/// Phrasebook (voice commands) settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PhrasebookCfg {
    /// Whether spoken commands are rewritten to punctuation and edits.
    pub enabled: bool,
}

impl Default for PhrasebookCfg {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// Extra directories watched for droppable models, in addition to the
/// default models directory.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WatchCfg {
    /// Watched paths; a leading `~` is expanded at load time.
    pub paths: Vec<PathBuf>,
}

/// XDG/session autostart settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AutostartCfg {
    /// Whether the daemon registers itself to start at login.
    pub enabled: bool,
}

/// First-launch walkthrough settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OnboardingCfg {
    /// Whether the setup walkthrough opens on launch. It is on until the
    /// walkthrough is finished, and Settings can turn it back on.
    pub show_on_launch: bool,
    /// Legacy: the clickwrap gate this once recorded is gone (0.5.61).
    /// The field stays so existing config files keep parsing under
    /// `deny_unknown_fields`; it is read by nothing.
    pub terms_accepted: bool,
}

impl Default for OnboardingCfg {
    fn default() -> Self {
        Self {
            show_on_launch: true,
            terms_accepted: false,
        }
    }
}

/// Continuous-dictation settings (feature `continuous` at runtime).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContinuousCfg {
    /// Whether sessions run the draft pipeline (stabilized partials,
    /// VAD endpoints) instead of the legacy batch path.
    pub enabled: bool,
    /// VAD sensitivity preset 1 (strict) … 3 (eager); maps onto the
    /// Silero speech-probability threshold 0.6 / 0.5 / 0.35.
    pub vad_sensitivity: u8,
    /// Trailing-silence hangover in milliseconds before a segment
    /// closes (clamped to 300–3 000; see [`ContinuousCfg::vad_silence_seconds`]).
    pub silence_ms: u32,
    /// Allow in-place correction of the words still being spoken
    /// ("Correct text in place"). Off by default and opt-in: it is the
    /// one part of live dictation that rewrites text already sitting in
    /// the target window. It only takes effect when the human-input
    /// watcher is available — without it, sessions run append-only no
    /// matter what this says.
    pub revision_enabled: bool,
    /// Registry name of an offline model that re-decodes each finished
    /// segment for the final text (Tier B). `None` = finals come from
    /// the draft engine alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refine_model: Option<String>,
}

impl Default for ContinuousCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            vad_sensitivity: 2,
            silence_ms: 400,
            revision_enabled: false,
            refine_model: None,
        }
    }
}

impl ContinuousCfg {
    /// The Silero speech-probability threshold for the sensitivity preset.
    pub fn vad_threshold(&self) -> f32 {
        match self.vad_sensitivity {
            1 => 0.6,
            3 => 0.35,
            _ => 0.5,
        }
    }

    /// The hangover in seconds. The engine default is the spec's
    /// 300–600 ms band; the GUI's utterance-cutoff control widens it up
    /// to 3 s for users who pause mid-thought.
    pub fn vad_silence_seconds(&self) -> f32 {
        (self.silence_ms.clamp(300, 3_000) as f32) / 1000.0
    }
}

/// New-version checks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdatesCfg {
    /// Whether the app asks GitHub whether a newer release exists. Off
    /// until the user turns it on: without that, the model download is the
    /// only traffic Avoxado makes.
    pub check: bool,
    /// The release whose banner the user closed, so it shows once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dismissed: Option<String>,
}

/// Desktop-notification settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationsCfg {
    /// Raise a desktop notification when a recording finishes while the
    /// window is hidden (in the tray or minimized): the transcript preview
    /// tells the user what was recognized, and failures (typing refused,
    /// no speech, silent mic) surface the same way. Never fires while the
    /// window is on screen — the live panel is the feedback there.
    pub ready: bool,
}

impl Default for NotificationsCfg {
    fn default() -> Self {
        Self { ready: true }
    }
}

/// The effective configuration, shared by the daemon and every front-end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Active model: registry name, fuzzy match, or filesystem path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// GUI skin id (obsidian | charcoal | monolith).
    pub theme: String,
    /// Session trigger.
    pub trigger: Trigger,
    /// Text output backend.
    pub typer: TyperChoice,
    /// Capture device name, or `default` for the platform default.
    pub mic: String,
    /// Copy each finished recording's full text to the clipboard,
    /// alongside typing it into the focused app. The paste-able escape
    /// hatch for a target window that cannot take the paste.
    #[serde(default)]
    pub copy_to_clipboard: bool,
    /// Phrasebook (voice commands).
    pub phrasebook: PhrasebookCfg,
    /// Extra watched model directories.
    pub watch: WatchCfg,
    /// Start-at-login registration.
    pub autostart: AutostartCfg,
    /// First-launch walkthrough.
    pub onboarding: OnboardingCfg,
    /// New-version checks.
    pub updates: UpdatesCfg,
    /// Desktop-notification settings.
    pub notifications: NotificationsCfg,
    /// Continuous-dictation settings.
    pub continuous: ContinuousCfg,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            model: None,
            theme: "obsidian".to_owned(),
            trigger: Trigger::default(),
            typer: TyperChoice::Auto,
            mic: "default".to_owned(),
            copy_to_clipboard: false,
            phrasebook: PhrasebookCfg::default(),
            watch: WatchCfg::default(),
            autostart: AutostartCfg::default(),
            onboarding: OnboardingCfg::default(),
            updates: UpdatesCfg::default(),
            notifications: NotificationsCfg::default(),
            continuous: ContinuousCfg::default(),
        }
    }
}

/// CLI-level overrides applied after loading (precedence: CLI > file > built-ins).
#[derive(Debug, Clone, Default)]
pub struct Overrides {
    /// `--model` flag, if given.
    pub model: Option<String>,
}

impl Config {
    /// Load the effective config.
    ///
    /// An `explicit` path must exist; the default location is optional — a
    /// missing file simply means "all defaults".
    pub fn load(explicit: Option<&Path>, paths: &Paths) -> Result<Self> {
        let (path, required) = match explicit {
            Some(p) => (p.to_path_buf(), true),
            None => (paths.config_file.clone(), false),
        };
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            // Missing default file: fine, defaults apply.
            Err(source) if !required && source.kind() == ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(source) => return Err(Error::ConfigIo { path, source }),
        };
        let cfg = toml::from_str(&raw).map_err(|source| Error::ConfigParse {
            path,
            source: Box::new(source),
        })?;
        Ok(cfg)
    }

    /// Persist the configuration (GUI writes the active model choice so
    /// the headless daemon picks it up). Creates parent directories.
    pub fn save(&self, paths: &Paths) -> Result<()> {
        if let Some(parent) = paths.config_file.parent() {
            std::fs::create_dir_all(parent).map_err(|source| Error::ConfigIo {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let rendered = self.to_toml()?;
        std::fs::write(&paths.config_file, rendered).map_err(|source| Error::ConfigIo {
            path: paths.config_file.clone(),
            source,
        })
    }

    /// Apply CLI overrides on top of the loaded values.
    pub fn apply(&mut self, overrides: &Overrides) {
        if overrides.model.is_some() {
            self.model = overrides.model.clone();
        }
    }

    /// Render as pretty TOML (used by `avoxado config` and docs).
    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).map_err(Error::ConfigSerialize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_through_toml() {
        let original = Config::default();
        let rendered = original.to_toml().expect("serialize defaults");
        let parsed: Config = toml::from_str(&rendered).expect("re-parse defaults");
        assert_eq!(original, parsed);
    }

    #[test]
    fn partial_file_overrides_only_what_it_sets() {
        let cfg: Config = toml::from_str(r#"trigger.mode = "toggle""#).expect("parse partial");
        assert_eq!(cfg.trigger.mode, TriggerMode::Toggle);
        // Untouched default. The default key is platform-vocabulary
        // (`KEY_F5` on macOS/Windows, `KEY_RIGHTALT` on Linux), so compare
        // against the default itself rather than a literal.
        assert_eq!(cfg.trigger.key, Trigger::default().key);
        assert_eq!(cfg.typer, TyperChoice::Auto);
        assert!(cfg.phrasebook.enabled);
        assert_eq!(cfg.model, None);
    }

    #[test]
    fn walkthrough_opens_until_it_is_finished() {
        // A fresh install, and a config written before the setting existed.
        assert!(Config::default().onboarding.show_on_launch);
        let legacy: Config = toml::from_str(r#"trigger.mode = "toggle""#).expect("parse partial");
        assert!(legacy.onboarding.show_on_launch);

        // Finishing the walkthrough stores the choice, and only that.
        let finished: Config =
            toml::from_str("[onboarding]\nshow_on_launch = false\n").expect("parse partial");
        assert!(!finished.onboarding.show_on_launch);
        assert_eq!(finished.trigger, Trigger::default());
    }

    #[test]
    fn the_consent_gate_defaults_to_unaccepted() {
        // A fresh install, and a config written before the field existed.
        assert!(!Config::default().onboarding.terms_accepted);
        let legacy: Config = toml::from_str(r#"trigger.mode = "toggle""#).expect("parse partial");
        assert!(!legacy.onboarding.terms_accepted);

        // Acceptance is a stored fact, like any other setting.
        let agreed: Config =
            toml::from_str("[onboarding]\nterms_accepted = true\n").expect("parse partial");
        assert!(agreed.onboarding.terms_accepted);
        assert!(agreed.onboarding.show_on_launch);
    }

    #[test]
    fn update_checks_stay_off_until_asked_for() {
        // A fresh install, and a config written before the setting existed.
        assert!(!Config::default().updates.check);
        let legacy: Config = toml::from_str(r#"trigger.mode = "toggle""#).expect("parse partial");
        assert!(!legacy.updates.check);
        assert_eq!(legacy.updates.dismissed, None);

        // Opting in and closing a banner are both remembered, and nothing else moves.
        let chosen: Config =
            toml::from_str("[updates]\ncheck = true\ndismissed = \"0.6.0\"\n").expect("parse");
        assert!(chosen.updates.check);
        assert_eq!(chosen.updates.dismissed.as_deref(), Some("0.6.0"));
        assert_eq!(chosen.trigger, Trigger::default());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        // Typo protection: partial files are fine, invented keys are not.
        let result: std::result::Result<Config, _> = toml::from_str("modle = \"parakeet\"");
        assert!(result.is_err());
    }

    #[test]
    fn overrides_beat_file_values() {
        let mut cfg = Config::default();
        cfg.apply(&Overrides {
            model: Some("parakeet-tdt".to_owned()),
        });
        assert_eq!(cfg.model.as_deref(), Some("parakeet-tdt"));
    }

    #[test]
    fn overrides_leave_values_alone_when_absent() {
        let mut cfg = Config::default();
        cfg.apply(&Overrides::default());
        assert_eq!(cfg.model, None);
    }

    /// The VAD preset maps onto the design thresholds; the hangover
    /// clamps to the engine's accepted band (0.8–3.0 s from the GUI).
    #[test]
    fn continuous_cfg_maps_vad_params() {
        let mut cfg = ContinuousCfg::default();
        assert!(!cfg.enabled);
        assert!((cfg.vad_threshold() - 0.5).abs() < 1e-6);
        cfg.vad_sensitivity = 1;
        assert!((cfg.vad_threshold() - 0.6).abs() < 1e-6);
        cfg.vad_sensitivity = 3;
        assert!((cfg.vad_threshold() - 0.35).abs() < 1e-6);
        // Out-of-range presets fall back to balanced.
        cfg.vad_sensitivity = 9;
        assert!((cfg.vad_threshold() - 0.5).abs() < 1e-6);

        cfg.silence_ms = 400;
        assert!((cfg.vad_silence_seconds() - 0.4).abs() < 1e-6);
        cfg.silence_ms = 100; // below the band: clamped up
        assert!((cfg.vad_silence_seconds() - 0.3).abs() < 1e-6);
        cfg.silence_ms = 3_000; // GUI's longest pause
        assert!((cfg.vad_silence_seconds() - 3.0).abs() < 1e-6);
        cfg.silence_ms = 10_000; // clamped down
        assert!((cfg.vad_silence_seconds() - 3.0).abs() < 1e-6);
    }
}
