// SPDX-License-Identifier: AGPL-3.0-or-later
//! Transcript persistence: every recognized utterance is stored locally
//! (JSON Lines, append-only) and survives application restarts.
//!
//! One entry per line: `{"at": "HH:MM - DD/MM/YY", "text": "..."}`: the
//! file order is chronological (oldest first), so display sorting is a
//! simple reverse or forward pass.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One recognized utterance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptEntry {
    /// Local timestamp, formatted `HH:MM - DD/MM/YY`.
    pub at: String,
    /// The recognized text.
    pub text: String,
}

/// Load all persisted entries (oldest first, file order).
pub fn load(file: &Path) -> Vec<TranscriptEntry> {
    let Ok(raw) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Append one entry (creates parent directories on first use).
pub fn append(file: &Path, entry: &TranscriptEntry) -> std::io::Result<()> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file_out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    writeln!(
        file_out,
        "{}",
        serde_json::to_string(entry).unwrap_or_else(|_| "{\"text\":\"\"}".to_owned())
    )
}

/// Replace the whole history (the transcript Clear action).
pub fn save_all(file: &Path, entries: &[TranscriptEntry]) -> std::io::Result<()> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file_out = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(file)?;
    for entry in entries {
        let line = serde_json::to_string(entry).unwrap_or_else(|_| "{\"text\":\"\"}".to_owned());
        writeln!(file_out, "{line}")?;
    }
    Ok(())
}

/// Delete the saved history. The next transcript creates a new file.
pub fn clear(file: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(file) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Format "now" as the user-facing stamp: `HH:MM - DD/MM/YY`.
pub fn format_now() -> String {
    use time::macros::format_description;
    let fmt = format_description!("[hour]:[minute] - [day]/[month]/[year repr:last_two]");
    let formatted = time::OffsetDateTime::now_local()
        .or_else(|_| Ok(time::OffsetDateTime::now_utc()))
        .and_then(|now| {
            now.format(&fmt)
                .map_err(|_| time::error::IndeterminateOffset)
        });
    formatted.unwrap_or_default()
}

/// Where the history lives (data dir, beside the models).
pub fn file_for(paths: &avoxado_core::Paths) -> PathBuf {
    paths.transcripts_file.clone()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn temp_file(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "avoxado-transcripts-{}-{tag}.jsonl",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn round_trip_and_clear() {
        let file = temp_file("roundtrip");
        append(
            &file,
            &TranscriptEntry {
                at: "14:23 - 19/11/26".to_owned(),
                text: "hello there".to_owned(),
            },
        )
        .unwrap();
        append(
            &file,
            &TranscriptEntry {
                at: "14:24 - 19/11/26".to_owned(),
                text: "second line".to_owned(),
            },
        )
        .unwrap();

        let entries = load(&file);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].text, "hello there");
        assert_eq!(entries[1].at, "14:24 - 19/11/26");

        clear(&file).unwrap();
        assert!(!file.exists());
        assert!(load(&file).is_empty());
        clear(&file).unwrap();
        append(&file, &entries[1]).unwrap();
        assert_eq!(load(&file), vec![entries[1].clone()]);
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn load_missing_file_is_empty() {
        assert!(load(Path::new("/nonexistent/avoxado/none.jsonl")).is_empty());
    }

    #[test]
    fn corrupt_lines_are_skipped() {
        let file = temp_file("corrupt");
        std::fs::write(&file, "{\"at\":\"a\",\"text\":\"ok\"}\nGARBAGE\n").unwrap();
        let entries = load(&file);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text, "ok");
        let _ = std::fs::remove_file(&file);
    }
}
