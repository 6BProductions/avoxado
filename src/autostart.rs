// SPDX-License-Identifier: AGPL-3.0-or-later
//! Session autostart: a per-user `.desktop` entry in `~/.config/autostart`
//! (XDG standard, no privileges). The GUI's toggle writes/removes it.

use std::path::PathBuf;

use avoxado_core::{Error, Result};

/// `~/.config/autostart` location via the standard XDG rule.
fn autostart_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| Error::Model("no home directory".to_owned()))?;
    Ok(home.join(".config/autostart"))
}

/// The entry file for Avoxado.
fn entry_path() -> Result<PathBuf> {
    Ok(autostart_dir()?.join("avoxado.desktop"))
}

/// Whether the autostart entry exists.
pub fn is_enabled() -> bool {
    entry_path().map(|p| p.exists()).unwrap_or(false)
}

/// Enable (write) or disable (remove) launch-at-login for the GUI.
pub fn set_enabled(enable: bool) -> Result<()> {
    let path = entry_path()?;
    if !enable {
        match std::fs::remove_file(&path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(Error::Model(format!("remove autostart entry: {e}"))),
        }
    }
    let exe =
        std::env::current_exe().map_err(|e| Error::Model(format!("locate executable: {e}")))?;
    let dir = autostart_dir()?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| Error::Model(format!("create autostart dir: {e}")))?;
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Avoxado\nComment=Voice dictation\n\
         Exec={}\nIcon=avoxado\nTerminal=false\nCategories=Utility;AudioVideo;\n\
         StartupWMClass=avoxado\nX-GNOME-Autostart-enabled=true\n",
        exe.display()
    );
    std::fs::write(&path, entry).map_err(|e| Error::Model(format!("write autostart entry: {e}")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn entry_lives_in_user_autostart() {
        // The path rule is simple and worth pinning. Skipped in HOME-less
        // sandboxes where there is nothing to assert.
        let Ok(path) = super::entry_path() else {
            return;
        };
        if let Some(home) = std::env::var_os("HOME") {
            assert!(path.starts_with(std::path::Path::new(&home).join(".config/autostart")));
        }
    }
}
