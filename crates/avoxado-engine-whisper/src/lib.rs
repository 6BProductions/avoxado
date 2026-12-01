// SPDX-License-Identifier: AGPL-3.0-or-later
//! whisper.cpp transcription backend, **statically embedded** (whisper-rs
//! compiles whisper.cpp into the binary — no system install, no runtime .so).
//!
//! Scope: GGML quantizations (`ggml-*.bin`, English and multilingual).
//! whisper is an offline recognizer, so the [`Transcriber`] contract maps to
//! "accumulate on `push`, transcribe on `flush`" — the session controller
//! feeds one utterance at a time (hold-to-talk), which is exactly the
//! offline shape. Cross-platform: whisper.cpp builds on Linux, macOS, and
//! Windows with a plain C toolchain.

use std::ffi::{CStr, c_char, c_void};
use std::time::Instant;

use avoxado_core::{ModelInfo, Transcriber, Transcript};
use avoxado_models::ModelRecord;
use tracing::{debug, info};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// Route whisper.cpp/ggml C-level logs into `tracing` (debug) so the
/// product surface stays clean while `-vv` still shows them for debugging.
/// Installed once, before the first context loads; the last call wins.
///
/// The level parameter's width is target-dependent: whisper-rs-sys
/// regenerates its bindings per target and bindgen derives the C
/// `enum ggml_log_level` from the target's enum ABI — `u32` under clang
/// (Linux/macOS, plus Windows-gnu) but `i32` under MSVC. The two
/// signatures below mirror upstream's own cfg split for `GGMLLogLevel`;
/// a single hardcoded width compiles on one platform and red-flags the
/// other (exactly what once sank Windows CI while Linux stayed green).
#[cfg(all(windows, not(target_env = "gnu")))]
unsafe extern "C" fn quiet_log(_level: i32, text: *const c_char, _user: *mut c_void) {
    route_log(text);
}

#[cfg(not(all(windows, not(target_env = "gnu"))))]
unsafe extern "C" fn quiet_log(_level: u32, text: *const c_char, _user: *mut c_void) {
    route_log(text);
}

/// Shared body of [`quiet_log`], split out so the per-target signatures
/// stay one-liners.
///
/// SAFETY: relies on whisper.cpp passing a valid, NUL-terminated C string
/// (guarded against null here); no C state is retained.
fn route_log(text: *const c_char) {
    unsafe {
        if text.is_null() {
            return;
        }
        let text = CStr::from_ptr(text).to_string_lossy().into_owned();
        debug!(target: "whisper_cpp", "{text}");
    }
}

/// Install the quiet log callback (idempotent).
pub fn quiet_logs() {
    unsafe {
        whisper_rs::set_log_callback(Some(quiet_log), std::ptr::null_mut());
    }
}

/// Errors from the whisper backend.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The model folder has no GGML weight in it.
    #[error("no ggml-*.bin weight in {}", .0.display())]
    NoWeight(std::path::PathBuf),

    /// The whisper.cpp runtime rejected the model or the input.
    #[error("whisper: {0}")]
    Whisper(String),

    /// Filesystem failure while locating the model weight.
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

/// An offline whisper.cpp transcriber bound to one loaded GGML model.
pub struct WhisperTranscriber {
    info: ModelInfo,
    /// Owned whisper.cpp context. whisper.cpp is single-threaded by design;
    /// Avoxado guarantees only one thread touches a `WhisperTranscriber` at
    /// a time (the recognition thread between `ArcSwap` generations).
    ctx: WhisperContext,
    /// Audio accumulated since the last flush (16 kHz mono).
    buffer: Vec<f32>,
}

// SAFETY: the whisper.cpp context carries no thread-affine state of its own;
// exclusivity (one consumer per engine generation) is enforced by Avoxado's
// recognition-thread design, which is stricter than upstream's requirement.
unsafe impl Send for WhisperTranscriber {}

