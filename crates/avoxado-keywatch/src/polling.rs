// SPDX-License-Identifier: AGPL-3.0-or-later
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::{Error, Result, TriggerEvent};
use crossbeam_channel::{Sender, TrySendError};

pub struct Watcher {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Watcher {
    pub fn device_count(&self) -> usize {
        usize::from(
            self.worker
                .as_ref()
                .is_some_and(|worker| !worker.is_finished()),
        )
    }

    /// Wrap an externally-run worker (the activity watchers scan whole
    /// key spaces, not one key) so it stops on drop like every other.
    pub(crate) fn from_parts(stop: Arc<AtomicBool>, worker: JoinHandle<()>) -> Watcher {
        Watcher {
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(crate) fn spawn(
    sender: Sender<TriggerEvent>,
    key_down: impl Fn() -> bool + Send + 'static,
) -> Result<Watcher> {
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker = std::thread::Builder::new()
        .name("avoxado-hold-key".to_owned())
        .spawn(move || {
            let mut delivered = key_down();
            while !worker_stop.load(Ordering::Relaxed) {
                let pressed = key_down();
                if pressed != delivered {
                    match sender.try_send(TriggerEvent { pressed }) {
                        Ok(()) => delivered = pressed,
                        Err(TrySendError::Disconnected(_)) => break,
                        Err(TrySendError::Full(_)) => {}
                    }
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        })
        .map_err(|error| Error::Unavailable(error.to_string()))?;
    Ok(Watcher {
        stop,
        worker: Some(worker),
    })
}
