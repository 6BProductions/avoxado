// SPDX-License-Identifier: AGPL-3.0-or-later
//! Minimal PCM WAV decoder for the one-shot `transcribe` verb.
//!
//! Supports the flavors microphones and editors actually produce: 8-bit
//! unsigned, 16-bit signed, and 32-bit float, mono or stereo, including the
//! WAVE_FORMAT_EXTENSIBLE wrapper. Compressed formats (flac/mp3) land with
//! a codec crate later — v0.1 keeps the dependency tree tiny.

use crate::{Error, Result, TARGET_SAMPLE_RATE, resample};

/// A decoded WAV file: interleaved samples at the file's native rate.
#[derive(Debug, Clone, PartialEq)]
pub struct Wave {
    /// Native sample rate (Hz).
    pub sample_rate: u32,
    /// Channel count.
    pub channels: u16,
    /// Interleaved samples in f32 (−1.0..=1.0).
    pub samples: Vec<f32>,
}

impl Wave {
    /// Duration in seconds.
    pub fn duration_secs(&self) -> f64 {
        if self.sample_rate == 0 || self.channels == 0 {
            return 0.0;
        }
        let frames = self.samples.len() / self.channels as usize;
        frames as f64 / f64::from(self.sample_rate)
    }

    /// Convert to the pipeline format: mono at [`TARGET_SAMPLE_RATE`].
    pub fn to_pipeline(&self) -> Vec<f32> {
        let mono = resample::to_mono(&self.samples, self.channels);
        if self.sample_rate == TARGET_SAMPLE_RATE {
            return mono;
        }
        let mut resampler = resample::Resampler::new(self.sample_rate);
        let mut out = resampler.push(&mono);
        out.extend(resampler.finish());
        out
    }
}

/// Parse a WAV file from its raw bytes. Only a single `data` chunk is read
/// (the standard shape); anything else is a named error.
pub fn parse_wav(bytes: &[u8]) -> Result<Wave> {
    // RIFF header: "RIFF" + size + "WAVE".
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(Error::Wav("not a RIFF/WAVE file".to_owned()));
    }

    let mut fmt: Option<(u16, u16, u32, u16)> = None; // (tag, channels, rate, bits)
    let mut data: Option<&[u8]> = None;
    let mut offset = 12;

    // Chunk walk: id(4) + size(4 LE) + payload (padded to even).
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let payload_start = offset + 8;
        let payload_end = payload_start.saturating_add(size);
        if payload_end > bytes.len() {
            return Err(Error::Wav("truncated chunk".to_owned()));
        }
        match id {
            b"fmt " => {
                let payload = &bytes[payload_start..payload_end];
                if payload.len() < 16 {
                    return Err(Error::Wav("fmt chunk too short".to_owned()));
                }
                let tag = u16::from_le_bytes([payload[0], payload[1]]);
                let channels = u16::from_le_bytes([payload[2], payload[3]]);
                let rate = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
                let bits = u16::from_le_bytes([payload[14], payload[15]]);
                // Extensible: real format lives in the subformat GUID's first
                // two bytes (bytes 24..26 of the payload).
                let tag = if tag == 0xFFFE && payload.len() >= 26 {
                    u16::from_le_bytes([payload[24], payload[25]])
                } else {
                    tag
                };
                fmt = Some((tag, channels, rate, bits));
            }
            b"data" => data = Some(&bytes[payload_start..payload_end]),
            _ => {} // LIST, fact, … — skipped
        }
        offset = payload_start + size + (size & 1);
    }

    let (tag, channels, rate, bits) =
        fmt.ok_or_else(|| Error::Wav("missing fmt chunk".to_owned()))?;
    let data = data.ok_or_else(|| Error::Wav("missing data chunk".to_owned()))?;
    if channels == 0 || rate == 0 {
        return Err(Error::Wav("degenerate format".to_owned()));
    }

    let samples = match (tag, bits) {
        (1, 16) => data
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0)
            .collect(),
        (1, 8) => data.iter().map(|b| (*b as f32 - 128.0) / 128.0).collect(),
        (3, 32) => data
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect(),
        (tag, bits) => {
            return Err(Error::Wav(format!(
                "unsupported format (tag {tag}, {bits}-bit); use 8/16-bit PCM or 32-bit float"
            )));
        }
    };

    Ok(Wave {
        sample_rate: rate,
        channels,
        samples,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Build a minimal PCM16 WAV in memory: header + N mono samples.
    fn pcm16_wav(samples: &[i16], rate: u32, channels: u16) -> Vec<u8> {
        let data_len = samples.len() * 2;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes()); // byte rate
        out.extend_from_slice(&(channels * 2).to_le_bytes()); // block align
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data_len as u32).to_le_bytes());
        for s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    #[test]
    fn parses_pcm16_mono() {
        let raw = pcm16_wav(&[0, 16_384, -16_384], 16_000, 1);
        let wave = parse_wav(&raw).unwrap();
        assert_eq!(wave.sample_rate, 16_000);
        assert_eq!(wave.channels, 1);
        assert_eq!(wave.samples, vec![0.0, 0.5, -0.5]);
        assert!((wave.duration_secs() - 3.0 / 16_000.0).abs() < 1e-9);
    }

    #[test]
    fn parses_pcm16_stereo() {
        // 3 stereo frames at 48 kHz: mixdown gives 3 mono samples, enough
        // for one box-average group on the way to 16 kHz.
        // 14 stereo frames at 48 kHz: 14 mono samples -> (14 - warm-up) / 3
        // decimated outputs.
        let mut frames: Vec<i16> = Vec::new();
        for _ in 0..14 {
            frames.push(16_384);
            frames.push(-16_384);
        }
        let raw = pcm16_wav(&frames, 48_000, 2);
        let wave = parse_wav(&raw).unwrap();
        assert_eq!(wave.channels, 2);
        let pipeline = wave.to_pipeline();
        assert!(!pipeline.is_empty());
    }

    #[test]
    fn rejects_non_wav_bytes() {
        assert!(parse_wav(b"not a wav at all").is_err());
        assert!(parse_wav(&[]).is_err());
    }

    #[test]
    fn resamples_48k_to_16k() {
        // 480 samples of a ramp at 48 kHz = 10 ms; after the anti-alias
        // warm-up (4 samples) and 3:1 decimation: ~158 outputs.
        let raw: Vec<i16> = (0..480).map(|i| (i * 30) as i16).collect();
        let wave = parse_wav(&pcm16_wav(&raw, 48_000, 1)).unwrap();
        let pipeline = wave.to_pipeline();
        assert!(
            (pipeline.len() as i64 - 158).abs() <= 6,
            "len={}",
            pipeline.len()
        );
    }
}
