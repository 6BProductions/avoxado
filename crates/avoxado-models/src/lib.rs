// SPDX-License-Identifier: AGPL-3.0-or-later
//! Model registry: a model is a **directory** you drop into a
//! watched folder. Identification priority:
//!
//! 1. `model.toml` inside the folder (sparse manifest, wins over probing),
//! 2. the fingerprint probe ([`probe`], pure, fixture-tested),
//! 3. nothing else — unknown layouts surface loudly, never silently.
//!
//! The registry scans the models directory plus configured `[[watch]]` dirs;
//! a poll-based watcher ([`watch::Watcher`]) emits change events (stability
//! checked across two scans so partial copies never register).
//!
//! Platform-agnostic by construction: a model folder looks identical on
//! Linux, macOS, and Windows.

pub mod manifest;
pub mod probe;
pub mod registry;
pub mod watch;

pub use manifest::Manifest;
pub use probe::{Probe, probe};
pub use registry::{ModelRecord, Registry, human_bytes};
pub use watch::{RegistryEvent, WatchConfig, Watcher};

use std::path::{Path, PathBuf};

/// Registry failure modes.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A manifest named a kind that does not exist (typo protection).
    #[error(
        "manifest {path}: unknown kind `{kind}` (expected one of streaming-zipformer, offline-transducer, whisper-onnx, whisper-cpp, vad)"
    )]
    UnknownKind {
        /// Manifest file that declared the kind.
        path: PathBuf,
        /// The unrecognized kind string.
        kind: String,
    },

    /// A manifest could not be read or parsed.
    #[error("manifest {path}: {source}")]
    ManifestParse {
        /// Manifest file that failed.
        path: PathBuf,
        /// Underlying TOML parse failure. Boxed to keep this enum small
        /// enough for `clippy::result_large_err` on Windows, where the
        /// error type is at its largest (the same reason `avoxado-core`
        /// boxes its parse error).
        source: Box<toml::de::Error>,
    },

    /// Plain i/o failure while scanning.
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenient result alias for registry operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Bridge registry failures into the shared error vocabulary so callers
/// can use `?` uniformly.
impl From<Error> for avoxado_core::Error {
    fn from(error: Error) -> Self {
        match error {
            Error::UnknownKind { path, kind } => {
                Self::Model(format!("{}: unknown kind `{kind}`", path.display()))
            }
            Error::ManifestParse { path, source } => {
                Self::Model(format!("{}: {source}", path.display()))
            }
            Error::Io(source) => Self::Io(source),
        }
    }
}

/// True when the entry is a directory that is not a hidden bookkeeping dir
/// (dot-prefixed) — those are ignored everywhere.
pub fn is_candidate(entry: &Path) -> bool {
    entry.is_dir()
        && entry
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| !n.starts_with('.'))
}
