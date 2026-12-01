// SPDX-License-Identifier: AGPL-3.0-or-later
//! Command-line surface.

use std::path::PathBuf;

use clap::{ArgAction, Parser, Subcommand};

/// Voice dictation: speech in, typed text out. On-device, ONNX-first.
///
/// Run with no verb to open the app (the recording sheet).
#[derive(Debug, Parser)]
#[command(name = "avoxado", version, about)]
pub struct Cli {
    /// Override the active model (registry name, fuzzy match, or path).
    #[arg(long, global = true)]
    pub model: Option<String>,

    /// Verbosity: -v debug, -vv trace.
    #[arg(short = 'v', long, action = ArgAction::Count, global = true)]
    pub verbose: u8,

    /// What to run; no verb opens the app (the recording sheet GUI).
    #[command(subcommand)]
    pub verb: Option<Verb>,
}

/// What the user asked this process to do.
#[derive(Debug, Subcommand)]
pub enum Verb {
    /// Show daemon status: socket, config, models directory.
    Status,
    /// Print the effective configuration and resolved paths.
    Config,
    /// Diagnose permissions and devices.
    Doctor,
    /// List models discovered in the registry.
    Models,
    /// Transcribe an audio file without the daemon.
    Transcribe {
        /// Audio file to transcribe (formats grow with P2).
        file: PathBuf,
    },
    /// Activate a model in a running daemon.
    Load {
        /// Registry name, fuzzy match, or path.
        target: String,
    },
    /// Deactivate the loaded model in a running daemon.
    Unload,
    /// Start a dictation session (running daemon).
    Start,
    /// Stop the active dictation session (running daemon).
    Stop,
    /// Toggle the dictation session (start if idle, stop if listening).
    /// Designed for single-key desktop shortcuts.
    Toggle,
    /// Register a desktop-wide hotkey that toggles dictation. Works on
    /// GNOME (gsettings) and COSMIC (shortcuts file) with zero privileges.
    Hotkey {
        /// Key binding in desktop syntax (e.g. F9, XF86AudioPlay).
        binding: String,
    },
    /// Open the graphical front-end.
    Gui,
    /// Run the headless daemon (no window; trigger keys / switchboard
    /// control only).
    Daemon,
}
