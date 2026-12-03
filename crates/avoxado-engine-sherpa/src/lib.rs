// SPDX-License-Identifier: AGPL-3.0-or-later
//! sherpa-onnx backends: ONNX speech models through the
//! official `sherpa-onnx` crate, whose build script links a prebuilt static
//! native library (no cmake, no system onnxruntime).
//!
//! Scope in this iteration: **offline** recognizers only — transducer
//! triplets (Zipformer/Parakeet TDT layouts) and SenseVoice — which map
//! cleanly onto the hold-to-talk offline shape (`push` accumulates,
//! `flush` transcribes). Streaming Zipformer and the Silero VAD
//! [`Segmenter`](avoxado_core::Segmenter) arrive with the streaming burst.
//!
//! Model folders are identified by the registry (probe or `model.toml`);
//! ambiguous layouts (offline vs streaming zipformer share filenames) are
//! disambiguated by the catalog-installed manifest.

mod moonshine;
mod stream;
mod vad;

pub use moonshine::MoonshineTranscriber;
pub use stream::ZipformerStream;
pub use vad::{SileroVad, VadParams};

use std::path::{Path, PathBuf};

use avoxado_core::{ModelInfo, ModelKind, Transcriber, Transcript};
use avoxado_models::ModelRecord;
use sherpa_onnx::{
    OfflineRecognizer, OfflineRecognizerConfig, OfflineSenseVoiceModelConfig, OnlinePunctuation,
    OnlinePunctuationConfig, OnlinePunctuationModelConfig, OnlineRecognizer,
    OnlineRecognizerConfig, OnlineStream,
};
use tracing::info;

/// Errors from the sherpa backend.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A required model file is missing from the folder.
    #[error("missing model file: {0}")]
    MissingFile(String),

    /// The sherpa-onnx runtime rejected the model or the input.
    #[error("sherpa: {0}")]
    Sherpa(String),

    /// Filesystem failure while locating the model files.
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
}

/// Bridge engine failures into the shared error vocabulary.
impl From<Error> for avoxado_core::Error {
    fn from(error: Error) -> Self {
        Self::Model(error.to_string())
    }
}

/// Convenient result alias for engine operations.
pub type Result<T> = std::result::Result<T, Error>;

/// An offline sherpa-onnx transcriber bound to one loaded model.
pub struct SherpaTranscriber {
    info: ModelInfo,
    /// Owned recognizer (the C API object is `Send` per the official
    /// crate's own `unsafe impl`); exclusivity is enforced by Avoxado's
    /// one-recognition-thread design.
    recognizer: OfflineRecognizer,
    /// Audio accumulated since the last flush (16 kHz mono).
    buffer: Vec<f32>,
}

impl SherpaTranscriber {
    /// Load the ONNX model named by `record` (the registry has already
    /// identified the folder). Fails before any swap generation is created,
    /// so a bad model never displaces a working engine.
    pub fn load(record: &ModelRecord) -> Result<Self> {
        let started = std::time::Instant::now();
        let mut config = OfflineRecognizerConfig::default();
        config.model_config.tokens = Some(path_string(find_file(
            &record.path,
            |name| name == "tokens.txt",
            "tokens.txt",
        )?));
        config.model_config.num_threads = 2;
        // The C library's own logging goes through its debug flag: keep it
        // quiet on the product surface (mirror of whisper's quiet_logs).
        config.model_config.debug = false;

        match record.kind {
            ModelKind::OfflineTransducer => {
                // Match both dashed exports (`encoder-epoch-*.onnx`) and
                // dash-less ones (`encoder.onnx`, the NeMo/Parakeet style).
                // A catalog install pins an exact file set, so there is
                // never more than one candidate head in the folder.
                let encoder = find_file(
                    &record.path,
                    |name| name.starts_with("encoder") && name.ends_with(".onnx"),
                    "encoder*.onnx",
                )?;
                let decoder = find_file(
                    &record.path,
                    |name| name.starts_with("decoder") && name.ends_with(".onnx"),
                    "decoder*.onnx",
                )?;
                let joiner = find_file(
                    &record.path,
                    |name| name.starts_with("joiner") && name.ends_with(".onnx"),
                    "joiner*.onnx",
                )?;
                config.model_config.transducer.encoder = Some(path_string(encoder));
                config.model_config.transducer.decoder = Some(path_string(decoder));
                config.model_config.transducer.joiner = Some(path_string(joiner));
            }
            ModelKind::SenseVoice => {
                // Prefer the int8 export when both exist (half the size,
                // negligible accuracy delta for dictation).
                let model = find_file(
                    &record.path,
                    |name| name == "model.int8.onnx" || name == "model.onnx",
                    "model(.int8)?.onnx",
                )?;
                config.model_config.sense_voice = OfflineSenseVoiceModelConfig {
                    model: Some(path_string(model)),
                    language: Some(sense_voice_language(&record.language)),
                    use_itn: true,
                };
            }
            other => {
                return Err(Error::Sherpa(format!(
                    "{other:?} is not an offline sherpa model kind"
                )));
            }
        }

        let recognizer = OfflineRecognizer::create(&config)
            .ok_or_else(|| Error::Sherpa("recognizer creation failed".to_owned()))?;
        info!(
            model = %record.name,
            kind = ?record.kind,
            load_ms = started.elapsed().as_millis() as u64,
            "sherpa model loaded"
        );
        Ok(Self {
            info: ModelInfo {
                name: record.name.clone(),
                kind: record.kind,
                language: record.language.clone(),
                path: record.path.clone(),
                size_bytes: record.size_bytes,
            },
            recognizer,
            buffer: Vec::new(),
        })
    }
}

