// SPDX-License-Identifier: AGPL-3.0-or-later
//! Plug-ins brought by the user ("bring your own module"): the contract a
//! plug-in folder on disk must satisfy and the discovery that reads it.
//!
//! A plug-in is a folder under the plug-ins directory holding a `plugin.toml`
//! manifest and an executable entry point it points at. Nothing is linked,
//! loaded or parsed beyond the manifest: the entry point is spawned as its
//! own process and speaks a small JSON protocol over its standard streams
//! (the host side of that protocol lives with the binary's plug-in registry).
//! One crashed plug-in therefore cannot take dictation down with it.
//!
//! Discovery follows the model drop directory's rule: every folder is
//! considered, and a folder that does not satisfy the contract comes back
//! with a human-readable reason instead of failing the scan. Nothing here
//! ever keeps the app from opening.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The value of one plug-in setting, as stored under its id in
/// `plugins.toml`. A `Text` value also carries enum choices: an enum is a
/// string constrained by its schema, and validation happens against the
/// schema, not here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SettingValue {
    /// A switch.
    Bool(bool),
    /// A whole number.
    Int(i64),
    /// A real number.
    Float(f64),
    /// A free-form string, or an enum's chosen option.
    Text(String),
}

impl SettingValue {
    /// The value as a plain `f64`, when it is a number (or an integer, which
    /// the schema may coerce). Used by numeric setting rows.
    pub fn as_float(&self) -> Option<f64> {
        match *self {
            Self::Int(value) => Some(value as f64),
            Self::Float(value) => Some(value),
            _ => None,
        }
    }
}

/// The shape of one setting a plug-in declares, in the order its rows are
/// drawn on the Plug-ins tab.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingSpec {
    /// The key under the plug-in's own table in `plugins.toml`.
    pub key: String,
    /// The row's label, as the user reads it.
    pub label: String,
    /// One quiet sentence on what the setting does, or `None`.
    pub hint: Option<String>,
    /// The shape of the value and, for numbers, its bounds.
    pub kind: SettingKind,
    /// The value used until the user picks one. Declared in the manifest.
    pub default: SettingValue,
}

/// The shape of a declared setting's value.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingKind {
    /// A switch, drawn as a toggle.
    Bool,
    /// A whole number, drawn as a drag field between its bounds.
    Int {
        /// Smallest accepted value, or unbounded.
        min: Option<i64>,
        /// Largest accepted value, or unbounded.
        max: Option<i64>,
    },
    /// A real number, drawn as a drag field between its bounds.
    Float {
        /// Smallest accepted value, or unbounded.
        min: Option<f64>,
        /// Largest accepted value, or unbounded.
        max: Option<f64>,
    },
    /// A free-form single line.
    Text,
    /// One of a fixed list of options, drawn as a dropdown.
    Enum {
        /// The options, in dropdown order.
        options: Vec<String>,
    },
}

/// Which lanes a plug-in attaches to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Provides {
    /// The plug-in speaks the audio protocol: it rewrites capture chunks.
    pub audio: bool,
    /// The plug-in speaks the text protocol: it rewrites recognized text.
    pub text: bool,
}

impl Provides {
    /// Whether the plug-in attaches to at least one lane.
    fn is_empty(&self) -> bool {
        !self.audio && !self.text
    }
}

/// What a discovered plug-in declared about itself, after validation.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalManifest {
    /// Stable identifier; equal to the folder's name.
    pub id: String,
    /// Name shown on the Plug-ins tab.
    pub name: String,
    /// One sentence on what it does for the user.
    pub blurb: String,
    /// The plug-in's own version string, shown on its card when present.
    pub version: Option<String>,
    /// Whether a grant is needed before it runs.
    pub premium: bool,
    /// Which lanes the plug-in attaches to.
    pub provides: Provides,
    /// The executable to spawn, relative to the plug-in folder.
    pub entry: PathBuf,
    /// The settings the plug-in declares, in draw order.
    pub settings: Vec<SettingSpec>,
}

/// A folder in the plug-ins directory that is not a usable plug-in, with the
/// reason a user can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct BrokenPlugin {
    /// The folder's name, as dropped by the user.
    pub name: String,
    /// The folder itself.
    pub path: PathBuf,
    /// What is wrong with it, in one sentence.
    pub reason: String,
}

/// What one pass over the plug-ins directory found.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Discovered {
    /// Every plug-in that satisfies the contract, in folder-name order.
    pub plugins: Vec<ExternalManifest>,
    /// Every folder that does not, with why.
    pub broken: Vec<BrokenPlugin>,
}

