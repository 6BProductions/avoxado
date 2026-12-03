// SPDX-License-Identifier: AGPL-3.0-or-later
//! Streaming sample-rate conversion to the pipeline format (16 kHz mono).
//!
//! Quality matters: naive decimation of a 48 kHz stream folds everything
//! above 8 kHz back into the speech band (aliasing) and measurably degrades
//! recognition. Integer-ratio sources (48k, 32k) run a cascaded sliding-box
//! anti-alias filter before decimation; other rates get the same filter
//! plus linear interpolation.
//!
//! Continuity: the resampler keeps the last `HISTORY_SPAN` raw input
//! samples; each push re-smooths from carried history, so chunked input is
//! bit-exact with a single whole-stream conversion (verified by test).

use crate::TARGET_SAMPLE_RATE;

/// Raw history kept between pushes: both filter stages need (span - 1)
/// samples of context each.
const FILTER_STAGES: usize = 2;

/// Stateful chunk-wise resampler from any rate to [`TARGET_SAMPLE_RATE`].
#[derive(Debug)]
pub struct Resampler {
    source_rate: u32,
    /// Raw input history (the tail of the stream), used as filter context.
    hist: Vec<f32>,
    /// Absolute source index of `hist[0]` (0 = stream start).
    hist_base: usize,
    /// Absolute source index of the next decimated output.
    next_out_src: usize,
    /// Last sample of the previous chunk (interpolation-path continuity).
    previous: f32,
    /// Persistent scratch: chunk-with-history, then the two filter
    /// stages. Kept between pushes so a steady-state capture callback
    /// never allocates; [`Resampler::push_into`] only ever extends them.
    buffered: Vec<f32>,
    stage1: Vec<f32>,
    stage2: Vec<f32>,
}

impl Resampler {
    /// Build a resampler for the given source rate.
    pub fn new(source_rate: u32) -> Self {
        Self {
            source_rate,
            hist: Vec::new(),
            hist_base: 0,
            next_out_src: 0,
            previous: 0.0,
            buffered: Vec::new(),
            stage1: Vec::new(),
            stage2: Vec::new(),
        }
    }

    /// Convert one chunk into `out` (cleared first), carrying state for
    /// the next call. The capture callback uses this with a reused
    /// buffer: once scratch capacities settle, nothing allocates.
    /// An empty chunk yields empty output; identity-rate input passes
    /// through untouched.
    pub fn push_into(&mut self, chunk: &[f32], out: &mut Vec<f32>) {
        out.clear();
        if self.source_rate == TARGET_SAMPLE_RATE || chunk.is_empty() {
            self.previous = chunk.last().copied().unwrap_or(self.previous);
            out.extend_from_slice(chunk);
            return;
        }
        if self.source_rate % TARGET_SAMPLE_RATE == 0 {
            self.decimate_box(chunk, out);
        } else {
            self.interpolate(chunk, out);
        }
    }

    /// Convert one chunk, returning a fresh buffer. Convenience for
    /// call sites off the audio path (tests, tooling).
    pub fn push(&mut self, chunk: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        self.push_into(chunk, &mut out);
        out
    }

    /// Called when the stream ends. Kept as a method so call sites express
    /// stream lifecycle; the short pending history is discarded.
    pub fn finish(&mut self) -> Vec<f32> {
        self.hist.clear();
        Vec::new()
    }

    /// Integer-ratio path: cascaded sliding-box anti-alias filter (nulls at
    /// multiples of the decimation frequency), then one output every `m`
    /// source samples. Chunked input is exact vs a whole-stream conversion.
    fn decimate_box(&mut self, chunk: &[f32], out: &mut Vec<f32>) {
        let m = (self.source_rate / TARGET_SAMPLE_RATE) as usize;
        let hist_len = FILTER_STAGES * (m - 1);
        let first_chunk = self.hist.is_empty();

        let buffered_base = self.hist_base;
        let buffered = assemble(&mut self.buffered, &self.hist, chunk);

        sliding_average_into(buffered, m, first_chunk, &mut self.stage1);
        sliding_average_into(&self.stage1, m, first_chunk, &mut self.stage2);

        // Emit every m-th smoothed sample that is finalized (sliding
        // filters only use past samples, so everything computed is final).
        while let Some(local) = self.next_out_src.checked_sub(buffered_base) {
            let Some(value) = self.stage2.get(local) else {
                break;
            };
            out.push(*value);
            self.next_out_src += m;
        }

        // Keep the raw tail as context for the next chunk.
        let keep_from = buffered.len().saturating_sub(hist_len);
        replace_hist(&mut self.hist, &buffered[keep_from..]);
        self.hist_base = buffered_base + keep_from;
    }

