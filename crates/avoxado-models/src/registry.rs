// SPDX-License-Identifier: AGPL-3.0-or-later
//! Registry: scan watched directories into [`ModelRecord`]s.
//!
//! The scan is the source of truth — it is cheap (a few dozen stat calls) —
//! so there is no persisted snapshot to go stale. Every scan rebuilds the
//! full list; the watcher just re-triggers it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use avoxado_core::{ModelKind, Paths};

use crate::{Error, Result, manifest::Manifest, probe};

/// One discovered model: identity + location, ready to be loaded by an
/// engine backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRecord {
    /// Display name (manifest name or folder name).
    pub name: String,
    /// Registry-identified kind.
    pub kind: ModelKind,
    /// BCP-47 language hint, or `multi`.
    pub language: String,
    /// Model folder on disk.
    pub path: PathBuf,
    /// Total size of the folder's model files, in bytes.
    pub size_bytes: u64,
}

impl ModelRecord {
    /// One-line human summary (CLI / logs).
    pub fn summary(&self) -> String {
        format!(
            "{:<24} {:<19} {:<6} {:>8}  {}",
            self.name,
            format!("{:?}", self.kind).to_lowercase(),
            self.language,
            human_bytes(self.size_bytes),
            self.path.display()
        )
    }
}

/// Bytes in human units (KB/MB/GB, one decimal).
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// The set of directories watched for models, and the current scan.
#[derive(Debug, Clone)]
pub struct Registry {
    /// Models drop directory plus any configured extra watch dirs
    /// (tilde-expanded, deduplicated).
    watch_dirs: Vec<PathBuf>,
}

impl Registry {
    /// Crate-internal constructor from explicit directories (used by tests
    /// and the watcher fixture harness).
    #[cfg(test)]
    pub(crate) fn from_dirs(dirs: Vec<PathBuf>) -> Self {
        Self { watch_dirs: dirs }
    }

    /// Build from resolved paths and the effective config (watch dirs).
    pub fn new(paths: &Paths, watch_paths: &[PathBuf]) -> Self {
        let mut dirs = vec![paths.models_dir.clone()];
        for path in watch_paths {
            dirs.push(avoxado_core::expand_tilde(path));
        }
        // Deduplicate while keeping order.
        let mut seen = BTreeSet::new();
        dirs.retain(|d| seen.insert(d.clone()));
        Self { watch_dirs: dirs }
    }

    /// Directories being watched (for UI "reveal folder" affordances).
    pub fn watch_dirs(&self) -> &[PathBuf] {
        &self.watch_dirs
    }

    /// Scan every watch directory and classify each candidate folder.
    /// Unrecognized folders are reported as errors, not dropped.
    pub fn scan(&self) -> Result<Vec<ModelRecord>> {
        let mut records = Vec::new();
        for dir in &self.watch_dirs {
            let read = match std::fs::read_dir(dir) {
                Ok(read) => read,
                // A missing watch dir is normal ("nothing dropped yet").
                Err(source) if source.kind() == std::io::ErrorKind::NotFound => continue,
                Err(source) => return Err(source.into()),
            };
            for entry in read {
                let entry = entry.map_err(Error::from)?;
                let path = entry.path();
                if !crate::is_candidate(&path) {
                    continue;
                }
                records.push(classify(&path)?);
            }
        }
        records.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(records)
    }

    /// Look up one model by exact name, case-insensitive prefix (fuzzy), or
    /// filesystem path — the resolution rule for `--model` / `load` (§6.3).
    pub fn resolve(&self, target: &str) -> Result<Option<ModelRecord>> {
        let records = self.scan()?;
        // 1. Exact name.
        if let Some(hit) = records.iter().find(|r| r.name == target) {
            return Ok(Some(hit.clone()));
        }
        // 2. Filesystem path.
        let as_path = avoxado_core::expand_tilde(Path::new(target));
        if as_path.is_dir() {
            if let Some(hit) = records.iter().find(|r| r.path == as_path) {
                return Ok(Some(hit.clone()));
            }
            // Path outside the registry: classify it on the spot.
            return classify(&as_path).map(Some);
        }
        // 3. Case-insensitive prefix (an empty target matches nothing).
        let lowered = target.to_lowercase();
        if lowered.is_empty() {
            return Ok(None);
        }
        let mut matches: Vec<&ModelRecord> = records
            .iter()
            .filter(|r| r.name.to_lowercase().starts_with(&lowered))
            .collect();
        match matches.pop() {
            Some(hit) if matches.is_empty() => Ok(Some(hit.clone())),
            // Ambiguous or absent: `None` with a hint for the caller.
            _ => Ok(None),
        }
    }
}