/// Identifiers this build already uses for its own plug-ins. A discovered
/// plug-in with one of these would share their settings table.
const RESERVED_IDS: [&str; 2] = ["audio-cleanup", "text-cleanup"];

/// The key every plug-in's switch lives under. A declared setting may not
/// take it: the switch is the host's, not the plug-in's.
const RESERVED_SETTING_KEY: &str = "enabled";

/// Read the whole plug-ins directory: every folder that satisfies the
/// contract becomes a plug-in, the rest come back with reasons.
///
/// The directory is created when missing, so there is always a place to
/// drop a plug-in into, and an empty (or missing) directory is no error:
/// a build with no brought plug-ins is the ordinary case.
pub fn discover(plugins_dir: &Path) -> Discovered {
    // Missing parents only happen on a brand-new install; creating the drop
    // directory here is the one place that guarantees it exists.
    let _ = std::fs::create_dir_all(plugins_dir);
    let mut found = Discovered::default();
    let Ok(entries) = std::fs::read_dir(plugins_dir) else {
        // Unreadable directory (permissions, a file in its place): no
        // plug-ins, and the reason is visible in the directory itself.
        return found;
    };
    // Collected then sorted: read_dir order is unspecified, and a stable
    // pipeline order keeps runs comparable.
    let mut folders: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    folders.sort();
    for folder in folders {
        let name = folder
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if folder.is_file() {
            found.broken.push(BrokenPlugin {
                name,
                path: folder,
                reason: "expected a plug-in folder, found a file".to_owned(),
            });
            continue;
        }
        match load(&folder, &name) {
            Ok(manifest) => found.plugins.push(manifest),
            Err(reason) => found.broken.push(BrokenPlugin {
                name,
                path: folder,
                reason,
            }),
        }
    }
    found
}

/// Load one plug-in folder, or say why it cannot be one.
fn load(folder: &Path, name: &str) -> Result<ExternalManifest, String> {
    let manifest_file = folder.join("plugin.toml");
    if !manifest_file.exists() {
        return Err("is missing a plugin.toml".to_owned());
    }
    let raw = std::fs::read_to_string(&manifest_file)
        .map_err(|error| format!("plugin.toml could not be read: {error}"))?;
    let manifest: RawManifest =
        toml::from_str(&raw).map_err(|error| format!("plugin.toml could not be read: {error}"))?;
    manifest.validate(folder, name)
}

/// The manifest as written, before validation. Unknown keys are refused:
/// unlike `plugins.toml` (machine-written, forward-compatible), a manifest
/// is hand-written, and a misspelled key must say so instead of being
/// silently ignored.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    id: String,
    name: String,
    blurb: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    premium: bool,
    provides: Vec<String>,
    entry: String,
    #[serde(default)]
    settings: Vec<RawSetting>,
}

/// One `[[settings]]` entry as written, before validation.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSetting {
    key: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    hint: Option<String>,
    kind: RawSettingKind,
    default: toml::Value,
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
    #[serde(default)]
    options: Vec<String>,
}

/// A setting's declared shape, as written in the manifest.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawSettingKind {
    Bool,
    Int,
    Float,
    Text,
    Enum,
}

