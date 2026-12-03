// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fingerprint probe: identify a model directory from its file layout.
//!
//! A pure function over directory contents — the heart of drop-and-launch.
//! Every supported layout has a fixture test; unknown layouts
//! return a reason, never a silent guess.

use std::collections::HashSet;
use std::path::Path;

use avoxado_core::ModelKind;

/// Outcome of probing one model directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// Recognized layout; language hint if the filenames imply one
    /// (`ggml-tiny.en-q5_1.bin` → English).
    Identified {
        /// Registry-identified model kind.
        kind: ModelKind,
        /// BCP-47 language inferred from filenames, if any.
        language: Option<String>,
    },
    /// No known layout — surfaced to the user with a fix path
    /// (write a `model.toml`), never loaded blindly.
    Unrecognized {
        /// Human-readable reason.
        reason: String,
    },
}

/// One directory entry relevant to probing: file name and byte size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// File name within the model folder.
    pub name: String,
    /// File size in bytes (drives future "same file?" heuristics).
    pub size: u64,
}

/// Identify `dir` from its contents. Missing directory = unrecognized with
/// a reason (the watcher may see it mid-delete).
pub fn probe(dir: &Path) -> Probe {
    let entries = match read_entries(dir) {
        Ok(entries) => entries,
        Err(source) => {
            return Probe::Unrecognized {
                reason: format!("read {}: {source}", dir.display()),
            };
        }
    };
    identify(&entries)
}

/// Pure core of the probe, operating on a collected entry set so it is
/// directly testable without touching the filesystem.
pub fn identify(entries: &[Entry]) -> Probe {
    let names: HashSet<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    let has = |n: &str| names.contains(n);
    let has_prefix = |p: &str| entries.iter().any(|e| e.name.starts_with(p));

    // whisper.cpp GGML: a single `.bin` weight, usually `ggml-*.bin`.
    if let Some(kind_probe) = probe_ggml(entries) {
        return kind_probe;
    }

    // Streaming Zipformer transducer: encoder/decoder/joiner ONNX + tokens.
    // Accepts dashed (`encoder-epoch-*.onnx`) and dash-less (`encoder.onnx`)
    // export names; the joiner requirement keeps whisper ONNX exports
    // (encoder + decoder, no joiner) out of this branch.
    if has_prefix("encoder") && has_prefix("decoder") && has_prefix("joiner") && has("tokens.txt") {
        return Probe::Identified {
            kind: ModelKind::StreamingZipformer,
            language: None,
        };
    }

    // Offline transducer: one model file + tokens, no transducer triplet.
    if (has("model.onnx") || has("model.int8.onnx")) && has("tokens.txt") {
        return Probe::Identified {
            kind: ModelKind::OfflineTransducer,
            language: None,
        };
    }

    // Whisper ONNX export: encoder.onnx + decoder.onnx, no joiner.
    if has("encoder.onnx") && has("decoder.onnx") {
        return Probe::Identified {
            kind: ModelKind::WhisperOnnx,
            language: None,
        };
    }

    // Standalone voice-activity detector.
    if has("silero_vad.onnx") || has("vad.onnx") {
        return Probe::Identified {
            kind: ModelKind::Vad,
            language: None,
        };
    }

    // Moonshine v1 ONNX export: preprocessor + encoder + cached/uncached
    // decoders + tokens. The `preprocess.onnx` + `cached_decode` pair is
    // unique to Moonshine — no other export ships a preprocessor.
    if has("preprocess.onnx") && has("tokens.txt") && has_prefix("cached_decode") {
        return Probe::Identified {
            kind: ModelKind::MoonshineOnnx,
            language: None,
        };
    }

    Probe::Unrecognized {
        reason: "no known model layout (expected a transducer/whisper/vad export; write a model.toml to declare a custom layout)".to_owned(),
    }
}

/// GGML recognition: exactly one substantial `.bin` file carrying the
/// standard `ggml-` distribution prefix (renamed weights go through
/// `model.toml`, which is the designed escape hatch). The `.en` marker in
/// the name carries the language hint — used as data, not as expression.
fn probe_ggml(entries: &[Entry]) -> Option<Probe> {
    let bins: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.name.starts_with("ggml-") && e.name.ends_with(".bin") && e.size > 0)
        .collect();
    if bins.len() != 1 {
        return None;
    }
    let name = &bins[0].name;
    let language = if name.contains(".en-") || name.ends_with(".en") {
        Some("en".to_owned())
    } else {
        None
    };
    Some(Probe::Identified {
        kind: ModelKind::WhisperCpp,
        language,
    })
}