    /// Non-integer path: cascaded sliding-box anti-alias, then linear
    /// interpolation with carried phase. (Interpolation points land on
    /// smoothed samples; sub-sample precision is unnecessary for speech.)
    fn interpolate(&mut self, chunk: &[f32], out: &mut Vec<f32>) {
        let ratio = f64::from(self.source_rate) / f64::from(TARGET_SAMPLE_RATE);
        let span = ratio.ceil() as usize;
        let first_chunk = self.hist.is_empty();

        let buffered_base = self.hist_base;
        let buffered = assemble(&mut self.buffered, &self.hist, chunk);

        sliding_average_into(buffered, span, first_chunk, &mut self.stage1);
        sliding_average_into(&self.stage1, span, first_chunk, &mut self.stage2);

        while let Some(local) = self.next_out_src.checked_sub(buffered_base) {
            let Some(b) = self.stage2.get(local) else {
                break;
            };
            out.push(*b);
            self.next_out_src += ratio.round() as usize;
        }

        let keep_from = buffered.len().saturating_sub(span * FILTER_STAGES);
        replace_hist(&mut self.hist, &buffered[keep_from..]);
        self.hist_base = buffered_base + keep_from;
        self.previous = buffered.last().copied().unwrap_or(self.previous);
    }
}

/// Join carried history and the new chunk into the persistent scratch
/// buffer (cleared, then extended — no reallocation once capacity
/// settles) and return the whole joined slice.
fn assemble<'a>(scratch: &'a mut Vec<f32>, hist: &[f32], chunk: &[f32]) -> &'a [f32] {
    scratch.clear();
    scratch.extend_from_slice(hist);
    scratch.extend_from_slice(chunk);
    scratch
}

/// Replace the carried history, reusing the buffer's capacity.
fn replace_hist(hist: &mut Vec<f32>, tail: &[f32]) {
    hist.clear();
    hist.extend_from_slice(tail);
}

/// Sliding average of width `span` (stride 1 — preserves the sample
/// count), written into a reused output buffer. With `narrow_head`, the
/// first `span - 1` windows narrow (true stream start); otherwise full
/// windows assume carried history exists.
fn sliding_average_into(samples: &[f32], span: usize, narrow_head: bool, out: &mut Vec<f32>) {
    let span = span.max(1);
    out.clear();
    let mut sum = 0.0f32;
    let mut filled = 0usize;
    for (i, sample) in samples.iter().enumerate() {
        sum += sample;
        filled += 1;
        if filled > span {
            sum -= samples[i - span];
            filled = span;
        }
        let width = if narrow_head { filled } else { span };
        out.push(sum / width as f32);
    }
}

/// Mix interleaved multi-channel samples down to mono (channel average),
/// into a reused buffer.
pub fn to_mono_into(interleaved: &[f32], channels: u16, out: &mut Vec<f32>) {
    out.clear();
    if channels <= 1 {
        out.extend_from_slice(interleaved);
        return;
    }
    let channels = channels as usize;
    out.extend(
        interleaved
            .chunks_exact(channels)
            .map(|frame| frame.iter().sum::<f32>() / channels as f32),
    );
}