impl RawManifest {
    /// Check everything the type system cannot, and build the manifest.
    fn validate(mut self, folder: &Path, folder_name: &str) -> Result<ExternalManifest, String> {
        if !valid_id(&self.id) {
            return Err(format!(
                "the id \"{}\" is not valid: use lowercase letters, digits and hyphens, \
                 starting with a letter",
                self.id
            ));
        }
        if self.id != folder_name {
            return Err(format!(
                "the id \"{}\" must match the folder name \"{folder_name}\"",
                self.id
            ));
        }
        if RESERVED_IDS.contains(&self.id.as_str()) {
            return Err(format!(
                "the id \"{}\" is reserved by this build's own plug-ins",
                self.id
            ));
        }
        if self.name.trim().is_empty() {
            return Err("the name must not be empty".to_owned());
        }
        let mut provides = Provides::default();
        for lane in &self.provides {
            match lane.as_str() {
                "audio" => provides.audio = true,
                "text" => provides.text = true,
                other => {
                    return Err(format!(
                        "provides lists \"{other}\", which is not a lane: use \"audio\" \
                         and/or \"text\""
                    ));
                }
            }
        }
        if provides.is_empty() {
            return Err("provides is empty: list \"audio\" and/or \"text\"".to_owned());
        }
        // The entry point stays inside its folder: a manifest pointing
        // elsewhere is either a mistake or an attempt to reach another
        // plug-in's files, and neither gets to spawn.
        let entry = PathBuf::from(&self.entry);
        if entry.is_absolute()
            || entry
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            return Err(format!(
                "the entry \"{}\" must be a path inside the plug-in folder",
                self.entry
            ));
        }
        let entry_path = folder.join(&entry);
        if !entry_path.is_file() {
            return Err(format!(
                "the entry \"{}\" does not exist in the plug-in folder",
                self.entry
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&entry_path)
                .map(|metadata| metadata.permissions().mode())
                .unwrap_or(0);
            if mode & 0o111 == 0 {
                return Err(format!(
                    "the entry \"{}\" is not executable: run `chmod +x` on it",
                    self.entry
                ));
            }
        }
        // On Windows only executables and scripts the shell can run spawn
        // directly; anything else would fail later with a cryptic error.
        #[cfg(windows)]
        {
            let spawneable = ["exe", "bat", "cmd"];
            let extension = entry_path
                .extension()
                .map(|extension| extension.to_string_lossy().to_lowercase());
            if !extension.is_some_and(|ext| spawneable.contains(&ext.as_str())) {
                return Err(format!(
                    "the entry \"{}\" must be an .exe, .bat or .cmd file on Windows",
                    self.entry
                ));
            }
        }
        let mut settings = Vec::with_capacity(self.settings.len());
        let mut seen = Vec::new();
        for raw in std::mem::take(&mut self.settings) {
            settings.push(raw.validate(&mut seen)?);
        }
        Ok(ExternalManifest {
            id: self.id,
            name: self.name,
            blurb: self.blurb,
            version: self.version,
            premium: self.premium,
            provides,
            entry,
            settings,
        })
    }
}

impl RawSetting {
    /// Check one declared setting and settle its shape and default.
    fn validate(&self, seen: &mut Vec<String>) -> Result<SettingSpec, String> {
        if !valid_key(&self.key) {
            return Err(format!(
                "the setting key \"{}\" is not valid: use lowercase letters, digits and \
                 underscores",
                self.key
            ));
        }
        if self.key == RESERVED_SETTING_KEY {
            return Err(format!(
                "the setting key \"{RESERVED_SETTING_KEY}\" is the plug-in's switch, \
                 which the host owns"
            ));
        }
        if seen.contains(&self.key) {
            return Err(format!(
                "the setting key \"{}\" is declared twice",
                self.key
            ));
        }
        seen.push(self.key.clone());

        let out_of_bounds = |error: String| format!("the setting \"{}\": {error}", self.key);
        let kind = match self.kind {
            RawSettingKind::Bool => {
                self.expect_default("a true or false", &|value| {
                    matches!(value, SettingValue::Bool(_))
                })?;
                SettingKind::Bool
            }
            RawSettingKind::Int => {
                let min = self.int_bound(self.min).map_err(out_of_bounds)?;
                let max = self.int_bound(self.max).map_err(out_of_bounds)?;
                if let (Some(min), Some(max)) = (min, max)
                    && min > max
                {
                    return Err(out_of_bounds("min is above max".to_owned()));
                }
                self.expect_default("a whole number", &|value| {
                    matches!(value, SettingValue::Int(_))
                })?;
                SettingKind::Int { min, max }
            }
            RawSettingKind::Float => {
                let min = self.float_bound(self.min).map_err(out_of_bounds)?;
                let max = self.float_bound(self.max).map_err(out_of_bounds)?;
                if let (Some(min), Some(max)) = (min, max)
                    && min > max
                {
                    return Err(out_of_bounds("min is above max".to_owned()));
                }
                // A whole number is a valid float default (`default = 1`).
                self.expect_default("a number", &|value| value.as_float().is_some())?;
                SettingKind::Float { min, max }
            }
            RawSettingKind::Text => {
                self.expect_default("a string", &|value| matches!(value, SettingValue::Text(_)))?;
                SettingKind::Text
            }
            RawSettingKind::Enum => {
                if self.options.is_empty() {
                    return Err(out_of_bounds(
                        "an enum needs a non-empty `options` list".to_owned(),
                    ));
                }
                self.expect_default("a string", &|value| matches!(value, SettingValue::Text(_)))?;
                SettingKind::Enum {
                    options: self.options.clone(),
                }
            }
        };
        let default = SettingValue::deserialize(self.default.clone()).map_err(|_| {
            out_of_bounds("the default is not a boolean, number or string".to_owned())
        })?;
        // An enum default must be one of the options it offers, or the row
        // would open on a value the dropdown cannot show.
        if let SettingKind::Enum { options } = &kind
            && let SettingValue::Text(chosen) = &default
            && !options.contains(chosen)
        {
            return Err(out_of_bounds(format!(
                "the default \"{chosen}\" is not one of the enum's options"
            )));
        }
        Ok(SettingSpec {
            key: self.key.clone(),
            label: self.label.clone().unwrap_or_else(|| self.key.clone()),
            hint: self.hint.clone(),
            kind,
            default,
        })
    }

