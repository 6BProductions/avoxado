// SPDX-License-Identifier: AGPL-3.0-or-later
//! Per-plug-in settings.
//!
//! [`Config`](crate::Config) rejects unknown keys to catch typos, which
//! suits a schema that only changes with the app. Plug-in data is
//! open-ended: plug-ins come and go, and each may add a key in a new
//! version. So it lives in its own file and follows the opposite rule.
//! Nothing here is ever rejected, and nothing here can keep the app from
//! opening.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use toml::{Table, Value};

use crate::plugin_external::SettingValue;
use crate::{Error, Result};

/// Every plug-in's settings, keyed by plug-in id.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PluginSettings(BTreeMap<String, Table>);

impl PluginSettings {
    /// Read the file. One that is missing, unreadable or malformed is an
    /// empty set: a setting must never keep the app from opening.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str(&raw).ok())
            .unwrap_or_default()
    }

    /// Write the file atomically: into a file beside it first, then renamed
    /// over it. A crash mid-write cannot lose the settings.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let rendered = toml::to_string_pretty(&self.0).map_err(Error::ConfigSerialize)?;
        // The name carries the process id. Two Avoxado processes overlap
        // briefly during a form handoff, and each writes its own staging file.
        let staging = path.with_extension(format!("toml.{}.staging", std::process::id()));
        std::fs::write(&staging, rendered)?;
        std::fs::rename(&staging, path)?;
        Ok(())
    }

    /// Read one plug-in's settings.
    ///
    /// A key that is missing, unknown to this version, or of the wrong type
    /// leaves that plug-in with its defaults, and no other. The plug-in's
    /// struct therefore only needs `#[serde(default)]`, never
    /// `deny_unknown_fields`.
    pub fn read<T: DeserializeOwned + Default>(&self, id: &str) -> T {
        self.0
            .get(id)
            .and_then(|table| table.clone().try_into().ok())
            .unwrap_or_default()
    }

    /// Replace one plug-in's settings. Keys the value does not carry are
    /// left alone, so a key written by a newer version survives a round trip
    /// through this one.
    pub fn write<T: Serialize>(&mut self, id: &str, value: &T) -> Result<()> {
        let Value::Table(incoming) =
            toml::Value::try_from(value).map_err(Error::ConfigSerialize)?
        else {
            // A plug-in's settings are a struct, which always serializes as
            // a table. Anything else has nothing to store.
            return Ok(());
        };
        self.0.entry(id.to_owned()).or_default().extend(incoming);
        Ok(())
    }

    /// Read one declared setting of a plug-in, or `None` when the user has
    /// not picked one yet (the plug-in's declared default applies then).
    /// Whether a stored value fits the declared kind is the schema's
    /// judgment; only values no setting can have (tables, datetimes) read
    /// as `None`, and then the row falls back to its default, like
    /// [`read`](Self::read) does.
    pub fn setting(&self, id: &str, key: &str) -> Option<SettingValue> {
        let value = self.0.get(id)?.get(key)?;
        match value {
            Value::Boolean(value) => Some(SettingValue::Bool(*value)),
            Value::Integer(value) => Some(SettingValue::Int(*value)),
            Value::Float(value) => Some(SettingValue::Float(*value)),
            Value::String(value) => Some(SettingValue::Text(value.clone())),
            _ => None,
        }
    }

    /// Write one declared setting, leaving the plug-in's other keys alone.
    pub fn set_setting(&mut self, id: &str, key: &str, value: SettingValue) {
        let stored = match value {
            SettingValue::Bool(value) => Value::Boolean(value),
            SettingValue::Int(value) => Value::Integer(value),
            SettingValue::Float(value) => Value::Float(value),
            SettingValue::Text(value) => Value::String(value),
        };
        self.0
            .entry(id.to_owned())
            .or_default()
            .insert(key.to_owned(), stored);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::path::PathBuf;

    use super::*;

    /// A plug-in's own view of its settings, as each plug-in declares one.
    #[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
    #[serde(default)]
    struct Sample {
        on: bool,
        level: f32,
    }

    /// A private folder under the temp directory, removed when dropped. The
    /// tag keeps parallel tests out of each other's folders.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "avoxado-plugin-settings-{}-{tag}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            Self(root)
        }

        fn file(&self) -> PathBuf {
            self.0.join("nested").join("plugins.toml")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_missing_file_is_an_empty_set() {
        let scratch = Scratch::new("missing");
        let settings = PluginSettings::load(&scratch.file());
        assert_eq!(settings, PluginSettings::default());
        assert_eq!(settings.read::<Sample>("anything"), Sample::default());
    }

    #[test]
    fn a_malformed_file_is_an_empty_set_and_never_an_error() {
        let scratch = Scratch::new("malformed");
        std::fs::create_dir_all(scratch.file().parent().unwrap()).unwrap();
        std::fs::write(scratch.file(), "[audio-cleanup\nenabled = ").unwrap();
        assert_eq!(
            PluginSettings::load(&scratch.file()),
            PluginSettings::default()
        );
    }

    #[test]
    fn settings_round_trip_through_the_file() {
        let scratch = Scratch::new("round-trip");
        let mut settings = PluginSettings::default();
        settings
            .write(
                "audio-cleanup",
                &Sample {
                    on: false,
                    level: 1.5,
                },
            )
            .unwrap();
        // The folder did not exist yet: saving creates it.
        settings.save(&scratch.file()).unwrap();

        let loaded = PluginSettings::load(&scratch.file());
        assert_eq!(
            loaded.read::<Sample>("audio-cleanup"),
            Sample {
                on: false,
                level: 1.5
            }
        );
    }

    #[test]
    fn an_unknown_plug_in_and_an_unknown_key_are_kept() {
        let raw = "\
[newer-plug-in]
level = 3.0

[audio-cleanup]
enabled = false
tuned-tomorrow = 7
";
        let mut settings: PluginSettings = toml::from_str(raw).unwrap();

        // The known keys read; the unknown one is ignored, not refused.
        assert_eq!(
            settings.read::<Sample>("audio-cleanup"),
            Sample {
                on: false,
                level: 0.0
            }
        );

        // Writing this version's keys leaves the others exactly as they were.
        settings
            .write(
                "audio-cleanup",
                &Sample {
                    on: true,
                    level: 2.0,
                },
            )
            .unwrap();
        let reloaded: PluginSettings =
            toml::from_str(&toml::to_string_pretty(&settings).unwrap()).unwrap();
        assert_eq!(reloaded.0["newer-plug-in"]["level"].as_float(), Some(3.0));
        assert_eq!(
            reloaded.0["audio-cleanup"]["tuned-tomorrow"].as_integer(),
            Some(7)
        );
        assert_eq!(
            reloaded.0["audio-cleanup"]["enabled"].as_bool(),
            Some(false)
        );
        assert_eq!(reloaded.0["audio-cleanup"]["level"].as_float(), Some(2.0));
    }

    #[test]
    fn a_wrong_type_costs_only_its_own_plug_in_its_defaults() {
        let raw = "\
[audio-cleanup]
on = true
level = \"loud\"

[text-cleanup]
on = false
level = 0.5
";
        let settings: PluginSettings = toml::from_str(raw).unwrap();
        // One bad value puts the whole plug-in back on defaults ...
        assert_eq!(settings.read::<Sample>("audio-cleanup"), Sample::default());
        // ... and leaves every other plug-in alone.
        assert_eq!(
            settings.read::<Sample>("text-cleanup"),
            Sample {
                on: false,
                level: 0.5
            }
        );
    }

    #[test]
    fn declared_settings_round_trip_one_key_at_a_time() {
        use crate::plugin_external::SettingValue;

        let mut settings = PluginSettings::default();
        // Nothing stored yet: the declared default applies.
        assert_eq!(settings.setting("shout", "exclaim"), None);

        settings.set_setting("shout", "exclaim", SettingValue::Bool(true));
        settings.set_setting("shout", "level", SettingValue::Float(1.5));
        settings.set_setting("shout", "style", SettingValue::Text("calm".to_owned()));
        // The switch every plug-in shares lives beside them.
        settings.set_setting("shout", "enabled", SettingValue::Bool(false));

        assert_eq!(
            settings.setting("shout", "exclaim"),
            Some(SettingValue::Bool(true))
        );
        assert_eq!(
            settings.setting("shout", "level"),
            Some(SettingValue::Float(1.5))
        );
        assert_eq!(
            settings.setting("shout", "style"),
            Some(SettingValue::Text("calm".to_owned()))
        );
        assert_eq!(
            settings.setting("shout", "enabled"),
            Some(SettingValue::Bool(false))
        );
        assert_eq!(settings.setting("shout", "missing"), None);
        assert_eq!(settings.setting("other-plug-in", "level"), None);

        // What no setting can have (a table) reads as None, never an error;
        // whether a string fits a float kind is the schema's judgment.
        let raw = "[shout]\nlevel = { nested = true }\n";
        let loaded: PluginSettings = toml::from_str(raw).unwrap();
        assert_eq!(loaded.setting("shout", "level"), None);
    }
}