impl WhisperTranscriber {
    /// Load the GGML weight named by `record` (the registry has already
    /// identified the folder). Fails before any swap generation is created,
    /// so a bad model never displaces a working engine.
    pub fn load(record: &ModelRecord) -> Result<Self> {
        quiet_logs();
        let weight = find_weight(&record.path)?;
        let started = Instant::now();
        let ctx = WhisperContext::new_with_params(
            weight.to_string_lossy().as_ref(),
            WhisperContextParameters::default(),
        )
        .map_err(|e| Error::Whisper(format!("load model: {e}")))?;
        info!(
            model = %record.name,
            weight = %weight.display(),
            load_ms = started.elapsed().as_millis() as u64,
            "whisper model loaded"
        );
        Ok(Self {
            info: ModelInfo {
                name: record.name.clone(),
                kind: record.kind,
                language: record.language.clone(),
                path: record.path.clone(),
                size_bytes: record.size_bytes,
            },
            ctx,
            buffer: Vec::new(),
        })
    }

    /// Run the transcription over `samples` (16 kHz mono) and collect the
    /// non-empty segment texts.
    fn run(
        state: &mut whisper_rs::WhisperState,
        samples: &[f32],
        language: &str,
    ) -> Result<Transcript> {
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        // English-only weights must not be told another language; everything
        // else auto-detects ("multi").
        if language == "en" {
            params.set_language(Some("en"));
        }
        params.set_translate(false);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        state
            .full(params, samples)
            .map_err(|e| Error::Whisper(format!("transcribe: {e}")))?;

        // 0.16 API: full_n_segments() returns the count directly; segments
        // come from get_segment() (Display = the segment's text).
        let count = state.full_n_segments();
        let finals = (0..count)
            .filter_map(|i| {
                state
                    .get_segment(i)
                    .map(|segment| segment.to_string())
                    .map(|text| text.trim().to_owned())
                    .filter(|text| !text.is_empty())
            })
            .filter(|text| !is_hallucination(text))
            .collect();
        Ok(Transcript {
            finals,
            partial: None,
        })
    }
}

impl Transcriber for WhisperTranscriber {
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
        let mut state = self
            .ctx
            .create_state()
            .map_err(|e| avoxado_core::Error::Model(format!("whisper state: {e}")))?;
        let language = self.info.language.clone();
        let transcript = Self::run(&mut state, &self.buffer, &language)
            .map_err(|e| avoxado_core::Error::Model(e.to_string()))?;
        self.buffer.clear();
        if transcript.finals.is_empty() {
            Ok(None)
        } else {
            Ok(Some(transcript))
        }
    }

    fn wants_segments(&self) -> bool {
        true
    }
}

/// Whisper hallucinates bracketed non-speech markers on silence/room
/// noise (`[BLANK_AUDIO]`, `(music)`, …) — typing those into someone's
/// editor would be worse than saying "nothing recognized". A segment that
/// is *entirely* one bracketed token is treated as no-speech.
fn is_hallucination(text: &str) -> bool {
    let open = text.chars().next();
    let close = text.chars().last();
    matches!(
        (open, close),
        (Some('['), Some(']')) | (Some('('), Some(')'))
    )
}

/// Locate the single GGML weight inside a model folder.
fn find_weight(dir: &std::path::Path) -> Result<std::path::PathBuf> {
    let mut weights: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .map_err(Error::Io)?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("ggml-") && n.ends_with(".bin"))
        })
        .collect();
    weights.sort();
    match weights.len() {
        1 => Ok(weights.remove(0)),
        0 => Err(Error::NoWeight(dir.to_path_buf())),
        _ => Err(Error::Whisper(format!(
            "{}: multiple ggml weights; keep exactly one",
            dir.display()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bracketed_non_speech_markers_are_filtered() {
        assert!(is_hallucination("[BLANK_AUDIO]"));
        assert!(is_hallucination("(music)"));
        assert!(is_hallucination("[APPLAUSE]"));
        assert!(!is_hallucination("hello world"));
        assert!(!is_hallucination("a [note] in the middle"));
    }

    #[test]
    fn find_weight_prefers_single_ggml() {
        // Empty dir -> named error.
        let dir = std::env::temp_dir().join(format!("avoxado-noweight-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        match find_weight(&dir) {
            Err(Error::NoWeight(path)) => assert_eq!(path, dir),
            other => panic!("expected NoWeight, got {other:?}"),
        }
        let _ = std::fs::remove_dir(&dir);
    }
}