    /// The default must parse into the declared kind's value shape.
    fn expect_default(
        &self,
        expected: &str,
        accepts: &dyn Fn(&SettingValue) -> bool,
    ) -> Result<(), String> {
        let parsed = SettingValue::deserialize(self.default.clone()).ok();
        let fits = parsed.as_ref().is_some_and(accepts);
        if !fits {
            return Err(format!(
                "the setting \"{}\" needs a default of {expected}",
                self.key
            ));
        }
        Ok(())
    }

    /// An integer bound from a manifest number, rejecting fractional ones.
    fn int_bound(&self, bound: Option<f64>) -> Result<Option<i64>, String> {
        bound
            .map(|bound| {
                if bound.fract() != 0.0 {
                    Err(format!("the bound {bound} is not a whole number"))
                } else {
                    Ok(bound as i64)
                }
            })
            .transpose()
    }

    /// A float bound from a manifest number.
    fn float_bound(&self, bound: Option<f64>) -> Result<Option<f64>, String> {
        bound
            .map(|bound| {
                if bound.is_finite() {
                    Ok(bound)
                } else {
                    Err(format!("the bound {bound} is not a finite number"))
                }
            })
            .transpose()
    }
}

/// Whether `id` is a usable plug-in identifier: lowercase letters, digits
/// and hyphens, starting with a letter, two to sixty-four characters.
fn valid_id(id: &str) -> bool {
    valid_token(id, b'-')
}

/// Whether `key` is a usable settings key: lowercase letters, digits and
/// underscores, two to sixty-four characters.
fn valid_key(key: &str) -> bool {
    valid_token(key, b'_')
}