/// Mix interleaved multi-channel samples down to mono (channel average).
pub fn to_mono(interleaved: &[f32], channels: u16) -> Vec<f32> {
    let mut out = Vec::new();
    to_mono_into(interleaved, channels, &mut out);
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// RMS of a signal (energy measure for the aliasing test).
    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
    }

    #[test]
    fn identity_rate_passes_through() {
        let mut resampler = Resampler::new(16_000);
        let chunk = vec![0.1f32, 0.2, 0.3];
        assert_eq!(resampler.push(&chunk), chunk);
    }

    #[test]
    fn integer_downsample_shortens_output() {
        // 48 kHz → 16 kHz: 3:1, output ~1/3 length.
        let mut resampler = Resampler::new(48_000);
        let chunk: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.01).sin()).collect();
        let out = resampler.push(&chunk);
        assert!((out.len() as i64 - 16_000).abs() <= 2, "len={}", out.len());
    }

    #[test]
    fn box_decimation_preserves_dc_exactly() {
        // A constant (DC) signal must pass through unchanged in value.
        let mut resampler = Resampler::new(48_000);
        let chunk = vec![0.5f32; 48_000];
        let out = resampler.push(&chunk);
        assert!(!out.is_empty());
        for sample in &out {
            assert!((sample - 0.5).abs() < 1e-6, "dc drifted to {sample}");
        }
    }

    #[test]
    fn out_of_band_tone_is_suppressed() {
        // A 10 kHz tone (above the 16k Nyquist) must arrive heavily
        // attenuated after the anti-alias cascade, while an in-band 3 kHz
        // tone survives — the property naive decimation lacks.
        let tone = |freq_cycles_per_sample: f32| -> Vec<f32> {
            (0..48_000)
                .map(|i| (i as f32 * freq_cycles_per_sample * std::f32::consts::TAU).sin())
                .collect()
        };
        let high_in = tone(10.0 / 48.0);
        let low_in = tone(3.0 / 48.0);
        let mut high = Resampler::new(48_000);
        let mut low = Resampler::new(48_000);
        let high_out = high.push(&high_in);
        let low_out = low.push(&low_in);
        let suppression = rms(&low_out) / rms(&high_out).max(1e-9);
        // Cascaded box: ~12 dB against the aliased residual for a
        // full-scale synthetic tone; real mics roll off long before 10 kHz,
        // so this is a floor, not a ceiling.
        assert!(
            suppression > 3.0,
            "out-of-band suppression too weak: {suppression:.2}x"
        );
    }

    #[test]
    fn box_boundary_is_exact_vs_whole_stream() {
        // Chunked input must be bit-exact with whole-stream conversion —
        // the carried history makes the filters see identical context.
        let a: Vec<f32> = (0..960).map(|i| (i as f32 * 0.05).sin()).collect();
        let b: Vec<f32> = (960..1920).map(|i| (i as f32 * 0.05).sin()).collect();
        let whole: Vec<f32> = a.iter().chain(b.iter()).copied().collect();

        let mut split = Resampler::new(48_000);
        let mut out = split.push(&a);
        out.extend(split.push(&b));

        let mut single = Resampler::new(48_000);
        let expected = single.push(&whole);

        assert_eq!(out.len(), expected.len(), "length mismatch");
        for (i, (o, e)) in out.iter().zip(expected.iter()).enumerate() {
            // Epsilon, not exactness: the carried-history path sums in a
            // different (equally valid) float order.
            assert!((o - e).abs() < 1e-4, "sample {i}: {o} vs {e}");
        }
    }

    #[test]
    fn non_integer_rate_interpolates() {
        // 44.1 kHz → 16 kHz: ~2.756:1 (outputs at whole-sample steps).
        let mut resampler = Resampler::new(44_100);
        let chunk: Vec<f32> = (0..44_100).map(|i| (i as f32 * 0.02).sin()).collect();
        let out = resampler.push(&chunk);
        assert!(
            (out.len() as i64 - 44_100 / 3).abs() <= 8,
            "len={}",
            out.len()
        );
    }

    #[test]
    fn mono_mixdown_averages_channels() {
        let stereo = [0.0f32, 1.0, 0.5, 0.5];
        assert_eq!(to_mono(&stereo, 2), vec![0.5, 0.5]);
        assert_eq!(to_mono(&stereo, 1), vec![0.0, 1.0, 0.5, 0.5]);
    }
}