impl Transcriber for SherpaTranscriber {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    /// Offline: accumulate audio; nothing is emitted until `flush`.
    fn push(&mut self, samples: &[f32]) -> Transcript {
        self.buffer.extend_from_slice(samples);
        Transcript::default()
    }

    /// End of utterance: transcribe everything accumulated so far.
    fn flush(&mut self) -> avoxado_core::Result<Option<Transcript>> {
        if self.buffer.is_empty() {
            return Ok(None);
        }
        let stream = self.recognizer.create_stream();
        stream.accept_waveform(16_000, &self.buffer);
        self.recognizer.decode(&stream);
        self.buffer.clear();
        let text = stream
            .get_result()
            .map(|result| strip_markers(&result.text))
            .unwrap_or_default();
        if text.is_empty() {
            Ok(None)
        } else {
            Ok(Some(Transcript {
                finals: vec![text],
                partial: None,
            }))
        }
    }

    fn wants_segments(&self) -> bool {
        false
    }
}

/// A streaming Zipformer transcriber over sherpa-onnx's OnlineRecognizer.
/// Audio pushed while speaking produces a live partial hypothesis; the
/// endpoint detector (trailing-silence rules) closes segments on its own
/// during long holds, and `flush` finalizes whatever remains.
pub struct StreamingTranscriber {
    info: ModelInfo,
    recognizer: OnlineRecognizer,
    /// One stream per session; recreated after each flush.
    stream: OnlineStream,
}

impl StreamingTranscriber {
    /// Load a streaming transducer triplet + tokens. Heads follow the
    /// classic `chunk-16-left-*` exports (`encoder-epoch-*.onnx`) or the
    /// dash-less Kroko style (`encoder.onnx`).
    pub fn load(record: &ModelRecord) -> Result<Self> {
        let started = std::time::Instant::now();
        let pick = |prefix: &str| {
            find_file(
                &record.path,
                |name| name.starts_with(prefix) && name.ends_with(".onnx"),
                &format!("{prefix}*.onnx"),
            )
        };
        let encoder = pick("encoder")?;
        let decoder = pick("decoder")?;
        let joiner = pick("joiner")?;
        let mut config = OnlineRecognizerConfig::default();
        config.model_config.transducer.encoder = Some(path_string(encoder));
        config.model_config.transducer.decoder = Some(path_string(decoder));
        config.model_config.transducer.joiner = Some(path_string(joiner));
        config.model_config.tokens = Some(path_string(find_file(
            &record.path,
            |name| name == "tokens.txt",
            "tokens.txt",
        )?));
        config.model_config.num_threads = 2;
        config.model_config.debug = false;
        config.decoding_method = Some("greedy_search".to_owned());
        // Endpoint detection closes a segment after ~2.4s of trailing
        // silence (rule2 mid-utterance) so long holds still produce
        // finals without the user stopping.
        config.enable_endpoint = true;
        config.rule1_min_trailing_silence = 1.2;
        config.rule2_min_trailing_silence = 2.4;
        config.rule3_min_utterance_length = 20.0;

        let recognizer = OnlineRecognizer::create(&config)
            .ok_or_else(|| Error::Sherpa("streaming recognizer creation failed".to_owned()))?;
        let stream = recognizer.create_stream();
        info!(
            model = %record.name,
            load_ms = started.elapsed().as_millis() as u64,
            "streaming sherpa model loaded"
        );
        Ok(Self {
            info: ModelInfo {
                name: record.name.clone(),
                kind: record.kind,
                language: record.language.clone(),
                path: record.path.clone(),
                size_bytes: record.size_bytes,
            },
            recognizer,
            stream,
        })
    }

