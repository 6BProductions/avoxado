// SPDX-License-Identifier: AGPL-3.0-or-later
//! Desktop trigger-key registration (GNOME / Pop!_OS / Ubuntu).
//!
//! GNOME's media-keys schema accepts user-defined custom shortcuts — a
//! normal, per-user `gsettings` write, no privileges. We register ONE
//! shortcut bound to `avoxado toggle`, which talks to the running app's
//! local control socket. This is the zero-privilege trigger path.
//!
//! Non-GNOME compositors (KDE, Hyprland, sway) expose their own user-level
//! shortcut settings; `TRIGGER-KEYS.txt` covers them.

use avoxado_core::{Error, Result};
use tracing::info;

/// dconf path base for GNOME custom keybindings.
const BASE: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/";
/// The schema holding the list of custom keybinding paths.
const SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";

/// Register a desktop-wide toggle shortcut: `binding` (GNOME syntax, e.g.
/// `F9`, `<Super>D`) triggers `avoxado toggle` via the control socket.
/// Re-registering replaces the previous Avoxado entry.
pub fn register_toggle_binding(binding: &str) -> Result<String> {
    let exe =
        std::env::current_exe().map_err(|e| Error::Model(format!("locate executable: {e}")))?;
    let command = format!("{} toggle", exe.display());

    let existing = read_list()?;
    let ours = existing
        .iter()
        .find(|p| is_ours(p))
        .cloned()
        .unwrap_or_else(|| format!("{BASE}custom{}/", next_free(&existing)));

    // Write the entry, then include it in the list (list last: GNOME picks
    // up entries only when their path is listed).
    write_binding(&ours, "Avoxado", &command, binding)?;
    let mut updated = existing
        .into_iter()
        .filter(|p| !is_ours(p))
        .collect::<Vec<_>>();
    updated.push(ours.clone());
    write_list(&updated)?;

    info!(binding, command = %command, "GNOME toggle shortcut registered");
    Ok(format!(
        "registered: {binding} → toggle (takes effect immediately)"
    ))
}

#[cfg(feature = "gui")]
pub fn unregister_toggle_binding() -> Result<()> {
    let mut existing = read_list()?;
    let before = existing.len();
    existing.retain(|path| !is_ours(path));
    if existing.len() != before {
        write_list(&existing)?;
    }
    Ok(())
}

/// Read the custom keybindings path list from gsettings.
fn read_list() -> Result<Vec<String>> {
    let out = gsettings(&["get", SCHEMA, "custom-keybindings"])?;
    // Output shapes: `@as []` or `['/org/...custom0/', '/org/...custom1/']`
    let inner = out.trim().trim_start_matches("@as").trim();
    let inner = inner.trim_start_matches('[').trim_end_matches(']');
    Ok(inner
        .split(',')
        .map(|s| s.trim().trim_matches('\'').trim_matches('"').to_owned())
        .filter(|s| !s.is_empty())
        .collect())
}

/// Write the path list back (GNOME list syntax with single quotes).
fn write_list(paths: &[String]) -> Result<()> {
    let list = if paths.is_empty() {
        "@as []".to_owned()
    } else {
        let items = paths
            .iter()
            .map(|p| format!("'{p}'"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("[{items}]")
    };
    gsettings(&["set", SCHEMA, "custom-keybindings", &list])?;
    Ok(())
}

/// Write one keybinding entry's fields.
fn write_binding(path: &str, name: &str, command: &str, binding: &str) -> Result<()> {
    gsettings(&[
        "set",
        &format!("{SCHEMA}.custom-keybinding:{path}"),
        "name",
        name,
    ])?;
    gsettings(&[
        "set",
        &format!("{SCHEMA}.custom-keybinding:{path}"),
        "command",
        command,
    ])?;
    gsettings(&[
        "set",
        &format!("{SCHEMA}.custom-keybinding:{path}"),
        "binding",
        binding,
    ])?;
    Ok(())
}

/// Is this path one of our registered entries? (We own the "Avoxado" name.)
fn is_ours(path: &str) -> bool {
    gsettings(&["get", &format!("{SCHEMA}.custom-keybinding:{path}"), "name"])
        .map(|name| name.trim().trim_matches('\'') == "Avoxado")
        .unwrap_or(false)
}

/// First free `customN` slot for our path.
fn next_free(existing: &[String]) -> usize {
    let mut n = 0;
    while existing.iter().any(|p| p.ends_with(&format!("custom{n}/"))) {
        n += 1;
    }
    n
}

/// Run `gsettings` and return trimmed stdout.
fn gsettings(args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("gsettings")
        .args(args)
        .output()
        .map_err(|e| {
            Error::Model(format!(
                "gsettings unavailable ({e}) — use your desktop's keyboard \
                 settings to register the shortcut manually"
            ))
        })?;
    if !output.status.success() {
        return Err(Error::Model(format!(
            "gsettings failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Pure helper: the command string GNOME will run (kept for tests).
#[cfg(test)]
pub fn toggle_command_for(exe: &std::path::Path) -> String {
    format!("{} toggle", exe.display())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn parses_empty_and_populated_lists() {
        // Parsing is embedded in read_list; test the shapes via a tiny
        // mirror of the parsing rule to keep gsettings out of tests.
        let parse = |raw: &str| -> Vec<String> {
            let inner = raw.trim().trim_start_matches("@as").trim();
            let inner = inner.trim_start_matches('[').trim_end_matches(']');
            inner
                .split(',')
                .map(|s| s.trim().trim_matches('\'').trim_matches('"').to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        };
        assert_eq!(parse("@as []"), Vec::<String>::new());
        assert_eq!(parse("['/a/custom0/']"), vec!["/a/custom0/"]);
        assert_eq!(
            parse("['/a/custom0/', '/a/custom1/']"),
            vec!["/a/custom0/", "/a/custom1/"]
        );
    }

    #[test]
    fn next_free_skips_taken_slots() {
        let existing = vec![format!("{BASE}custom0/"), format!("{BASE}custom1/")];
        assert_eq!(next_free(&existing), 2);
        assert_eq!(next_free(&[]), 0);
    }

    #[test]
    fn toggle_command_is_exe_plus_toggle() {
        assert_eq!(
            toggle_command_for(std::path::Path::new("/usr/bin/avoxado")),
            "/usr/bin/avoxado toggle"
        );
    }
}
