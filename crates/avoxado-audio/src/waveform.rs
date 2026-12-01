// SPDX-License-Identifier: AGPL-3.0-or-later
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::TARGET_SAMPLE_RATE;

/// Number of 8 ms peak bins in the live microphone display.
pub const WAVEFORM_BARS: usize = 32;
const SAMPLES_PER_BAR: usize = TARGET_SAMPLE_RATE as usize / 125;
const STALE_AFTER: Duration = Duration::from_millis(250);

/// The latest microphone envelope shared by the capture stream and the GUI.
#[derive(Clone, Default)]
pub struct WaveformFeed(Arc<Mutex<Envelope>>);

#[derive(Default)]
struct Envelope {
    peaks: [f32; WAVEFORM_BARS],
    samples_in_bar: usize,
    updated_at: Option<Instant>,
}

impl WaveformFeed {
    /// Copy the recent peaks from oldest to newest. A stalled stream reads as silence.
    pub fn peaks(&self) -> [f32; WAVEFORM_BARS] {
        self.0
            .lock()
            .ok()
            .filter(|envelope| {
                envelope
                    .updated_at
                    .is_some_and(|t| t.elapsed() < STALE_AFTER)
            })
            .map_or([0.0; WAVEFORM_BARS], |envelope| envelope.peaks)
    }

    pub(super) fn clear(&self) {
        if let Ok(mut envelope) = self.0.lock() {
            *envelope = Envelope::default();
        }
    }

    pub(super) fn publish(&self, mut samples: &[f32]) {
        // The capture callback cannot wait for the GUI.
        let Ok(mut envelope) = self.0.try_lock() else {
            return;
        };
        while !samples.is_empty() {
            if envelope.samples_in_bar == SAMPLES_PER_BAR {
                envelope.peaks.rotate_left(1);
                envelope.peaks[WAVEFORM_BARS - 1] = 0.0;
                envelope.samples_in_bar = 0;
            }
            let count = samples.len().min(SAMPLES_PER_BAR - envelope.samples_in_bar);
            let (bin, rest) = samples.split_at(count);
            let tail = &mut envelope.peaks[WAVEFORM_BARS - 1];
            *tail = bin
                .iter()
                .fold(*tail, |peak, sample| peak.max(sample.abs()));
            envelope.samples_in_bar += count;
            samples = rest;
        }
        envelope.updated_at = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_tracks_peaks_across_callbacks_and_scrolls_to_silence() {
        let feed = WaveformFeed::default();
        assert_eq!(feed.peaks(), [0.0; WAVEFORM_BARS]);

        feed.publish(&[0.1; SAMPLES_PER_BAR / 2]);
        feed.publish(&[-0.4; SAMPLES_PER_BAR / 2]);
        feed.publish(&[0.2; SAMPLES_PER_BAR]);
        let peaks = feed.peaks();
        assert_eq!(&peaks[WAVEFORM_BARS - 2..], &[0.4, 0.2]);
        assert!(peaks[..WAVEFORM_BARS - 2].iter().all(|&peak| peak == 0.0));

        feed.publish(&[0.0; WAVEFORM_BARS * SAMPLES_PER_BAR]);
        assert_eq!(feed.peaks(), [0.0; WAVEFORM_BARS]);
        feed.publish(&[0.4]);
        {
            let Ok(mut envelope) = feed.0.lock() else {
                panic!("waveform lock was poisoned");
            };
            envelope.updated_at = Some(Instant::now() - STALE_AFTER);
        }
        assert_eq!(feed.peaks(), [0.0; WAVEFORM_BARS]);
        feed.clear();
        assert_eq!(feed.peaks(), [0.0; WAVEFORM_BARS]);
    }
}