    /// Feed one chunk and drain the decoder; returns (finalized segments,
    /// live partial). Endpoint-closed segments reset the stream.
    fn feed(&mut self, samples: &[f32]) -> (Vec<String>, Option<String>) {
        self.stream.accept_waveform(16_000, samples);
        self.drain()
    }

    fn drain(&mut self) -> (Vec<String>, Option<String>) {
        let mut finals = Vec::new();
        let mut partial = None;
        while self.recognizer.is_ready(&self.stream) {
            self.recognizer.decode(&self.stream);
            if self.recognizer.is_endpoint(&self.stream) {
                if let Some(result) = self.recognizer.get_result(&self.stream) {
                    let text = result.text.trim().to_owned();
                    if !text.is_empty() {
                        finals.push(text);
                    }
                }
                self.recognizer.reset(&self.stream);
            }
        }
        if finals.is_empty() {
            if let Some(result) = self.recognizer.get_result(&self.stream) {
                let text = result.text.trim().to_owned();
                if !text.is_empty() {
                    partial = Some(text);
                }
            }
        }
        (finals, partial)
    }
}

impl Transcriber for StreamingTranscriber {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    /// Streaming: feed the chunk, surface the live hypothesis.
    fn push(&mut self, samples: &[f32]) -> Transcript {
        let (finals, partial) = self.feed(samples);
        Transcript { finals, partial }
    }

    /// End of utterance: flush the tail and prepare a fresh stream for
    /// the next session.
    fn flush(&mut self) -> avoxado_core::Result<Option<Transcript>> {
        // ~0.3s of tail padding lets the decoder finish trailing frames.
        let tail = vec![0.0f32; 4_800];
        self.stream.accept_waveform(16_000, &tail);
        self.stream.input_finished();
        let (mut finals, _) = self.drain();
        self.stream = self.recognizer.create_stream();
        if finals.is_empty() {
            Ok(None)
        } else {
            // Join endpoint-closed segments into one final utterance.
            let text = finals.join(" ");
            finals.clear();
            Ok(Some(Transcript {
                finals: vec![text],
                partial: None,
            }))
        }
    }

    fn wants_segments(&self) -> bool {
        false
    }

    /// Streaming engines consume audio incrementally.
    fn is_streaming(&self) -> bool {
        true
    }
}

impl StreamingTranscriber {
    /// Discard the live segment without decoding it: a fresh stream for
    /// the next utterance (the [`StreamingBackend`](avoxado_core::StreamingBackend)
    /// adapter's reset path; `flush` decodes, this throws away).
    pub fn reset(&mut self) {
        self.stream = self.recognizer.create_stream();
    }
}

/// SenseVoice speaks a fixed language set; anything else means auto-detect.
fn sense_voice_language(language: &str) -> String {
    match language {
        "en" | "zh" | "yue" | "ja" | "ko" => language.to_owned(),
        _ => "auto".to_owned(),
    }
}