/// Classify one candidate folder into a record (manifest wins over probe).
fn classify(path: &Path) -> Result<ModelRecord> {
    let folder_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("model")
        .to_owned();

    // Manifest overrides (name/kind/language) where declared.
    let manifest = Manifest::load(path)?;
    let manifest_kind = match manifest.as_ref() {
        Some(manifest) => manifest.kind(&path.join("model.toml"))?,
        None => None,
    };

    let probed = probe::probe(path);
    let (probed_kind, probed_language, reason) = match probed {
        probe::Probe::Identified { kind, language } => (Some(kind), language, None),
        probe::Probe::Unrecognized { reason } => (None, None, Some(reason)),
    };

    let kind = manifest_kind.or(probed_kind).ok_or_else(|| {
        let reason = reason.unwrap_or_else(|| "unrecognized model folder".to_owned());
        Error::Io(std::io::Error::other(format!(
            "{}: {reason}",
            path.display()
        )))
    })?;

    let language = manifest
        .as_ref()
        .and_then(|m| m.language.clone())
        .or(probed_language)
        .unwrap_or_else(|| "multi".to_owned());

    Ok(ModelRecord {
        name: manifest
            .as_ref()
            .and_then(|m| m.name.clone())
            .unwrap_or(folder_name),
        kind,
        language,
        path: path.to_path_buf(),
        size_bytes: folder_size(path),
    })
}

/// Recursive byte size of a folder (shallow enough for model dirs).
fn folder_size(path: &Path) -> u64 {
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| match e.metadata().ok() {
                    Some(meta) if meta.is_dir() => folder_size(&e.path()),
                    Some(meta) => meta.len(),
                    None => 0,
                })
                .sum()
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Fixture builder: `root` models a *watch directory*; each `model()`
    /// call creates a candidate model folder inside it (a watch dir's
    /// children are the candidates).
    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("avoxado-fixture-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self { root }
        }

        /// Create a model folder (child of the watch dir) and return its path.
        fn model(&self, name: &str) -> PathBuf {
            let path = self.root.join(name);
            std::fs::create_dir_all(&path).unwrap();
            path
        }

        /// Write a file inside a model folder.
        fn file(&self, dir: &Path, name: &str, size: usize) -> &Self {
            std::fs::write(dir.join(name), vec![0u8; size]).unwrap();
            self
        }

        /// Write a file directly in a folder used as a bare model dir.
        fn raw_file(&self, name: &str, size: usize) -> &Self {
            std::fs::write(self.root.join(name), vec![0u8; size]).unwrap();
            self
        }

        /// Extra directory (e.g. hidden bookkeeping) inside the watch dir.
        fn dir(&self, name: &str) -> PathBuf {
            let path = self.root.join(name);
            std::fs::create_dir_all(&path).unwrap();
            path
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn classify_identifies_ggml_and_honors_manifest() {
        let fx = Fixture::new("ggml");
        fx.raw_file("ggml-tiny.en-q5_1.bin", 1_024);
        let record = classify(&fx.root).unwrap();
        assert_eq!(record.kind, ModelKind::WhisperCpp);
        assert_eq!(record.language, "en");
        assert_eq!(record.size_bytes, 1_024);

        // A manifest can rename and re-declare.
        let fx2 = Fixture::new("ggml-manifest");
        fx2.raw_file("ggml-tiny.en-q5_1.bin", 1_024);
        std::fs::write(
            fx2.root.join("model.toml"),
            "name = \"tiny-en\"\nlanguage = \"en\"\n",
        )
        .unwrap();
        let record = classify(&fx2.root).unwrap();
        assert_eq!(record.name, "tiny-en");
    }

    #[test]
    fn classify_unknown_folder_is_a_loud_error() {
        let fx = Fixture::new("unknown");
        fx.raw_file("weights.bin", 10); // no ggml- prefix → not identified
        let err = classify(&fx.root).unwrap_err();
        assert!(err.to_string().contains("no known model layout"));
    }

    #[test]
    fn resolve_finds_exact_prefix_and_paths() {
        let fx = Fixture::new("resolve");
        let model_dir = fx.model("tiny-en");
        fx.file(&model_dir, "ggml-base.en-q5_1.bin", 2_048);
        let registry = Registry::from_dirs(vec![fx.root.clone()]);

        // Exact name (model folder name).
        assert!(registry.resolve("tiny-en").unwrap().is_some());
        // Prefix.
        assert!(registry.resolve("tiny").unwrap().is_some());
        // Path form.
        assert!(
            registry
                .resolve(model_dir.to_str().unwrap())
                .unwrap()
                .is_some()
        );
        // No match.
        assert!(registry.resolve("zzz-does-not-exist").unwrap().is_none());
    }

    #[test]
    fn scan_skips_missing_and_hidden_dirs() {
        let fx = Fixture::new("scan");
        let model_dir = fx.model("tiny-en");
        fx.file(&model_dir, "ggml-tiny.en-q5_1.bin", 512);
        fx.dir(".staging"); // hidden bookkeeping dir — ignored
        let registry =
            Registry::from_dirs(vec![fx.root.clone(), fx.root.join(".nonexistent-branch")]);
        let records = registry.scan().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].name, "tiny-en");
        assert_eq!(records[0].kind, ModelKind::WhisperCpp);
    }

    #[test]
    fn human_bytes_units() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1_024), "1.0 KB");
        assert_eq!(human_bytes(57_000_000), "54.4 MB");
    }
}