/// Read the file entries of a directory (files only; subdirs ignored).
fn read_entries(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.is_file() {
            entries.push(Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                size: meta.len(),
            });
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, size: u64) -> Entry {
        Entry {
            name: name.to_owned(),
            size,
        }
    }

    #[test]
    fn streaming_zipformer_needs_all_three_heads() {
        let full = [
            e("encoder-epoch-99-avg-1.onnx", 100),
            e("decoder-epoch-99-avg-1.onnx", 50),
            e("joiner-epoch-99-avg-1.onnx", 10),
            e("tokens.txt", 20),
        ];
        assert_eq!(
            identify(&full),
            Probe::Identified {
                kind: ModelKind::StreamingZipformer,
                language: None
            }
        );

        // Missing joiner → not a streaming zipformer; without model.onnx it
        // falls through to unrecognized (loud, not silent).
        let no_joiner = [
            e("encoder-epoch-99-avg-1.onnx", 100),
            e("decoder-epoch-99-avg-1.onnx", 50),
            e("tokens.txt", 20),
        ];
        assert!(matches!(identify(&no_joiner), Probe::Unrecognized { .. }));
    }

    #[test]
    fn streaming_zipformer_accepts_dashless_heads() {
        // Kroko-style exports name the heads without a dash (`encoder.onnx`).
        // The joiner still separates them from whisper ONNX exports.
        let kroko = [
            e("encoder.onnx", 100),
            e("decoder.onnx", 50),
            e("joiner.onnx", 10),
            e("tokens.txt", 20),
        ];
        assert_eq!(
            identify(&kroko),
            Probe::Identified {
                kind: ModelKind::StreamingZipformer,
                language: None
            }
        );
    }

    #[test]
    fn offline_transducer_from_single_model_plus_tokens() {
        let int8 = [e("model.int8.onnx", 100), e("tokens.txt", 20)];
        assert_eq!(
            identify(&int8),
            Probe::Identified {
                kind: ModelKind::OfflineTransducer,
                language: None
            }
        );
    }

    #[test]
    fn whisper_onnx_needs_encoder_and_decoder_without_joiner() {
        let whisper = [
            e("encoder.onnx", 100),
            e("decoder.onnx", 50),
            e("tokens.txt", 20),
        ];
        assert_eq!(
            identify(&whisper),
            Probe::Identified {
                kind: ModelKind::WhisperOnnx,
                language: None
            }
        );
    }

    #[test]
    fn ggml_bin_with_english_hint() {
        let quant = [e("ggml-tiny.en-q5_1.bin", 32_000_000)];
        assert_eq!(
            identify(&quant),
            Probe::Identified {
                kind: ModelKind::WhisperCpp,
                language: Some("en".to_owned())
            }
        );

        let multi = [e("ggml-base-q5_1.bin", 57_000_000)];
        assert_eq!(
            identify(&multi),
            Probe::Identified {
                kind: ModelKind::WhisperCpp,
                language: None
            }
        );
    }

    #[test]
    fn vad_only_folder() {
        let vad = [e("silero_vad.onnx", 2_000_000)];
        assert_eq!(
            identify(&vad),
            Probe::Identified {
                kind: ModelKind::Vad,
                language: None
            }
        );
    }

    #[test]
    fn unknown_layouts_fail_loudly() {
        assert!(matches!(identify(&[]), Probe::Unrecognized { .. }));
        let junk = [e("weights.bin", 10), e("readme.md", 1)];
        assert!(matches!(identify(&junk), Probe::Unrecognized { .. }));
    }

    #[test]
    fn ggml_requires_exactly_one_ggml_bin() {
        // Two ggml-prefixed weights → ambiguous, not identified.
        let two = [
            e("ggml-tiny.en-q5_1.bin", 32_000_000),
            e("ggml-base.en-q5_1.bin", 57_000_000),
        ];
        assert!(matches!(identify(&two), Probe::Unrecognized { .. }));

        // A random .bin alongside the ggml weight is ignored, not fatal.
        let mixed = [e("ggml-tiny.en-q5_1.bin", 32_000_000), e("notes.bin", 100)];
        assert_eq!(
            identify(&mixed),
            Probe::Identified {
                kind: ModelKind::WhisperCpp,
                language: Some("en".to_owned())
            }
        );
    }
}