/// The C API takes paths as strings.
pub(crate) fn path_string(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

/// SenseVoice output can carry inline markers (`<|zh|>`, `<|NEUTRAL|>`,
/// `<|HAPPY|>`). Typing those into someone's editor would be worse than
/// saying nothing: strip every `<|...|>` span, then trim.
pub(crate) fn strip_markers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<|") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        match after.find("|>") {
            Some(end) => rest = &after[end + 2..],
            None => {
                // Unterminated marker: drop it (safer than typing `<|...`).
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out.trim().to_owned()
}

/// Locate exactly one file matching `predicate` in `dir` (prefer int8
/// variants when both quantizations shipped). Missing = named error.
pub(crate) fn find_file(
    dir: &Path,
    predicate: impl Fn(&str) -> bool,
    label: &str,
) -> Result<PathBuf> {
    let mut matches: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(Error::Io)?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(&predicate)
        })
        .collect();
    // Deterministic pick; int8 sorts after plain for `model.*` via the
    // predicate above, so prefer the smaller int8 export explicitly.
    matches.sort();
    let picked = matches.iter().find(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.contains(".int8."))
    });
    match picked.or_else(|| matches.first()) {
        Some(path) => Ok(path.clone()),
        None => Err(Error::MissingFile(format!(
            "`{label}` in {}",
            dir.display()
        ))),
    }
}

/// The English punctuation + casing restorer (CNN-BiLSTM, ~7.5 MB int8).
/// A text post-processor, not a dictation engine: loads from an auxiliary
/// folder (hidden from the drop-in registry) and rewrites ASR text with
/// sentence punctuation and capitalization in single-digit milliseconds.
pub struct Punctuator {
    inner: OnlinePunctuation,
}

impl Punctuator {
    /// Load the punctuation model from an auxiliary model folder
    /// (`model.int8.onnx` + `bpe.vocab`).
    pub fn load(dir: &Path) -> Result<Self> {
        let model = path_string(find_file(
            dir,
            |name| name.ends_with(".onnx"),
            "model.int8.onnx",
        )?);
        let vocab = path_string(find_file(
            dir,
            |name| name.ends_with(".vocab"),
            "bpe.vocab",
        )?);
        let config = OnlinePunctuationConfig {
            model: OnlinePunctuationModelConfig {
                cnn_bilstm: Some(model),
                bpe_vocab: Some(vocab),
                num_threads: 1,
                provider: Some("cpu".to_owned()),
                debug: false,
            },
        };
        let inner = OnlinePunctuation::create(&config)
            .ok_or_else(|| Error::Sherpa("punctuator creation failed".to_owned()))?;
        info!("punctuation model loaded");
        Ok(Self { inner })
    }

    /// Restore punctuation and casing. On any internal failure the input
    /// text is returned unchanged: cleanup must never lose words.
    pub fn fix(&self, text: &str) -> String {
        self.inner
            .add_punctuation(text)
            .unwrap_or_else(|| text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn sense_voice_markers_are_stripped() {
        assert_eq!(
            strip_markers("<|zh|><|NEUTRAL|><|Speech|>你好世界<|/Speech|>"),
            "你好世界"
        );
        assert_eq!(strip_markers("<|en|>hello world"), "hello world");
        assert_eq!(strip_markers("plain text"), "plain text");
        // Unterminated marker is dropped, not typed.
        assert_eq!(strip_markers("hello <|BREAK"), "hello");
        assert_eq!(strip_markers(""), "");
    }

    #[test]
    fn sense_voice_language_maps_or_autodetects() {
        assert_eq!(sense_voice_language("ja"), "ja");
        assert_eq!(sense_voice_language("yue"), "yue");
        assert_eq!(sense_voice_language("multi"), "auto");
        assert_eq!(sense_voice_language("fr"), "auto");
    }

    /// Real-weights check against the catalog's punctuation model. Ignored
    /// by default (tests stay hermetic); run with the weights present:
    /// `AVOXADO_PUNCT_DIR=<aux dir> cargo test punctuator -- --ignored`
    #[test]
    #[ignore = "needs real weights; set AVOXADO_PUNCT_DIR to the punct-en folder"]
    fn punctuator_loads_real_model_and_restores_punctuation() {
        let Some(dir) = std::env::var_os("AVOXADO_PUNCT_DIR") else {
            panic!("set AVOXADO_PUNCT_DIR to a punct-en model folder");
        };
        let punctuator = Punctuator::load(std::path::Path::new(&dir)).unwrap();
        let out = punctuator.fix("how are you i am fine thank you");
        assert!(out.starts_with("How are you?"), "out = {out}");
        assert!(out.ends_with('.'), "out = {out}");
    }
}
