// SPDX-License-Identifier: AGPL-3.0-or-later
//! Moonshine v1 ONNX backend (English tiny/base; MIT-licensed weights —
//! see LICENSES.md for the scope guards that keep the legacy
//! non-commercial non-English exports out).
//!
//! Offline shape like [`SherpaTranscriber`]: `push` accumulates,
//! `flush` decodes. In continuous dictation it is served through the
//! windowed draft lane (`avoxado_draft::WindowedStream`), which feeds it
//! ~8 s slides instead of the whole utterance.

use avoxado_core::{ModelInfo, Transcriber, Transcript};
use avoxado_models::ModelRecord;
use sherpa_onnx::{OfflineMoonshineModelConfig, OfflineRecognizer, OfflineRecognizerConfig};
use tracing::info;

use crate::{Error, Result, find_file, path_string};

/// An offline Moonshine transcriber bound to one loaded model.
pub struct MoonshineTranscriber {
    info: ModelInfo,
    recognizer: OfflineRecognizer,
    /// Audio accumulated since the last flush (16 kHz mono); cleared on
    /// every flush, which is what the windowed lane relies on.
    buffer: Vec<f32>,
}

impl MoonshineTranscriber {
    /// Load the Moonshine v1 file set (preprocessor + encoder + cached /
    /// uncached decoders + tokens). Fails before any swap generation is
    /// created, so a bad model never displaces a working engine.
    pub fn load(record: &ModelRecord) -> Result<Self> {
        let started = std::time::Instant::now();
        let mut config = OfflineRecognizerConfig::default();
        config.model_config.tokens = Some(path_string(find_file(
            &record.path,
            |name| name == "tokens.txt",
            "tokens.txt",
        )?));
        config.model_config.num_threads = 2;
        config.model_config.debug = false;
        config.model_config.moonshine = OfflineMoonshineModelConfig {
            preprocessor: Some(path_string(find_file(
                &record.path,
                |name| name == "preprocess.onnx",
                "preprocess.onnx",
            )?)),
            encoder: Some(path_string(find_file(
                &record.path,
                |name| name.starts_with("encode") && name.ends_with(".onnx"),
                "encode*.onnx",
            )?)),
            uncached_decoder: Some(path_string(find_file(
                &record.path,
                |name| name.starts_with("uncached_decode") && name.ends_with(".onnx"),
                "uncached_decode*.onnx",
            )?)),
            cached_decoder: Some(path_string(find_file(
                &record.path,
                |name| name.starts_with("cached_decode") && name.ends_with(".onnx"),
                "cached_decode*.onnx",
            )?)),
            merged_decoder: None,
        };

        let recognizer = OfflineRecognizer::create(&config)
            .ok_or_else(|| Error::Sherpa("moonshine recognizer creation failed".to_owned()))?;
        info!(
            model = %record.name,
            kind = ?record.kind,
            load_ms = started.elapsed().as_millis() as u64,
            "moonshine model loaded"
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

impl Transcriber for MoonshineTranscriber {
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
        let text = crate::strip_markers(
            &stream.get_result().map(|r| r.text).unwrap_or_default(),
        );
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

// Real-weights checks stay behind AVOXADO_MOONSHINE_DIR like the
// punctuator's AVOXADO_PUNCT_DIR; the suite is hermetic by default.
