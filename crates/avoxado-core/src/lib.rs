// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared contracts and configuration for Avoxado.
//!
//! This crate is the leaf of the dependency graph: the traits and types every
//! subsystem agrees on, the effective configuration (§10), the
//! plug-in contracts and their settings, resolved platform paths, and the
//! shared error type. No audio, no engines, no IPC transport — those live in
//! their own crates, behind these contracts.
//!
//! Platform note: everything in this crate is cross-platform by construction
//! (Linux, macOS, Windows). Per-OS backends live in `avoxado-typer`,
//! `avoxado-keywatch`, and `avoxado-tray`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod config;
pub mod contract;
pub mod error;
pub mod paths;
mod platform;
pub mod plugin;
pub mod plugin_external;
pub mod plugin_settings;

pub use config::{
    Config, ContinuousCfg, Overrides, PhrasebookCfg, Trigger, TriggerMode, TyperChoice,
};
pub use contract::{
    ControllerCommand, CoreEvent, Hypothesis, ModelInfo, ModelKind, SegEvent, Segmenter,
    SessionState, StreamCaps, StreamingBackend, SynthKey, Transcriber, Transcript, Typer,
};
pub use error::{Error, Result};
pub use paths::{Paths, expand_tilde, socket_in};
pub use platform::{InjectionGuard, begin_injection, injection_active};
pub use plugin::{AudioProcessor, Entitlements, PluginId, PluginManifest, TextProcessor};
pub use plugin_external::{
    BrokenPlugin, Discovered, ExternalManifest, Provides, SettingKind, SettingSpec, SettingValue,
    discover,
};
pub use plugin_settings::PluginSettings;
