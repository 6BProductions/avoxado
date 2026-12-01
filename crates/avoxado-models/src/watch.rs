// SPDX-License-Identifier: AGPL-3.0-or-later
//! Poll-based watcher for model directories.
//!
//! Deliberately dependency-free: a thread rescans watched directories every
//! poll interval, compares the fingerprint (name → (files, sizes, mtimes))
//! with the previous scan, and emits [`RegistryEvent`]s only after a change
//! is **stable across two consecutive scans** — a partial download or copy
//! never registers as a model.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::Duration;

use crate::registry::Registry;

/// Watcher tunables; defaults keep the GUI responsive at negligible CPU.
#[derive(Debug, Clone, Copy)]
pub struct WatchConfig {
    /// Rescan interval.
    pub interval: Duration,
    /// A changed fingerprint must persist this many scans before an event
    /// is emitted (stability debounce).
    pub stability_scans: u32,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_millis(700),
            stability_scans: 2,
        }
    }
}

/// Registry change notification; carries no detail — receivers rescan
/// (the scan is the truth, events are hints).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryEvent {
    /// Something was added, removed, or replaced; rescan.
    Changed,
}

/// Fingerprint of one watched root: sorted (file name, size, mtime) per
/// candidate folder.
type Fingerprint = BTreeMap<PathBuf, Vec<(String, u64, u64)>>;

/// A running directory watcher; `stop()` joins the thread.
pub struct Watcher {
    stop: std::sync::mpsc::Sender<()>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Watcher {
    /// Watch every registry root, emitting events on stable changes.
    /// Fails only if the poll thread cannot be spawned.
    pub fn start(
        registry: Registry,
        config: WatchConfig,
        sender: Sender<RegistryEvent>,
    ) -> std::io::Result<Self> {
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::Builder::new()
            .name("avoxado-watch".to_owned())
            .spawn(move || poll_loop(registry, config, sender, stop_rx))?;
        Ok(Self {
            stop: stop_tx,
            handle: Some(handle),
        })
    }

    /// Stop the watcher and join its thread.
    pub fn stop(mut self) {
        let _ = self.stop.send(());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Scan every watch dir into a fingerprint; scan errors mean "no change".
fn fingerprint(registry: &Registry) -> Option<Fingerprint> {
    let mut map = Fingerprint::new();
    for root in registry.watch_dirs() {
        let entries = std::fs::read_dir(root).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if !crate::is_candidate(&path) {
                continue;
            }
            let mut files = Vec::new();
            let ok = std::fs::read_dir(&path).map(|dir| {
                for file in dir.flatten() {
                    if let Ok(meta) = file.metadata() {
                        if meta.is_file() {
                            files.push((
                                file.file_name().to_string_lossy().into_owned(),
                                meta.len(),
                                mtime(&meta),
                            ));
                        }
                    }
                }
            });
            if ok.is_err() {
                return None; // mid-copy or mid-delete: treat as unstable scan
            }
            files.sort();
            map.insert(path, files);
        }
    }
    Some(map)
}

/// Modification time as seconds since the epoch (platform-agnostic).
fn mtime(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Poll loop: fingerprint each interval, emit on stable diffs.
fn poll_loop(
    registry: Registry,
    config: WatchConfig,
    sender: Sender<RegistryEvent>,
    stop: std::sync::mpsc::Receiver<()>,
) {
    let mut previous: Option<Fingerprint> = None;
    let mut pending_changes: u32 = 0;
    loop {
        match stop.recv_timeout(config.interval) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        let Some(current) = fingerprint(&registry) else {
            // Unstable scan: reset the stability counter, keep the old view.
            pending_changes = 0;
            continue;
        };
        match &previous {
            Some(prev) if *prev != current => {
                pending_changes += 1;
                if pending_changes >= config.stability_scans {
                    previous = Some(current);
                    pending_changes = 0;
                    if sender.send(RegistryEvent::Changed).is_err() {
                        return; // receiver gone: shut down
                    }
                }
            }
            _ => {
                previous = Some(current);
                pending_changes = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Watch a fixture dir and confirm a dropped model fires exactly one
    /// stable `Changed` event.
    #[test]
    fn watcher_emits_one_event_for_a_stable_drop() {
        let root = std::env::temp_dir().join(format!("avoxado-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let registry = Registry::from_dirs(vec![root.clone()]);
        let (tx, rx) = std::sync::mpsc::channel();
        let watcher = Watcher::start(
            registry,
            WatchConfig {
                interval: Duration::from_millis(40),
                stability_scans: 2,
            },
            tx,
        )
        .unwrap();

        // Let the watcher establish a baseline, then drop a model folder.
        // A healthy baseline takes interval * stability_scans = 80ms; the
        // sleep is twelve times that because a loaded CI runner can
        // starve the watcher thread for far longer than its interval,
        // and a baseline that lands after the drop swallows the event
        // this test exists to observe.
        std::thread::sleep(Duration::from_secs(1));
        let model_dir = root.join("tiny-en");
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::write(model_dir.join("ggml-tiny.en-q5_1.bin"), vec![0u8; 64]).unwrap();

        let event = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("change event within 5s");
        assert_eq!(event, RegistryEvent::Changed);

        // No further event while nothing changes (stability means no noise).
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_err());

        watcher.stop();
        let _ = std::fs::remove_dir_all(&root);
    }
}
