// SPDX-License-Identifier: AGPL-3.0-or-later
//! COSMIC (System76) trigger-key registration.
//!
//! cosmic-comp applies custom shortcuts from
//! `~/.config/cosmic/com.system76.CosmicSettings.Shortcuts/v1/custom`:
//! a JSON-flavored map of `(modifiers, key)` entries to action enums
//! (`Spawn("command")` for user commands). COSMIC watches the file and
//! applies changes live; the cosmic-settings UI writes the same file.
//!
//! We keep every existing byte and only insert or remove OUR entry by
//! text surgery. A full round-trip through a generic parser would rewrite
//! syntax the strict config types may reject, and needs a new dependency;
//! text surgery needs neither. Entries are matched by their `Spawn`
//! command containing `avoxado`, which is unambiguous in practice.

use avoxado_core::{Error, Result};
use std::path::PathBuf;
use tracing::info;

/// The user-level COSMIC custom-shortcuts file.
pub fn shortcuts_file() -> Result<PathBuf> {
    let config_home = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => {
            let home = std::env::var_os("HOME").ok_or_else(|| {
                Error::Model("cannot locate home directory for COSMIC config".to_owned())
            })?;
            PathBuf::from(home).join(".config")
        }
    };
    Ok(config_home.join("cosmic/com.system76.CosmicSettings.Shortcuts/v1/custom"))
}

/// Register `<exe> toggle` under `key` in the COSMIC shortcuts file.
/// COSMIC applies shortcut changes live; no reload or logout.
pub fn register_toggle_binding(key: &str) -> Result<String> {
    let exe =
        std::env::current_exe().map_err(|e| Error::Model(format!("locate executable: {e}")))?;
    let command = format!("{} toggle", exe.display());
    let path = shortcuts_file()?;

    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // COSMIC always creates the file, but be self-sufficient: an
            // empty map is exactly what the settings UI would have written.
            "{}".to_owned()
        }
        Err(e) => return Err(Error::Model(format!("read {}: {e}", path.display()))),
    };
    let updated = update_custom_entry(&content, key, &command);
    if updated == content {
        return Ok(format!(
            "registered: {key} → toggle (COSMIC applies it live)"
        ));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::Model(format!("create {}: {e}", parent.display())))?;
    }
    std::fs::write(&path, &updated)
        .map_err(|e| Error::Model(format!("write {}: {e}", path.display())))?;
    info!(key, command = %command, "COSMIC toggle shortcut registered");
    Ok(format!(
        "registered: {key} → toggle (COSMIC applies it live)"
    ))
}

/// Insert (or replace) the Avoxado entry in the shortcuts file body.
/// Pure so the surgery is testable without touching a real config.
pub fn update_custom_entry(content: &str, key: &str, command: &str) -> String {
    rewrite_custom_entry(content, Some((key, command)))
}

#[cfg(feature = "gui")]
pub fn unregister_toggle_binding() -> Result<()> {
    let path = shortcuts_file()?;
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(Error::Model(format!("read {}: {error}", path.display()))),
    };
    let updated = rewrite_custom_entry(&content, None);
    if updated != content {
        std::fs::write(&path, updated)
            .map_err(|error| Error::Model(format!("write {}: {error}", path.display())))?;
    }
    Ok(())
}

fn rewrite_custom_entry(content: &str, binding: Option<(&str, &str)>) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    let mut in_block = false;
    for line in content.lines() {
        if in_block {
            block.push(line);
            // An entry always ends with its action: `): Action(args),`.
            if line.contains("): ") {
                in_block = false;
                if !is_avoxado_block(&block) {
                    kept.append(&mut block);
                } else {
                    block.clear();
                }
            }
        } else if line.trim_start().starts_with('(') {
            in_block = true;
            block.push(line);
            // Single-line entry: start and end on the same line.
            if line.contains("): ") {
                in_block = false;
                if !is_avoxado_block(&block) {
                    kept.append(&mut block);
                } else {
                    block.clear();
                }
            }
        } else {
            kept.push(line);
        }
    }
    kept.append(&mut block);

    let Some((key, command)) = binding else {
        if kept.len() == content.lines().count() {
            return content.to_owned();
        }
        return format!("{}\n", kept.join("\n"));
    };

    // 2. Insert the new entry just before the closing brace. The map key
    //    is the struct form COSMIC writes; the value is a Spawn action.
    let entry = format!(
        "    (\n        modifiers: [],\n        key: \"{key}\",\n    ): Spawn(\"{command}\"),"
    );
    let mut lines = kept;
    match lines.pop() {
        Some(last) if last.trim() == "}" => {
            lines.push(&entry);
            lines.push(last);
        }
        other => {
            // No closing brace (unexpected content): wrap as a complete map.
            if let Some(last) = other {
                lines.push(last);
            }
            lines.push("{");
            lines.push(&entry);
            lines.push("}");
        }
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Does this entry block carry our Spawn command?
fn is_avoxado_block(block: &[&str]) -> bool {
    let joined = block.join("\n");
    joined
        .split_once("Spawn(\"")
        .and_then(|(_, action)| action.split_once("\")"))
        .and_then(|(command, _)| command.strip_suffix(" toggle"))
        .is_some_and(|exe| {
            std::path::Path::new(exe)
                .file_name()
                .is_some_and(|name| name == "avoxado")
        })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    const SAMPLE: &str = "{\n    (\n        modifiers: [],\n        key: \"XF86MonBrightnessDown\",\n    ): System(Terminal),\n    (\n        modifiers: [\n            Super,\n        ],\n        key: \"Up\",\n    ): Move(Up),\n}";

    #[test]
    fn switching_to_hold_removes_only_the_toggle_binding() {
        let unrelated = SAMPLE.replace("Move(Up)", "Spawn(\"/opt/avoxado transcribe file.wav\")");
        let registered = update_custom_entry(&unrelated, "F9", "/opt/avoxado toggle");
        assert_eq!(
            rewrite_custom_entry(&registered, None).trim(),
            unrelated.trim()
        );
    }

    #[test]
    fn inserts_into_an_existing_map() {
        let out = update_custom_entry(SAMPLE, "F9", "/opt/avoxado toggle");
        assert!(out.contains("key: \"F9\""));
        assert!(out.contains("Spawn(\"/opt/avoxado toggle\")"));
        // Existing entries survive untouched.
        assert!(out.contains("XF86MonBrightnessDown"));
        assert!(out.contains("Move(Up)"));
        assert!(out.trim_end().ends_with('}'));
    }

    #[test]
    fn reregistering_replaces_the_old_entry() {
        let once = update_custom_entry(SAMPLE, "F9", "/opt/old/avoxado toggle");
        let twice = update_custom_entry(&once, "F9", "/opt/new/avoxado toggle");
        assert!(twice.contains("/opt/new/avoxado"));
        assert!(!twice.contains("/opt/old/avoxado"));
        // Exactly one avoxado entry remains.
        assert_eq!(twice.matches("avoxado toggle").count(), 1);
    }

    #[test]
    fn empty_map_becomes_a_valid_map() {
        let out = update_custom_entry("{}", "F9", "/usr/bin/avoxado toggle");
        assert!(out.contains("key: \"F9\""));
        assert!(out.trim_end().ends_with('}'));
    }

    #[test]
    fn empty_file_is_seeded() {
        let out = update_custom_entry("", "F9", "/usr/bin/avoxado toggle");
        assert!(out.starts_with('{'));
        assert!(out.contains("Spawn(\"/usr/bin/avoxado toggle\")"));
    }
}
