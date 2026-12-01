// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shared error type.
//!
//! One enum for the whole foundation so every crate speaks the same error
//! vocabulary; subsystem crates add their own variants locally and convert
//! into this type at the boundary.

use std::path::PathBuf;

/// Errors raised by the foundation (config, paths) and used as the common
/// currency across crates.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Reading a config file failed (other than a missing optional file).
    #[error("read config file {path}: {source}")]
    ConfigIo {
        /// The file that could not be read.
        path: PathBuf,
        /// Underlying i/o failure.
        source: std::io::Error,
    },

    /// The config file is not valid TOML for our schema.
    #[error("parse config file {path}: {source}")]
    ConfigParse {
        /// The file that failed to parse.
        path: PathBuf,
        /// Underlying parse failure (points at the offending line). Boxed:
        /// the parser's error is large, and this enum travels back from
        /// every fallible call, so it has to stay cheap to move.
        source: Box<toml::de::Error>,
    },

    /// Rendering the effective config as TOML failed.
    #[error("serialize config: {0}")]
    ConfigSerialize(#[from] toml::ser::Error),

    /// Platform conventions could not be resolved (no home directory, …).
    #[error("resolve user directories: {0}")]
    Paths(&'static str),

    /// A feature that exists in the plan but not yet in the tree.
    ///
    /// The CLI surfaces the phase so expectations stay honest during
    /// phased delivery.
    #[error("{feature} is not implemented yet (planned: {phase})")]
    NotImplemented {
        /// What was requested.
        feature: &'static str,
        /// The roadmap phase that delivers it.
        phase: &'static str,
    },

    /// Plain i/o failure from any subsystem.
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),

    /// A model could not be identified or loaded.
    #[error("model: {0}")]
    Model(String),
}

/// Convenient result alias used across crates.
pub type Result<T> = std::result::Result<T, Error>;