/// The shared shape of both naming rules above.
fn valid_token(token: &str, joiner: u8) -> bool {
    let bytes = token.as_bytes();
    (2..=64).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == joiner)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::path::PathBuf;

    use super::*;

    /// A private folder under the temp directory, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "avoxado-plugin-external-{}-{tag}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn drop_plugin(&self, name: &str, manifest: &str, entry: Option<&str>) -> PathBuf {
            let folder = self.0.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("plugin.toml"), manifest).unwrap();
            if let Some(script) = entry {
                let path = folder.join(script);
                std::fs::write(&path, "#!/bin/sh\n").unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                        .unwrap();
                }
            }
            folder
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A minimal manifest that passes validation, with substitutions. The
    /// lanes line is spelled out so cases can list their own.
    fn manifest(id: &str, lanes: &str, entry: &str, extra: &str) -> String {
        format!(
            "\
id = \"{id}\"
name = \"Shout\"
blurb = \"Types your words louder.\"
{lanes}
entry = \"{entry}\"
{extra}
"
        )
    }

    /// The ordinary lanes line most cases use.
    fn text_lanes() -> &'static str {
        "provides = [\"text\"]"
    }

    /// The entry of a fixture that is meant to be valid. The rule is per
    /// platform: Unix runs a shell script, Windows only `.exe`, `.bat` and
    /// `.cmd`. A fixture with the other one is broken for a second reason,
    /// and its test then passes or fails by the order the rules run in.
    #[cfg(unix)]
    const VALID_ENTRY: &str = "run.sh";
    #[cfg(windows)]
    const VALID_ENTRY: &str = "run.bat";

    #[test]
    fn a_well_formed_folder_is_discovered_whole() {
        let scratch = Scratch::new("valid");
        scratch.drop_plugin(
            "shout",
            &manifest(
                "shout",
                text_lanes(),
                VALID_ENTRY,
                "\
[[settings]]
key = \"exclaim\"
kind = \"bool\"
default = true
label = \"Add an exclamation mark\"

[[settings]]
key = \"style\"
kind = \"enum\"
options = [\"upper\", \"title\"]
default = \"upper\"
hint = \"How the words are shouted.\"
",
            ),
            Some(VALID_ENTRY),
        );

        let found = discover(&scratch.0);
        assert_eq!(found.broken, Vec::new());
        assert_eq!(found.plugins.len(), 1);
        let plugin = &found.plugins[0];
        assert_eq!(plugin.id, "shout");
        assert_eq!(plugin.name, "Shout");
        assert!(!plugin.premium);
        assert!(plugin.provides.text && !plugin.provides.audio);
        assert_eq!(plugin.entry, PathBuf::from(VALID_ENTRY));
        assert_eq!(plugin.settings.len(), 2);
        assert_eq!(plugin.settings[0].label, "Add an exclamation mark");
        assert_eq!(plugin.settings[0].default, SettingValue::Bool(true));
        assert_eq!(
            plugin.settings[1].kind,
            SettingKind::Enum {
                options: vec!["upper".to_owned(), "title".to_owned()]
            }
        );
    }

    #[test]
    fn folders_are_discovered_in_name_order_and_files_are_reported() {
        let scratch = Scratch::new("ordering");
        scratch.drop_plugin(
            "beta",
            &manifest("beta", text_lanes(), VALID_ENTRY, ""),
            Some(VALID_ENTRY),
        );
        scratch.drop_plugin(
            "alpha",
            &manifest("alpha", text_lanes(), VALID_ENTRY, ""),
            Some(VALID_ENTRY),
        );
        std::fs::write(scratch.0.join("stray.txt"), "not a plug-in").unwrap();

        let found = discover(&scratch.0);
        let ids: Vec<&str> = found.plugins.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["alpha", "beta"]);
        // A stray file is reported, not silently ignored: the folder is the
        // one place plug-ins come from, so anything in it means something.
        assert_eq!(found.broken.len(), 1);
        assert_eq!(found.broken[0].name, "stray.txt");
    }

    #[test]
    fn an_empty_directory_discovers_nothing() {
        let scratch = Scratch::new("empty");
        let found = discover(&scratch.0);
        assert!(found.plugins.is_empty() && found.broken.is_empty());
    }

    #[test]
    fn a_missing_directory_is_created_and_discovers_nothing() {
        let scratch = Scratch::new("missing");
        let nested = scratch.0.join("deep").join("plugins");
        let found = discover(&nested);
        assert!(found.plugins.is_empty());
        assert!(nested.is_dir(), "the drop directory now exists");
    }

    #[test]
    fn every_contract_violation_names_its_fix() {
        let cases: [(&str, &str, Option<&str>, &str); 8] = [
            (
                "nomanifest",
                &manifest("nomanifest", text_lanes(), VALID_ENTRY, ""),
                None,
                "missing a plugin.toml",
            ),
            (
                "badid",
                &manifest("Bad Id", text_lanes(), VALID_ENTRY, ""),
                Some(VALID_ENTRY),
                "not valid",
            ),
            (
                "mismatch",
                &manifest("other", text_lanes(), VALID_ENTRY, ""),
                Some(VALID_ENTRY),
                "must match the folder name",
            ),
            (
                "reserved",
                &manifest("audio-cleanup", text_lanes(), VALID_ENTRY, ""),
                Some(VALID_ENTRY),
                "reserved",
            ),
            (
                "nolanes",
                &manifest("nolanes", "provides = []", VALID_ENTRY, ""),
                Some(VALID_ENTRY),
                "provides is empty",
            ),
            (
                "badlane",
                &manifest("badlane", "provides = [\"midi\"]", VALID_ENTRY, ""),
                Some(VALID_ENTRY),
                "not a lane",
            ),
            (
                "noentry",
                &manifest("noentry", text_lanes(), "ghost.sh", ""),
                None,
                "does not exist",
            ),
            (
                "escape",
                &manifest("escape", text_lanes(), "../escape/run.sh", ""),
                None,
                "inside the plug-in folder",
            ),
        ];
        for (tag, manifest_text, entry, expected) in cases {
            let scratch = Scratch::new(tag);
            let folder = scratch.drop_plugin(tag, manifest_text, entry);
            if tag == "nomanifest" {
                // This folder's whole point is that it holds no manifest.
                let _ = std::fs::remove_file(folder.join("plugin.toml"));
            }
            let found = discover(&scratch.0);
            assert!(
                found.plugins.is_empty(),
                "{tag} should not have been discovered"
            );
            let broken = &found.broken[0];
            assert!(
                broken.reason.contains(expected),
                "{tag}: \"{}\" should mention {expected}",
                broken.reason
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_non_executable_entry_is_named_as_the_fix() {
        let scratch = Scratch::new("notexec");
        let folder = scratch.0.join("quiet");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("plugin.toml"),
            manifest("quiet", text_lanes(), "run.sh", ""),
        )
        .unwrap();
        std::fs::write(folder.join("run.sh"), "#!/bin/sh\n").unwrap();

        let found = discover(&scratch.0);
        assert!(found.plugins.is_empty());
        assert!(found.broken[0].reason.contains("chmod +x"));
    }

    #[cfg(windows)]
    #[test]
    fn an_entry_windows_cannot_spawn_is_named_as_the_fix() {
        let scratch = Scratch::new("unspawnable");
        scratch.drop_plugin(
            "shellscript",
            &manifest("shellscript", text_lanes(), "run.sh", ""),
            Some("run.sh"),
        );

        let found = discover(&scratch.0);
        assert!(found.plugins.is_empty());
        assert!(
            found.broken[0]
                .reason
                .contains("must be an .exe, .bat or .cmd file")
        );
    }

    #[test]
    fn settings_are_validated_against_their_declared_shape() {
        let setting = |key: &str, kind: &str, extra: &str| -> String {
            format!("\n[[settings]]\nkey = \"{key}\"\nkind = \"{kind}\"\n{extra}\n")
        };
        let cases: [(&str, String, &str); 7] = [
            (
                "reservedkey",
                setting("enabled", "bool", "default = true"),
                "the plug-in's switch",
            ),
            (
                "badkey",
                setting("Exclaim!", "bool", "default = true"),
                "not valid",
            ),
            (
                "twice",
                [
                    setting("level", "int", "default = 1"),
                    setting("level", "int", "default = 2"),
                ]
                .concat(),
                "declared twice",
            ),
            (
                "baddefault",
                setting("exclaim", "bool", "default = \"yes\""),
                "needs a default of a true or false",
            ),
            (
                "floatdefault",
                setting("level", "int", "default = 1.5"),
                "needs a default of a whole number",
            ),
            (
                "enummissing",
                setting("style", "enum", "default = \"calm\""),
                "options",
            ),
            (
                "enumdefault",
                setting("style", "enum", "options = [\"loud\"]\ndefault = \"calm\""),
                "not one of the enum's options",
            ),
        ];
        for (tag, settings, expected) in cases {
            let scratch = Scratch::new(tag);
            scratch.drop_plugin(
                tag,
                &manifest(tag, text_lanes(), VALID_ENTRY, &settings),
                Some(VALID_ENTRY),
            );
            let found = discover(&scratch.0);
            assert!(found.plugins.is_empty(), "{tag} should not validate");
            assert!(
                found.broken[0].reason.contains(expected),
                "{tag}: \"{}\" should mention {expected}",
                found.broken[0].reason
            );
        }
    }

    #[test]
    fn a_float_setting_accepts_a_whole_number_default() {
        let scratch = Scratch::new("wholenumber");
        let extra = "\n[[settings]]\nkey = \"gain\"\nkind = \"float\"\ndefault = 1\n";
        scratch.drop_plugin(
            "wholenumber",
            &manifest("wholenumber", text_lanes(), VALID_ENTRY, extra),
            Some(VALID_ENTRY),
        );
        let found = discover(&scratch.0);
        assert!(found.broken.is_empty(), "{:?}", found.broken);
        assert_eq!(found.plugins[0].settings[0].default.as_float(), Some(1.0));
    }

    #[test]
    fn an_unknown_manifest_key_is_refused_not_ignored() {
        let scratch = Scratch::new("unknownkey");
        scratch.drop_plugin(
            "typo",
            &manifest("typo", "provieds = [\"text\"]", VALID_ENTRY, ""),
            Some(VALID_ENTRY),
        );
        let found = discover(&scratch.0);
        assert!(found.plugins.is_empty());
        assert!(found.broken[0].reason.contains("unknown field"));
    }

    #[test]
    fn identifiers_and_keys_follow_their_rules() {
        assert!(valid_id("shout"));
        assert!(valid_id("a1-voice-filter"));
        assert!(!valid_id("Shout"));
        assert!(!valid_id("1shout"));
        assert!(!valid_id("shout_shout"), "hyphens only for ids");
        assert!(!valid_id("s"));
        assert!(valid_key("exclaim_level"));
        assert!(valid_key("a1"));
        assert!(!valid_key("exclaim-level"), "underscores only for keys");
        assert!(!valid_key("Exclaim"));
    }
}
