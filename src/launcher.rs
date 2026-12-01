// SPDX-License-Identifier: AGPL-3.0-or-later
//! Launcher identity: install a `.desktop` entry and the icon into the
//! user's XDG data dirs so docks, taskbars and Alt-Tab show Avoxado's own
//! mark while it runs. They resolve a window's icon through its app id
//! (`avoxado`) and a matching desktop entry, not through the window icon
//! property, so an app without an installed entry gets a generic glyph.
//!
//! Zero privilege: everything lands under `~/.local/share`. Every run
//! refreshes the entry (the `Exec` path follows the running binary), and
//! files are rewritten only when their content changed.

use std::path::{Path, PathBuf};

use avoxado_core::{Error, Result};

const ICON_PNG_128: &[u8] = include_bytes!("../assets/icons/avoxado-app-128.png");
const ICON_PNG_256: &[u8] = include_bytes!("../assets/icons/avoxado-app-256.png");

/// `$XDG_DATA_HOME`, or `~/.local/share` when unset. This is the data
/// root itself (unlike `platform::data_dir`, which nests the app name).
fn data_home() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
        if !dir.is_empty() {
            return Ok(PathBuf::from(dir));
        }
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| Error::Model("no home directory".to_owned()))?;
    Ok(home.join(".local/share"))
}

/// Where the launcher entry and icons live under a data root. Pure, for
/// tests: (`avoxado.desktop`, icon 128, icon 256).
fn paths_under(base: &Path) -> (PathBuf, PathBuf, PathBuf) {
    (
        base.join("applications/avoxado.desktop"),
        base.join("icons/hicolor/128x128/apps/avoxado.png"),
        base.join("icons/hicolor/256x256/apps/avoxado.png"),
    )
}

/// The entry's content. `Exec` points at the running binary, so the
/// entry always launches the build that wrote it, and `StartupWMClass`
/// matches the window class winit reports (`avoxado`), which is how the
/// dock pairs a running window with this entry.
fn entry_for(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Avoxado\n\
         Comment=Voice dictation: speech in, typed text out\nExec={}\n\
         Icon=avoxado\nTerminal=false\nCategories=Utility;AudioVideo;\n\
         StartupWMClass=avoxado\n",
        exe.display()
    )
}

/// Write `content` to `path`, but only when it differs (an unchanged
/// install must not churn mtimes).
fn write_if_changed(path: &Path, content: &[u8]) -> Result<()> {
    if let Ok(existing) = std::fs::read(path) {
        if existing == content {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::Model(format!("create {}: {e}", parent.display())))?;
    }
    std::fs::write(path, content)
        .map_err(|e| Error::Model(format!("write {}: {e}", path.display())))
}

/// Install or refresh the launcher entry and icons.
pub fn install() -> Result<()> {
    let exe =
        std::env::current_exe().map_err(|e| Error::Model(format!("locate executable: {e}")))?;
    let (entry, icon128, icon256) = paths_under(&data_home()?);
    write_if_changed(&entry, entry_for(&exe).as_bytes())?;
    write_if_changed(&icon128, ICON_PNG_128)?;
    write_if_changed(&icon256, ICON_PNG_256)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_live_in_the_user_data_root() {
        let (entry, icon128, icon256) = paths_under(std::path::Path::new("/home/u/.local/share"));
        assert_eq!(
            entry,
            std::path::Path::new("/home/u/.local/share/applications/avoxado.desktop")
        );
        assert_eq!(
            icon128,
            std::path::Path::new("/home/u/.local/share/icons/hicolor/128x128/apps/avoxado.png")
        );
        assert_eq!(
            icon256,
            std::path::Path::new("/home/u/.local/share/icons/hicolor/256x256/apps/avoxado.png")
        );
    }

    #[test]
    fn the_entry_launches_the_running_binary_and_matches_the_window_class() {
        let entry = entry_for(std::path::Path::new("/opt/avoxado/bin/avoxado"));
        assert!(entry.contains("Exec=/opt/avoxado/bin/avoxado\n"));
        assert!(entry.contains("Icon=avoxado\n"));
        assert!(entry.contains("StartupWMClass=avoxado\n"));
        assert!(entry.contains("Name=Avoxado\n"));
        assert!(!entry.contains("Terminal=true"));
    }
}
