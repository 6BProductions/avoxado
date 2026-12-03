// SPDX-License-Identifier: AGPL-3.0-or-later
//! `avoxado` — the front door: CLI verbs, the headless daemon, and the
//! GUI, from the foundation verbs `status`/`config` up to the full
//! dictation stack (models, sessions, typing).

#[cfg(all(feature = "gui", target_os = "linux"))]
mod autostart;
#[cfg(feature = "gui")]
mod catalog;
mod cli;
mod commands;
#[cfg(not(any(windows, target_os = "macos")))]
mod cosmic;
#[cfg(not(any(windows, target_os = "macos")))]
mod gnome;
#[cfg(feature = "gui")]
mod gui;
#[cfg(feature = "gui")]
mod hwprobe;
#[cfg(all(feature = "gui", target_os = "linux"))]
mod launcher;
mod plugins;
mod session;
#[cfg(all(feature = "gui", any(windows, target_os = "macos")))]
mod tray;
mod trigger;
#[cfg(feature = "gui")]
mod updates;

use std::process::ExitCode;

use clap::Parser;
use tracing::info;
use tracing_subscriber::EnvFilter;

use cli::Cli;

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_tracing(cli.verbose);
    info!(version = env!("CARGO_PKG_VERSION"), "avoxado starting");
    match commands::dispatch(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("avoxado: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The configured microphone as a human label (UI display). Reads the
/// on-disk config so every surface agrees without threading state.
#[cfg(feature = "gui")]
pub fn current_mic_label() -> String {
    match crate::commands::configured_mic() {
        Some(device) => device,
        None => "system default".to_owned(),
    }
}

#[cfg(not(feature = "gui"))]
pub fn current_mic_label() -> String {
    "default".to_owned()
}

/// `RUST_LOG` wins when set; otherwise `-v`/`-vv` raise the default level.
fn init_tracing(verbosity: u8) {
    let default = match verbosity {
        0 => "avoxado=info",
        1 => "avoxado=debug",
        _ => "avoxado=trace",
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}
